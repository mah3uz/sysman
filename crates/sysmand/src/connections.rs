use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{IpAddr, Ipv6Addr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{DirEntryExt, MetadataExt};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use schema::cgroups::cgroup_path;
use schema::connections::{Connection, Direction, Endpoint, Proto, Table};

use crate::collectors::processes::Users;
use crate::daemon::unix_now;
use crate::helper::HelperClient;
use crate::listeners::{Instance, holders, identity};
use crate::sys::Sys;

/// Rows in one answer.
const MAX_ROWS: usize = 5000;
/// For all four socket tables; the app waits up to 5 s and the helper may take 3 of them.
const TIMEOUT: Duration = Duration::from_millis(1500);
/// Times one table is read again because it changed while the kernel was listing it.
const ATTEMPTS: usize = 4;
/// The kernel builds a dump in messages of at most 32 KiB.
const RECV_BUF: usize = 64 * 1024;

pub const NLMSG_HDRLEN: usize = 16;
pub const SOCK_DIAG_BY_FAMILY: u16 = 20;
/// `struct inet_diag_req_v2` and `struct inet_diag_msg`.
const REQ_LEN: usize = 56;
const MSG_LEN: usize = 72;
const INET_DIAG_INFO: u16 = 2;
const INET_DIAG_CGROUP_ID: u16 = 21;

const ESTABLISHED: u8 = 1;
pub const SYN_SENT: u8 = 2;
const FIN_WAIT1: u8 = 4;
const FIN_WAIT2: u8 = 5;
const CLOSE: u8 = 7;
const CLOSE_WAIT: u8 = 8;
const LAST_ACK: u8 = 9;
const LISTEN: u8 = 10;
const CLOSING: u8 = 11;

/// TIME_WAIT and half-open requests are left out: the kernel keeps no owner for them and reports uid 0.
const TCP_STATES: &[u8] = &[
    ESTABLISHED,
    SYN_SENT,
    FIN_WAIT1,
    FIN_WAIT2,
    CLOSE_WAIT,
    LAST_ACK,
    LISTEN,
    CLOSING,
];
/// `CLOSE` is a UDP socket with no remote address.
const UDP_STATES: &[u8] = &[ESTABLISHED, CLOSE];

/// One client's view of the connection table: what must outlive a request to answer the next one.
#[derive(Default)]
pub struct Connections {
    /// By cookie and remote, since a UDP socket can be connected to another peer.
    since: HashMap<(u64, Endpoint), u64>,
    cgroups: Cgroups,
    users: Users,
}

pub type Listening = HashMap<(Proto, u16), Vec<IpAddr>>;

pub fn split(mut socks: Vec<Sock>) -> (Listening, Vec<Sock>) {
    let mut listening = Listening::new();
    let mut seen = HashSet::new();
    socks.retain(|s| {
        if s.listens() {
            listening.entry((s.proto, s.local.port)).or_default().push(s.local.addr);
            return false;
        }
        // the table can change between two messages of a dump, which repeats a row
        seen.insert(s.cookie)
    });
    (listening, socks)
}

impl Connections {
    /// Every open TCP and connected UDP socket in the daemon's network namespace.
    pub fn scan(&mut self, sys: &Sys) -> Result<Table> {
        let (socks, udp_error) = dump_all(dump)?;
        Ok(Table {
            udp_error,
            ..self.table(sys, socks, unix_now())
        })
    }

    fn table(&mut self, sys: &Sys, socks: Vec<Sock>, now: f64) -> Table {
        let (listening, mut rows) = split(socks);
        self.since = rows
            .iter()
            .map(|s| {
                let key = (s.cookie, s.remote);
                (key, self.since.get(&key).copied().unwrap_or(now as u64))
            })
            .collect();
        let total = rows.len() as u64;
        // the cap keeps the same rows from one request to the next, and drops loopback first
        rows.sort_by_key(|s| (s.remote.addr.is_loopback(), s.cookie));
        rows.truncate(MAX_ROWS);

        // a socket its process has closed has inode 0, like one the kernel opened itself
        let wanted: HashSet<u64> = rows.iter().map(|s| s.inode).filter(|&n| n != 0).collect();
        let (holders, holders_error) = holders(sys, &wanted, HelperClient::connections);
        self.users.refresh(sys);
        self.cgroups.learn(sys, rows.iter().filter_map(|s| s.cgroup).collect());
        let mut unit_of_pid = HashMap::new();
        let connections = rows
            .into_iter()
            .map(|s| {
                let holder = holders.get(&s.inode).and_then(|h| main_holder(h));
                let unit = s.cgroup.and_then(|id| self.cgroups.unit(id)).or_else(|| {
                    let h = holder?;
                    unit_of_pid.entry(h.pid).or_insert_with(|| process_unit(sys, h)).clone()
                });
                Connection {
                    proto: s.proto,
                    state: s.state_name().into(),
                    direction: s.direction(&listening),
                    local: s.local,
                    remote: s.remote,
                    uid: s.uid,
                    // older kernels report uid 0 once the process has closed the socket, whoever it was
                    user: (s.uid != 0 || s.inode != 0)
                        .then(|| self.users.name(s.uid).map(str::to_owned))
                        .flatten(),
                    unit,
                    pid: holder.map(|h| h.pid),
                    start_ticks: holder.map(|h| h.start_ticks),
                    comm: holder.map(|h| h.comm.clone()),
                    cookie: s.cookie,
                    rx_bytes: s.info.rx_bytes,
                    tx_bytes: s.info.tx_bytes,
                    rtt_us: s.info.rtt_us,
                    retransmits: s.info.retransmits,
                    since: self.since[&(s.cookie, s.remote)],
                }
            })
            .collect();
        Table {
            t: (now * 1000.0).round() / 1000.0,
            connections,
            total,
            holders_error,
            udp_error: None,
        }
    }
}

#[derive(Default)]
pub struct Cgroups {
    paths: HashMap<u64, Option<String>>,
}

impl Cgroups {
    // ids are never reused, so the tree is walked again only for a new one
    pub fn learn(&mut self, sys: &Sys, ids: HashSet<u64>) {
        if ids.iter().all(|id| self.paths.contains_key(id)) {
            return;
        }
        let mut old = std::mem::replace(&mut self.paths, walk_cgroups(sys));
        for id in ids {
            // a removed cgroup can still have open sockets
            self.paths
                .entry(id)
                .or_insert_with(|| old.remove(&id).unwrap_or_default());
        }
    }

    pub fn unit(&self, id: u64) -> Option<String> {
        unit_name(self.paths.get(&id)?.as_deref()?)
    }

    pub fn pids(&self, sys: &Sys, id: u64) -> Option<Vec<u32>> {
        let path = self.paths.get(&id)?.as_deref()?;
        let file = cgroup_root(sys)?
            .join(path.trim_start_matches('/'))
            .join("cgroup.procs");
        // gone with its last process
        let procs = std::fs::read_to_string(file).unwrap_or_default();
        Some(procs.lines().filter_map(|l| l.parse().ok()).collect())
    }
}

/// The instance to name when several hold a socket: the one running longest, as later ones inherited it.
fn main_holder(holders: &[Instance]) -> Option<&Instance> {
    // PID 1 keeps copies of sockets on behalf of the services that use them
    holders.iter().min_by_key(|h| (h.pid == 1, h.start_ticks, h.pid))
}

pub fn process_unit(sys: &Sys, holder: &Instance) -> Option<String> {
    let text = sys.read_opt(format!("/proc/{}/cgroup", holder.pid))?;
    // the pid may have been reused since it was found
    identity(sys, holder.pid).filter(|i| i.1 == holder.start_ticks)?;
    unit_name(cgroup_path(&text)?)
}

fn cgroup_root(sys: &Sys) -> Option<PathBuf> {
    // a hybrid host mounts v2 beside the v1 controllers
    ["/sys/fs/cgroup", "/sys/fs/cgroup/unified"]
        .into_iter()
        .map(|p| sys.path(p))
        .find(|p| p.join("cgroup.controllers").exists())
}

/// Cgroup id → its path, for every cgroup of the v2 hierarchy. The id is the directory's inode number.
fn walk_cgroups(sys: &Sys) -> HashMap<u64, Option<String>> {
    let mut found = HashMap::new();
    let Some(root) = cgroup_root(sys) else {
        return found;
    };
    if let Ok(m) = root.metadata() {
        found.insert(m.ino(), Some("/".into()));
    }
    let mut pending = vec![(root, String::new())];
    while let Some((dir, path)) = pending.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let path = format!("{path}/{}", e.file_name().to_string_lossy());
            found.insert(e.ino(), Some(path.clone()));
            pending.push((e.path(), path));
        }
    }
    found
}

/// The systemd unit a cgroup path belongs to, a user's own unit before the `user@` service that runs it. Whatever
/// is below a unit was made by the unit itself and names nothing.
fn unit_name(path: &str) -> Option<String> {
    let mut comps = path.split('/').filter(|c| !c.is_empty() && !c.ends_with(".slice"));
    let is_unit = |c: &&str| {
        [".service", ".scope", ".socket", ".mount", ".swap"]
            .iter()
            .any(|s| c.ends_with(s))
    };
    let system = comps.next().filter(is_unit)?;
    let user = if system.starts_with("user@") {
        comps.next().filter(is_unit).filter(|c| *c != "init.scope")
    } else {
        None
    };
    Some(user.unwrap_or(system).to_string())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sock {
    pub proto: Proto,
    pub state: u8,
    pub local: Endpoint,
    pub remote: Endpoint,
    pub uid: u32,
    pub inode: u64,
    pub cookie: u64,
    pub cgroup: Option<u64>,
    pub info: TcpInfo,
}

/// What an older kernel's shorter `struct tcp_info` lacks is absent, as is all of it for UDP.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TcpInfo {
    pub rx_bytes: Option<u64>,
    pub tx_bytes: Option<u64>,
    pub rtt_us: Option<u64>,
    pub rtt_min_us: Option<u64>,
    pub retransmits: Option<u64>,
    pub idle_ms: Option<u64>,
}

impl Sock {
    fn listens(&self) -> bool {
        matches!((self.proto, self.state), (Proto::Tcp, LISTEN) | (Proto::Udp, CLOSE))
    }

    fn state_name(&self) -> &'static str {
        match self.state {
            SYN_SENT => "syn-sent",
            FIN_WAIT1 => "fin-wait-1",
            FIN_WAIT2 => "fin-wait-2",
            CLOSE_WAIT => "close-wait",
            LAST_ACK => "last-ack",
            CLOSING => "closing",
            _ => "established",
        }
    }

    pub fn same_host(&self) -> bool {
        self.remote.addr.is_loopback() || self.remote.addr == self.local.addr
    }

    pub fn direction(&self, listening: &Listening) -> Direction {
        let serves = |e: &Endpoint| {
            listening
                .get(&(self.proto, e.port))
                .is_some_and(|addrs| addrs.iter().any(|a| a.is_unspecified() || *a == e.addr))
        };
        if self.state == SYN_SENT || !serves(&self.local) {
            return Direction::Out;
        }
        // clients that must use a reserved port (NFS, rsh) take 512 to 1023; below that it is a service's
        // 0 is a socket closed by a reset, which loses its peer's port
        if (1..512).contains(&self.remote.port) || (self.same_host() && serves(&self.remote)) {
            Direction::Unknown
        } else {
            Direction::In
        }
    }
}

/// The TCP tables, complete or an error, and the UDP tables, complete or why they are missing: `udp_diag` is a module
/// of its own, which a host may lack.
pub fn dump_all(
    mut dump: impl FnMut(Proto, bool, &[u8], Instant) -> Result<Option<Vec<Sock>>>,
) -> Result<(Vec<Sock>, Option<String>)> {
    let deadline = Instant::now() + TIMEOUT;
    let mut both = |proto, states| -> Result<Vec<Sock>> {
        let mut out = Vec::new();
        for v6 in [false, true] {
            let what = || format!("listing {proto:?} sockets over IPv{}", if v6 { 6 } else { 4 });
            out.extend(retry(|| dump(proto, v6, states, deadline)).with_context(what)?);
        }
        Ok(out)
    };
    let mut socks = both(Proto::Tcp, TCP_STATES)?;
    match both(Proto::Udp, UDP_STATES) {
        Ok(udp) => {
            socks.extend(udp);
            Ok((socks, None))
        }
        Err(e) => Ok((socks, Some(format!("{e:#}")))),
    }
}

/// Runs `dump` until the table holds still for one, a bounded number of times.
fn retry(mut dump: impl FnMut() -> Result<Option<Vec<Sock>>>) -> Result<Vec<Sock>> {
    for _ in 0..ATTEMPTS {
        if let Some(socks) = dump()? {
            return Ok(socks);
        }
    }
    bail!("the table changed during each of {ATTEMPTS} reads")
}

pub fn dump(proto: Proto, v6: bool, states: &[u8], deadline: Instant) -> Result<Option<Vec<Sock>>> {
    // a socket of its own, so what is left of an interrupted dump cannot reach the next one
    let fd = open()?;
    let request = request(proto, v6, states);
    // SAFETY: the pointer and length are those of a live buffer.
    let sent = unsafe { libc::send(fd.as_raw_fd(), request.as_ptr().cast(), request.len(), 0) };
    if sent < 0 {
        return Err(io::Error::last_os_error()).context("asking the kernel");
    }
    read_dump(proto, |buf| {
        loop {
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            // SAFETY: writes at most `buf.len()` bytes into `buf`; MSG_TRUNC only makes it return the full length.
            let n = unsafe { libc::recv(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), libc::MSG_TRUNC) };
            match usize::try_from(n) {
                Ok(n) => return Ok(n),
                Err(_) => match io::Error::last_os_error() {
                    e if e.kind() == io::ErrorKind::Interrupted => {}
                    e => return Err(e),
                },
            }
        }
    })
}

pub fn open() -> Result<OwnedFd> {
    // SAFETY: socket takes no pointers, and the new fd is checked before it is owned.
    let fd = unsafe {
        let fd = libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
            libc::NETLINK_SOCK_DIAG,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error()).context("opening a netlink socket");
        }
        OwnedFd::from_raw_fd(fd)
    };
    let timeout = libc::timeval {
        tv_sec: TIMEOUT.as_secs() as _,
        tv_usec: TIMEOUT.subsec_micros() as _,
    };
    // SAFETY: the pointer and size are those of a live timeval.
    let set = unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&raw const timeout).cast(),
            size_of_val(&timeout) as libc::socklen_t,
        )
    };
    if set != 0 {
        return Err(io::Error::last_os_error()).context("setting a netlink timeout");
    }
    // SAFETY: sockaddr_nl is plain data for which all zeroes is a valid value.
    let mut kernel: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    kernel.nl_family = libc::AF_NETLINK as _;
    // connected to port 0, so only the kernel's messages are delivered
    // SAFETY: the pointer and size are those of a live sockaddr_nl.
    let connected = unsafe {
        libc::connect(
            fd.as_raw_fd(),
            (&raw const kernel).cast(),
            size_of_val(&kernel) as libc::socklen_t,
        )
    };
    if connected != 0 {
        return Err(io::Error::last_os_error()).context("connecting a netlink socket");
    }
    Ok(fd)
}

/// A `struct nlmsghdr` and `struct inet_diag_req_v2` asking for every socket in `states`.
fn request(proto: Proto, v6: bool, states: &[u8]) -> [u8; NLMSG_HDRLEN + REQ_LEN] {
    let mut m = [0u8; NLMSG_HDRLEN + REQ_LEN];
    let len = m.len() as u32;
    m[0..4].copy_from_slice(&len.to_ne_bytes());
    m[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
    m[6..8].copy_from_slice(&((libc::NLM_F_REQUEST | libc::NLM_F_DUMP) as u16).to_ne_bytes());
    m[16] = if v6 { libc::AF_INET6 } else { libc::AF_INET } as u8;
    m[17] = match proto {
        Proto::Tcp => libc::IPPROTO_TCP,
        Proto::Udp => libc::IPPROTO_UDP,
    } as u8;
    m[18] = 1 << (INET_DIAG_INFO - 1);
    let mask = states.iter().fold(0u32, |mask, s| mask | 1 << s);
    m[20..24].copy_from_slice(&mask.to_ne_bytes());
    m
}

/// Reads messages from `recv` to the end of the dump; `None` when the kernel says the table changed meanwhile.
/// `recv` returns a message's full length even when it did not fit.
fn read_dump(proto: Proto, mut recv: impl FnMut(&mut [u8]) -> io::Result<usize>) -> Result<Option<Vec<Sock>>> {
    let mut buf = vec![0u8; RECV_BUF];
    let mut socks = Vec::new();
    let mut interrupted = false;
    loop {
        let n = recv(&mut buf).map_err(|e| match e.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => anyhow::anyhow!("the kernel gave no answer in time"),
            _ => anyhow::Error::new(e).context("reading the kernel's answer"),
        })?;
        let mut rest = buf
            .get(..n)
            .with_context(|| format!("a netlink message of {n} bytes was cut short"))?;
        if rest.is_empty() {
            bail!("the kernel ended its answer early");
        }
        while !rest.is_empty() {
            let len = u32_at(rest, 0).context("a netlink header was cut short")? as usize;
            let msg = rest
                .get(..len)
                .filter(|m| m.len() >= NLMSG_HDRLEN)
                .context("a netlink message was cut short")?;
            let kind = u16_at(msg, 4).context("a netlink header was cut short")?;
            let flags = u16_at(msg, 6).context("a netlink header was cut short")?;
            let body = &msg[NLMSG_HDRLEN..];
            interrupted |= flags & libc::NLM_F_DUMP_INTR as u16 != 0;
            match i32::from(kind) {
                libc::NLMSG_DONE => {
                    status(body)?;
                    return Ok((!interrupted).then_some(socks));
                }
                libc::NLMSG_ERROR => {
                    status(body)?;
                    bail!("the kernel acknowledged the request without answering it");
                }
                libc::NLMSG_OVERRUN => bail!("the kernel dropped part of its answer"),
                _ if kind == SOCK_DIAG_BY_FAMILY => {
                    socks.push(parse_sock(proto, body).context("a socket's record was cut short")?);
                }
                _ => {}
            }
            rest = &rest[len.next_multiple_of(4).min(rest.len())..];
        }
    }
}

/// The negative errno that starts a DONE or ERROR message.
fn status(body: &[u8]) -> Result<()> {
    let code = u32_at(body, 0).context("a netlink status was cut short")? as i32;
    if code == 0 {
        return Ok(());
    }
    let e = io::Error::from_raw_os_error(code.saturating_neg());
    if e.raw_os_error() == Some(libc::ENOENT) {
        // the module cannot be loaded once an upgrade has removed the running kernel's modules
        bail!("the running kernel has no tcp_diag or udp_diag module to load; restart if it was just updated");
    }
    Err(e).context("the kernel refused")
}

/// A `struct inet_diag_msg` and its attributes; `None` when any length does not fit.
pub fn parse_sock(proto: Proto, body: &[u8]) -> Option<Sock> {
    let fixed = body.get(..MSG_LEN)?;
    let v6 = i32::from(fixed[0]) == libc::AF_INET6;
    let endpoint = |port: usize, addr: usize| {
        Some(Endpoint {
            addr: address(fixed.get(addr..addr + 16)?, v6)?,
            port: u16::from_be_bytes(fixed.get(port..port + 2)?.try_into().ok()?),
        })
    };
    let mut sock = Sock {
        proto,
        state: fixed[1],
        local: endpoint(4, 8)?,
        remote: endpoint(6, 24)?,
        cookie: u64::from(u32_at(fixed, 44)?) | u64::from(u32_at(fixed, 48)?) << 32,
        uid: u32_at(fixed, 64)?,
        inode: u32_at(fixed, 68)?.into(),
        cgroup: None,
        info: TcpInfo::default(),
    };
    let mut rest = &body[MSG_LEN..];
    while !rest.is_empty() {
        let len = usize::from(u16_at(rest, 0)?);
        let kind = u16_at(rest, 2)?;
        let value = rest.get(4..len)?;
        match kind {
            INET_DIAG_INFO => sock.info = parse_info(value),
            INET_DIAG_CGROUP_ID => sock.cgroup = Some(u64_at(value, 0)?),
            _ => {}
        }
        rest = &rest[len.next_multiple_of(4).min(rest.len())..];
    }
    Some(sock)
}

/// `struct tcp_info` only ever grows at its end.
fn parse_info(b: &[u8]) -> TcpInfo {
    TcpInfo {
        // zero until the first round trip has been timed
        rtt_us: u32_at(b, 68).filter(|&n| n != 0).map(u64::from),
        // all ones until then
        rtt_min_us: u32_at(b, 148).filter(|&n| n != 0 && n != u32::MAX).map(u64::from),
        retransmits: u32_at(b, 100).map(u64::from),
        idle_ms: [44, 52, 56]
            .into_iter()
            .filter_map(|at| u32_at(b, at))
            .min()
            .map(u64::from),
        tx_bytes: u64_at(b, 120),
        rx_bytes: u64_at(b, 128),
    }
}

fn address(b: &[u8], v6: bool) -> Option<IpAddr> {
    Some(if v6 {
        Ipv6Addr::from(<[u8; 16]>::try_from(b).ok()?).to_canonical()
    } else {
        <[u8; 4]>::try_from(b.get(..4)?).ok()?.into()
    })
}

pub fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_ne_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::testutil::Fixture;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn end(addr: &str, port: u16) -> Endpoint {
        Endpoint { addr: ip(addr), port }
    }

    fn message(kind: u16, flags: i32, body: &[u8]) -> Vec<u8> {
        let mut m = (16 + body.len() as u32).to_ne_bytes().to_vec();
        m.extend(kind.to_ne_bytes());
        m.extend((flags as u16).to_ne_bytes());
        m.extend([0; 8]);
        m.extend(body);
        m
    }

    fn done() -> Vec<u8> {
        message(libc::NLMSG_DONE as u16, libc::NLM_F_MULTI, &0i32.to_ne_bytes())
    }

    fn attr(kind: u16, value: &[u8]) -> Vec<u8> {
        let mut a = (4 + value.len() as u16).to_ne_bytes().to_vec();
        a.extend(kind.to_ne_bytes());
        a.extend(value);
        a.resize(a.len().next_multiple_of(4), 0);
        a
    }

    /// `struct inet_diag_msg` in the kernel's layout, for uid 1000, inode 77 and cookie 0x2_0000_0001.
    fn record(state: u8, local: (&[u8], u16), remote: (&[u8], u16)) -> Vec<u8> {
        let family = if local.0.len() == 16 {
            libc::AF_INET6
        } else {
            libc::AF_INET
        };
        let mut b = vec![family as u8, state, 0, 0];
        b.extend(local.1.to_be_bytes());
        b.extend(remote.1.to_be_bytes());
        for addr in [local.0, remote.0] {
            b.extend(addr);
            b.resize(b.len() + 16 - addr.len(), 0);
        }
        // interface, cookie, expires, rqueue, wqueue, uid, inode
        for n in [0u32, 1, 2, 0, 0, 0, 1000, 77] {
            b.extend(n.to_ne_bytes());
        }
        assert_eq!(b.len(), MSG_LEN);
        b
    }

    /// `struct tcp_info`: 1.5 ms round trip, 3 retransmits, 5000 bytes sent and 7000 received.
    fn tcp_info() -> Vec<u8> {
        let mut b = vec![0u8; 248];
        for (at, ms) in [(44, 20u32), (52, 60), (56, 30)] {
            b[at..at + 4].copy_from_slice(&ms.to_ne_bytes());
        }
        b[148..152].copy_from_slice(&900u32.to_ne_bytes());
        b[68..72].copy_from_slice(&1500u32.to_ne_bytes());
        b[100..104].copy_from_slice(&3u32.to_ne_bytes());
        b[120..128].copy_from_slice(&5000u64.to_ne_bytes());
        b[128..136].copy_from_slice(&7000u64.to_ne_bytes());
        b
    }

    fn tcp4() -> Vec<u8> {
        let mut b = record(ESTABLISHED, (&[192, 0, 2, 1], 40000), (&[198, 51, 100, 2], 443));
        b.extend(attr(INET_DIAG_INFO, &tcp_info()));
        // one the parser does not know, of a length that needs padding
        b.extend(attr(8, &[1]));
        b.extend(attr(INET_DIAG_CGROUP_ID, &9001u64.to_ne_bytes()));
        b
    }

    /// What the parser makes of `datagrams`, received one by one and then nothing more.
    fn parse(proto: Proto, datagrams: &[Vec<u8>]) -> Result<Option<Vec<Sock>>> {
        let mut left = datagrams.iter();
        read_dump(proto, |buf| {
            let d = left.next().ok_or(io::ErrorKind::WouldBlock)?;
            let n = d.len().min(buf.len());
            buf[..n].copy_from_slice(&d[..n]);
            Ok(d.len())
        })
    }

    #[test]
    fn each_family_and_protocol_decodes() {
        let v6 = |s: &str| s.parse::<Ipv6Addr>().unwrap().octets();
        let row = |b: &[u8]| message(SOCK_DIAG_BY_FAMILY, libc::NLM_F_MULTI, b);
        let (local6, remote6) = (v6("2001:db8::1"), v6("2001:db8::2"));
        let (mapped_l, mapped_r) = (v6("::ffff:192.0.2.1"), v6("::ffff:198.51.100.2"));
        let mut both = row(&tcp4());
        both.extend(row(&record(CLOSE_WAIT, (&local6, 22), (&remote6, 50000))));
        let tail = [row(&record(LISTEN, (&mapped_l, 80), (&mapped_r, 1))), done()].concat();
        let got = parse(Proto::Tcp, &[both, tail]).unwrap().unwrap();
        assert_eq!(
            got[0],
            Sock {
                proto: Proto::Tcp,
                state: ESTABLISHED,
                local: end("192.0.2.1", 40000),
                remote: end("198.51.100.2", 443),
                uid: 1000,
                inode: 77,
                cookie: 0x2_0000_0001,
                cgroup: Some(9001),
                info: TcpInfo {
                    rx_bytes: Some(7000),
                    tx_bytes: Some(5000),
                    rtt_us: Some(1500),
                    rtt_min_us: Some(900),
                    retransmits: Some(3),
                    idle_ms: Some(20),
                },
            }
        );
        assert_eq!(
            (got[1].state, got[1].local, got[1].remote),
            (CLOSE_WAIT, end("2001:db8::1", 22), end("2001:db8::2", 50000))
        );
        // an IPv4 client of a dual-stack server is an IPv4 address to everyone who reads the list
        assert_eq!((got[2].local, got.len()), (end("192.0.2.1", 80), 3));

        for (local, remote) in [(&local6[..], &remote6[..]), (&[192, 0, 2, 1], &[198, 51, 100, 2])] {
            let d = [row(&record(ESTABLISHED, (local, 5000), (remote, 53))), done()].concat();
            let got = parse(Proto::Udp, &[d]).unwrap().unwrap();
            assert_eq!((got[0].proto, got[0].remote.port), (Proto::Udp, 53));
            assert_eq!(got[0].info, TcpInfo::default(), "UDP counts nothing, which is not zero");
        }
    }

    #[test]
    fn an_answer_cut_anywhere_is_an_error_not_a_shorter_list() {
        // a list that silently lacks connections would be read as "nobody is talking to that address"
        let whole = [
            message(SOCK_DIAG_BY_FAMILY, libc::NLM_F_MULTI, &tcp4()),
            message(SOCK_DIAG_BY_FAMILY, libc::NLM_F_MULTI, &tcp4()),
            done(),
        ]
        .concat();
        assert_eq!(
            parse(Proto::Tcp, std::slice::from_ref(&whole)).unwrap().unwrap().len(),
            2
        );
        for cut in 0..whole.len() {
            assert!(parse(Proto::Tcp, &[whole[..cut].to_vec()]).is_err(), "cut at {cut}");
        }
        // longer than the buffer: recv says so by returning the full length
        let long = message(SOCK_DIAG_BY_FAMILY, 0, &vec![0; RECV_BUF]);
        let error = parse(Proto::Tcp, &[long, done()]).unwrap_err().to_string();
        assert!(error.contains("cut short"), "{error}");
    }

    #[test]
    fn lengths_that_lie_are_errors() {
        // each would otherwise loop for ever, read past the message or misread the next one
        for len in [0u32, 15, 17 + tcp4().len() as u32, u32::MAX] {
            let mut m = message(SOCK_DIAG_BY_FAMILY, 0, &tcp4());
            m[..4].copy_from_slice(&len.to_ne_bytes());
            assert!(parse(Proto::Tcp, &[m, done()]).is_err(), "message length {len}");
        }
        for len in [0u16, 3, 253, u16::MAX] {
            let mut b = tcp4();
            b[MSG_LEN..MSG_LEN + 2].copy_from_slice(&len.to_ne_bytes());
            let m = message(SOCK_DIAG_BY_FAMILY, 0, &b);
            assert!(parse(Proto::Tcp, &[m, done()]).is_err(), "attribute length {len}");
        }
        let mut b = tcp4();
        b.extend(attr(INET_DIAG_CGROUP_ID, &[0; 4]));
        let m = message(SOCK_DIAG_BY_FAMILY, 0, &b);
        assert!(parse(Proto::Tcp, &[m, done()]).is_err(), "half a cgroup id");
    }

    #[test]
    fn an_older_kernels_shorter_tcp_info_leaves_values_out() {
        // a zero would say nothing was sent, when nothing is known
        let mut b = record(ESTABLISHED, (&[192, 0, 2, 1], 1), (&[198, 51, 100, 2], 2));
        b.extend(attr(INET_DIAG_INFO, &tcp_info()[..104]));
        let got = parse(Proto::Tcp, &[message(SOCK_DIAG_BY_FAMILY, 0, &b), done()]);
        let got = got.unwrap().unwrap().remove(0);
        assert_eq!(got.cgroup, None);
        assert_eq!(
            got.info,
            TcpInfo {
                rx_bytes: None,
                tx_bytes: None,
                rtt_us: Some(1500),
                rtt_min_us: None,
                retransmits: Some(3),
                idle_ms: Some(20),
            }
        );
    }

    #[test]
    fn the_kernels_refusals_are_errors() {
        let status = |kind: i32, errno: i32| message(kind as u16, 0, &errno.wrapping_neg().to_ne_bytes());
        let error = |m: Vec<u8>| format!("{:#}", parse(Proto::Udp, &[m]).unwrap_err());
        assert!(error(status(libc::NLMSG_ERROR, libc::ENOENT)).contains("udp_diag"));
        assert!(error(status(libc::NLMSG_ERROR, libc::EPERM)).contains("not permitted"));
        assert!(error(status(libc::NLMSG_ERROR, i32::MIN)).contains("refused"));
        assert!(error(status(libc::NLMSG_DONE, libc::ENOMEM)).contains("allocate memory"));
        assert!(error(message(libc::NLMSG_OVERRUN as u16, 0, &[])).contains("dropped"));
    }

    #[test]
    fn an_interrupted_dump_is_read_again_a_bounded_number_of_times() {
        let row = |flags| message(SOCK_DIAG_BY_FAMILY, flags, &tcp4());
        let torn = [row(libc::NLM_F_DUMP_INTR), row(0), done()].concat();
        assert_eq!(parse(Proto::Tcp, std::slice::from_ref(&torn)).unwrap(), None);

        let whole = [row(0), done()].concat();
        let mut answers = vec![whole, torn.clone()];
        let got = retry(|| parse(Proto::Tcp, &[answers.pop().unwrap()])).unwrap();
        assert_eq!(got.len(), 1, "the second read, with nothing kept of the first");

        let mut reads = 0;
        let never = retry(|| {
            reads += 1;
            parse(Proto::Tcp, std::slice::from_ref(&torn))
        });
        assert!(never.unwrap_err().to_string().contains("changed"));
        assert_eq!(reads, ATTEMPTS);
    }

    #[test]
    fn a_kernel_that_stops_answering_is_an_error() {
        let error = parse(Proto::Tcp, &[message(SOCK_DIAG_BY_FAMILY, 0, &tcp4())]).unwrap_err();
        assert!(error.to_string().contains("in time"), "{error}");
        let past = Instant::now();
        assert!(dump(Proto::Tcp, false, TCP_STATES, past).is_err());
    }

    fn sock(cookie: u64, local: Endpoint, remote: Endpoint) -> Sock {
        Sock {
            proto: Proto::Tcp,
            state: ESTABLISHED,
            local,
            remote,
            uid: 1000,
            inode: cookie,
            cookie,
            cgroup: None,
            info: TcpInfo::default(),
        }
    }

    fn listener(port: u16) -> Sock {
        Sock {
            state: LISTEN,
            ..sock(9_000_000, end("0.0.0.0", port), end("0.0.0.0", 0))
        }
    }

    #[test]
    fn direction_is_in_only_where_we_listen_and_unknown_where_both_fit() {
        let own = Sock {
            state: LISTEN,
            ..sock(1, end("127.0.0.1", 41000), end("0.0.0.0", 0))
        };
        let mut dialling = sock(2, end("192.0.2.1", 8080), end("198.51.100.2", 5000));
        dialling.state = SYN_SENT;
        let socks = vec![
            listener(8080),
            listener(6881),
            own,
            dialling,
            sock(3, end("192.0.2.1", 8080), end("198.51.100.2", 5000)),
            // only the loopback address listens on 41000
            sock(4, end("192.0.2.1", 41000), end("198.51.100.2", 443)),
            sock(5, end("192.0.2.1", 6881), end("198.51.100.2", 443)),
            sock(6, end("192.0.2.1", 8080), end("192.0.2.1", 6881)),
            // a remote port we happen to listen on ourselves says nothing about the remote
            sock(7, end("192.0.2.1", 8080), end("198.51.100.2", 6881)),
            // an NFS client's reserved port
            sock(8, end("192.0.2.1", 8080), end("198.51.100.2", 800)),
        ];
        let t = Connections::default().table(&Fixture::new().sys(), socks, 1.0);
        let got: Vec<_> = t.connections.iter().map(|c| (c.cookie, c.direction)).collect();
        use Direction::*;
        assert_eq!(
            got,
            [
                (2, Out),
                (3, In),
                (4, Out),
                (5, Unknown),
                (6, Unknown),
                (7, In),
                (8, In)
            ]
        );
        assert_eq!(t.total, 7, "listening sockets are not connections");
    }

    #[test]
    fn since_is_kept_while_the_same_connection_stays_and_is_the_clients_own() {
        let sys = Fixture::new().sys();
        let a = sock(1, end("192.0.2.1", 40000), end("198.51.100.2", 443));
        let since = |t: Table| t.connections.iter().map(|c| c.since).collect::<Vec<_>>();
        let mut client = Connections::default();
        assert_eq!(since(client.table(&sys, vec![a.clone()], 100.5)), [100]);
        let b = Sock { cookie: 2, ..a.clone() };
        assert_eq!(since(client.table(&sys, vec![a.clone(), b], 102.5)), [100, 102]);
        let moved = Sock {
            remote: end("198.51.100.9", 443),
            ..a.clone()
        };
        assert_eq!(since(client.table(&sys, vec![moved], 104.0)), [104], "another peer");
        assert_eq!(client.since.len(), 1, "closed connections are forgotten");
        assert_eq!(since(Connections::default().table(&sys, vec![a], 106.0)), [106]);
    }

    #[test]
    fn the_cap_keeps_the_total_and_drops_loopback_first() {
        // the view hides loopback; a busy local database must not push out the connections that leave the machine
        let local = end("127.0.0.1", 5432);
        let mut socks: Vec<Sock> = (1..=MAX_ROWS as u64 + 10).map(|n| sock(n, local, local)).collect();
        let far = sock(1_000_000, end("192.0.2.1", 40000), end("198.51.100.2", 443));
        socks.extend([far.clone(), far]);
        let t = Connections::default().table(&Fixture::new().sys(), socks, 1.0);
        assert_eq!(t.connections.len(), MAX_ROWS);
        assert_eq!(
            t.total,
            MAX_ROWS as u64 + 11,
            "a row the dump repeats is one connection"
        );
        assert_eq!(t.connections[0].cookie, 1_000_000);
    }

    fn stat(pid: u32, comm: &str, start_ticks: u64) -> String {
        format!("{pid} ({comm}) S 1 {pid} {pid} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {start_ticks} 1 1 0\n")
    }

    #[test]
    fn owners_come_from_the_helper_and_units_from_the_cgroup_then_the_process() {
        let f = Fixture::new()
            .file(
                "etc/passwd",
                "alice:x:1000:1000::/h:/bin/sh\nroot:x:0:0::/root:/bin/sh\n",
            )
            .file("sys/fs/cgroup/cgroup.controllers", "")
            .file("sys/fs/cgroup/system.slice/web.service/worker/cgroup.procs", "")
            .file("proc/1/stat", &stat(1, "systemd", 1))
            .file("proc/200/stat", &stat(200, "server", 500))
            .file("proc/200/cgroup", "0::/system.slice/web.service\n")
            .file("proc/300/stat", &stat(300, "worker", 900));
        f.fake_helper(|line| {
            assert_eq!(line, "{\"cmd\":\"connections\"}\n");
            json!({"processes": [
                {"pid": 1, "start_ticks": 1, "inodes": [11]},
                {"pid": 200, "start_ticks": 500, "inodes": [11, 12]},
                {"pid": 300, "start_ticks": 900, "inodes": [11]}
            ]})
        });
        let worker = f.path().join("sys/fs/cgroup/system.slice/web.service/worker");
        let id = worker.metadata().unwrap().ino();
        let (local, remote) = (end("192.0.2.1", 40000), end("198.51.100.2", 443));
        let by_cgroup = Sock {
            cgroup: Some(id),
            ..sock(11, local, remote)
        };
        let by_process = sock(12, local, remote);
        let closed = Sock {
            uid: 0,
            inode: 0,
            cgroup: Some(id),
            ..sock(13, local, remote)
        };
        let socks = vec![by_cgroup, by_process, closed];
        let mut client = Connections::default();
        let t = client.table(&f.sys(), socks.clone(), 1.0);
        assert_eq!(t.holders_error, None);
        let [a, b, c] = &t.connections[..] else { panic!("{t:?}") };
        // the parent, not PID 1's copy nor the worker that inherited it
        assert_eq!(
            (a.pid, a.start_ticks, a.comm.as_deref(), a.user.as_deref()),
            (Some(200), Some(500), Some("server"), Some("alice"))
        );
        assert_eq!(a.unit.as_deref(), Some("web.service"));
        assert_eq!(b.unit.as_deref(), Some("web.service"), "a kernel without the attribute");
        assert_eq!(
            (c.pid, c.user.as_deref(), c.unit.as_deref()),
            (None, None, Some("web.service")),
            "uid 0 is what the kernel says of a closed socket, not that root owned it"
        );

        let reused = Instance {
            pid: 200,
            start_ticks: 499,
            comm: "gone".into(),
        };
        assert_eq!(process_unit(&f.sys(), &reused), None, "its pid now belongs to another");

        // a service that stops leaves sockets closing in a cgroup that no longer exists
        std::fs::remove_dir_all(f.path().join("sys/fs/cgroup/system.slice")).unwrap();
        let mut later = socks;
        later[1].cgroup = Some(u64::MAX);
        let t = client.table(&f.sys(), later, 2.0);
        assert_eq!(t.connections[2].unit.as_deref(), Some("web.service"));
        assert_eq!(
            client.cgroups.paths[&u64::MAX],
            None,
            "looked for once, not on every request"
        );
    }

    #[test]
    fn without_the_helpers_answer_the_unit_and_the_reason_remain() {
        let old = r#"expected {"cmd":"status"}, {"cmd":"read"} or {"cmd":"sockets"}"#;
        for (answer, why) in [
            (None, "not running"),
            (
                Some(json!({"error": old})),
                "older than sysmand and cannot list connections",
            ),
            (Some(json!({"error": "no tables"})), "sysman-helper: no tables"),
        ] {
            let f = Fixture::new()
                .file("sys/fs/cgroup/unified/cgroup.controllers", "")
                .file("sys/fs/cgroup/unified/system.slice/web.service/x", "");
            if let Some(answer) = answer {
                f.fake_helper(move |_| answer.clone());
            }
            let unit = f.path().join("sys/fs/cgroup/unified/system.slice/web.service");
            let s = Sock {
                cgroup: Some(unit.metadata().unwrap().ino()),
                ..sock(11, end("192.0.2.1", 40000), end("198.51.100.2", 443))
            };
            let t = Connections::default().table(&f.sys(), vec![s], 1.0);
            let error = t.holders_error.unwrap();
            assert!(error.contains(why), "{error}");
            assert_eq!(
                (t.connections[0].pid, t.connections[0].unit.as_deref()),
                (None, Some("web.service"))
            );
        }
    }

    #[test]
    fn a_unit_is_named_not_what_it_made_below_itself() {
        for (path, unit) in [
            ("/system.slice/ssh.service", Some("ssh.service")),
            (
                "/system.slice/system-getty.slice/getty@tty1.service",
                Some("getty@tty1.service"),
            ),
            ("/system.slice/web.service/worker.service", Some("web.service")),
            ("/user.slice/user-1000.slice/session-2.scope", Some("session-2.scope")),
            (
                "/user.slice/user-1000.slice/user@1000.service/app.slice/app-x.scope/y",
                Some("app-x.scope"),
            ),
            (
                "/user.slice/user-1000.slice/user@1000.service/init.scope",
                Some("user@1000.service"),
            ),
            (
                "/user.slice/user-1000.slice/user@1000.service",
                Some("user@1000.service"),
            ),
            ("/init.scope", Some("init.scope")),
            ("/system.slice", None),
            ("/docker/0123456789ab", None),
            ("/", None),
        ] {
            assert_eq!(unit_name(path).as_deref(), unit, "{path}");
        }
    }

    #[test]
    fn a_host_without_udp_diag_still_lists_tcp_and_says_what_is_missing() {
        // one absent module must not hide every connection, nor pass for a host with no UDP
        let only = |works: Proto| {
            dump_all(move |proto, v6, _, _| {
                if proto != works {
                    bail!("no module");
                }
                let n = 1 + u64::from(v6);
                Ok(Some(vec![sock(n, end("192.0.2.1", 40000), end("198.51.100.2", 443))]))
            })
        };
        let (socks, udp_error) = only(Proto::Tcp).unwrap();
        assert_eq!(socks.len(), 2);
        assert!(udp_error.unwrap().contains("no module"));
        assert!(only(Proto::Udp).is_err(), "without TCP there is no list to give");
    }
}
