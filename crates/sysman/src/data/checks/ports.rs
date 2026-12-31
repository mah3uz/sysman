use std::collections::{BTreeMap, BTreeSet};

use schema::listeners::{Listener, Listeners, reachable as reachable_at};

use super::{Check, Kind, Machine, SECOND, State, clean, count, listed};
use crate::charts::trend::clock;
use crate::ui::widgets::listening::is_tcp;

/// Services that are made to be reached from their own computer, or that send everything in the open.
const PRIVATE: [(u16, &str); 11] = [
    (21, "FTP"),
    (23, "Telnet"),
    (2375, "Docker's control port"),
    (3306, "MySQL or MariaDB"),
    (5432, "PostgreSQL"),
    (5900, "VNC screen sharing"),
    (6000, "the X11 display"),
    (6379, "Redis"),
    (9200, "Elasticsearch"),
    (11211, "Memcached"),
    (27017, "MongoDB"),
];

/// TCP sockets other computers can reach, by port. UDP is left out: programs open it for their own questions too.
pub(super) fn reachable(all: &Listeners) -> BTreeMap<u16, Vec<&Listener>> {
    let mut out: BTreeMap<u16, Vec<&Listener>> = BTreeMap::new();
    let far = |l: &&Listener| is_tcp(l.protocol) && reachable_at(l.address);
    for l in all.listeners.iter().filter(far) {
        out.entry(l.port).or_default().push(l);
    }
    out
}

fn holders(sockets: &[&Listener]) -> Vec<String> {
    let names = sockets.iter().flat_map(|l| &l.holders).map(|h| clean(&h.comm));
    // a socket unit's manager holds it beside the service
    let names: BTreeSet<String> = names.collect();
    let service = names.iter().filter(|n| *n != "systemd").cloned().collect::<Vec<_>>();
    if service.is_empty() {
        names.into_iter().collect()
    } else {
        service
    }
}

fn describe(sockets: &[&Listener]) -> String {
    let who = match holders(sockets) {
        names if !names.is_empty() => names.join(", "),
        _ if sockets.iter().all(|l| l.inode == 0) => "the kernel itself".to_owned(),
        _ => "program not known".to_owned(),
    };
    let on = if everywhere(sockets) {
        "every address".to_owned()
    } else {
        let addresses: BTreeSet<String> = sockets.iter().map(|l| l.address.to_canonical().to_string()).collect();
        format!("only {}", addresses.into_iter().collect::<Vec<_>>().join(", "))
    };
    let since = sockets.iter().flat_map(|l| &l.holders).map(|h| h.start_time);
    let since = since.filter(|t| *t > 0).min();
    let since = since.map_or(String::new(), |t| format!(" · since {}", clock(t as f64, "%-d %b")));
    format!("{who} · {on}{since}")
}

fn everywhere(sockets: &[&Listener]) -> bool {
    sockets.iter().any(|l| l.address.to_canonical().is_unspecified())
}

pub(super) fn check(m: &Machine) -> Check {
    let all = match &m.ports {
        Ok(all) => all,
        Err(e) => {
            return Check::new(Kind::Ports, State::Unknown, "The list of open ports could not be read")
                .fact("Ports", clean(e))
                .run("ss -tulpn");
        }
    };
    let open = reachable(all);
    // bound to one address, someone chose who may reach it
    let private: Vec<(u16, &str)> = PRIVATE
        .into_iter()
        .filter(|(port, _)| open.get(port).is_some_and(|s| everywhere(s)))
        .collect();
    let unnamed: Vec<u16> = open
        .iter()
        .filter(|(_, s)| holders(s).is_empty() && s.iter().any(|l| l.inode != 0))
        .map(|(port, _)| *port)
        .collect();
    let ports = count(open.len(), "port", "ports");
    let mut check = if !private.is_empty() {
        let names: Vec<String> = private.iter().map(|(_, name)| (*name).to_owned()).collect();
        let mut c = Check::new(
            Kind::Ports,
            State::Look,
            format!("Other computers can reach {}", listed(&names)),
        )
        .say(
            "If only this computer uses it, set the address it listens on to 127.0.0.1 in its own settings, then \
             restart it.",
        );
        if private
            .iter()
            .any(|(port, _)| holders(&open[port]).iter().any(|n| n == "docker-proxy"))
        {
            let port = private[0].0;
            c = c.say(format!(
                "In a container, publish the port as 127.0.0.1:{port}:{port}. Docker opens published ports past ufw."
            ));
        }
        c.print = private.iter().map(|(p, _)| p.to_string()).collect::<Vec<_>>().join(" ");
        c.note("Named by the port they usually use.")
    } else if !unnamed.is_empty() {
        let mut c = Check::new(
            Kind::Ports,
            State::Unknown,
            format!("{ports} open; not every program behind them is known"),
        )
        .say("Turn on sysman's helper in Settings to see the programs of other accounts, or run:")
        .run("sudo ss -tlpn");
        c.print = unnamed.iter().map(u16::to_string).collect::<Vec<_>>().join(" ");
        c
    } else if open.is_empty() {
        Check::new(
            Kind::Ports,
            State::Fine,
            "No program accepts connections from other computers",
        )
    } else {
        let mut names: Vec<String> = open.values().flat_map(|s| holders(s)).collect();
        names.sort();
        names.dedup();
        let names = if names.is_empty() {
            "the kernel".to_owned()
        } else {
            listed(&names)
        };
        Check::new(Kind::Ports, State::Fine, format!("{ports} open, by {names}")).note(
            "None of these is a service that is usually kept to its own computer. Whether you want each of them is \
             for you to say.",
        )
    };
    let named = |port: &u16| private.iter().any(|(p, _)| p == port);
    let (first, rest): (Vec<_>, Vec<_>) = open.iter().partition(|(port, _)| named(port));
    for (port, sockets) in first.into_iter().chain(rest) {
        check = check.fact(format!("Port {port}"), describe(sockets));
    }
    let local: BTreeSet<u16> = all
        .listeners
        .iter()
        .filter(|l| is_tcp(l.protocol) && !open.contains_key(&l.port))
        .map(|l| l.port)
        .collect();
    if !local.is_empty() {
        let n = count(local.len(), "port", "ports");
        check = check.fact("Only here", format!("{n} for this computer alone"));
    }
    if !open.is_empty() {
        check = check.note("A firewall may still keep other computers away from these ports.");
    }
    check.note("UDP is not judged, since programs also open it to ask questions of their own.")
}

pub(super) fn started(us: u64) -> String {
    clock((us / SECOND) as f64, "%-d %b %H:%M")
}
