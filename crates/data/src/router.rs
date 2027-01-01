use std::collections::BTreeSet;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const EVERY: Duration = Duration::from_secs(1);
const RTF_UP: u32 = 0x1;
const RTF_GATEWAY: u32 = 0x2;
const RTF_REJECT: u32 = 0x200;
const ETHERNET: &str = "1";
/// No link layer (WireGuard, IPsec), IP in IP, IPv6 in either, and GRE in either.
const TUNNELS: [&str; 6] = ["65534", "768", "769", "776", "778", "823"];
const PAYLOAD: &[u8; 16] = b"sysman router   ";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Router {
    pub address: IpAddr,
    pub interface: String,
    index: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    Router(Router),
    /// A default route with no router on the local network: a VPN, a dial-up line or a mobile connection.
    Direct(String),
    Nowhere,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub way: Way,
    /// What carries the traffic when it does not go straight to that router: a VPN, a mobile connection.
    pub around: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct DefaultRoute {
    gateway: Option<IpAddr>,
    interface: String,
    metric: u32,
}

/// The kernel's own tables, so IPv6 and a change of network are seen at once and with any collector.
pub fn route() -> Route {
    let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
    choose(
        &parse_v4(&read("/proc/net/route")),
        &parse_v6(&read("/proc/net/ipv6_route")),
        |name| neighbours(Path::new("/sys/class/net"), name),
    )
}

/// The index of an adapter that is on a local network. On any other the next stop is the provider's or a VPN's.
fn neighbours(root: &Path, name: &str) -> Option<u32> {
    let dir = root.join(name);
    let read = |file: &str| std::fs::read_to_string(dir.join(file)).ok();
    let mobile = read("uevent")?.lines().any(|l| l == "DEVTYPE=wwan");
    let local = read("type")?.trim() == ETHERNET && !mobile && !dir.join("tun_flags").exists();
    read("ifindex")?.trim().parse().ok().filter(|_| local)
}

/// Adapters that carry other traffic inside their own: VPNs and the like, whatever their names.
pub fn tunnels() -> BTreeSet<String> {
    tunnels_in(Path::new("/sys/class/net"))
}

fn tunnels_in(root: &Path) -> BTreeSet<String> {
    let found = std::fs::read_dir(root).into_iter().flatten().flatten();
    found
        .filter(|e| {
            let dir = e.path();
            let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap_or_default();
            let mobile = read("uevent").lines().any(|l| l == "DEVTYPE=wwan");
            // the tap of a virtual machine is part of a bridge
            let tap = dir.join("tun_flags").exists() && !dir.join("master").exists();
            tap || (TUNNELS.contains(&read("type").trim()) && !mobile)
        })
        .filter_map(|e| e.file_name().into_string().ok())
        .collect()
}

fn choose(v4: &[DefaultRoute], v6: &[DefaultRoute], local: impl Fn(&str) -> Option<u32>) -> Route {
    let first = v4
        .iter()
        .min_by_key(|d| d.metric)
        .or(v6.iter().min_by_key(|d| d.metric));
    let Some(first) = first else {
        return Route {
            way: Way::Nowhere,
            around: None,
        };
    };
    let router = [v4, v6].into_iter().find_map(|family| {
        family
            .iter()
            .filter_map(|d| {
                let router = Router {
                    address: d.gateway?,
                    interface: d.interface.clone(),
                    index: local(&d.interface)?,
                };
                Some((d.metric, router))
            })
            .min_by_key(|(metric, _)| *metric)
            .map(|(_, router)| router)
    });
    let around = (router.is_some() && local(&first.interface).is_none()).then(|| first.interface.clone());
    Route {
        way: router.map_or_else(|| Way::Direct(first.interface.clone()), Way::Router),
        around,
    }
}

fn parse_v4(text: &str) -> Vec<DefaultRoute> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let w: Vec<&str> = line.split_whitespace().collect();
            let hex = |i: usize| u32::from_str_radix(w.get(i)?, 16).ok();
            let (gateway, flags, mask) = (hex(2)?, hex(3)?, Ipv4Addr::from(hex(7)?.to_ne_bytes()));
            // OpenVPN covers everything with two halves, which win over the default route they leave in place
            let half = mask == Ipv4Addr::new(128, 0, 0, 0);
            let whole = mask.is_unspecified();
            if hex(1)? != 0 || !(half || whole) || flags & RTF_UP == 0 || flags & RTF_REJECT != 0 {
                return None;
            }
            Some(DefaultRoute {
                gateway: (flags & RTF_GATEWAY != 0).then(|| Ipv4Addr::from(gateway.to_ne_bytes()).into()),
                interface: (*w.first()?).to_owned(),
                metric: if half {
                    0
                } else {
                    w.get(6)?.parse::<u32>().ok()?.saturating_add(1)
                },
            })
        })
        .collect()
}

fn parse_v6(text: &str) -> Vec<DefaultRoute> {
    text.lines()
        .filter_map(|line| {
            let w: Vec<&str> = line.split_whitespace().collect();
            let hex = |i: usize| u32::from_str_radix(w.get(i)?, 16).ok();
            let flags = hex(8)?;
            let everywhere = u128::from_str_radix(w.first()?, 16).ok()? == 0 && hex(1)? == 0;
            if !everywhere || flags & RTF_UP == 0 || flags & RTF_REJECT != 0 {
                return None;
            }
            let gateway = Ipv6Addr::from(u128::from_str_radix(w.get(4)?, 16).ok()?);
            Some(DefaultRoute {
                gateway: (flags & RTF_GATEWAY != 0).then_some(gateway.into()),
                interface: (*w.get(9)?).to_owned(),
                metric: hex(5)?,
            })
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reply {
    Took(f64),
    /// Nothing within a second, which a router that ignores pings also gives.
    Silent,
    /// Nobody has the router's address on this network now, or the adapter is off.
    Unreachable,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ping {
    pub t: f64,
    pub reply: Reply,
}

impl Ping {
    pub fn ms(&self) -> Option<f64> {
        match self.reply {
            Reply::Took(ms) => Some(ms),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotAllowed,
    Failed(String),
}

pub struct Pinger {
    pub router: Router,
    replies: Receiver<Result<Ping, Refusal>>,
    _alive: Arc<()>,
}

impl Pinger {
    pub fn start(router: Router) -> Self {
        let alive = Arc::new(());
        let (tx, replies) = mpsc::channel();
        let (to, watch) = (router.clone(), Arc::downgrade(&alive));
        let spawned = thread::Builder::new().name("router-ping".into()).spawn({
            let tx = tx.clone();
            move || match open(&to) {
                Ok(socket) => {
                    ask_until_dropped(&socket, to.address.is_ipv6(), &watch, |ping| tx.send(Ok(ping)).is_ok())
                }
                Err(e) => drop(tx.send(Err(refusal(&e)))),
            }
        });
        if let Err(e) = spawned {
            tx.send(Err(Refusal::Failed(e.to_string()))).ok();
        }
        Self {
            router,
            replies,
            _alive: alive,
        }
    }

    pub fn replies(&self) -> impl Iterator<Item = Result<Ping, Refusal>> + '_ {
        self.replies.try_iter()
    }
}

fn refusal(e: &io::Error) -> Refusal {
    match e.kind() {
        io::ErrorKind::PermissionDenied => Refusal::NotAllowed,
        _ => Refusal::Failed(e.to_string()),
    }
}

fn ask_until_dropped(socket: &UdpSocket, v6: bool, alive: &Weak<()>, mut tell: impl FnMut(Ping) -> bool) {
    for number in (0..=u16::MAX).cycle() {
        if alive.strong_count() == 0 {
            return;
        }
        let asked = Instant::now();
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0., |d| d.as_secs_f64());
        let reply = ask(socket, v6, number);
        if !tell(Ping { t, reply }) {
            return;
        }
        thread::sleep(EVERY.saturating_sub(asked.elapsed()));
    }
}

fn ask(socket: &UdpSocket, v6: bool, number: u16) -> Reply {
    let (request, reply) = if v6 { (128, 129) } else { (8, 0) };
    let mut packet = [0; 24];
    packet[0] = request;
    packet[6..8].copy_from_slice(&number.to_be_bytes());
    packet[8..].copy_from_slice(PAYLOAD);
    let sent = Instant::now();
    if let Err(e) = socket.send(&packet) {
        return silence(socket, &e);
    }
    let mut answer = [0; 64];
    loop {
        let left = EVERY.saturating_sub(sent.elapsed());
        if left.is_zero() || socket.set_read_timeout(Some(left)).is_err() {
            return Reply::Silent;
        }
        let n = match socket.recv(&mut answer) {
            Ok(n) => n,
            Err(e) => return silence(socket, &e),
        };
        let took = sent.elapsed();
        if n >= 8 && answer[0] == reply && answer[6..8] == number.to_be_bytes() {
            return Reply::Took(took.as_secs_f64() * 1000.);
        }
    }
}

fn silence(socket: &UdpSocket, e: &io::Error) -> Reply {
    let mut report = [0u8; 64];
    let flags = libc::MSG_ERRQUEUE | libc::MSG_DONTWAIT;
    // Reports left unread fill the room for replies. SAFETY: the buffer is live and its length is given.
    while unsafe { libc::recv(socket.as_raw_fd(), report.as_mut_ptr().cast(), report.len(), flags) } >= 0 {}
    match e.raw_os_error() {
        Some(libc::EHOSTUNREACH | libc::ENETUNREACH | libc::ENETDOWN | libc::ENODEV | libc::ENXIO) => {
            Reply::Unreachable
        }
        _ => Reply::Silent,
    }
}

// One hop, one adapter and no route lookup: nothing beyond the local network can be reached.
fn open(router: &Router) -> io::Result<UdpSocket> {
    let (family, protocol, level, hops, errors) = match router.address {
        IpAddr::V4(_) => (
            libc::AF_INET,
            libc::IPPROTO_ICMP,
            libc::IPPROTO_IP,
            libc::IP_TTL,
            libc::IP_RECVERR,
        ),
        IpAddr::V6(_) => (
            libc::AF_INET6,
            libc::IPPROTO_ICMPV6,
            libc::IPPROTO_IPV6,
            libc::IPV6_UNICAST_HOPS,
            libc::IPV6_RECVERR,
        ),
    };
    // SAFETY: socket takes no pointers.
    let fd = unsafe { libc::socket(family, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, protocol) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor is new and owned by nothing else.
    let socket = unsafe { UdpSocket::from_raw_fd(fd) };
    let one: libc::c_int = 1;
    set(&socket, level, hops, &one.to_ne_bytes())?;
    set(&socket, level, errors, &one.to_ne_bytes())?;
    set(&socket, libc::SOL_SOCKET, libc::SO_DONTROUTE, &one.to_ne_bytes())?;
    set(
        &socket,
        libc::SOL_SOCKET,
        libc::SO_BINDTODEVICE,
        router.interface.as_bytes(),
    )?;
    socket.connect(match router.address {
        IpAddr::V4(a) => SocketAddr::from((a, 0)),
        IpAddr::V6(a) => SocketAddrV6::new(a, 0, 0, router.index).into(),
    })?;
    Ok(socket)
}

fn set(socket: &UdpSocket, level: libc::c_int, name: libc::c_int, value: &[u8]) -> io::Result<()> {
    // SAFETY: the value is live for the call and its length is given.
    let done = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            level,
            name,
            value.as_ptr().cast(),
            value.len() as libc::socklen_t,
        )
    };
    if done < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V4: &str = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n";
    const LOOPBACK_V6: &str = "00000000000000000000000000000000 00 00000000000000000000000000000000 00 \
                               00000000000000000000000000000000 ffffffff 00000001 00000000 00200200 lo\n";

    fn v4(iface: &str, gateway: Option<[u8; 4]>, metric: u32) -> String {
        let (address, flags) = gateway.map_or((0, 1), |g| (u32::from_ne_bytes(g), 3));
        format!("{iface}\t00000000\t{address:08X}\t{flags:04X}\t0\t0\t{metric}\t00000000\t0\t0\t0\n")
    }

    fn v6(iface: &str, gateway: &str, metric: u32) -> String {
        let address = u128::from(gateway.parse::<Ipv6Addr>().unwrap());
        format!(
            "{:032x} 00 {:032x} 00 {address:032x} {metric:08x} 00000001 00000000 00450003 {iface}\n",
            0, 0
        )
    }

    fn found(v4: &str, v6: &str) -> Route {
        let local = |name: &str| {
            ["eth0", "wlan0", "br0"]
                .iter()
                .position(|n| *n == name)
                .map(|i| i as u32 + 1)
        };
        choose(&parse_v4(&format!("{V4}{v4}")), &parse_v6(v6), local)
    }

    fn router(route: &Route) -> (String, &str) {
        match &route.way {
            Way::Router(r) => (r.address.to_string(), &r.interface),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_router_is_the_one_the_kernel_prefers() {
        let both = v4("wlan0", Some([192, 168, 1, 1]), 600) + &v4("eth0", Some([10, 0, 0, 1]), 100);
        let route = found(&both, "");
        assert_eq!(router(&route), ("10.0.0.1".into(), "eth0"));
        assert_eq!(route.around, None);
    }

    #[test]
    fn a_machine_with_ipv6_only_has_a_router_too() {
        let route = found("", &(LOOPBACK_V6.to_owned() + &v6("eth0", "fe80::1", 1024)));
        assert_eq!(router(&route), ("fe80::1".into(), "eth0"));
    }

    #[test]
    fn without_a_default_route_there_is_nothing_to_ask() {
        assert_eq!(found("", "").way, Way::Nowhere);
        let local = "eth0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0\n";
        assert_eq!(
            found(local, LOOPBACK_V6).way,
            Way::Nowhere,
            "a local network and the refusing route of `lo`"
        );
    }

    #[test]
    fn behind_a_vpn_the_router_of_this_network_is_asked_and_never_the_far_end() {
        let vpn = v4("tun0", Some([10, 8, 0, 1]), 50) + &v4("wlan0", Some([192, 168, 1, 1]), 600);
        let route = found(&vpn, "");
        assert_eq!(router(&route), ("192.168.1.1".into(), "wlan0"));
        assert_eq!(route.around.as_deref(), Some("tun0"));

        let halves = "tun0\t00000000\t0100080A\t0003\t0\t0\t0\t00000080\t0\t0\t0\n".to_owned()
            + &v4("eth0", Some([192, 168, 1, 1]), 0);
        let route = found(&halves, "");
        assert_eq!(router(&route), ("192.168.1.1".into(), "eth0"));
        assert_eq!(
            route.around.as_deref(),
            Some("tun0"),
            "OpenVPN's two halves win over the default route"
        );
    }

    #[test]
    fn a_line_without_a_router_of_its_own_is_never_asked() {
        // the gateway there is the provider's, which is outside the local network
        assert_eq!(found(&v4("ppp0", None, 0), "").way, Way::Direct("ppp0".into()));
        assert_eq!(
            found(&v4("wwan0", Some([100, 70, 1, 1]), 700), "").way,
            Way::Direct("wwan0".into())
        );
    }

    #[test]
    fn only_an_adapter_known_to_be_on_a_local_network_counts_as_one() {
        let dir = tempfile::tempdir().unwrap();
        let adapter = |name: &str, kind: &str, uevent: &str| {
            let d = dir.path().join(name);
            std::fs::create_dir_all(&d).unwrap();
            for (file, text) in [("type", kind), ("uevent", uevent), ("ifindex", "4\n")] {
                std::fs::write(d.join(file), text).unwrap();
            }
        };
        adapter("wlan0", "1\n", "DEVTYPE=wlan\nINTERFACE=wlan0\n");
        adapter("wg0", "65534\n", "DEVTYPE=wireguard\n");
        adapter("wwan0", "1\n", "DEVTYPE=wwan\n");
        adapter("tap0", "1\n", "INTERFACE=tap0\n");
        std::fs::write(dir.path().join("tap0/tun_flags"), "0x1002\n").unwrap();
        assert_eq!(neighbours(dir.path(), "wlan0"), Some(4));
        for other in ["wg0", "wwan0", "tap0", "gone0"] {
            assert_eq!(neighbours(dir.path(), other), None, "{other}");
        }
    }

    #[test]
    fn a_tunnel_is_known_by_its_kind_and_not_by_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let add = |name: &str, files: &[(&str, &str)]| {
            let at = dir.path().join(name);
            std::fs::create_dir(&at).unwrap();
            files
                .iter()
                .for_each(|(f, text)| std::fs::write(at.join(f), text).unwrap());
        };
        add("office", &[("type", "65534\n")]);
        add("home0", &[("type", "1\n"), ("tun_flags", "0x1002\n")]);
        add("vnet0", &[("type", "1\n"), ("tun_flags", "0x1002\n"), ("master", "")]);
        add("wwan0", &[("type", "65534\n"), ("uevent", "DEVTYPE=wwan\n")]);
        add("enp5s0", &[("type", "1\n")]);
        assert_eq!(
            tunnels_in(dir.path()).into_iter().collect::<Vec<_>>(),
            ["home0", "office"]
        );
    }

    #[test]
    fn a_forbidden_ping_is_told_apart_from_one_that_failed() {
        assert_eq!(
            refusal(&io::Error::from_raw_os_error(libc::EACCES)),
            Refusal::NotAllowed
        );
        assert_eq!(refusal(&io::Error::from_raw_os_error(libc::EPERM)), Refusal::NotAllowed);
        assert!(matches!(
            refusal(&io::Error::from_raw_os_error(libc::ENODEV)),
            Refusal::Failed(_)
        ));
    }

    fn pair() -> (UdpSocket, UdpSocket) {
        let (a, b) = (
            UdpSocket::bind("127.0.0.1:0").unwrap(),
            UdpSocket::bind("127.0.0.1:0").unwrap(),
        );
        a.connect(b.local_addr().unwrap()).unwrap();
        b.connect(a.local_addr().unwrap()).unwrap();
        b.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        (a, b)
    }

    #[test]
    fn a_late_reply_to_an_earlier_ping_is_not_taken_for_this_one() {
        let (ours, router) = pair();
        let answering = thread::spawn(move || {
            let mut packet = [0; 64];
            let n = router.recv(&mut packet).unwrap();
            packet[0] = 0;
            let mut old = packet;
            old[6..8].copy_from_slice(&6u16.to_be_bytes());
            router.send(&old[..n]).unwrap();
            thread::sleep(Duration::from_millis(30));
            router.send(&packet[..n]).unwrap();
        });
        let reply = ask(&ours, false, 7);
        assert!(matches!(reply, Reply::Took(ms) if ms >= 30.), "{reply:?}");
        answering.join().unwrap();
    }

    #[test]
    fn nothing_is_sent_once_the_screen_is_gone() {
        let (ours, router) = pair();
        let alive = Arc::new(());
        let watch = Arc::downgrade(&alive);
        let mut alive = Some(alive);
        let mut told = Vec::new();
        ask_until_dropped(&ours, false, &watch, |ping| {
            told.push(ping.reply);
            alive = None;
            true
        });
        assert_eq!(
            told,
            [Reply::Silent],
            "a router that stays silent gives no number, not a zero"
        );
        let mut packet = [0; 64];
        router.recv(&mut packet).unwrap();
        router.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        assert!(router.recv(&mut packet).is_err(), "one ping, sent while it was open");
    }
}
