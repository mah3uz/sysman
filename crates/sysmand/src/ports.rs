use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use schema::connections::Proto;
use schema::listeners::reachable;
use schema::startup::clean;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::connections::{self, CLOSE, Cgroups, LISTEN, Sock, process_unit};
use crate::events::Event;
use crate::helper::HelperClient;
use crate::listeners::{Instance, holders};
use crate::sys::Sys;

const FORGET_DAYS: i64 = 30;
const MOST_KNOWN: usize = 2000;
/// The day of one that is dropped unless the next reading finds it open.
const FORGOTTEN: i64 = 0;
const DUMP_WAIT: Duration = Duration::from_millis(1500);
// DHCP, SSDP, WS-Discovery, LLMNR and mDNS: a socket here asks and listens for answers, whatever the program
const CLIENT_UDP: [u16; 7] = [68, 546, 1900, 3702, 5353, 5355, 5357];

pub fn ephemeral(sys: &Sys) -> (u16, u16) {
    sys.read_opt("/proc/sys/net/ipv4/ip_local_port_range")
        .and_then(|s| {
            let mut ports = s.split_whitespace().map(|n| n.parse().ok());
            Some((ports.next()??, ports.next()??))
        })
        .unwrap_or((32768, 60999))
}

fn dump() -> Result<(Vec<Sock>, Option<Vec<Sock>>)> {
    let deadline = Instant::now() + DUMP_WAIT;
    let both = |proto, state| -> Result<Vec<Sock>> {
        let mut out = Vec::new();
        for v6 in [false, true] {
            let read = connections::retry(|| connections::dump(proto, v6, &[state], deadline));
            out.extend(read.context("listing listening sockets")?);
        }
        Ok(out)
    };
    Ok((both(Proto::Tcp, LISTEN)?, both(Proto::Udp, CLOSE).ok()))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Known {
    udp: bool,
    port: u16,
    /// `None` where neither its file nor its service could be told; it then stands for any program.
    program: Option<String>,
    day: i64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Seen {
    tcp: bool,
    udp: bool,
    known: Vec<Known>,
}

#[derive(Debug, Clone, Default)]
struct Who {
    program: Option<String>,
    name: String,
    exe: Option<String>,
    unit: Option<String>,
}

type Key = (bool, u16, Option<String>);

struct Found {
    who: Who,
    uid: u32,
    v4: bool,
    v6: bool,
}

pub struct Watch {
    sys: Sys,
    ephemeral: (u16, u16),
    cgroups: Cgroups,
    // by socket cookie, so a program is looked for once for each socket
    resolved: HashMap<u64, Who>,
    pending: HashSet<Key>,
    said: bool,
}

impl Watch {
    pub fn new(sys: Sys) -> Watch {
        Watch {
            ephemeral: ephemeral(&sys),
            sys,
            cgroups: Cgroups::default(),
            resolved: HashMap::new(),
            pending: HashSet::new(),
            said: false,
        }
    }

    pub fn read(&mut self, saved: &mut Option<String>, now: i64, user: impl Fn(u32) -> Option<String>) -> Vec<Event> {
        match dump() {
            Ok((tcp, udp)) => self.observe(saved, tcp, udp, now, user),
            Err(e) => {
                if !std::mem::replace(&mut self.said, true) {
                    eprintln!("events: opened ports are not recorded: {e:#}");
                }
                Vec::new()
            }
        }
    }

    /// Drops what was seen from `from` until before `to` and is not open now, which nothing is said about.
    pub fn forget(
        saved: &mut Option<String>,
        (from, to): (i64, i64),
        read: impl FnOnce(&mut Option<String>) -> Vec<Event>,
    ) -> Vec<Event> {
        let Some(mut seen) = saved.as_deref().and_then(|s| serde_json::from_str::<Seen>(s).ok()) else {
            *saved = None;
            return Vec::new();
        };
        let days = from.div_euclid(86_400)..=(to - 1).div_euclid(86_400);
        for k in seen.known.iter_mut().filter(|k| days.contains(&k.day)) {
            k.day = FORGOTTEN;
        }
        *saved = serde_json::to_string(&seen).ok();
        let events = read(saved);
        let mut seen: Seen = saved
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        // of what could not be read just now the next reading learns what is open, as the first one did
        for k in seen.known.extract_if(.., |k| k.day == FORGOTTEN) {
            *(if k.udp { &mut seen.udp } else { &mut seen.tcp }) = false;
        }
        *saved = serde_json::to_string(&seen).ok();
        events
    }

    fn counts(&self, s: &Sock) -> bool {
        let (address, port) = (s.local.addr, s.local.port);
        let asking = s.proto == Proto::Udp
            && (CLIENT_UDP.contains(&port)
                || address.is_multicast()
                || matches!(address, IpAddr::V4(a) if a.is_broadcast()));
        s.listens()
            && port != 0
            && reachable(address)
            && !(self.ephemeral.0..=self.ephemeral.1).contains(&port)
            && !asking
    }

    fn observe(
        &mut self,
        saved: &mut Option<String>,
        tcp: Vec<Sock>,
        udp: Option<Vec<Sock>>,
        now: i64,
        user: impl Fn(u32) -> Option<String>,
    ) -> Vec<Event> {
        let mut seen: Seen = saved
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        let udp_read = udp.is_some();
        let socks: Vec<Sock> = tcp
            .into_iter()
            .chain(udp.into_iter().flatten())
            .filter(|s| self.counts(s))
            .collect();
        self.resolve(&socks);

        let mut found: BTreeMap<Key, Found> = BTreeMap::new();
        for s in &socks {
            let who = self.resolved[&s.cookie].clone();
            let key = (s.proto == Proto::Udp, s.local.port, who.program.clone());
            let f = found.entry(key).or_insert(Found {
                who,
                uid: s.uid,
                v4: false,
                v6: false,
            });
            f.v4 |= s.local.addr.is_ipv4();
            f.v6 |= s.local.addr.is_ipv6();
        }
        // a socket whose program could not be told, beside one of the same port that could, is that one
        let unnamed: Vec<Key> = found.keys().filter(|k| k.2.is_none()).cloned().collect();
        for key in unnamed {
            let named = found.keys().find(|k| (k.0, k.1) == (key.0, key.1) && k.2.is_some());
            let Some(named) = named.cloned() else { continue };
            if let (Some(extra), Some(f)) = (found.remove(&key), found.get_mut(&named)) {
                f.v4 |= extra.v4;
                f.v6 |= extra.v6;
            }
        }

        let today = now.div_euclid(86_400);
        let (mut events, mut pending) = (Vec::new(), HashSet::new());
        for (key, f) in found {
            let (udp, port, program) = &key;
            let same_port = |k: &&mut Known| k.udp == *udp && k.port == *port;
            let exact = seen
                .known
                .iter()
                .position(|k| (k.udp, k.port, &k.program) == (*udp, *port, program));
            let known = match exact {
                Some(i) => seen.known.get_mut(i),
                None => seen
                    .known
                    .iter_mut()
                    .filter(same_port)
                    .find(|k| k.program.is_none() || program.is_none()),
            };
            if let Some(k) = known {
                k.day = today;
                if k.program.is_none() {
                    k.program.clone_from(program);
                }
                continue;
            }
            let first = if *udp { !seen.udp } else { !seen.tcp };
            if !first && !self.pending.contains(&key) {
                pending.insert(key);
                continue;
            }
            if !first {
                events.push(event(*udp, *port, &f, now, &user));
            }
            seen.known.push(Known {
                udp: *udp,
                port: *port,
                program: program.clone(),
                day: today,
            });
        }
        self.pending = pending;
        seen.tcp = true;
        seen.udp |= udp_read;
        // after the reading has refreshed what is open, so a long time off forgets nothing that still is
        seen.known
            .retain(|k| today - k.day <= FORGET_DAYS || (k.udp && !udp_read));
        if seen.known.len() > MOST_KNOWN {
            seen.known.sort_by_key(|k| -k.day);
            seen.known.truncate(MOST_KNOWN);
        }
        *saved = serde_json::to_string(&seen).ok();
        events
    }

    fn resolve(&mut self, socks: &[Sock]) {
        let open: HashSet<u64> = socks.iter().map(|s| s.cookie).collect();
        self.resolved.retain(|cookie, _| open.contains(cookie));
        let new: Vec<&Sock> = socks
            .iter()
            .filter(|s| !self.resolved.contains_key(&s.cookie))
            .collect();
        if new.is_empty() {
            return;
        }
        self.cgroups
            .learn(&self.sys, new.iter().filter_map(|s| s.cgroup).collect());
        let wanted: HashSet<u64> = new.iter().map(|s| s.inode).filter(|&n| n != 0).collect();
        let (held, _) = holders(&self.sys, &wanted, HelperClient::sockets);
        let manager = |h: &Instance| h.pid == 1 || h.comm == "systemd";
        for s in new {
            let all = held.get(&s.inode).map(Vec::as_slice).unwrap_or_default();
            let holder = all
                .iter()
                .filter(|h| !manager(h))
                .min_by_key(|h| (h.start_ticks, h.pid));
            // held by systemd alone, it waits for a service's first connection, and nobody is the program yet
            let waiting = holder.is_none() && !all.is_empty();
            let unit = match holder {
                _ if waiting => None,
                Some(h) => process_unit(&self.sys, h),
                None => None,
            }
            .or_else(|| s.cgroup.filter(|_| !waiting).and_then(|id| self.cgroups.unit(id)));
            let exe = holder
                .and_then(|h| std::fs::read_link(self.sys.path(format!("/proc/{}/exe", h.pid))).ok())
                .map(|p| {
                    let p = p.to_string_lossy();
                    clean(p.strip_suffix(" (deleted)").unwrap_or(&p))
                });
            // a scope is named anew at each start, so only a service's name says which program it is
            let service = unit.as_ref().filter(|u| u.ends_with(".service")).map(|u| clean(u));
            let name = match holder {
                Some(h) => clean(&h.comm),
                None if waiting => "systemd".to_string(),
                None if s.inode == 0 => "The Linux kernel".to_string(),
                None => match &service {
                    Some(unit) => unit.clone(),
                    None => "An unknown program".to_string(),
                },
            };
            let who = Who {
                program: exe.as_deref().map(stable).or(service),
                name,
                exe,
                unit: unit.map(|u| clean(&u)),
            };
            self.resolved.insert(s.cookie, who);
        }
    }
}

// an update or a new start can move a program to a path of its own, which would make it look like another
pub fn stable(exe: &str) -> String {
    let version = |part: &str| {
        let digits = part.strip_prefix('v').unwrap_or(part);
        digits.starts_with(|c: char| c.is_ascii_digit()) && digits.chars().all(|c| c.is_ascii_digit() || c == '.')
    };
    exe.split('/')
        .map(|part| match part {
            p if p.starts_with(".mount_") => ".mount_*",
            p if version(p) => "*",
            p => p,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn event(udp: bool, port: u16, f: &Found, now: i64, user: &impl Fn(u32) -> Option<String>) -> Event {
    let proto = if udp { "udp" } else { "tcp" };
    let family = match (f.v4, f.v6) {
        (true, true) => "IPv4 and IPv6",
        (false, true) => "IPv6",
        _ => "IPv4",
    };
    let user = user(f.uid).map_or_else(|| format!("user {}", f.uid), |u| clean(&u));
    Event {
        t: now,
        kind: "port".into(),
        key: format!("{proto}:{port}:{}", f.who.program.as_deref().unwrap_or_default()),
        boot_id: None,
        summary: format!(
            "{} opened {} port {port} to the network",
            f.who.name,
            proto.to_uppercase()
        ),
        data: json!({
            "proto": proto,
            "port": port,
            "family": family,
            "program": f.who.exe,
            "name": f.who.name,
            "unit": f.who.unit,
            "uid": f.uid,
            "user": user,
            "severity": "normal",
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use schema::connections::Endpoint;

    use super::*;
    use crate::connections::TcpInfo;
    use crate::testutil::Fixture;

    const DAY: i64 = 86_400;

    struct Machine {
        files: Fixture,
        watch: Watch,
        saved: Option<String>,
        now: i64,
        tcp: Vec<Sock>,
        udp: Vec<Sock>,
        next: u64,
    }

    impl Machine {
        fn new() -> Machine {
            let files = Fixture::new().file("proc/sys/net/ipv4/ip_local_port_range", "32768\t60999\n");
            let watch = Watch::new(files.sys());
            let mut m = Machine {
                files,
                watch,
                saved: None,
                now: 100 * DAY,
                tcp: Vec::new(),
                udp: Vec::new(),
                next: 10,
            };
            assert_eq!(m.minute(), [] as [&str; 0]);
            m
        }

        fn forget(&mut self, times: (i64, i64), udp: bool) -> Vec<String> {
            let (watch, now) = (&mut self.watch, self.now);
            let (tcp, udp) = (self.tcp.clone(), udp.then(|| self.udp.clone()));
            let said = Watch::forget(&mut self.saved, times, |saved| {
                watch.observe(saved, tcp, udp, now, |_| None)
            });
            said.into_iter().map(|e| e.summary).collect()
        }

        fn open(&mut self, exe: &str, proto: Proto, address: &str, port: u16) -> u64 {
            self.next += 1;
            let (n, pid) = (self.next, 1000 + self.next);
            let dir = self.files.path().join(format!("proc/{pid}"));
            std::fs::create_dir_all(dir.join("fd")).unwrap();
            let comm = exe.rsplit('/').next().unwrap();
            let stat = format!("{pid} ({comm}) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {n} 1 1 0\n");
            std::fs::write(dir.join("stat"), stat).unwrap();
            symlink(exe, dir.join("exe")).unwrap();
            symlink(format!("socket:[{n}]"), dir.join("fd/3")).unwrap();
            self.socket(proto, address, port, n);
            n
        }

        fn socket(&mut self, proto: Proto, address: &str, port: u16, inode: u64) {
            let end = |addr: &str, port| Endpoint {
                addr: addr.parse().unwrap(),
                port,
            };
            self.next += 1;
            let s = Sock {
                proto,
                state: if proto == Proto::Tcp { LISTEN } else { CLOSE },
                local: end(address, port),
                remote: end("0.0.0.0", 0),
                uid: 1000,
                inode,
                cookie: self.next,
                cgroup: None,
                info: TcpInfo::default(),
            };
            match proto {
                Proto::Tcp => self.tcp.push(s),
                Proto::Udp => self.udp.push(s),
            }
        }

        fn close_all(&mut self) {
            (self.tcp, self.udp) = (Vec::new(), Vec::new());
        }

        fn events(&mut self) -> Vec<Event> {
            self.now += 60;
            let (tcp, udp) = (self.tcp.clone(), self.udp.clone());
            self.watch
                .observe(&mut self.saved, tcp, Some(udp), self.now, |_| Some("ana".into()))
        }

        fn minute(&mut self) -> Vec<String> {
            self.events().into_iter().map(|e| e.summary).collect()
        }

        fn minutes(&mut self, n: usize) -> Vec<String> {
            (0..n).flat_map(|_| self.minute()).collect()
        }

        fn restart(&mut self) {
            self.watch = Watch::new(self.files.sys());
        }
    }

    #[test]
    fn a_new_port_is_said_once_after_it_has_stayed_with_what_it_is() {
        let mut m = Machine::new();
        m.open("/usr/bin/web", Proto::Tcp, "0.0.0.0", 8080);
        assert_eq!(m.minute(), [] as [&str; 0], "one reading could be a passing socket");
        let events = m.events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].summary, "web opened TCP port 8080 to the network");
        assert_eq!(events[0].kind, "port");
        let data = &events[0].data;
        assert_eq!(
            (&data["program"], &data["user"], &data["family"], &data["port"]),
            (&json!("/usr/bin/web"), &json!("ana"), &json!("IPv4"), &json!(8080))
        );
        assert_eq!(m.minutes(3), [] as [&str; 0]);
    }

    #[test]
    fn the_first_reading_records_nothing() {
        // everything already open on the day sysman is installed or updated is not news
        let mut m = Machine::new();
        m.saved = None;
        m.open("/usr/bin/sshd", Proto::Tcp, "0.0.0.0", 22);
        m.open("/usr/bin/nmbd", Proto::Udp, "192.168.1.5", 137);
        assert_eq!(m.minutes(3), [] as [&str; 0]);
    }

    #[test]
    fn udp_that_could_not_be_read_at_first_is_not_news_when_it_can() {
        let mut m = Machine::new();
        m.saved = None;
        m.watch.observe(&mut m.saved, Vec::new(), None, m.now, |_| None);
        m.open("/usr/bin/nmbd", Proto::Udp, "0.0.0.0", 137);
        assert_eq!(m.minutes(3), [] as [&str; 0]);
    }

    #[test]
    fn a_port_only_this_computer_reaches_is_quiet() {
        let mut m = Machine::new();
        m.open("/usr/bin/db", Proto::Tcp, "127.0.0.1", 5432);
        m.open("/usr/bin/db", Proto::Tcp, "::1", 5432);
        m.open("/usr/bin/dns", Proto::Udp, "127.0.0.53", 53);
        assert_eq!(m.minutes(3), [] as [&str; 0]);
        m.open("/usr/bin/lan", Proto::Tcp, "192.168.1.5", 8000);
        m.open("/usr/bin/link", Proto::Tcp, "fe80::1", 8001);
        assert_eq!(m.minutes(2).len(), 2, "the local network is others");
    }

    #[test]
    fn what_the_kernel_numbers_and_what_only_asks_are_quiet() {
        let mut m = Machine::new();
        m.open("/usr/bin/browser", Proto::Udp, "0.0.0.0", 45678);
        m.open("/usr/bin/tool", Proto::Tcp, "0.0.0.0", 33000);
        for port in [68, 546, 1900, 5353, 5355] {
            m.open("/usr/bin/anything", Proto::Udp, "0.0.0.0", port);
        }
        m.open("/usr/bin/discovery", Proto::Udp, "239.255.255.250", 7000);
        assert_eq!(m.minutes(3), [] as [&str; 0]);
    }

    #[test]
    fn a_port_open_for_less_than_a_minute_is_quiet() {
        let mut m = Machine::new();
        for _ in 0..3 {
            m.open("/usr/bin/brief", Proto::Tcp, "0.0.0.0", 9000);
            assert_eq!(m.minute(), [] as [&str; 0]);
            m.close_all();
            assert_eq!(m.minute(), [] as [&str; 0]);
        }
    }

    #[test]
    fn a_restart_an_update_and_the_collectors_own_restart_are_quiet() {
        let mut m = Machine::new();
        m.open("/opt/app/1.2.3/bin/web", Proto::Tcp, "0.0.0.0", 8080);
        m.open("/usr/bin/other", Proto::Tcp, "0.0.0.0", 8081);
        assert_eq!(m.minutes(2).len(), 2);
        m.close_all();
        assert_eq!(m.minute(), [] as [&str; 0]);
        m.open("/opt/app/1.3.0/bin/web", Proto::Tcp, "0.0.0.0", 8080);
        m.open("/usr/bin/other (deleted)", Proto::Tcp, "0.0.0.0", 8081);
        assert_eq!(m.minutes(3), [] as [&str; 0]);
        m.restart();
        assert_eq!(m.minutes(3), [] as [&str; 0], "what was seen survives");
    }

    #[test]
    fn ipv4_and_ipv6_of_one_program_are_one_event() {
        let mut m = Machine::new();
        let inode = m.open("/usr/bin/web", Proto::Tcp, "0.0.0.0", 8080);
        m.socket(Proto::Tcp, "::", 8080, inode);
        m.minute();
        let events = m.events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data["family"], "IPv4 and IPv6");
    }

    #[test]
    fn a_different_program_on_the_same_port_is_new() {
        let mut m = Machine::new();
        m.open("/usr/bin/web", Proto::Tcp, "0.0.0.0", 8080);
        assert_eq!(m.minutes(2).len(), 1);
        m.close_all();
        m.minute();
        m.open("/usr/bin/intruder", Proto::Tcp, "0.0.0.0", 8080);
        assert_eq!(m.minutes(3), ["intruder opened TCP port 8080 to the network"]);
    }

    #[test]
    fn a_program_that_cannot_be_told_is_not_another_program() {
        // without the helper another account's program is unreadable, and with it readable again
        let mut m = Machine::new();
        m.socket(Proto::Tcp, "0.0.0.0", 80, 999);
        assert_eq!(m.minutes(2), ["An unknown program opened TCP port 80 to the network"]);
        m.close_all();
        m.open("/usr/bin/web", Proto::Tcp, "0.0.0.0", 80);
        assert_eq!(m.minutes(3), [] as [&str; 0]);
    }

    #[test]
    fn a_port_unseen_for_a_month_is_news_again_but_not_one_that_stayed_open() {
        let mut m = Machine::new();
        m.open("/usr/bin/web", Proto::Tcp, "0.0.0.0", 8080);
        assert_eq!(m.minutes(2).len(), 1);
        m.now += 40 * DAY;
        assert_eq!(
            m.minutes(2),
            [] as [&str; 0],
            "the collector was off, the port was not closed"
        );
        m.close_all();
        m.minute();
        m.now += 31 * DAY;
        m.minute();
        m.open("/usr/bin/web", Proto::Tcp, "0.0.0.0", 8080);
        assert_eq!(m.minutes(3).len(), 1);
    }

    #[test]
    #[ignore = "reads this machine's sockets for some minutes; SYSMAN_PORTS_MINUTES says how long"]
    fn watch_this_machine() {
        let minutes: u64 = std::env::var("SYSMAN_PORTS_MINUTES").map_or(3, |m| m.parse().unwrap());
        let mut watch = Watch::new(Sys::host());
        let mut saved = Some(r#"{"tcp":true,"udp":true,"known":[]}"#.to_string());
        for i in 0..=minutes {
            let now = crate::daemon::unix_now() as i64;
            for e in watch.read(&mut saved, now, |_| None) {
                eprintln!("minute {i}: {} {}", e.summary, e.data);
            }
            if i < minutes {
                std::thread::sleep(Duration::from_secs(60));
            }
        }
    }

    #[test]
    fn a_deleted_time_s_closed_ports_are_forgotten_and_open_ones_are_not_reported_as_new() {
        let mut m = Machine::new();
        let (web, db) = ("/usr/bin/web", "/usr/bin/db");
        m.open(web, Proto::Tcp, "0.0.0.0", 80);
        m.open("/usr/bin/dns", Proto::Udp, "0.0.0.0", 53);
        let closed = m.open(db, Proto::Tcp, "0.0.0.0", 5432);
        m.minute();
        m.minute();
        m.tcp.retain(|s| s.inode != closed);
        m.now += 3 * DAY;
        m.minute();
        assert!(m.saved.as_ref().unwrap().contains(db), "remembered though it is closed");

        let from = m.now - 5 * DAY;
        let outside = m.saved.clone();
        m.forget((from - DAY, from), true);
        assert_eq!(m.saved, outside, "a day of which nothing was deleted");
        assert_eq!(m.forget((from, m.now + 1), true), [] as [&str; 0]);
        let saved = m.saved.clone().unwrap();
        assert!(
            !saved.contains(db) && saved.contains(web) && saved.contains("dns"),
            "{saved}"
        );
        assert_eq!(
            [m.minute(), m.minute()],
            [vec![], vec![] as Vec<String>],
            "what is open is not news"
        );
        m.open(db, Proto::Tcp, "0.0.0.0", 5432);
        m.minute();
        assert_eq!(m.minute().len(), 1, "but what opens again is");

        // where UDP cannot be read, nothing says which of them is open
        m.forget((from, m.now + 1), false);
        assert!(!m.saved.as_ref().unwrap().contains("dns"));
        assert_eq!(
            [m.minute(), m.minute()],
            [vec![], vec![] as Vec<String>],
            "all is learned anew"
        );
        assert!(m.saved.as_ref().unwrap().contains("dns"));
    }
}
