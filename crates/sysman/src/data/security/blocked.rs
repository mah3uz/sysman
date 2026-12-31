use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::net::IpAddr;
use std::path::Path;

use anyhow::Result;
use journal::Entry;
use journal::blocked::{AppArmor, Packet, SeLinux, Verdict, Way, What, stop};
use journal::reader::Filter;

use super::digest::{shown, text};
use super::{Field, Group, Outcome, Part, Scope, Short, Span, Text, Time};
use crate::data::checks::Guards;
use crate::data::connections::network;

pub const FIELDS: &[&str] = &[
    "MESSAGE",
    "SYSLOG_FACILITY",
    "_TRANSPORT",
    "_AUDIT_ID",
    "_BOOT_ID",
    "_COMM",
    "_UID",
];
pub const APPARMOR: &str = "AppArmor";
pub const SELINUX: &str = "SELinux";
pub const FIREWALL: &str = "Firewall";
pub const STRAY: &str = "stray TCP packets";
pub const OTHERS: &str = "other addresses";
pub const SENDERS_MOST: usize = 1000;
const CAUSES_MOST: usize = 5000;
const NAME_CHARS: usize = 96;
const PATH_CHARS: usize = 240;
const LINE_CHARS: usize = 1000;

/// What was looked at for the blocked list, and what could have stopped anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Looked {
    pub lines: u64,
    pub from_us: u64,
    pub short: Option<Short>,
    /// Stops of causes past the most that are listed.
    pub left_out: u64,
    pub guards: Guards,
}

pub fn filter(scope: &Scope) -> Filter {
    let filter = match &scope.span {
        Span::Boot(id) => Filter::default().any([("_BOOT_ID", id.as_str())]),
        Span::Range { .. } => Filter::default(),
    };
    filter.any([
        ("_TRANSPORT", "kernel"),
        ("_TRANSPORT", "audit"),
        ("_COMM", "audisp-syslog"),
    ])
}

struct Cause {
    values: Vec<(Field, Text)>,
    /// The other side of a packet, which does not make a cause of its own.
    other: Option<(Field, IpAddr)>,
    query: Vec<String>,
}

fn put(values: &mut Vec<(Field, Text)>, field: Field, value: Option<&str>, most: usize) {
    values.extend(value.and_then(|v| shown(v, most)).map(|v| (field, v)));
}

/// Each process has a folder of its own under /proc, which would make one cause many.
fn any_process(path: &str) -> String {
    match path.strip_prefix("/proc/").and_then(|rest| rest.split_once('/')) {
        Some((pid, rest)) if pid.bytes().all(|b| b.is_ascii_digit()) => format!("/proc/*/{rest}"),
        _ => path.to_owned(),
    }
}

fn apparmor_wanted(a: &AppArmor) -> String {
    let name = a.name.as_deref().map(any_process);
    let name = name.as_deref();
    let peer = a.peer.as_deref();
    if let Some(cap) = &a.capability {
        return format!("using the capability {cap}");
    }
    if let Some(family) = &a.family {
        let kind = a.sock_type.as_deref().map_or(String::new(), |k| format!(" {k}"));
        return format!("using the network ({family}{kind})");
    }
    match a.operation.as_str() {
        "ptrace" => return format!("tracing {}", peer.unwrap_or("another program")),
        "signal" => return format!("sending a signal to {}", peer.unwrap_or("another program")),
        "userns_create" => return "creating a user namespace".into(),
        op if op.starts_with("dbus") => {
            let to = name.unwrap_or("another program");
            return match peer {
                Some(member) => format!("calling {member} of {to} over D-Bus"),
                None => format!("using {to} over D-Bus"),
            };
        }
        _ => {}
    }
    let mask = a.denied.as_deref().or(a.requested.as_deref()).unwrap_or_default();
    let verbs = [
        ('x', "running"),
        ('c', "creating"),
        ('d', "deleting"),
        ('w', "writing"),
        ('a', "adding to"),
        ('r', "reading"),
        ('k', "locking"),
        ('l', "linking"),
        ('m', "loading as code"),
    ];
    let verb = verbs.iter().find(|(c, _)| mask.contains(*c)).map(|(_, v)| *v);
    match (a.operation.as_str(), verb, name) {
        ("mount" | "umount", _, Some(name)) => format!("mounting or unmounting {name}"),
        (_, Some(verb), Some(name)) => format!("{verb} {name}"),
        (op, _, Some(name)) => format!("doing {op} on {name}"),
        (op, ..) => format!("doing {op}"),
    }
}

fn selinux_wanted(s: &SeLinux) -> String {
    let name = s.name.as_deref().map(any_process);
    let thing = match (&name, s.class.as_str()) {
        (Some(name), _) => name.clone(),
        (None, class @ ("file" | "dir" | "lnk_file" | "sock_file" | "chr_file" | "blk_file" | "fifo_file")) => {
            let kind = if class == "dir" { "a folder" } else { "a file" };
            format!("{kind} labelled {}", s.target_type())
        }
        (None, _) => s.target_type().to_owned(),
    };
    let port = s.port.map(|p| format!("port {p}"));
    match (s.permission.as_str(), port) {
        ("name_connect", Some(port)) => format!("connecting to {port}"),
        ("name_bind", Some(port)) => format!("listening on {port}"),
        _ if s.class.starts_with("capability") || s.class.starts_with("cap_userns") => {
            format!("using the capability {}", s.permission)
        }
        ("read", _) => format!("reading {thing}"),
        ("write", _) => format!("writing {thing}"),
        ("open", _) => format!("opening {thing}"),
        ("append", _) => format!("adding to {thing}"),
        ("create", _) => format!("creating {thing}"),
        ("unlink" | "rmdir", _) => format!("deleting {thing}"),
        ("execute" | "execute_no_trans", _) => format!("running {thing}"),
        ("getattr", _) => format!("looking at {thing}"),
        ("connectto", _) => format!("connecting to {thing}"),
        ("send_msg", _) => format!("sending a message to {}", s.target_type()),
        ("module_request", _) => "having a kernel module loaded".into(),
        (permission, _) => format!("using {permission} on {thing} ({})", s.class),
    }
}

/// Where the profile of this name is, under `root`.
fn profile_file(root: &Path, profile: &str) -> Option<String> {
    let name = profile.split("//").next()?.trim_start_matches('/').replace('/', ".");
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    ["etc/apparmor.d", "var/lib/snapd/apparmor/profiles"]
        .iter()
        .map(|dir| format!("{dir}/{name}"))
        .find(|path| root.join(path).is_file())
        .map(|path| format!("/{path}"))
}

fn apparmor(a: &AppArmor, verdict: Verdict, files: &mut HashMap<String, Option<String>>, root: &Path) -> Cause {
    let program = a.program.as_deref().unwrap_or(&a.profile);
    let mut values = vec![(Field::Guard, APPARMOR.into())];
    put(&mut values, Field::Program, Some(program), NAME_CHARS);
    put(&mut values, Field::Rule, Some(&a.profile), PATH_CHARS);
    put(&mut values, Field::Wanted, Some(&apparmor_wanted(a)), PATH_CHARS);
    put(&mut values, Field::Operation, Some(&a.operation), NAME_CHARS);
    let mask = a.denied.as_deref().map(|d| match a.requested.as_deref() {
        Some(r) if r != d => format!("asked {r}, denied {d}"),
        _ => d.to_owned(),
    });
    put(&mut values, Field::Mask, mask.as_deref(), NAME_CHARS);
    if files.len() < CAUSES_MOST || files.contains_key(&a.profile) {
        let file = files
            .entry(a.profile.clone())
            .or_insert_with(|| profile_file(root, &a.profile));
        put(&mut values, Field::RuleFile, file.as_deref(), PATH_CHARS);
    }
    let word = if verdict == Verdict::Blocked {
        "DENIED"
    } else {
        "ALLOWED"
    };
    let mut query = vec![text("apparmor="), text(word)];
    query.extend(shown(&a.profile, NAME_CHARS).map(|p| text(&p)));
    Cause {
        values,
        other: None,
        query,
    }
}

fn selinux(s: &SeLinux) -> Cause {
    let program = s.program.as_deref().unwrap_or(s.source_type());
    let mut values = vec![(Field::Guard, SELINUX.into())];
    put(&mut values, Field::Program, Some(program), NAME_CHARS);
    put(&mut values, Field::Rule, Some(s.source_type()), NAME_CHARS);
    put(&mut values, Field::Wanted, Some(&selinux_wanted(s)), PATH_CHARS);
    put(&mut values, Field::Object, Some(s.target_type()), NAME_CHARS);
    let operation = format!("{} on {}", s.permission, s.class);
    put(&mut values, Field::Operation, Some(&operation), NAME_CHARS);
    let mut query = vec![text("avc:")];
    query.extend(shown(s.source_type(), NAME_CHARS).map(|t| text(&t)));
    query.extend(shown(&s.permission, NAME_CHARS).map(|p| text(&p)));
    Cause {
        values,
        other: None,
        query,
    }
}

fn packet(p: &Packet) -> Cause {
    let port = p.dpt.map(|port| match p.proto.as_str() {
        "TCP" => format!("port {port}"),
        proto => format!("{proto} port {port}"),
    });
    let proto = match p.proto.as_str() {
        "ICMP" | "ICMPv6" => "ping or another ICMP message".to_owned(),
        "2" => "an IGMP message".to_owned(),
        proto => format!("protocol {proto}"),
    };
    let wanted = match (p.stray, p.way, port) {
        (true, ..) => STRAY.to_owned(),
        (_, Way::In, Some(port)) => format!("to reach {port}"),
        (_, Way::Out, Some(port)) => format!("by this computer to reach {port} elsewhere"),
        (_, Way::Through, Some(port)) => format!("to pass through to {port}"),
        (_, Way::In, None) => format!("to reach this computer with {proto}"),
        (_, Way::Out, None) => format!("by this computer to send {proto}"),
        (_, Way::Through, None) => format!("to pass {proto} through"),
    };
    let mut values = vec![(Field::Guard, FIREWALL.into())];
    put(&mut values, Field::Rule, Some(&p.prefix), NAME_CHARS);
    put(&mut values, Field::Wanted, Some(&wanted), NAME_CHARS);
    let other = match p.way {
        Way::Out => (Field::To, p.dst),
        _ => (Field::From, p.src),
    };
    let mut query = vec![text("IN="), text(&format!("PROTO={} ", p.proto))];
    query.extend(shown(&p.prefix, NAME_CHARS).map(|prefix| text(&prefix)));
    query.extend(p.dpt.filter(|_| !p.stray).map(|port| text(&format!("DPT={port} "))));
    Cause {
        values,
        other: Some(other),
        query,
    }
}

type Key = (Outcome, Vec<(Field, Text)>);

#[derive(Default)]
struct Shelf {
    groups: Vec<Group>,
    /// Per cause, the group of each other side.
    causes: HashMap<Key, HashMap<Option<Text>, usize>>,
    left_out: u64,
}

impl Shelf {
    fn add(&mut self, outcome: Outcome, mut cause: Cause, t_us: u64, raw: &str) {
        let key = (outcome, cause.values.clone());
        if self.causes.len() >= CAUSES_MOST && !self.causes.contains_key(&key) {
            self.left_out += 1;
            return;
        }
        let sides = self.causes.entry(key).or_default();
        let mut other = cause.other.map(|(field, ip)| (field, Text::from(ip.to_string()), ip));
        if let Some((_, name, _)) = &mut other
            && sides.len() >= SENDERS_MOST
            && !sides.contains_key(&Some(name.clone()))
        {
            *name = OTHERS.into();
        }
        let at = *sides
            .entry(other.as_ref().map(|(_, name, _)| name.clone()))
            .or_insert_with(|| {
                let mut network_of = None;
                if let Some((field, name, ip)) = other {
                    network_of = (field == Field::From && &*name != OTHERS).then(|| network(ip));
                    cause.values.push((field, name));
                }
                self.groups.push(Group {
                    part: Part::Blocked,
                    outcome,
                    network: network_of,
                    values: cause.values,
                    times: vec![],
                    query: cause.query.join(" "),
                    line: shown(&journal::redact::line(raw), LINE_CHARS),
                });
                self.groups.len() - 1
            });
        self.groups[at].times.push(Time { t_us, n: 1, wrong: 0 });
    }
}

/// `entries` come newest first, so that what does not fit is the oldest.
pub fn digest(entries: impl Iterator<Item = Result<Entry>>, root: &Path, most: usize) -> Result<(Vec<Group>, Looked)> {
    let mut looked = Looked::default();
    let mut shelf = Shelf::default();
    let mut files = HashMap::new();
    let mut seen: HashSet<(u64, u64)> = HashSet::new();
    let mut events = 0;
    for e in entries {
        let e = e?;
        if events == most {
            looked.short = Some(Short::TooMany);
            break;
        }
        looked.lines += 1;
        looked.from_us = e.t_us;
        let Some(found) = stop(&e) else { continue };
        if let Some(serial) = found.serial {
            let mut boot = DefaultHasher::new();
            e.get("_BOOT_ID").hash(&mut boot);
            if !seen.insert((boot.finish(), serial)) {
                continue;
            }
        }
        events += 1;
        let cause = match &found.what {
            What::AppArmor(a) => apparmor(a, found.verdict, &mut files, root),
            What::SeLinux(s) => selinux(s),
            What::Packet(p) => packet(p),
        };
        let outcome = match found.verdict {
            Verdict::Blocked => Outcome::Refused,
            Verdict::WouldBlock => Outcome::Changed,
            Verdict::Logged => Outcome::Failed,
        };
        shelf.add(outcome, cause, e.t_us, e.message());
    }
    looked.left_out = shelf.left_out;
    let mut groups = shelf.groups;
    for g in &mut groups {
        g.times.reverse();
    }
    Ok((groups, looked))
}

#[cfg(test)]
mod tests {
    use jiff::tz::TimeZone;

    use super::*;
    use crate::data::logs::Query;

    fn entry(t_us: u64, transport: &str, message: &str) -> Entry {
        let mut e = Entry {
            t_us,
            ..Entry::default()
        };
        for (k, v) in [("_TRANSPORT", transport), ("MESSAGE", message), ("_BOOT_ID", "b1")] {
            e.fields.insert(k.into(), v.into());
        }
        e
    }

    fn read(entries: Vec<Entry>, most: usize) -> (Vec<Group>, Looked) {
        digest(entries.into_iter().map(Ok), Path::new("/nowhere"), most).unwrap()
    }

    fn packet_from(t: u64, src: &str, port: u16) -> Entry {
        let line =
            format!("[UFW BLOCK] IN=eth0 OUT= SRC={src} DST=192.0.2.1 LEN=60 PROTO=TCP SPT=4000 DPT={port} SYN ");
        entry(t, "kernel", &line)
    }

    fn get(g: &Group, f: Field) -> &str {
        g.get(f).map_or("", |v| v)
    }

    // journald gets the same record from the kernel and from the audit socket; counted twice the numbers lie
    #[test]
    fn one_record_in_both_transports_counts_once() {
        let body = r#"apparmor="DENIED" operation="open" profile="p" name="/x" comm="p" denied_mask="r""#;
        let mut lines = vec![
            entry(3, "kernel", &format!("audit: type=1400 audit(1.000:7): {body}")),
            entry(3, "audit", &format!("AVC {body}")),
            entry(2, "audit", &format!("AVC {body}")),
        ];
        lines[1].fields.insert("_AUDIT_ID".into(), "7".into());
        lines[2].fields.insert("_AUDIT_ID".into(), "6".into());
        let (groups, _) = read(lines, usize::MAX);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].times.len(), 2, "two records, not three lines");
    }

    // "Show in Logs" that finds nothing leaves a person without the line the row is about
    #[test]
    fn the_question_put_to_logs_is_words_its_line_holds() {
        let lines = [
            (
                "audit",
                r#"AVC apparmor="DENIED" operation="open" profile="p" name="/x" denied_mask="r""#,
            ),
            (
                "audit",
                r#"AVC avc:  denied  { read } for  pid=1 comm="a" scontext=u:r:a_t:s0 tcontext=u:o:b_t:s0 tclass=file"#,
            ),
            (
                "kernel",
                "[UFW BLOCK] IN=eth0 OUT= SRC=203.0.113.1 DST=192.0.2.1 LEN=60 PROTO=TCP SPT=1 DPT=22 SYN ",
            ),
        ];
        for (transport, line) in lines {
            let (groups, _) = read(vec![entry(1, transport, line)], usize::MAX);
            let query = Query::parse(&groups[0].query, 1, &TimeZone::UTC);
            assert!(query.problems.is_empty(), "{}", groups[0].query);
            assert!(!query.only.text.is_empty());
            for word in &query.only.text {
                assert!(line.contains(word.as_str()), "{word:?} is not in {line}");
            }
        }
    }

    // one row for one cause: the pid in a path or a second try must not make another
    #[test]
    fn a_cause_is_the_program_the_rule_and_what_it_wanted() {
        let denied = |pid: u32, name: &str| {
            let line =
                format!(r#"AVC apparmor="DENIED" operation="open" profile="p" name="{name}" comm="p" denied_mask="r""#);
            entry(u64::from(pid), "audit", &line)
        };
        let lines = vec![
            denied(3, "/proc/30/maps"),
            denied(2, "/proc/20/maps"),
            denied(1, "/etc/x"),
        ];
        let (groups, _) = read(lines, usize::MAX);
        let wanted: Vec<_> = groups.iter().map(|g| (get(g, Field::Wanted), g.times.len())).collect();
        assert_eq!(wanted, [("reading /proc/*/maps", 2), ("reading /etc/x", 1)]);
    }

    // a flood must cost bounded memory and say that it was cut
    #[test]
    fn a_flood_is_cut_and_its_senders_are_bounded() {
        let flood = |n: u32| {
            (0..n)
                .map(|i| packet_from(u64::from(n - i), &format!("10.{}.{}.1", i / 250, i % 250), 22))
                .collect::<Vec<_>>()
        };
        let (groups, looked) = read(flood(3000), 2500);
        assert_eq!(looked.short, Some(Short::TooMany));
        assert_eq!(looked.from_us, 501, "the newest are kept");
        assert_eq!(groups.len(), SENDERS_MOST + 1);
        let others = groups.iter().find(|g| get(g, Field::From) == OTHERS).unwrap();
        assert_eq!(others.times.len(), 2500 - SENDERS_MOST);

        let ports = (0..CAUSES_MOST as u64 + 10)
            .map(|i| packet_from(i, "203.0.113.1", i as u16))
            .collect();
        let (groups, looked) = read(ports, usize::MAX);
        assert_eq!((groups.len(), looked.left_out), (CAUSES_MOST, 10));
    }

    // names in these lines are whatever a program chose: they must not reorder or break what is shown
    #[test]
    fn text_from_a_line_is_plain_and_bounded() {
        let long = "a".repeat(5000);
        let line = format!(
            "AVC apparmor=\"DENIED\" operation=\"open\" profile=\"p\" comm=\"e\u{202e}vil\u{7}\" name=\"/{long}\" denied_mask=\"r\""
        );
        let (groups, _) = read(vec![entry(1, "audit", &line)], usize::MAX);
        let g = &groups[0];
        let shown = g.values.iter().map(|(_, v)| &**v).chain(g.line.as_deref());
        for v in shown {
            assert!(!v.chars().any(|c| c.is_control() || c == '\u{202e}'), "{v:?}");
            assert!(v.chars().count() <= LINE_CHARS + 1);
        }
    }

    #[test]
    fn the_profile_file_is_found_and_a_log_cannot_name_a_path_outside_it() {
        let dir = std::env::temp_dir().join(format!("sysman-blocked-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("etc/apparmor.d")).unwrap();
        std::fs::write(dir.join("etc/apparmor.d/usr.sbin.cupsd"), "").unwrap();
        let found = |name| profile_file(&dir, name);
        assert_eq!(
            found("/usr/sbin/cupsd//child").as_deref(),
            Some("/etc/apparmor.d/usr.sbin.cupsd")
        );
        assert_eq!(found(".."), None);
        assert_eq!(found("/.."), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
