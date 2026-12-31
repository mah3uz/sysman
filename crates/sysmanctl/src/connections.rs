use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use jiff::tz::TimeZone;
use schema::connections::{Direction, Proto, Table};
use schema::listeners::{Listeners, Protocol, reachable};
use serde::Serialize;
use sysman_data::connections::{Client, Problem, service};
use sysman_data::socket::connect;

use crate::common::{self, More, NotRead, Options, Report, named, outside, unit_named, word};
use crate::here::{COLLECTOR_TAKES, REFUSED, UNITS_UNSEEN};

pub const HELP: &str = "sysmanctl connections [WORDS] [--listening] [--limit N] [--json]
Who talks to whom now, by program and unit. --listening: the open ports instead, and whether
they are bound for the network or for this computer only (a firewall may still close them).
WORDS: each has to be in the program, unit, user, address or port. Addresses are not looked up.
Example: sysmanctl connections --listening";

pub const LIMIT: usize = 30;

#[derive(Debug, Serialize)]
pub struct Talk {
    pub program: Option<String>,
    pub unit: Option<String>,
    pub user: Option<String>,
    pub protocol: &'static str,
    pub direction: &'static str,
    pub state: String,
    /// The other end.
    pub address: IpAddr,
    /// The port connected to: theirs when going out, ours when coming in.
    pub port: u16,
    pub service: Option<&'static str>,
    pub count: usize,
}

#[derive(Debug, Serialize)]
pub struct Port {
    pub protocol: &'static str,
    pub address: IpAddr,
    pub port: u16,
    pub service: Option<&'static str>,
    pub reachable_from: &'static str,
    pub programs: Vec<String>,
    pub unit: Option<String>,
    pub user: String,
}

#[derive(Debug, Serialize)]
pub struct Data {
    pub measured_by: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connections: Option<Vec<Talk>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ports: Option<Vec<Port>>,
    pub more: Option<More>,
    pub not_read: Vec<NotRead>,
}

fn unreachable_collector(socket: Option<&Path>) -> Option<&'static str> {
    let Some(socket) = socket else {
        return Some("XDG_RUNTIME_DIR is not set, so the collector's socket cannot be found");
    };
    match connect(socket, COLLECTOR_TAKES) {
        Ok(_) => None,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => Some(REFUSED),
        Err(e) if e.kind() == ErrorKind::TimedOut => Some("the collector does not answer"),
        Err(_) => Some("the collector is not running"),
    }
}

fn said(problem: Problem) -> String {
    match problem {
        Problem::NoDaemon => "the collector did not answer".into(),
        Problem::TooOld => "the collector is older than this program".into(),
        Problem::Failed(why) => outside(&why),
    }
}

struct Found {
    measured_by: Option<&'static str>,
    table: Option<Table>,
    ports: Option<Listeners>,
    not_read: Vec<NotRead>,
}

fn find(listening: bool, socket: Option<PathBuf>, net: &Path) -> Found {
    let mut found = Found {
        measured_by: Some("collector"),
        table: None,
        ports: None,
        not_read: Vec::new(),
    };
    let why = unreachable_collector(socket.as_deref());
    let mut client = Client::default();
    if listening {
        let asked = match why {
            Some(why) => Err(why.to_owned()),
            None => client.listeners(socket.as_deref()).map_err(said),
        };
        match asked {
            Ok(ports) => found.ports = Some(ports),
            // the kernel's tables give the ports without the programs
            Err(why) => match schema::listeners::read_net(net) {
                Ok(listeners) => {
                    found.measured_by = Some("proc");
                    found.not_read.push(NotRead::new("which programs hold the ports", why));
                    found.ports = Some(Listeners {
                        listeners,
                        holders_error: None,
                    });
                }
                Err(e) => {
                    found.measured_by = None;
                    found.not_read.push(NotRead::new("ports", outside(&e.to_string())));
                }
            },
        }
    } else {
        let asked = match why {
            Some(why) => Err(why.to_owned()),
            None => client.table(socket.as_deref()).map_err(said),
        };
        match asked {
            Ok(table) => found.table = Some(table),
            Err(why) => {
                found.measured_by = None;
                found.not_read.push(NotRead::new("connections", why));
            }
        }
    }
    found
}

fn helper_missing(why: &str, not_read: &mut Vec<NotRead>) {
    let why = format!("known only with the helper: {}", outside(why));
    not_read.push(NotRead::new("programs of other users", why));
}

fn talks(table: &Table, not_read: &mut Vec<NotRead>) -> Vec<Talk> {
    if let Some(why) = &table.holders_error {
        helper_missing(why, not_read);
    }
    if let Some(why) = &table.udp_error {
        not_read.push(NotRead::new("UDP connections", outside(why)));
    }
    if table.total > table.connections.len() as u64 {
        let why = "there are more than the collector lists";
        not_read.push(NotRead::new("some connections", why));
    }
    let mut grouped = BTreeMap::new();
    for c in &table.connections {
        let port = if c.direction == Direction::In {
            c.local.port
        } else {
            c.remote.port
        };
        let program = c.comm.as_deref().map(outside);
        let unit = c.unit.as_deref().map(outside);
        let user = c.user.as_deref().map(outside);
        let key = (
            // unknown programs last
            (program.is_none(), program, unit, user),
            (
                c.proto.name(),
                c.direction.name(),
                c.state.clone(),
                c.remote.addr.to_canonical(),
                port,
            ),
        );
        *grouped.entry(key).or_insert(0) += 1;
    }
    grouped
        .into_iter()
        .map(
            |(((_, program, unit, user), (protocol, direction, state, address, port)), count)| Talk {
                program,
                unit,
                user,
                protocol,
                direction,
                state: outside(&state),
                address,
                port,
                service: service(if protocol == "udp" { Proto::Udp } else { Proto::Tcp }, port),
                count,
            },
        )
        .collect()
}

fn ports(
    found: &Listeners,
    unit: impl Fn(u32) -> Option<(String, bool)>,
    user: impl Fn(u32) -> Option<String>,
    not_read: &mut Vec<NotRead>,
) -> Vec<Port> {
    if let Some(why) = &found.holders_error {
        helper_missing(why, not_read);
    }
    let mut ports: Vec<Port> = found
        .listeners
        .iter()
        .map(|l| {
            let proto = match l.protocol {
                Protocol::Tcp | Protocol::Tcp6 => Proto::Tcp,
                Protocol::Udp | Protocol::Udp6 => Proto::Udp,
            };
            let mut programs: Vec<String> = l.holders.iter().map(|h| outside(&h.comm)).collect();
            programs.dedup();
            // a socket unit's port is held by systemd too, which is not who serves it
            let serving = l.holders.iter().find(|h| h.pid != 1).or_else(|| l.holders.first());
            Port {
                protocol: proto.name(),
                address: l.address,
                port: l.port,
                service: service(proto, l.port),
                reachable_from: if reachable(l.address) {
                    "bound for the network"
                } else {
                    "bound for this computer only"
                },
                programs,
                unit: serving.and_then(|h| unit(h.pid)).map(|u| outside(&u.0)),
                user: user(l.uid).map_or_else(|| l.uid.to_string(), |u| outside(&u)),
            }
        })
        .collect();
    ports.sort_by_key(|p| (!reachable(p.address), p.port, p.protocol, p.address));
    ports
}

fn holds(words: &[String], texts: &[Option<&str>], port: u16) -> bool {
    words.iter().all(|word| {
        let word = word.to_lowercase();
        port.to_string() == word || texts.iter().flatten().any(|t| t.to_lowercase().contains(&word))
    })
}

fn command(options: &Options) -> String {
    let mut out = "sysmanctl connections".to_owned();
    for w in &options.words {
        let _ = write!(out, " {}", word(w));
    }
    if options.listening {
        out.push_str(" --listening");
    }
    out
}

fn data(
    found: Found,
    options: &Options,
    unit: impl Fn(u32) -> Option<(String, bool)>,
    user: impl Fn(u32) -> Option<String>,
) -> Data {
    let mut not_read = found.not_read;
    let limit = options.limit.unwrap_or(LIMIT);
    let command = command(options);
    let mut connections = found.table.map(|table| talks(&table, &mut not_read));
    // the collector's PIDs name other processes, or none, in a sandbox's own /proc
    let foreign = options.here.own_processes && found.measured_by == Some("collector");
    if foreign && found.ports.is_some() {
        not_read.push(NotRead::new("units", UNITS_UNSEEN));
    }
    let unit = |pid| unit(pid).filter(|_| !foreign);
    let mut open = found.ports.map(|p| ports(&p, unit, user, &mut not_read));
    let more = if let Some(list) = &mut connections {
        list.retain(|t| {
            let address = t.address.to_string();
            let texts = [
                t.program.as_deref(),
                t.unit.as_deref(),
                t.user.as_deref(),
                Some(&address),
            ];
            holds(&options.words, &texts, t.port)
        });
        common::cut(list, limit, "connections", &command)
    } else {
        open.as_mut().and_then(|list| {
            list.retain(|p| {
                let address = p.address.to_string();
                let programs = p.programs.join(" ");
                let texts = [
                    Some(programs.as_str()),
                    p.unit.as_deref(),
                    Some(&p.user),
                    Some(&address),
                ];
                holds(&options.words, &texts, p.port)
            });
            common::cut(list, limit, "ports", &command)
        })
    };
    Data {
        measured_by: found.measured_by,
        connections,
        ports: open,
        more,
        not_read,
    }
}

fn text(data: &Data) -> String {
    let mut out = String::new();
    let total = |shown: usize| shown + data.more.as_ref().map_or(0, |m| m.count);
    let end = |address: IpAddr, port: u16, name: Option<&str>| {
        let name = name.map_or_else(String::new, |n| format!(" ({n})"));
        format!("{}{name}", SocketAddr::new(address, port))
    };
    if let Some(list) = &data.connections {
        let n = total(list.len());
        let _ = writeln!(out, "{n} kinds of connection.");
        for t in list {
            let program = t.program.as_deref().map_or_else(|| "unknown program".into(), named);
            let _ = write!(out, "{program}");
            if let Some(unit) = &t.unit {
                let _ = write!(out, " unit {}", unit_named(unit));
            }
            if let Some(user) = &t.user {
                let _ = write!(out, " user {}", unit_named(user));
            }
            let peer = match t.direction {
                "in" => {
                    let name = t.service.map_or_else(String::new, |n| format!(" ({n})"));
                    format!("in from {} on port {}{name}", t.address, t.port)
                }
                "out" => format!("out to {}", end(t.address, t.port, t.service)),
                _ => format!("with {}", end(t.address, t.port, t.service)),
            };
            let _ = write!(out, ": {} {peer}", t.protocol);
            if !t.state.eq_ignore_ascii_case("established") {
                let _ = write!(out, ", {}", t.state);
            }
            if t.count > 1 {
                let _ = write!(out, ", {} of them", t.count);
            }
            out.push('\n');
        }
    }
    if let Some(list) = &data.ports {
        let _ = writeln!(out, "{} open ports.", total(list.len()));
        for p in list {
            let at = end(p.address, p.port, p.service);
            let _ = write!(out, "{} {at}, {}", p.protocol, p.reachable_from);
            if !p.programs.is_empty() {
                let programs: Vec<String> = p.programs.iter().map(|n| named(n)).collect();
                let _ = write!(out, ": {}", programs.join(" "));
            }
            if let Some(unit) = &p.unit {
                let _ = write!(out, " unit {}", unit_named(unit));
            }
            let _ = writeln!(out, ", user {}", unit_named(&p.user));
        }
    }
    if let Some(more) = &data.more {
        let _ = writeln!(out, "{}", more.line());
    }
    common::not_read_text(&mut out, &data.not_read);
    out
}

fn report(data: Data, options: &Options, now_us: u64, tz: &TimeZone) -> Report {
    Report {
        answered: data.measured_by.is_some(),
        text: common::render(options, "connections", (now_us, tz), &data, || text(&data)),
    }
}

pub fn run(options: &Options) -> Report {
    let found = find(options.listening, sysman_config::socket_path(), Path::new("/proc/net"));
    let unit = |pid| sysman_data::cause::unit_of(&fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?);
    let data = data(found, options, unit, sysman_data::logs::user_name);
    report(data, options, common::now_us(), &TimeZone::system())
}

#[cfg(test)]
mod tests {
    use crate::common::tests::{HOSTILE, only_quoted};
    use schema::connections::{Connection, Endpoint};
    use schema::listeners::{Holder, Listener};

    use super::*;
    use crate::common::Format;
    use crate::moment::tests::understood;

    fn end(addr: &str, port: u16) -> Endpoint {
        Endpoint {
            addr: addr.parse().unwrap(),
            port,
        }
    }

    fn connection(comm: Option<&str>, direction: Direction, local: u16, remote: u16) -> Connection {
        Connection {
            proto: Proto::Tcp,
            state: "established".into(),
            direction,
            local: end("192.0.2.1", local),
            remote: end("198.51.100.7", remote),
            uid: 1000,
            user: comm.map(|_| "someone".into()),
            unit: comm.map(|_| "web.service".into()),
            pid: comm.map(|_| 5),
            start_ticks: None,
            comm: comm.map(Into::into),
            cookie: 0,
            rx_bytes: None,
            tx_bytes: None,
            rtt_us: None,
            retransmits: None,
            since: 0,
        }
    }

    fn talking() -> Found {
        let table = Table {
            t: 0.,
            connections: vec![
                connection(None, Direction::In, 22, 50000),
                connection(Some("web\u{1b}[2J"), Direction::Out, 40000, 443),
                connection(Some("web\u{1b}[2J"), Direction::Out, 40001, 443),
            ],
            total: 3,
            holders_error: Some("the helper is off".into()),
            udp_error: None,
        };
        Found {
            measured_by: Some("collector"),
            table: Some(table),
            ports: None,
            not_read: Vec::new(),
        }
    }

    fn listening() -> Found {
        let listener = |address: &str, port, holders: &[(u32, &str)]| Listener {
            protocol: Protocol::Tcp,
            address: address.parse().unwrap(),
            port,
            uid: 0,
            inode: 1,
            holders: holders
                .iter()
                .map(|(pid, comm)| Holder {
                    pid: *pid,
                    start_time: 0,
                    comm: (*comm).into(),
                })
                .collect(),
        };
        Found {
            measured_by: Some("collector"),
            table: None,
            ports: Some(Listeners {
                listeners: vec![
                    listener("127.0.0.1", 5432, &[(9, "db")]),
                    listener("0.0.0.0", 8080, &[(1, "systemd"), (5, "web")]),
                    listener("::1", 631, &[]),
                ],
                holders_error: None,
            }),
            not_read: Vec::new(),
        }
    }

    fn shown(found: Found, format: Format, set: impl FnOnce(&mut Options)) -> String {
        let mut options = Options {
            format,
            ..Options::default()
        };
        set(&mut options);
        let unit = |pid| Some((format!("p{pid}.service"), false));
        let data = data(found, &options, unit, |_| Some("root".into()));
        report(data, &options, 0, &TimeZone::UTC).text
    }

    #[test]
    fn alike_connections_are_counted_and_what_the_helper_would_know_is_said() {
        let text = shown(talking(), Format::Text, |_| {});
        assert!(
            text.contains("user someone: tcp out to 198.51.100.7:443") && text.contains(", 2 of them\n"),
            "{text}"
        );
        assert!(
            text.contains("unknown program: tcp in from 198.51.100.7 on port 22"),
            "{text}"
        );
        assert!(
            text.contains("programs of other users: known only with the helper: the helper is off"),
            "{text}"
        );
        assert!(!text.contains('\u{1b}'), "{text:?}");
        let json: serde_json::Value = serde_json::from_str(&shown(talking(), Format::Json, |_| {})).unwrap();
        assert_eq!(json["connections"][0]["count"], 2);
        assert_eq!(json["connections"][0]["address"], "198.51.100.7");
        assert!(json.get("ports").is_none());
    }

    #[test]
    fn open_ports_say_what_they_are_bound_for_with_those_for_the_network_first() {
        // a firewall may still close a port, so that the network reaches it is not known
        let port = |o: &mut Options| o.listening = true;
        let text = shown(listening(), Format::Text, port);
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines[1].starts_with("tcp 0.0.0.0:8080")
                && lines[1].contains(", bound for the network: \"systemd\" \"web\""),
            "{text}"
        );
        assert!(
            lines[1].contains("unit p5.service"),
            "who serves it, not process 1: {text}"
        );
        assert!(
            lines[2].starts_with("tcp [::1]:631") && lines[2].contains(", bound for this computer only"),
            "{text}"
        );
        let one = shown(listening(), Format::Text, |o| {
            port(o);
            o.limit = Some(1);
        });
        let again = one.split_once("Show all: ").unwrap().1.lines().next().unwrap();
        assert_eq!(again, "sysmanctl connections --listening --limit 3");
        understood(again);
        let sandboxed = shown(listening(), Format::Text, |o| {
            port(o);
            o.here.own_processes = true;
        });
        assert!(
            !sandboxed.contains("unit p5") && sandboxed.contains("units: which unit"),
            "{sandboxed}"
        );
        let found = shown(listening(), Format::Text, |o| {
            port(o);
            o.words = vec!["5432".into()];
        });
        assert!(
            found.starts_with("1 open ports.") && found.contains("\"db\""),
            "{found}"
        );
    }

    #[test]
    fn without_a_collector_ports_come_from_the_kernel_and_connections_are_not_guessed() {
        let net = tempfile::tempdir().unwrap();
        let row = "0: 00000000:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000 0 0 7 1 x";
        fs::write(net.path().join("tcp"), format!("head\n{row}\n")).unwrap();
        let socket = || Some(net.path().join("no.sock"));
        let ports = shown(find(true, socket(), net.path()), Format::Text, |o| o.listening = true);
        assert!(ports.contains("tcp 0.0.0.0:8080"), "{ports}");
        assert!(
            ports.contains("which programs hold the ports: the collector is not running"),
            "{ports}"
        );
        let talk = find(false, socket(), net.path());
        assert!(talk.table.is_none() && talk.measured_by.is_none());
        assert_eq!(talk.not_read[0].why, "the collector is not running");
    }

    #[test]
    fn a_hostile_name_stays_inside_its_quotes() {
        for listens in [false, true] {
            let mut found = if listens { listening() } else { talking() };
            if let Some(table) = &mut found.table {
                for c in &mut table.connections {
                    (c.comm, c.unit, c.user) = (Some(HOSTILE.into()), Some(HOSTILE.into()), Some(HOSTILE.into()));
                }
            }
            for l in found.ports.iter_mut().flat_map(|p| &mut p.listeners) {
                for h in &mut l.holders {
                    h.comm = HOSTILE.into();
                }
            }
            let options = Options {
                listening: listens,
                words: vec![HOSTILE.to_lowercase()],
                limit: Some(1),
                ..Options::default()
            };
            let unit = |_| Some((HOSTILE.to_owned(), false));
            let user = |_| Some(HOSTILE.to_owned());
            only_quoted(&text(&data(found, &options, unit, user)));
        }
    }
}
