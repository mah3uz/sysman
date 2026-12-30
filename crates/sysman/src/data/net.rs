use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;

use schema::connections::{Proto, Table};
use schema::net::Net;
use schema::netinfo::Route;

use crate::data::history::Bucket;

/// How long after its last byte a connection still tells the delay of now.
const FRESH_S: f64 = 60.;
/// Fewer segments than this give a share that one lost segment moves by a percent.
const SHARE_SEGMENTS: f64 = 100.;
const SHARE_WINDOW_S: i64 = 60;
/// What a counter gained over a longer time without readings has no place on a chart.
const UNREAD_S: i64 = 60;

/// Interfaces whose traffic is the machine's own: not loopback, and not container or VM plumbing,
/// whose bytes are already counted on the physical link they leave by.
pub fn counted(name: &str) -> bool {
    name != "lo" && !["veth", "docker", "br-", "virbr"].iter().any(|p| name.starts_with(p))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Ethernet,
    Wifi,
    Bridge,
    Virtual,
}

impl Kind {
    pub fn of(name: &str, has_signal: bool) -> Self {
        if has_signal || name.starts_with("wl") {
            Self::Wifi
        } else if ["en", "eth"].iter().any(|p| name.starts_with(p)) {
            Self::Ethernet
        } else if ["br", "virbr", "docker"].iter().any(|p| name.starts_with(p)) {
            Self::Bridge
        } else {
            Self::Virtual
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ethernet => "Ethernet",
            Self::Wifi => "Wi-Fi",
            Self::Bridge => "Bridge",
            Self::Virtual => "Virtual",
        }
    }
}

/// The default route the kernel prefers: the lowest metric, where an unset metric is 0.
pub fn primary_route(routes: &[Route]) -> Option<&Route> {
    routes
        .iter()
        .filter(|r| r.interface.is_some())
        .min_by_key(|r| r.metric.unwrap_or(0))
}

/// Tunnels report operstate UNKNOWN even while carrying traffic, so an address counts as connected for them.
/// `net` reports the state in lower case and `netinfo` in upper case.
pub fn connected(state: Option<&str>, has_address: bool) -> bool {
    match state.map(str::to_ascii_lowercase).as_deref() {
        Some("up") => true,
        Some("unknown") => has_address,
        _ => false,
    }
}

pub fn signal_quality(dbm: f64) -> &'static str {
    if dbm >= -50. {
        "Excellent"
    } else if dbm >= -60. {
        "Good"
    } else if dbm >= -70. {
        "Fair"
    } else {
        "Weak"
    }
}

/// More than 1% of sent segments retransmitted points at loss on the path.
pub fn retransmits_high(retransmits_ps: f64, out_segments_ps: f64) -> bool {
    out_segments_ps > 0. && retransmits_ps > out_segments_ps * 0.01
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Local,
    Provider,
    Internet,
}

impl Place {
    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "Local network",
            Self::Provider => "VPN or provider's network",
            Self::Internet => "Internet",
        }
    }
}

pub fn place(address: IpAddr) -> Place {
    match address {
        IpAddr::V4(a) if a.is_private() || a.is_link_local() || a.is_multicast() || a.is_broadcast() => Place::Local,
        // 100.64.0.0/10, which a provider or a VPN such as Tailscale hands out
        IpAddr::V4(a) if a.octets()[0] == 100 && a.octets()[1] & 0xc0 == 64 => Place::Provider,
        IpAddr::V6(a) if a.is_unique_local() || a.is_unicast_link_local() || a.is_multicast() => Place::Local,
        _ => Place::Internet,
    }
}

/// Whether `address` is in the network `192.168.1.5/24` is in: a neighbour with a public address is still a neighbour.
fn beside(cidr: &str, address: IpAddr) -> bool {
    let bits = |a: IpAddr| match a {
        IpAddr::V4(a) => (u128::from(u32::from(a)) << 96, 32),
        IpAddr::V6(a) => (u128::from(a), 128),
    };
    let Some((own, length)) = cidr
        .split_once('/')
        .and_then(|(a, n)| Some((a.parse::<IpAddr>().ok()?, n.parse::<u32>().ok()?)))
    else {
        return false;
    };
    let ((own, width), (other, other_width)) = (bits(own), bits(address));
    width == other_width && (length == 0 || (own ^ other) >> (128 - length.min(128)) == 0)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Delay {
    pub ms: f64,
    pub connections: usize,
}

/// The round trips TCP measures itself. An idle connection keeps its last one, so only those moving data count.
#[derive(Debug, Default)]
pub struct Delays {
    seen: HashMap<u64, (u64, Option<f64>)>,
}

impl Delays {
    pub fn read<'a>(&mut self, table: &Table, own: impl Iterator<Item = &'a str> + Clone) -> Option<Delay> {
        let before = std::mem::take(&mut self.seen);
        let mut delays = Vec::new();
        for c in table.connections.iter().filter(|c| c.proto == Proto::Tcp) {
            let outside = place(c.remote.addr) == Place::Internet && !c.remote.addr.is_loopback();
            if !outside || c.remote.addr == c.local.addr || own.clone().any(|a| beside(a, c.remote.addr)) {
                continue;
            }
            let bytes = c.rx_bytes.unwrap_or(0) + c.tx_bytes.unwrap_or(0);
            let moved = match before.get(&c.cookie) {
                Some(&(old, moved)) if old == bytes => moved,
                Some(_) => Some(table.t),
                None => None,
            };
            self.seen.insert(c.cookie, (bytes, moved));
            if moved.is_some_and(|t| table.t - t <= FRESH_S) {
                delays.extend(c.rtt_us.filter(|us| *us > 0).map(|us| us as f64 / 1000.));
            }
        }
        median(&mut delays).map(|ms| Delay {
            ms,
            connections: delays.len(),
        })
    }
}

pub fn median(values: &mut [f64]) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let n = values.len();
    match n {
        0 => None,
        _ if n.is_multiple_of(2) => Some((values[n / 2 - 1] + values[n / 2]) / 2.),
        _ => Some(values[n / 2]),
    }
}

/// How much a series of rates adds up to, over the time its buckets cover.
pub fn amount(rates: &[Bucket], width_s: i64, to: f64) -> f64 {
    rates
        .iter()
        .map(|b| b.avg * (to - b.t as f64).clamp(0., width_s as f64))
        .sum()
}

/// Percent of the segments sent that were sent again, each over at least a minute and only where enough were sent.
pub fn sent_again(again: &[Bucket], sent: &[Bucket], width_s: i64) -> Vec<Bucket> {
    let again: HashMap<i64, f64> = again.iter().map(|b| (b.t, b.avg)).collect();
    let both: Vec<(i64, f64, f64)> = sent
        .iter()
        .filter_map(|b| Some((b.t, *again.get(&b.t)?, b.avg)))
        .collect();
    let width = width_s.max(1);
    let mut from = 0;
    let mut out = Vec::new();
    for (i, &(t, ..)) in both.iter().enumerate() {
        while from < i && both[from].0 <= t - SHARE_WINDOW_S.max(width) {
            from += 1;
        }
        let (again, sent) = both[from..=i].iter().fold((0., 0.), |(a, s), b| (a + b.1, s + b.2));
        if sent * width as f64 >= SHARE_SEGMENTS {
            let share = (again / sent * 100.).min(100.);
            out.push(Bucket {
                t,
                min: share,
                avg: share,
                max: share,
            });
        }
    }
    out
}

/// What counters that only grow gained in each bucket, a minute. A restart, or a time nothing was recorded, adds nothing.
pub fn gained(counters: &[Vec<Bucket>], width_s: i64) -> Vec<Bucket> {
    let width = width_s.max(1);
    let mut out: BTreeMap<i64, f64> = BTreeMap::new();
    for counter in counters {
        let mut last: Option<Bucket> = None;
        for b in counter {
            let since = match last {
                Some(l) if b.t - l.t > UNREAD_S.max(width * 3) => b.min,
                Some(l) if b.min < l.max => b.max,
                Some(l) => l.max,
                None => b.min,
            };
            *out.entry(b.t).or_default() += (b.max - since).max(0.);
            last = Some(*b);
        }
    }
    out.into_iter()
        .map(|(t, n)| {
            let v = n * 60. / width as f64;
            Bucket {
                t,
                min: v,
                avg: v,
                max: v,
            }
        })
        .collect()
}

/// Bytes moved since the app opened, per interface, from the kernel's cumulative counters.
#[derive(Debug, Default)]
pub struct Session {
    started: bool,
    last: HashMap<String, (u64, u64)>,
    moved: HashMap<String, (u64, u64)>,
}

impl Session {
    pub fn observe(&mut self, net: &Net) {
        for (name, i) in &net.interfaces {
            let now = (i.rx_bytes_total, i.tx_bytes_total);
            // An interface that appears after the first sample was created since, so all its bytes are this session's.
            let before = match self.last.insert(name.clone(), now) {
                Some(before) => before,
                None if self.started => (0, 0),
                None => continue,
            };
            let moved = self.moved.entry(name.clone()).or_default();
            moved.0 += delta(before.0, now.0);
            moved.1 += delta(before.1, now.1);
        }
        self.started = true;
    }

    /// `(rx, tx)` summed over the interfaces `keep` accepts; `None` before the first sample.
    pub fn totals(&self, keep: impl Fn(&str) -> bool) -> Option<(u64, u64)> {
        self.started.then(|| {
            self.moved
                .iter()
                .filter(|(name, _)| keep(name))
                .fold((0, 0), |(rx, tx), (_, m)| (rx + m.0, tx + m.1))
        })
    }
}

/// A counter that went backwards was reset (interface re-created, driver reloaded) and restarted from zero.
fn delta(before: u64, now: u64) -> u64 {
    if now >= before { now - before } else { now }
}

/// `192.168.1.5/24` to `192.168.1.5`.
pub fn host(cidr: &str) -> &str {
    cidr.split_once('/').map_or(cidr, |(a, _)| a)
}

/// IPv4 addresses, then IPv6 ones with link-local addresses only when nothing else is configured.
pub fn split_addresses(addresses: &[String]) -> (Vec<&str>, Vec<&str>) {
    let (v6, v4): (Vec<&str>, Vec<&str>) = addresses.iter().map(|a| host(a)).partition(|a| a.contains(':'));
    let global: Vec<&str> = v6.iter().copied().filter(|a| !a.starts_with("fe80:")).collect();
    (v4, if global.is_empty() { v6 } else { global })
}

#[cfg(test)]
mod tests {
    use schema::connections::{Connection, Direction, Endpoint};
    use schema::net::{Interface, Sockets, Tcp};

    use super::*;

    fn net(interfaces: &[(&str, u64, u64)]) -> Net {
        Net {
            interfaces: interfaces
                .iter()
                .map(|&(name, rx, tx)| {
                    (
                        name.to_owned(),
                        Interface {
                            state: Some("UP".into()),
                            link_mbps: None,
                            rx_bps: 0,
                            tx_bps: 0,
                            rx_pps: 0.,
                            tx_pps: 0.,
                            rx_bytes_total: rx,
                            tx_bytes_total: tx,
                            rx_errors: 0,
                            rx_dropped: 0,
                            tx_errors: 0,
                            tx_dropped: 0,
                            link_quality: None,
                            signal_dbm: None,
                            link_drops: None,
                        },
                    )
                })
                .collect(),
            sockets: Sockets {
                tcp_in_use: None,
                udp_in_use: None,
            },
            tcp: Tcp {
                tcp_in_segments_ps: None,
                tcp_out_segments_ps: None,
                tcp_retransmits_ps: None,
                tcp_failed_connects_ps: None,
                tcp_resets_ps: None,
                tcp_listen_drops_ps: None,
                established: None,
            },
        }
    }

    #[test]
    fn container_and_loopback_traffic_is_not_the_machines_own() {
        for own in ["enp11s0", "wlp10s0", "eth0", "tailscale0", "wg0", "usb0"] {
            assert!(counted(own), "{own}");
        }
        for plumbing in ["lo", "veth7faffa5", "docker0", "br-3f2a9c", "virbr0"] {
            assert!(!counted(plumbing), "{plumbing}");
        }
    }

    #[test]
    fn session_counts_from_the_first_sample_not_from_boot() {
        let mut s = Session::default();
        assert_eq!(s.totals(|_| true), None, "nothing measured yet is unknown, not zero");
        s.observe(&net(&[("eth0", 10_000_000, 5_000_000)]));
        assert_eq!(s.totals(|_| true), Some((0, 0)));
        s.observe(&net(&[("eth0", 10_001_000, 5_000_200)]));
        s.observe(&net(&[("eth0", 10_003_000, 5_000_300)]));
        assert_eq!(s.totals(|_| true), Some((3000, 300)));
    }

    #[test]
    fn a_counter_reset_never_reads_as_negative_or_huge() {
        let mut s = Session::default();
        s.observe(&net(&[("eth0", 5000, 5000)]));
        s.observe(&net(&[("eth0", 6000, 5500)]));
        s.observe(&net(&[("eth0", 300, 40)]));
        assert_eq!(
            s.totals(|_| true),
            Some((1300, 540)),
            "after the reset only the bytes since it count"
        );
        s.observe(&net(&[("eth0", 400, 40)]));
        assert_eq!(s.totals(|_| true), Some((1400, 540)));
    }

    #[test]
    fn a_late_interface_counts_whole_and_filtered_ones_are_left_out() {
        let mut s = Session::default();
        s.observe(&net(&[("eth0", 100, 100), ("docker0", 100, 100)]));
        s.observe(&net(&[("eth0", 200, 100), ("docker0", 900, 900), ("usb0", 50, 20)]));
        assert_eq!(s.totals(counted), Some((150, 20)));
        assert_eq!(s.totals(|_| true), Some((950, 820)));
    }

    #[test]
    fn primary_is_the_lowest_metric_default_route() {
        let route = |iface: &str, metric: Option<u64>| Route {
            gateway: Some(format!("gw-{iface}")),
            interface: Some(iface.into()),
            metric,
        };
        let routes = [route("wlp10s0", Some(600)), route("enp11s0", Some(100))];
        assert_eq!(
            primary_route(&routes).and_then(|r| r.interface.as_deref()),
            Some("enp11s0")
        );
        let routes = [route("wlp10s0", Some(600)), route("wg0", None)];
        assert_eq!(
            primary_route(&routes).and_then(|r| r.interface.as_deref()),
            Some("wg0"),
            "an unset metric is 0, which wins"
        );
        assert!(primary_route(&[]).is_none());
    }

    #[test]
    fn kinds_follow_the_interface_name() {
        assert_eq!(Kind::of("enp11s0", false), Kind::Ethernet);
        assert_eq!(Kind::of("wlp10s0", false), Kind::Wifi);
        assert_eq!(Kind::of("eth0", true), Kind::Wifi, "a signal reading means radio");
        assert_eq!(Kind::of("docker0", false), Kind::Bridge);
        assert_eq!(Kind::of("virbr0", false), Kind::Bridge);
        assert_eq!(Kind::of("tailscale0", false), Kind::Virtual);
    }

    #[test]
    fn a_tunnel_with_an_address_is_connected_but_a_down_link_is_not() {
        assert!(connected(Some("UP"), false));
        assert!(connected(Some("up"), false), "the live module's spelling");
        assert!(connected(Some("UNKNOWN"), true));
        assert!(!connected(Some("UNKNOWN"), false));
        assert!(!connected(Some("DOWN"), true));
        assert!(!connected(None, true));
    }

    #[test]
    fn signal_and_retransmit_thresholds() {
        assert_eq!(signal_quality(-45.), "Excellent");
        assert_eq!(signal_quality(-60.), "Good");
        assert_eq!(signal_quality(-65.), "Fair");
        assert_eq!(signal_quality(-80.), "Weak");
        assert!(!retransmits_high(1., 100.), "exactly 1% is still fine");
        assert!(retransmits_high(1.5, 100.));
        assert!(!retransmits_high(0.5, 0.), "an idle link has nothing to compare");
    }

    fn conn(cookie: u64, remote: &str, bytes: u64, rtt_us: u64) -> Connection {
        let end = |addr: &str, port| Endpoint {
            addr: addr.parse().unwrap(),
            port,
        };
        Connection {
            proto: Proto::Tcp,
            state: "established".into(),
            direction: Direction::Out,
            local: end("192.168.1.5", 40000),
            remote: end(remote, 443),
            uid: 1000,
            user: None,
            unit: None,
            pid: None,
            start_ticks: None,
            comm: None,
            cookie,
            rx_bytes: Some(bytes),
            tx_bytes: Some(0),
            rtt_us: Some(rtt_us),
            retransmits: None,
            since: 0,
        }
    }

    fn delay(d: &mut Delays, t: f64, connections: Vec<Connection>) -> Option<Delay> {
        let table = Table {
            t,
            connections,
            ..Table::default()
        };
        d.read(&table, ["192.168.1.5/24", "2001:db8:1::5/64"].into_iter())
    }

    #[test]
    fn the_delay_to_the_internet_is_the_middle_of_connections_that_carry_data_now() {
        let mut d = Delays::default();
        let at = |bytes| {
            vec![
                conn(1, "1.1.1.1", bytes, 20_000),
                conn(2, "8.8.8.8", bytes, 30_000),
                conn(3, "9.9.9.9", bytes, 900_000),
                conn(4, "93.184.216.34", 5, 5_000),
            ]
        };
        assert_eq!(
            delay(&mut d, 0., at(10)),
            None,
            "one reading cannot tell which are in use"
        );
        let read = delay(&mut d, 5., at(20)).unwrap();
        assert_eq!(read.connections, 3, "the idle one keeps a round trip from long ago");
        assert_eq!(read.ms, 30., "one far server does not decide");
        assert!(delay(&mut d, 50., at(20)).is_some());
        assert_eq!(
            delay(&mut d, 80., at(20)),
            None,
            "after a quiet minute nothing is known, which is not 0 ms"
        );
    }

    #[test]
    fn neighbours_loopback_and_vpn_peers_are_not_the_internet() {
        let mut d = Delays::default();
        let near = [
            "192.168.1.9",
            "10.0.0.8",
            "127.0.0.1",
            "100.100.1.2",
            "fd00::7",
            "2001:db8:1::9",
        ];
        let at = |bytes| {
            near.iter()
                .enumerate()
                .map(|(i, a)| conn(i as u64, a, bytes, 1_000))
                .collect()
        };
        delay(&mut d, 0., at(1));
        assert_eq!(delay(&mut d, 5., at(2)), None);
        delay(&mut d, 10., vec![conn(9, "2001:db8:2::9", 1, 40_000)]);
        let read = delay(&mut d, 15., vec![conn(9, "2001:db8:2::9", 2, 40_000)]);
        assert_eq!(read.map(|r| r.ms), Some(40.), "IPv6 alone is enough");
    }

    fn flat(t: i64, v: f64) -> Bucket {
        Bucket {
            t,
            min: v,
            avg: v,
            max: v,
        }
    }

    #[test]
    fn a_share_is_given_only_where_enough_was_sent() {
        let busy = sent_again(&[flat(0, 2.), flat(60, 0.)], &[flat(0, 100.), flat(60, 100.)], 60);
        assert_eq!(busy.iter().map(|b| b.avg).collect::<Vec<_>>(), [2., 0.]);
        let quiet = sent_again(&[flat(0, 0.1)], &[flat(0, 0.2)], 60);
        assert!(quiet.is_empty(), "6 of 12 is not half of everything lost");
        assert!(
            sent_again(&[], &[flat(0, 100.)], 60).is_empty(),
            "a system that does not count them lost an unknown number"
        );
    }

    #[test]
    fn short_buckets_share_their_minute() {
        let sent: Vec<Bucket> = (0..30).map(|i| flat(i * 5, 10.)).collect();
        let again: Vec<Bucket> = (0..30).map(|i| flat(i * 5, if i == 20 { 1. } else { 0. })).collect();
        let share = sent_again(&again, &sent, 5);
        assert_eq!(share[0].t, 5, "from 100 segments on");
        let highest = share.iter().map(|b| b.avg).fold(0., f64::max);
        assert!(
            (highest - 1. / 120. * 100.).abs() < 0.01,
            "5 of 600 in that minute: {highest}"
        );
    }

    #[test]
    fn counters_that_restart_or_were_not_read_add_nothing() {
        let grown = |b: &[Bucket]| -> f64 { gained(&[b.to_vec()], 60).iter().map(|b| b.avg).sum() };
        let b = |t, min, max| Bucket { t, min, avg: min, max };
        assert_eq!(grown(&[b(0, 500., 500.), b(60, 500., 502.), b(120, 503., 503.)]), 3.);
        assert_eq!(
            grown(&[b(0, 500., 500.), b(60, 0., 500.), b(120, 0., 0.), b(180, 1., 1.)]),
            1.,
            "plugged in again: only what came after is new"
        );
        assert_eq!(
            grown(&[b(0, 500., 500.), b(86400, 9000., 9000.)]),
            0.,
            "a day without readings is not a burst at its end"
        );
        assert_eq!(gained(&[], 60), [], "no adapter, no line");
    }

    #[test]
    fn an_adapter_that_vanishes_leaves_the_others_alone() {
        let eth = vec![flat(0, 10.), flat(60, 11.), flat(120, 12.)];
        let usb = vec![flat(0, 7000.)];
        let all = gained(&[eth, usb], 60);
        assert_eq!(all.iter().map(|b| b.avg).collect::<Vec<_>>(), [0., 1., 1.]);
    }

    #[test]
    fn an_amount_counts_the_newest_bucket_only_as_far_as_it_reaches() {
        assert_eq!(amount(&[flat(0, 0.5), flat(60, 0.5)], 60, 90.), 45.);
        assert_eq!(amount(&[], 60, 90.), 0.);
    }

    #[test]
    fn addresses_split_by_family_and_hide_link_local_when_there_is_more() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let both = a(&["10.10.10.111/24", "2406:2d40::bab0/64", "fe80::192a/64"]);
        assert_eq!(split_addresses(&both), (vec!["10.10.10.111"], vec!["2406:2d40::bab0"]));
        let local = a(&["fe80::1/64"]);
        assert_eq!(split_addresses(&local), (vec![], vec!["fe80::1"]));
    }
}
