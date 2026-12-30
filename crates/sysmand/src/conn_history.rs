use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::net::IpAddr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use schema::connections::{Direction, Proto};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::connections::{
    self, Cgroups, Listening, NLMSG_HDRLEN, SOCK_DIAG_BY_FAMILY, SYN_SENT, Sock, TcpInfo, process_unit,
};
use crate::daemon::unix_now;
use crate::db::Deletions;
use crate::listeners::{Instance, held, identity};
use crate::sys::Sys;

const PERIOD: Duration = Duration::from_secs(10);
const SLOW_PERIOD: Duration = Duration::from_secs(60);
const LONGEST_PERIOD: Duration = Duration::from_secs(600);
const MANY: usize = 5000;
// shares of one core; the thread measures itself and waits longer where a core is slower or the tables larger
const DUMP_SHARE: f64 = 0.003;
const NOTICE_SHARE: f64 = 0.02;
const BATCH: Duration = Duration::from_millis(250);
const LONGEST_BATCH: Duration = Duration::from_secs(10);
const NOTICE_BUFFER: libc::c_int = 1024 * 1024;
const NOTICES_AT_ONCE: usize = 4096;
const MAX_ROWS_PER_OWNER: usize = 200;
const MAX_ROWS: usize = 2000;
const MAX_UNSENT: usize = 10;
const MAX_OPEN: usize = 20_000;
// a connection reset while its process keeps it open leaves the table long before its notice comes
const MAX_GONE: usize = 4096;
const DELETE_TIMEOUT: Duration = Duration::from_secs(60);

const SKNLGRP_INET_TCP_DESTROY: libc::c_int = 1;
const SKNLGRP_INET6_TCP_DESTROY: libc::c_int = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Owner {
    pub uid: Option<u32>,
    pub unit: Option<String>,
    pub program: Option<Program>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Program {
    pub exe: String,
    pub comm: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    owner: Arc<Owner>,
    dir: Direction,
    proto: Proto,
    remote: Option<IpAddr>,
    port: u16,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Sum {
    pub count: u64,
    pub failed: u64,
    pub rx: u64,
    pub tx: u64,
    pub retransmits: u64,
    pub rtt_min_us: Option<u64>,
}

impl Sum {
    fn add(&mut self, o: &Sum) {
        self.count += o.count;
        self.failed += o.failed;
        self.rx += o.rx;
        self.tx += o.tx;
        self.retransmits += o.retransmits;
        self.rtt_min_us = self.rtt_min_us.into_iter().chain(o.rtt_min_us).min();
    }

    fn says_nothing(&self) -> bool {
        (self.count, self.failed, self.rx, self.tx, self.retransmits) == (0, 0, 0, 0, 0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub owner: Owner,
    pub dir: Direction,
    pub proto: Proto,
    pub remote: Option<IpAddr>,
    pub port: u16,
    pub sum: Sum,
}

#[derive(Default)]
struct Minutes {
    t: i64,
    rows: HashMap<Key, Sum>,
    rows_of: HashMap<Arc<Owner>, usize>,
    unsent: VecDeque<Value>,
    behind: bool,
}

impl Minutes {
    fn turn(&mut self, now: f64) {
        let t = (now as i64).div_euclid(60) * 60;
        // a clock set back opens an earlier minute again, which the database adds to
        if t != self.t && !self.rows.is_empty() {
            let row = |(k, sum): (Key, Sum)| Row {
                owner: Owner::clone(&k.owner),
                dir: k.dir,
                proto: k.proto,
                remote: k.remote,
                port: k.port,
                sum,
            };
            let rows: Vec<Row> = self.rows.drain().map(row).collect();
            self.unsent
                .push_back(json!({"type": "connections", "t": self.t, "rows": rows}));
            self.rows_of.clear();
        }
        self.t = t;
    }

    fn add(&mut self, mut key: Key, sum: &Sum) {
        if !self.rows.contains_key(&key) {
            let n = self.rows_of.entry(key.owner.clone()).or_default();
            if *n < MAX_ROWS_PER_OWNER && self.rows.len() < MAX_ROWS {
                *n += 1;
            } else {
                (key.remote, key.port) = (None, 0);
            }
        }
        self.rows.entry(key).or_default().add(sum);
    }
}

#[derive(Clone)]
pub struct History {
    minutes: Arc<Mutex<Minutes>>,
    db: SyncSender<Value>,
    deletions: Deletions,
}

impl History {
    pub fn new(db: SyncSender<Value>, deletions: Deletions) -> Self {
        Self {
            minutes: Arc::default(),
            db,
            deletions,
        }
    }

    fn add(&self, now: f64, found: Vec<(Key, Sum)>) {
        let mut m = self.minutes.lock().expect("connection history lock");
        m.turn(now);
        for (key, sum) in found {
            m.add(key, &sum);
        }
    }

    fn send(&self, now: f64) -> bool {
        let mut m = self.minutes.lock().expect("connection history lock");
        m.turn(now);
        while let Some(record) = m.unsent.pop_front() {
            match self.db.try_send(record) {
                Ok(()) => m.behind = false,
                Err(TrySendError::Full(record)) => {
                    m.unsent.push_front(record);
                    if m.unsent.len() > MAX_UNSENT {
                        m.unsent.pop_front();
                        if !m.behind {
                            eprintln!("connections: the database is behind; dropping minutes until it catches up");
                        }
                        m.behind = true;
                    }
                    return true;
                }
                Err(TrySendError::Disconnected(_)) => return false,
            }
        }
        true
    }

    pub fn delete(&self) -> Result<(), String> {
        let (reply, answer) = mpsc::sync_channel(1);
        {
            // locked until the request is queued, so that no older minute can follow it
            let mut m = self.minutes.lock().expect("connection history lock");
            *m = Minutes::default();
            self.deletions.lock().expect("deletions lock").push_back(reply);
            let request = json!({"type": "delete_connections"});
            self.db.send(request).map_err(|_| "the database has stopped")?;
        }
        answer
            .recv_timeout(DELETE_TIMEOUT)
            .unwrap_or_else(|_| Err(format!("not finished within {} s", DELETE_TIMEOUT.as_secs())))
    }
}

pub fn spawn(history: History, sys: Sys) {
    thread::Builder::new()
        .name("conns".into())
        .spawn(move || run(&history, sys))
        .expect("spawning the conns thread");
}

fn run(history: &History, sys: Sys) {
    let mut notices = Notices::open()
        .inspect_err(|e| eprintln!("connections: no close notices ({e:#}); connections shorter than 10 s are missed"))
        .ok();
    let mut tracker = Tracker::new(sys, notices.is_some());
    let mut next = Instant::now();
    let mut told = Told::default();
    let mut cost = Duration::ZERO;
    loop {
        let mut found = Vec::new();
        if Instant::now() >= next {
            let before = cpu_time();
            let dump = connections::dump_all(connections::dump);
            let sockets = dump.as_ref().ok().map(|(socks, _)| socks.len());
            match dump {
                Ok((socks, udp_error)) => {
                    told.once(udp_error.as_ref().map(|e| format!("UDP is not recorded: {e}")));
                    tracker.table(socks, udp_error.is_none(), &mut found);
                }
                Err(e) => told.once(Some(format!("{e:#}"))),
            }
            let spent = cpu_time().saturating_sub(before);
            cost = (cost * 3 + spent) / 4;
            let period = sockets.map_or(SLOW_PERIOD, |n| period(n, cost));
            told.slow(sockets.unwrap_or(0), cost, period);
            next = Instant::now() + period;
        }
        let before = cpu_time();
        // after the table, so that a socket in it that has closed since is known when its notice is read
        if let Some(n) = &notices {
            match n.drain(|s| tracker.closed(s, &mut found)) {
                Ok(lost) => {
                    told.once(lost.then(|| "too many closed at once; some short connections are missed".into()))
                }
                Err(e) => {
                    told.once(Some(format!(
                        "close notices stopped ({e:#}); short connections are missed"
                    )));
                    notices = None;
                    tracker.notices = false;
                }
            }
        }
        tracker.settled = tracker.baseline.is_some();
        told.once((tracker.crowded).then(|| {
            format!("more than {MAX_OPEN} are open; the rest are recorded when they close, without their program")
        }));
        let now = unix_now();
        history.add(now, found);
        if !history.send(now) {
            return;
        }
        let pause = pause(cpu_time().saturating_sub(before));
        let left = || next.saturating_duration_since(Instant::now());
        match &notices {
            Some(n) if n.wait(left()) => thread::sleep(pause.min(left())),
            Some(_) => {}
            None => thread::sleep(left()),
        }
    }
}

#[derive(Default)]
struct Told {
    messages: HashSet<String>,
    period: Duration,
}

impl Told {
    fn once(&mut self, message: Option<String>) {
        if let Some(m) = message.filter(|m| !self.messages.contains(m)) {
            eprintln!("connections: {m}");
            self.messages.insert(m);
        }
    }

    fn slow(&mut self, sockets: usize, cost: Duration, period: Duration) {
        if period > PERIOD && period > self.period * 2 {
            eprintln!(
                "connections: reading {sockets} sockets takes {} ms of CPU, so it is done every {} s; more connections end unseen, without their program",
                cost.as_millis(),
                period.as_secs()
            );
            self.period = period;
        }
    }
}

fn period(sockets: usize, cost: Duration) -> Duration {
    let least = if sockets > MANY { SLOW_PERIOD } else { PERIOD };
    cost.div_f64(DUMP_SHARE).clamp(least, LONGEST_PERIOD)
}

fn pause(cost: Duration) -> Duration {
    cost.div_f64(NOTICE_SHARE).clamp(BATCH, LONGEST_BATCH)
}

fn cpu_time() -> Duration {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the pointer is to a live timespec, which stays zero if the clock is refused.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}

struct Open {
    key: Key,
    local_port: u16,
    remote_port: u16,
    pid: Option<u32>,
    rx: u64,
    tx: u64,
    retransmits: u64,
    established: bool,
    seen: u64,
}

impl Open {
    fn is(&self, s: &Sock) -> bool {
        (self.local_port, self.key.remote, self.remote_port) == (s.local.port, Some(s.remote.addr), s.remote.port)
    }

    fn advance(&mut self, info: &TcpInfo) -> (Sum, bool) {
        let (rx, tx) = (info.rx_bytes.unwrap_or(0), info.tx_bytes.unwrap_or(0));
        let retransmits = info.retransmits.unwrap_or(0);
        // the same socket connected again, or a reset that cleared them
        let restarted = rx < self.rx || tx < self.tx;
        if restarted {
            (self.rx, self.tx, self.retransmits) = (0, 0, 0);
        }
        let sum = Sum {
            rx: rx - self.rx,
            tx: tx - self.tx,
            retransmits: retransmits.saturating_sub(self.retransmits),
            rtt_min_us: info.rtt_min_us.or(info.rtt_us),
            ..Sum::default()
        };
        (self.rx, self.tx, self.retransmits) = (rx, tx, retransmits);
        (sum, restarted)
    }

    fn failure(&self) -> Option<(Key, Sum)> {
        let failed = Sum {
            failed: 1,
            ..Sum::default()
        };
        (!self.established).then(|| (self.key.clone(), failed))
    }
}

fn was_established(info: &TcpInfo) -> bool {
    info.rtt_min_us.is_some() || info.rtt_us.is_some() || info.rx_bytes > Some(0) || info.tx_bytes > Some(0)
}

struct Tracker {
    sys: Sys,
    notices: bool,
    cgroups: Cgroups,
    owners: HashSet<Arc<Owner>>,
    open: HashMap<u64, Open>,
    listening: Listening,
    ephemeral: (u16, u16),
    dumps: u64,
    baseline: Option<Instant>,
    settled: bool,
    counted_before: HashSet<u64>,
    crowded: bool,
    euid: u32,
}

impl Tracker {
    fn new(sys: Sys, notices: bool) -> Self {
        let ephemeral = sys
            .read_opt("/proc/sys/net/ipv4/ip_local_port_range")
            .and_then(|s| {
                let mut ports = s.split_whitespace().map(|n| n.parse().ok());
                Some((ports.next()??, ports.next()??))
            })
            .unwrap_or((32768, 60999));
        Self {
            sys,
            notices,
            cgroups: Cgroups::default(),
            owners: HashSet::new(),
            open: HashMap::new(),
            listening: Listening::new(),
            ephemeral,
            dumps: 0,
            baseline: None,
            settled: false,
            counted_before: HashSet::new(),
            crowded: false,
            // SAFETY: geteuid has no preconditions and cannot fail.
            euid: unsafe { libc::geteuid() },
        }
    }

    fn table(&mut self, socks: Vec<Sock>, udp: bool, found: &mut Vec<(Key, Sum)>) {
        let (listening, rows) = connections::split(socks);
        self.listening = listening;
        self.dumps += 1;
        let mut new = Vec::new();
        for s in rows.into_iter().filter(|s| !s.same_host()) {
            match self.open.get_mut(&s.cookie) {
                Some(o) if o.is(&s) => {
                    o.seen = self.dumps;
                    o.established |= s.state != SYN_SENT;
                    let (mut sum, restarted) = o.advance(&s.info);
                    sum.count = restarted.into();
                    if !sum.says_nothing() {
                        found.push((o.key.clone(), sum));
                    }
                }
                _ => new.push(s),
            }
        }
        let first = self.baseline.is_none();
        let room = MAX_OPEN.saturating_sub(self.open.len());
        self.crowded = new.len() > room;
        if self.crowded {
            let rest = new.drain(room..).map(|s| s.cookie);
            if first {
                self.counted_before.extend(rest);
            }
        }
        let owners = self.owners_of(&new);
        for (s, (owner, pid)) in new.iter().zip(owners) {
            let (dir, port) = self.service(s);
            let mut o = Open {
                key: Key {
                    owner,
                    dir,
                    proto: s.proto,
                    remote: Some(s.remote.addr),
                    port,
                },
                local_port: s.local.port,
                remote_port: s.remote.port,
                pid,
                rx: 0,
                tx: 0,
                retransmits: 0,
                established: s.state != SYN_SENT,
                seen: self.dumps,
            };
            let (mut sum, _) = o.advance(&s.info);
            sum.count = 1;
            // open before this run began, so the last one has counted it
            if first || self.counted_before.remove(&s.cookie) {
                sum = Sum {
                    rtt_min_us: sum.rtt_min_us,
                    ..Sum::default()
                };
            }
            found.push((o.key.clone(), sum));
            let before = self.open.insert(s.cookie, o);
            found.extend(before.and_then(|b| b.failure()));
        }
        self.forget(udp, found);
        self.owners.retain(|o| Arc::strong_count(o) > 1);
        self.baseline.get_or_insert_with(Instant::now);
    }

    fn forget(&mut self, udp: bool, found: &mut Vec<(Key, Sum)>) {
        let (dumps, notices) = (self.dumps, self.notices);
        self.open.retain(|_, o| {
            let udp_unread = o.key.proto == Proto::Udp && !udp;
            if udp_unread {
                o.seen = dumps;
            }
            // a dump can miss a socket, and the notice still to come has the last counters
            let keep = dumps - o.seen < 2 || (notices && o.key.proto == Proto::Tcp);
            if !keep {
                found.extend(o.failure());
            }
            keep
        });
        let mut gone: Vec<(u64, u64)> = self
            .open
            .iter()
            .filter(|(_, o)| o.seen != dumps)
            .map(|(cookie, o)| (o.seen, *cookie))
            .collect();
        if gone.len() > MAX_GONE {
            gone.sort_unstable();
            for (_, cookie) in &gone[..gone.len() - MAX_GONE] {
                self.open.remove(cookie);
            }
        }
    }

    fn closed(&mut self, s: Sock, found: &mut Vec<(Key, Sum)>) {
        let known = self.open.remove(&s.cookie);
        let established = was_established(&s.info);
        let owner = match known {
            // a reset clears the peer's port, and may clear its address
            Some(mut o)
                if o.is(&s)
                    || s.remote.addr.is_unspecified()
                    || (s.remote.port == 0 && Some(s.remote.addr) == o.key.remote) =>
            {
                o.established |= established;
                let (mut sum, restarted) = o.advance(&s.info);
                sum.count = (restarted && !sum.says_nothing()).into();
                if !sum.says_nothing() {
                    found.push((o.key.clone(), sum));
                }
                found.extend(o.failure());
                return;
            }
            Some(o) => {
                found.extend(o.failure());
                o.key.owner
            }
            None => {
                let Some(baseline) = self.baseline.filter(|_| self.settled) else {
                    return;
                };
                if self.counted_before.remove(&s.cookie) {
                    return;
                }
                // dead before this run began and only now closed by its process, so the last run counted it
                let idle = s.info.idle_ms.map_or(Duration::ZERO, Duration::from_millis);
                if established && idle > baseline.elapsed() {
                    return;
                }
                self.owner(Owner::default())
            }
        };
        // a socket that listened or was never connected has no remote address
        if s.same_host() || s.remote.addr.is_unspecified() {
            return;
        }
        let (dir, port) = if established {
            self.service(&s)
        } else {
            (Direction::Out, s.remote.port)
        };
        let key = Key {
            owner,
            dir,
            proto: s.proto,
            remote: Some(s.remote.addr),
            port,
        };
        let sum = Sum {
            count: 1,
            failed: (!established).into(),
            rx: s.info.rx_bytes.unwrap_or(0),
            tx: s.info.tx_bytes.unwrap_or(0),
            retransmits: s.info.retransmits.unwrap_or(0),
            rtt_min_us: s.info.rtt_min_us.or(s.info.rtt_us),
        };
        found.push((key, sum));
    }

    fn service(&self, s: &Sock) -> (Direction, u16) {
        let ephemeral = |port| (self.ephemeral.0..=self.ephemeral.1).contains(&port);
        match s.direction(&self.listening) {
            Direction::In => (Direction::In, s.local.port),
            // accepted by a listener that has closed since, as far as the ports tell
            Direction::Out if s.state != SYN_SENT && ephemeral(s.remote.port) && !ephemeral(s.local.port) => {
                (Direction::Unknown, s.local.port)
            }
            dir => (dir, s.remote.port),
        }
    }

    fn owner(&mut self, owner: Owner) -> Arc<Owner> {
        if let Some(o) = self.owners.get(&owner) {
            return o.clone();
        }
        let owner = Arc::new(owner);
        self.owners.insert(owner.clone());
        owner
    }

    fn owners_of(&mut self, new: &[Sock]) -> Vec<(Arc<Owner>, Option<u32>)> {
        self.cgroups
            .learn(&self.sys, new.iter().filter_map(|s| s.cgroup).collect());
        let holders = self.holders(new);
        new.iter()
            .map(|s| {
                let holder = holders.get(&s.inode);
                let unit = s.cgroup.and_then(|id| self.cgroups.unit(id));
                let owner = self.owner(Owner {
                    // older kernels report uid 0 once the process has closed the socket, whoever it was
                    uid: (s.uid != 0 || s.inode != 0).then_some(s.uid),
                    unit: unit.or_else(|| process_unit(&self.sys, &holder?.0)),
                    program: holder.map(|h| h.1.clone()),
                });
                (owner, holder.map(|h| h.0.pid))
            })
            .collect()
    }

    // reading every fd of every process costs more than all the rest, so only a socket's own cgroup is looked at
    fn holders(&self, new: &[Sock]) -> HashMap<u64, (Instance, Program)> {
        let mut wanted: HashMap<Option<u64>, HashSet<u64>> = HashMap::new();
        for s in new {
            if s.inode != 0 && (s.uid == self.euid || self.euid == 0) {
                wanted.entry(s.cgroup).or_default().insert(s.inode);
            }
        }
        let mut found = HashMap::new();
        if wanted.is_empty() {
            return found;
        }
        let holding: HashSet<u32> = self.open.values().filter_map(|o| o.pid).collect();
        for (cgroup, mut inodes) in wanted {
            let all = || self.sys.list("/proc").iter().filter_map(|p| p.parse().ok()).collect();
            let mut pids = cgroup
                .and_then(|id| self.cgroups.pids(&self.sys, id))
                .unwrap_or_else(all);
            // whatever holds the older connections most likely opened these
            pids.sort_by_key(|p| !holding.contains(p));
            for pid in pids {
                if inodes.is_empty() {
                    break;
                }
                let Some((instance, hits)) = held(&self.sys, pid, &inodes) else {
                    continue;
                };
                let Some(program) = program(&self.sys, &instance) else {
                    continue;
                };
                for n in hits {
                    inodes.remove(&n);
                    found.insert(n, (instance.clone(), program.clone()));
                }
            }
        }
        found
    }
}

fn program(sys: &Sys, instance: &Instance) -> Option<Program> {
    let exe = std::fs::read_link(sys.path(format!("/proc/{}/exe", instance.pid)))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    // the pid may have been reused since its sockets were read
    identity(sys, instance.pid).filter(|i| i.1 == instance.start_ticks)?;
    Some(Program {
        // the file was replaced by an update while it ran
        exe: exe.strip_suffix(" (deleted)").unwrap_or(&exe).to_owned(),
        comm: instance.comm.clone(),
    })
}

struct Notices {
    fd: OwnedFd,
}

impl Notices {
    fn open() -> Result<Self> {
        let fd = connections::open()?;
        set(&fd, libc::SOL_SOCKET, libc::SO_RCVBUF, &NOTICE_BUFFER).context("sizing the notice buffer")?;
        let join = |group| set(&fd, libc::SOL_NETLINK, libc::NETLINK_ADD_MEMBERSHIP, &group);
        join(SKNLGRP_INET_TCP_DESTROY).context("asking for them")?;
        if let Err(e) = join(SKNLGRP_INET6_TCP_DESTROY) {
            eprintln!("connections: no close notices for IPv6 ({e}); short IPv6 connections are missed");
        }
        let notices = Self { fd };
        notices.prove()?;
        // without it loopback is only left out later, at more cost
        let _ = notices.filter(&mut not_loopback());
        Ok(notices)
    }

    // a kernel or sandbox may accept the request and send nothing, or number sockets otherwise than its dumps do
    fn prove(&self) -> Result<()> {
        let mut cookie = 0u64;
        let mut len = size_of_val(&cookie) as libc::socklen_t;
        // SAFETY: the new fd is checked before it is owned, and the pointers are to live values of the size given.
        let read = unsafe {
            let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
            if fd < 0 {
                return Err(io::Error::last_os_error()).context("opening a test socket");
            }
            let probe = OwnedFd::from_raw_fd(fd);
            libc::getsockopt(
                probe.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_COOKIE,
                (&raw mut cookie).cast(),
                &mut len,
            )
        };
        if read != 0 {
            return Err(io::Error::last_os_error()).context("reading a test socket's cookie");
        }
        let end = Instant::now() + Duration::from_secs(1);
        let mut seen = false;
        while !seen && Instant::now() < end {
            self.wait(end.saturating_duration_since(Instant::now()));
            self.drain(|s| seen |= s.cookie == cookie)?;
        }
        if !seen {
            bail!("the kernel sent none for a test socket");
        }
        Ok(())
    }

    fn filter(&self, code: &mut [libc::sock_filter]) -> io::Result<()> {
        let program = libc::sock_fprog {
            len: code.len() as _,
            filter: code.as_mut_ptr(),
        };
        set(&self.fd, libc::SOL_SOCKET, libc::SO_ATTACH_FILTER, &program)
    }

    fn wait(&self, timeout: Duration) -> bool {
        let mut poll = libc::pollfd {
            fd: self.fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = timeout.as_millis().min(i32::MAX as u128) as i32 + 1;
        // SAFETY: the pointer is to one live pollfd.
        unsafe { libc::poll(&mut poll, 1, ms) > 0 }
    }

    fn drain(&self, mut each: impl FnMut(Sock)) -> Result<bool> {
        let mut buf = [0u8; 4096];
        let mut lost = false;
        for _ in 0..NOTICES_AT_ONCE {
            // SAFETY: writes at most `buf.len()` bytes into `buf`.
            let n = unsafe {
                libc::recv(
                    self.fd.as_raw_fd(),
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                    libc::MSG_DONTWAIT,
                )
            };
            match usize::try_from(n) {
                Ok(n) => {
                    if let Some(s) = parse_notice(&buf[..n]) {
                        each(s);
                    }
                }
                Err(_) => match io::Error::last_os_error() {
                    e if e.kind() == io::ErrorKind::WouldBlock => return Ok(lost),
                    e if e.kind() == io::ErrorKind::Interrupted => {}
                    e if e.raw_os_error() == Some(libc::ENOBUFS) => lost = true,
                    e => return Err(e.into()),
                },
            }
        }
        Ok(lost)
    }
}

fn set<T>(fd: &OwnedFd, level: libc::c_int, name: libc::c_int, value: &T) -> io::Result<()> {
    // SAFETY: the pointer and size are those of a live value.
    let r = unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            level,
            name,
            (&raw const *value).cast(),
            size_of::<T>() as libc::socklen_t,
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn not_loopback() -> Vec<libc::sock_filter> {
    const LOAD: u32 = libc::BPF_LD | libc::BPF_ABS;
    const FAMILY: u32 = NLMSG_HDRLEN as u32;
    const REMOTE: u32 = FAMILY + 24;
    const V4: u32 = libc::AF_INET as u32;
    let load = |size: u32, at: u32| (LOAD | size, 0, 0, at);
    let jump = |test: u32, value: u32, yes: u8, no: u8| (libc::BPF_JMP | test | libc::BPF_K, yes, no, value);
    let end = |value: u32| (libc::BPF_RET | libc::BPF_K, 0, 0, value);
    let code = [
        load(libc::BPF_B, FAMILY),
        jump(libc::BPF_JEQ, V4, 0, 4),
        // 127.0.0.0/8 or 0.0.0.0
        load(libc::BPF_B, REMOTE),
        jump(libc::BPF_JEQ, 127, 13, 0),
        load(libc::BPF_W, REMOTE),
        jump(libc::BPF_JEQ, 0, 11, 12),
        // 127.0.0.0/8 mapped, :: or ::1
        load(libc::BPF_W, REMOTE),
        jump(libc::BPF_JEQ, 0, 0, 10),
        load(libc::BPF_W, REMOTE + 4),
        jump(libc::BPF_JEQ, 0, 0, 8),
        load(libc::BPF_W, REMOTE + 8),
        jump(libc::BPF_JEQ, 0xffff, 0, 2),
        load(libc::BPF_B, REMOTE + 12),
        jump(libc::BPF_JEQ, 127, 3, 4),
        jump(libc::BPF_JEQ, 0, 0, 3),
        load(libc::BPF_W, REMOTE + 12),
        jump(libc::BPF_JGT, 1, 1, 0),
        end(0),
        end(u32::MAX),
    ];
    code.map(|(code, jt, jf, k)| libc::sock_filter {
        code: code as u16,
        jt,
        jf,
        k,
    })
    .to_vec()
}

fn parse_notice(message: &[u8]) -> Option<Sock> {
    if connections::u16_at(message, 4)? != SOCK_DIAG_BY_FAMILY {
        return None;
    }
    connections::parse_sock(Proto::Tcp, message.get(NLMSG_HDRLEN..)?)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::os::unix::fs::{MetadataExt, symlink};
    use std::os::unix::net::UnixDatagram;
    use std::sync::mpsc::Receiver;

    use schema::connections::Endpoint;

    use super::*;
    use crate::testutil::Fixture;

    const ESTABLISHED: u8 = 1;
    const CLOSE: u8 = 7;
    const LISTEN: u8 = 10;

    fn end(addr: &str, port: u16) -> Endpoint {
        Endpoint {
            addr: addr.parse().unwrap(),
            port,
        }
    }

    fn sock(cookie: u64, tx: u64) -> Sock {
        Sock {
            proto: Proto::Tcp,
            state: ESTABLISHED,
            local: end("192.0.2.1", 40000 + cookie as u16 % 20000),
            remote: end("198.51.100.2", 443),
            uid: 1000,
            inode: cookie,
            cookie,
            cgroup: None,
            info: TcpInfo {
                rx_bytes: Some(tx * 10),
                tx_bytes: Some(tx),
                rtt_us: Some(2000),
                rtt_min_us: Some(1500),
                retransmits: Some(0),
                idle_ms: Some(0),
            },
        }
    }

    fn dialling(cookie: u64) -> Sock {
        Sock {
            state: SYN_SENT,
            info: TcpInfo {
                rx_bytes: Some(0),
                tx_bytes: Some(0),
                retransmits: Some(3),
                idle_ms: Some(u64::MAX),
                ..TcpInfo::default()
            },
            ..sock(cookie, 0)
        }
    }

    fn tracker(f: &Fixture) -> Tracker {
        let mut t = Tracker::new(f.sys(), true);
        t.table(vec![], true, &mut Vec::new());
        t.settled = true;
        t
    }

    fn table(t: &mut Tracker, socks: Vec<Sock>) -> Vec<(Key, Sum)> {
        let mut found = Vec::new();
        t.table(socks, true, &mut found);
        found
    }

    fn closed(t: &mut Tracker, s: Sock) -> Vec<(Key, Sum)> {
        let mut found = Vec::new();
        let notice = Sock {
            state: CLOSE,
            uid: 0,
            inode: 0,
            cgroup: None,
            ..s
        };
        t.closed(notice, &mut found);
        found
    }

    fn totals(found: &[(Key, Sum)]) -> (u64, u64, u64, u64) {
        let mut all = Sum::default();
        found.iter().for_each(|(_, s)| all.add(s));
        (all.count, all.failed, all.rx, all.tx)
    }

    #[test]
    fn conn_adds_what_it_moved_since_the_last_reading_and_its_notice_the_rest() {
        let mut t = tracker(&Fixture::new());
        let first = table(&mut t, vec![sock(1, 100)]);
        assert_eq!(totals(&first), (1, 0, 1000, 100));
        assert_eq!(totals(&table(&mut t, vec![sock(1, 150)])), (0, 0, 500, 50));
        assert!(
            table(&mut t, vec![sock(1, 150)]).is_empty(),
            "an idle one writes nothing"
        );
        let last = closed(&mut t, sock(1, 170));
        assert_eq!(totals(&last), (0, 0, 200, 20));
        assert_eq!(last[0].0, first[0].0, "the notice names no owner; the dump did");
        assert_eq!(last[0].0.owner.uid, Some(1000));
        assert!(t.open.is_empty());
    }

    #[test]
    fn conn_open_across_a_restart_is_not_counted_twice() {
        let mut t = Tracker::new(Fixture::new().sys(), true);
        let first = table(&mut t, vec![sock(1, 100_000)]);
        assert_eq!(
            (first.len(), totals(&first)),
            (1, (0, 0, 0, 0)),
            "seen, with nothing to add"
        );
        assert!(
            closed(&mut t, sock(2, 100_000)).is_empty(),
            "closed before the first dump, so the last run may have counted it"
        );
        t.settled = true;
        assert_eq!(totals(&closed(&mut t, sock(1, 100_007))), (0, 0, 70, 7));

        let mut dead = sock(3, 100_000);
        dead.info.idle_ms = Some(3_600_000);
        assert!(
            closed(&mut t, dead).is_empty(),
            "reset during the last run and only now closed by its process"
        );
        assert_eq!(totals(&closed(&mut t, sock(4, 5))), (1, 0, 50, 5), "a short new one");
    }

    #[test]
    fn conn_cookie_seen_again_after_a_gap_goes_on_from_its_last_counters() {
        let mut t = tracker(&Fixture::new());
        table(&mut t, vec![sock(1, 100)]);
        for _ in 0..5 {
            assert!(table(&mut t, vec![]).is_empty());
        }
        assert_eq!(totals(&table(&mut t, vec![sock(1, 130)])), (0, 0, 300, 30));
        for _ in 0..5 {
            table(&mut t, vec![]);
        }
        assert_eq!(
            totals(&closed(&mut t, sock(1, 140))),
            (0, 0, 100, 10),
            "reset by the peer long before its process closed it"
        );
    }

    #[test]
    fn conn_over_udp_ends_when_two_dumps_that_list_udp_lack_it() {
        let mut t = tracker(&Fixture::new());
        let udp = || Sock {
            proto: Proto::Udp,
            info: TcpInfo::default(),
            ..sock(2, 0)
        };
        assert_eq!(totals(&table(&mut t, vec![udp()])).0, 1);
        table(&mut t, vec![]);
        assert!(table(&mut t, vec![udp()]).is_empty(), "missed by one dump");
        for _ in 0..5 {
            t.table(vec![], false, &mut Vec::new());
        }
        assert!(table(&mut t, vec![udp()]).is_empty(), "not listed is not gone");
        table(&mut t, vec![]);
        table(&mut t, vec![]);
        assert!(t.open.is_empty());
    }

    #[test]
    fn conn_counters_that_begin_again_are_not_negative_and_a_reset_adds_nothing() {
        let mut t = tracker(&Fixture::new());
        table(&mut t, vec![sock(1, 100)]);
        assert_eq!(
            totals(&table(&mut t, vec![sock(1, 30)])),
            (1, 0, 300, 30),
            "the socket was connected again"
        );
        let mut reset = sock(1, 0);
        reset.remote.port = 0;
        assert_eq!(totals(&closed(&mut t, reset)), (0, 0, 0, 0));
        assert!(t.open.is_empty(), "known by its cookie without its peer's port");
    }

    #[test]
    fn conn_of_a_socket_moved_to_another_peer_counts_for_each() {
        let mut t = tracker(&Fixture::new());
        table(&mut t, vec![dialling(1)]);
        let mut next = sock(1, 40);
        next.remote = end("198.51.100.9", 443);
        let found = closed(&mut t, next);
        assert_eq!(totals(&found), (1, 1, 400, 40));
        assert_eq!(found[1].0.remote, Some("198.51.100.9".parse().unwrap()));
        assert_eq!(found[1].0.owner.uid, Some(1000), "the same process holds it");
    }

    #[test]
    fn conn_that_was_never_established_has_failed() {
        let mut t = tracker(&Fixture::new());
        assert_eq!(totals(&closed(&mut t, dialling(1))), (1, 1, 0, 0), "refused at once");
        assert_eq!(totals(&table(&mut t, vec![dialling(2)])), (1, 0, 0, 0));
        assert_eq!(totals(&closed(&mut t, dialling(2))), (0, 1, 0, 0), "timed out");
        table(&mut t, vec![dialling(3)]);
        table(&mut t, vec![sock(3, 5)]);
        assert_eq!(
            totals(&closed(&mut t, sock(3, 5))).1,
            0,
            "slow to connect is not failed"
        );
    }

    #[test]
    fn conn_without_notices_ends_when_two_dumps_lack_it() {
        let mut t = tracker(&Fixture::new());
        t.notices = false;
        table(&mut t, vec![dialling(1), sock(2, 5)]);
        assert!(table(&mut t, vec![]).is_empty());
        assert_eq!(totals(&table(&mut t, vec![])), (0, 1, 0, 0));
        assert!(t.open.is_empty());
    }

    #[test]
    fn conn_entries_whose_notice_was_lost_are_bounded() {
        let mut t = tracker(&Fixture::new());
        let n = MAX_GONE as u64 + 100;
        table(&mut t, (1..=n).map(|c| sock(c, 1)).collect());
        assert_eq!(t.open.len() as u64, n);
        table(&mut t, vec![sock(5, 1)]);
        assert_eq!(t.open.len(), MAX_GONE + 1);
        assert!(t.open.contains_key(&5), "an open one is not among those dropped");
    }

    #[test]
    fn conn_beyond_what_is_followed_is_counted_once_when_it_closes() {
        let old = MAX_OPEN as u64 + 2;
        let mut t = Tracker::new(Fixture::new().sys(), true);
        table(&mut t, (1..=old).map(|c| sock(c, 100)).collect());
        t.settled = true;
        assert!(t.crowded);
        assert_eq!(t.open.len(), MAX_OPEN);
        let left_out: Vec<u64> = t.counted_before.iter().copied().collect();
        assert_eq!(left_out.len(), 2);
        assert!(
            closed(&mut t, sock(left_out[0], 100)).is_empty(),
            "open before this run, so the last one counted it"
        );
        let new = sock(old + 1, 7);
        assert!(table(&mut t, (1..=old + 1).map(|c| sock(c, 100)).collect()).is_empty());
        assert_eq!(totals(&closed(&mut t, new)), (1, 0, 70, 7));
        t.open.clear();
        assert_eq!(
            totals(&table(&mut t, vec![sock(left_out[1], 100)])),
            (0, 0, 0, 0),
            "followed at last, from where it stands"
        );
    }

    #[test]
    fn conn_within_the_machine_is_left_out() {
        let mut t = tracker(&Fixture::new());
        for (local, remote) in [
            ("127.0.0.1", "127.0.0.1"),
            ("::1", "::1"),
            ("192.0.2.1", "127.0.0.53"),
            ("192.0.2.1", "192.0.2.1"),
        ] {
            let s = Sock {
                local: end(local, 40000),
                remote: end(remote, 443),
                ..sock(1, 9)
            };
            assert!(table(&mut t, vec![s.clone()]).is_empty(), "{local} {remote}");
            assert!(closed(&mut t, s).is_empty(), "{local} {remote}");
        }
        let listener = Sock {
            remote: end("0.0.0.0", 0),
            info: TcpInfo::default(),
            ..sock(1, 0)
        };
        assert!(closed(&mut t, listener).is_empty(), "never a connection");
    }

    #[test]
    fn conn_port_is_the_services_whichever_side_it_is_on() {
        let mut t = tracker(&Fixture::new());
        let listener = Sock {
            state: LISTEN,
            local: end("0.0.0.0", 8080),
            remote: end("0.0.0.0", 0),
            ..sock(9, 0)
        };
        let side = |cookie, local, remote| Sock {
            local: end("192.0.2.1", local),
            remote: end("198.51.100.2", remote),
            ..sock(cookie, 1)
        };
        let found = table(
            &mut t,
            vec![listener, side(1, 8080, 50000), side(2, 50000, 443), side(3, 21, 50001)],
        );
        let got: HashSet<_> = found.iter().map(|(k, _)| (k.dir, k.port)).collect();
        assert_eq!(
            got,
            HashSet::from([(Direction::In, 8080), (Direction::Out, 443), (Direction::Unknown, 21)]),
            "the last was accepted by a listener that is gone"
        );
        let short = closed(&mut t, side(4, 8080, 50002));
        assert_eq!((short[0].0.dir, short[0].0.port), (Direction::In, 8080));
        assert_eq!(*short[0].0.owner, Owner::default(), "no dump saw whose it was");
        let reset = closed(&mut t, side(5, 8080, 0));
        assert_eq!((reset[0].0.dir, reset[0].0.port), (Direction::In, 8080));
    }

    #[test]
    fn conn_reading_slows_down_with_what_it_costs_here() {
        let ms = Duration::from_millis;
        assert_eq!(period(5000, ms(1)), PERIOD);
        assert_eq!(period(5001, ms(1)), SLOW_PERIOD);
        assert_eq!(period(100, ms(60)), Duration::from_secs(20), "a slow core, at 0.3%");
        assert_eq!(period(50_000, ms(300)), Duration::from_secs(100));
        assert_eq!(period(100, Duration::from_secs(60)), LONGEST_PERIOD);
        assert_eq!(pause(ms(1)), BATCH);
        assert_eq!(pause(ms(40)), Duration::from_secs(2), "2%");
        let before = cpu_time();
        while cpu_time() == before {}
    }

    fn stat(pid: u32, comm: &str, start_ticks: u64) -> String {
        format!("{pid} ({comm}) S 1 {pid} {pid} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {start_ticks} 1 1 0\n")
    }

    #[test]
    fn conn_owner_is_looked_up_once_and_only_in_the_sockets_own_cgroup() {
        let app = "sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/web.scope";
        let f = Fixture::new()
            .file("sys/fs/cgroup/cgroup.controllers", "")
            .file(&format!("{app}/cgroup.procs"), "200\n201\n")
            .file("proc/200/stat", &stat(200, "main", 500))
            .file("proc/201/stat", &stat(201, "net", 501))
            .file("proc/300/stat", &stat(300, "other", 502))
            .file("proc/300/cgroup", "0::/system.slice/other.service\n");
        for (pid, fd, target) in [(200, 3, "socket:[9]"), (201, 4, "socket:[1]"), (300, 5, "socket:[2]")] {
            let dir = f.path().join(format!("proc/{pid}"));
            std::fs::create_dir_all(dir.join("fd")).unwrap();
            symlink(target, dir.join(format!("fd/{fd}"))).unwrap();
            symlink("/opt/web/web (deleted)", dir.join("exe")).unwrap();
        }
        let id = f.path().join(app).metadata().unwrap().ino();
        let own = |cookie, tx, cgroup| Sock {
            cgroup,
            // SAFETY: geteuid has no preconditions and cannot fail.
            uid: unsafe { libc::geteuid() },
            ..sock(cookie, tx)
        };
        let mut t = tracker(&f);
        let found = table(&mut t, vec![own(1, 1, Some(id)), own(2, 1, Some(id))]);
        let program = |k: &Key| k.owner.program.clone().map(|p| (p.exe, p.comm));
        assert_eq!(program(&found[0].0), Some(("/opt/web/web".into(), "net".into())));
        assert_eq!(program(&found[1].0), None, "held outside it: its unit is what is known");
        assert_eq!(found[1].0.owner.unit.as_deref(), Some("web.scope"));

        for unknown in [None, Some(u64::MAX)] {
            t.open.clear();
            let found = table(&mut t, vec![own(2, 1, unknown)]);
            assert_eq!(
                program(&found[0].0).unwrap().1,
                "other",
                "a kernel or container without ids"
            );
            assert_eq!(found[0].0.owner.unit.as_deref(), Some("other.service"));
        }

        table(&mut t, vec![own(1, 1, Some(id))]);
        std::fs::remove_dir_all(f.path().join("proc")).unwrap();
        let later = table(&mut t, vec![own(1, 2, Some(id))]);
        assert_eq!(
            later[0].0, found[0].0,
            "kept with the cookie, though the process is gone"
        );
    }

    fn key(remote: u32) -> Key {
        Key {
            owner: Arc::default(),
            dir: Direction::Out,
            proto: Proto::Tcp,
            remote: Some(IpAddr::V4(remote.into())),
            port: 443,
        }
    }

    fn of_user(uid: u32, key: Key) -> Key {
        let owner = Owner {
            uid: Some(uid),
            ..Owner::default()
        };
        Key {
            owner: Arc::new(owner),
            ..key
        }
    }

    const ONE: Sum = Sum {
        count: 1,
        failed: 0,
        rx: 10,
        tx: 1,
        retransmits: 0,
        rtt_min_us: None,
    };

    fn rows(rx: &Receiver<Value>) -> Vec<(i64, Vec<Row>)> {
        rx.try_iter()
            .map(|v| {
                let t = v["t"].as_i64().unwrap();
                (t, serde_json::from_value(v["rows"].clone()).unwrap())
            })
            .collect()
    }

    #[test]
    fn conn_rows_of_a_port_scan_stay_within_its_share() {
        let (tx, rx) = mpsc::sync_channel(8);
        let h = History::new(tx, Deletions::default());
        let hosts = (1..=1000).map(|n| (key(n), ONE)).collect();
        let ports = (1..=1000).map(|port| (Key { port, ..key(1) }, ONE)).collect();
        for (minute, scan) in [(60.0, hosts), (120.0, ports)] {
            h.add(minute, scan);
            h.add(minute, vec![(of_user(1, key(5)), ONE)]);
        }
        h.send(180.0);
        for (t, rows) in rows(&rx) {
            assert_eq!(rows.len(), MAX_ROWS_PER_OWNER + 2, "minute {t}");
            let rest = rows.iter().find(|r| r.remote.is_none()).unwrap();
            assert_eq!(
                (rest.port, rest.sum.count, rest.sum.rx),
                (0, 800, 8000),
                "nothing is lost"
            );
        }
        h.add(240.0, (1..=100_000).map(|n| (of_user(n % 50, key(n)), ONE)).collect());
        h.send(300.0);
        let rows = rows(&rx).remove(0).1;
        assert_eq!(rows.len(), MAX_ROWS + 50, "however many owners there are");
        assert_eq!(rows.iter().map(|r| r.sum.count).sum::<u64>(), 100_000);
    }

    #[test]
    fn conn_minutes_close_at_midnight_and_when_the_clock_is_set() {
        let (tx, rx) = mpsc::sync_channel(8);
        let h = History::new(tx, Deletions::default());
        let midnight = 86_400.0 * 20_000.0;
        for offset in [-5.0, -0.1, 0.0, -3600.0, 1.0] {
            h.add(midnight + offset, vec![(key(1), ONE)]);
        }
        h.send(midnight + 60.0);
        let got: Vec<(i64, u64)> = rows(&rx).iter().map(|(t, r)| (*t, r[0].sum.count)).collect();
        let m = midnight as i64;
        assert_eq!(got, [(m - 60, 2), (m, 1), (m - 3600, 1), (m, 1)]);
    }

    #[test]
    fn conn_history_never_waits_for_a_database_that_is_behind() {
        let (tx, rx) = mpsc::sync_channel(1);
        let h = History::new(tx, Deletions::default());
        for n in 1..=20 {
            h.add(f64::from(n) * 60.0, vec![(key(1), ONE)]);
            assert!(h.send(f64::from(n) * 60.0));
        }
        assert_eq!(rows(&rx)[0].0, 60);
        assert_eq!(h.minutes.lock().unwrap().unsent.len(), MAX_UNSENT);
        h.send(1200.0);
        assert_eq!(rows(&rx)[0].0, 600, "the newest are kept, and sent once there is room");
        drop(rx);
        assert!(!h.send(1260.0), "the thread ends with the database");
    }

    #[test]
    fn conn_deletion_takes_what_is_not_yet_written() {
        let (tx, rx) = mpsc::sync_channel(8);
        let deletions = Deletions::default();
        let h = History::new(tx, deletions.clone());
        h.add(60.0, vec![(key(1), ONE)]);
        let db = thread::spawn(move || {
            let request = rx.recv().unwrap();
            deletions.lock().unwrap().pop_front().unwrap().send(Ok(())).unwrap();
            (request, rx)
        });
        assert_eq!(h.delete(), Ok(()));
        let (request, rx) = db.join().unwrap();
        assert_eq!(request["type"], "delete_connections");
        h.send(120.0);
        assert!(rows(&rx).is_empty(), "the open minute would bring the addresses back");
    }

    fn unfiltered() -> Notices {
        let n = Notices::open().unwrap();
        set(&n.fd, libc::SOL_SOCKET, libc::SO_DETACH_FILTER, &0).unwrap();
        n
    }

    fn closes(n: &Notices, port: u16, want: usize) -> Vec<Sock> {
        let mut got = Vec::new();
        let start = Instant::now();
        while got.len() < want && start.elapsed() < Duration::from_secs(5) {
            n.wait(Duration::from_millis(100));
            n.drain(|s| {
                if s.local.port == port || s.remote.port == port {
                    got.push(s);
                }
            })
            .unwrap();
        }
        got
    }

    #[test]
    fn conn_notice_has_the_cookie_of_the_last_dump_and_the_final_counters() {
        let notices = unfiltered();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        client.write_all(&[0; 5000]).unwrap();
        server.read_exact(&mut [0; 5000]).unwrap();
        let (socks, _) = connections::dump_all(connections::dump).unwrap();
        let dumped = socks
            .iter()
            .find(|s| s.remote.port == port && s.state == ESTABLISHED)
            .expect("the client's end");
        client.write_all(&[0; 3000]).unwrap();
        server.read_exact(&mut [0; 3000]).unwrap();
        drop((client, server));
        let got = closes(&notices, port, 2);
        let last = got.iter().find(|s| s.cookie == dumped.cookie).expect("the same cookie");
        assert!((8000..8010).contains(&last.info.tx_bytes.unwrap()), "{last:?}");
        assert_eq!(
            (last.inode, last.cgroup),
            (0, None),
            "the owner must come from the dump"
        );
        assert!(was_established(&last.info));
    }

    #[test]
    fn conn_notices_that_do_not_come_are_found_out_at_the_start() {
        let silent = Notices {
            fd: connections::open().unwrap(),
        };
        assert!(silent.prove().unwrap_err().to_string().contains("sent none"));
    }

    #[test]
    fn conn_notices_lost_to_a_burst_are_reported_and_reading_goes_on() {
        let n = unfiltered();
        set(&n.fd, libc::SOL_SOCKET, libc::SO_RCVBUF, &1).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let burst = || {
            for _ in 0..50 {
                drop((
                    TcpStream::connect(("127.0.0.1", port)).unwrap(),
                    listener.accept().unwrap(),
                ));
            }
        };
        burst();
        let start = Instant::now();
        while !n.drain(|_| {}).unwrap() {
            assert!(start.elapsed() < Duration::from_secs(5), "no loss was reported");
            thread::sleep(Duration::from_millis(10));
        }
        burst();
        assert!(!closes(&n, port, 1).is_empty(), "later notices still arrive");
    }

    #[test]
    fn conn_filter_drops_loopback_in_the_kernel_and_nothing_else() {
        let (tx, rx) = UnixDatagram::pair().unwrap();
        rx.set_nonblocking(true).unwrap();
        let filtered = Notices {
            fd: rx.try_clone().unwrap().into(),
        };
        filtered.filter(&mut not_loopback()).unwrap();
        for (remote, passes) in [
            ("127.0.0.1", false),
            ("127.9.8.7", false),
            ("0.0.0.0", false),
            ("198.51.100.2", true),
            ("0.0.0.1", true),
            ("::1", false),
            ("::", false),
            ("::2", true),
            ("::ffff:127.0.0.53", false),
            ("::ffff:198.51.100.2", true),
            ("2001:db8::1", true),
            ("0:0:1::1", true),
            ("0:0:0:0:1::1", true),
            ("fe80::1", true),
        ] {
            let mut m = vec![0u8; 360];
            let (family, octets) = match remote.parse().unwrap() {
                IpAddr::V4(a) => (libc::AF_INET, a.octets().to_vec()),
                IpAddr::V6(a) => (libc::AF_INET6, a.octets().to_vec()),
            };
            m[NLMSG_HDRLEN] = family as u8;
            m[NLMSG_HDRLEN + 24..][..octets.len()].copy_from_slice(&octets);
            tx.send(&m).unwrap();
            assert_eq!(rx.recv(&mut [0; 400]).is_ok(), passes, "{remote}");
        }
    }

    #[test]
    fn conn_notice_cut_short_is_passed_over() {
        let mut m = vec![0u8; NLMSG_HDRLEN + 72];
        m[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
        m[NLMSG_HDRLEN] = libc::AF_INET as u8;
        assert!(parse_notice(&m).is_some());
        for cut in 0..m.len() {
            assert!(parse_notice(&m[..cut]).is_none(), "cut at {cut}");
        }
    }
}
