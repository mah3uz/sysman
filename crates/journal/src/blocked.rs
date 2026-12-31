//! What AppArmor, SELinux and netfilter said they stopped. Only the kernel's and the audit daemon's lines count.

use std::net::IpAddr;

use crate::entry::Entry;

const LINE_BYTES: usize = 16 * 1024;
const AUDIT_TYPES: &[&str] = &["AVC ", "USER_AVC ", "APPARMOR"];
const AUDIT_DAEMON: &[&str] = &["auditd", "audispd", "audisp-syslog"];
const BLOCKING: &[&str] = &["drop", "reject", "block", "deny", "denied"];
/// The audit keys whose text is written as hex when it holds a space, a quote or a control character.
const HEX_KEYS: &[&str] = &["name", "comm", "exe", "path", "profile", "label", "proctitle"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Verdict {
    Blocked,
    /// Complain or permissive mode: noted and let through.
    WouldBlock,
    /// A firewall line whose prefix does not say that it kept the packet out.
    Logged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Way {
    In,
    Out,
    Through,
}

/// Texts are as logged, so whoever shows them has to clean them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppArmor {
    pub profile: String,
    pub program: Option<String>,
    pub operation: String,
    pub name: Option<String>,
    pub capability: Option<String>,
    pub family: Option<String>,
    pub sock_type: Option<String>,
    pub requested: Option<String>,
    pub denied: Option<String>,
    pub peer: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeLinux {
    pub program: Option<String>,
    pub permission: String,
    pub source: String,
    pub target: String,
    pub class: String,
    pub name: Option<String>,
    /// The port of `name_connect` and `name_bind`.
    pub port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub prefix: String,
    pub way: Way,
    pub proto: String,
    pub src: IpAddr,
    pub dst: IpAddr,
    pub dpt: Option<u16>,
    /// A TCP packet that opens no connection, such as a late one of a connection that has ended.
    pub stray: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    AppArmor(AppArmor),
    SeLinux(SeLinux),
    Packet(Packet),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop {
    pub verdict: Verdict,
    pub what: What,
    /// The audit record's number within its boot: the same record can arrive as a kernel and as an audit line.
    pub serial: Option<u64>,
}

pub fn stop(e: &Entry) -> Option<Stop> {
    let line = e.message();
    let line = &line[..line.floor_char_boundary(LINE_BYTES)];
    match e.get("_TRANSPORT")? {
        // journald gives lines written to /dev/kmsg by a program another facility
        "kernel" if e.get("SYSLOG_FACILITY").is_none_or(|f| f == "0") => {
            if line.starts_with("audit: type=") {
                audit(e, line)
            } else {
                packet(line)
            }
        }
        "audit" if AUDIT_TYPES.iter().any(|t| line.starts_with(t)) => audit(e, line),
        "syslog" | "journal"
            if e.get("_UID") == Some("0")
                && e.get("_COMM").is_some_and(|c| AUDIT_DAEMON.contains(&c))
                && ["type=AVC ", "type=USER_AVC "].iter().any(|t| line.contains(t)) =>
        {
            audit(e, line)
        }
        _ => None,
    }
}

fn serial(e: &Entry, line: &str) -> Option<u64> {
    let stamped = line.split_once("audit(").and_then(|(_, rest)| {
        let (stamp, _) = rest.split_once(')')?;
        stamp.rsplit_once(':')?.1.parse().ok()
    });
    stamped.or_else(|| e.get("_AUDIT_ID")?.parse().ok())
}

fn unhex(value: &str) -> Option<String> {
    if !value.len().is_multiple_of(2) || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let digit = |b: u8| (b as char).to_digit(16).unwrap_or(0) as u8;
    let bytes: Vec<u8> = value
        .as_bytes()
        .chunks(2)
        .map(|p| digit(p[0]) << 4 | digit(p[1]))
        .collect();
    // proctitle parts its arguments with NUL
    Some(String::from_utf8_lossy(&bytes).replace('\0', " "))
}

/// `key=value` pairs; a quoted value is one piece whatever it holds.
struct Pairs<'a>(&'a str);

impl<'a> Iterator for Pairs<'a> {
    type Item = (&'a str, String);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let text = self.0.trim_start();
            if text.is_empty() {
                return None;
            }
            let end = text.find([' ', '=']).unwrap_or(text.len());
            if !text[end..].starts_with('=') {
                self.0 = &text[end..];
                continue;
            }
            let (key, rest) = (&text[..end], &text[end + 1..]);
            let (value, rest) = match rest.strip_prefix('"') {
                Some(quoted) => {
                    let (value, rest) = quoted.split_once('"').unwrap_or((quoted, ""));
                    (value.to_owned(), rest)
                }
                None => {
                    let (value, rest) = rest.split_once(' ').unwrap_or((rest, ""));
                    let value = value.trim_end_matches('\'');
                    let decoded = HEX_KEYS.contains(&key).then(|| unhex(value)).flatten();
                    (decoded.unwrap_or_else(|| value.to_owned()), rest)
                }
            };
            self.0 = rest;
            return Some((key, value));
        }
    }
}

fn audit(e: &Entry, line: &str) -> Option<Stop> {
    let serial = serial(e, line);
    let found = |verdict, what| Some(Stop { verdict, what, serial });
    if let Some(at) = line.find("apparmor=\"") {
        let (verdict, what) = apparmor(&line[at..])?;
        return found(verdict, What::AppArmor(what));
    }
    let (_, rest) = line.split_once("avc:")?;
    let (verdict, what) = selinux(rest.trim_start())?;
    found(verdict, What::SeLinux(what))
}

fn apparmor(text: &str) -> Option<(Verdict, AppArmor)> {
    let mut out = AppArmor::default();
    let (mut verdict, mut label) = (None, None);
    for (key, value) in Pairs(text) {
        let some = |v: String| (!v.is_empty()).then_some(v);
        match key {
            "apparmor" => {
                verdict = match value.as_str() {
                    "DENIED" => Some(Verdict::Blocked),
                    "ALLOWED" => Some(Verdict::WouldBlock),
                    _ => None,
                }
            }
            "operation" => out.operation = value,
            "profile" => out.profile = value,
            "label" => label = some(value),
            "comm" => out.program = some(value),
            "name" => out.name = some(value),
            "capname" => out.capability = some(value),
            "family" => out.family = some(value),
            "sock_type" => out.sock_type = some(value),
            "requested_mask" | "requested" => out.requested = some(value),
            "denied_mask" | "denied" => out.denied = some(value),
            "peer" => out.peer = some(value),
            "member" if out.operation.starts_with("dbus") => out.peer = some(value),
            "mask" if out.operation.starts_with("dbus") => out.requested = some(value),
            _ => {}
        }
    }
    if out.profile.is_empty() {
        out.profile = label?;
    }
    Some((verdict?, out))
}

/// `u:r:httpd_t:s0` is the type `httpd_t`.
fn kind_of(context: &str) -> &str {
    context.split(':').nth(2).unwrap_or(context)
}

fn selinux(text: &str) -> Option<(Verdict, SeLinux)> {
    let rest = text.strip_prefix("denied")?.trim_start().strip_prefix('{')?;
    let (permissions, rest) = rest.split_once('}')?;
    let mut out = SeLinux {
        permission: permissions.split_whitespace().next()?.to_owned(),
        ..SeLinux::default()
    };
    let mut verdict = Verdict::Blocked;
    let (mut path, mut dest, mut src) = (None, None, None);
    for (key, value) in Pairs(rest) {
        match key {
            "comm" => out.program = Some(value),
            "scontext" => out.source = value,
            "tcontext" => out.target = value,
            "tclass" => out.class = value,
            "name" => out.name = Some(value),
            "path" => path = Some(value),
            "dest" => dest = value.parse().ok(),
            "src" => src = value.parse().ok(),
            "permissive" if value == "1" => verdict = Verdict::WouldBlock,
            _ => {}
        }
    }
    if out.source.is_empty() || out.class.is_empty() {
        return None;
    }
    out.name = path.or(out.name.take());
    out.port = match out.permission.as_str() {
        "name_connect" => dest,
        "name_bind" => src,
        _ => None,
    };
    Some((verdict, out))
}

impl SeLinux {
    pub fn source_type(&self) -> &str {
        kind_of(&self.source)
    }

    pub fn target_type(&self) -> &str {
        kind_of(&self.target)
    }
}

/// netfilter's log format, whatever the tool that made the rule put before it.
fn packet(line: &str) -> Option<Stop> {
    let at = line.find("IN=")?;
    let (prefix, rest) = line.split_at(at);
    if ![" OUT=", " SRC=", " DST=", " LEN=", " PROTO="]
        .iter()
        .all(|k| rest.contains(k))
    {
        return None;
    }
    // the first of each: an ICMP error repeats them for the packet it is about
    let get = |key: &str| {
        rest.split(' ')
            .find_map(|w| w.trim_start_matches('[').strip_prefix(key)?.strip_prefix('='))
    };
    let way = match (get("IN")?.is_empty(), get("OUT")?.is_empty()) {
        (false, false) => Way::Through,
        (true, false) => Way::Out,
        _ => Way::In,
    };
    let outer = rest.split_once('[').map_or(rest, |(outer, _)| outer);
    let flag = |name: &str| outer.split(' ').any(|w| w == name);
    let proto = get("PROTO")?.to_owned();
    let lower = prefix.to_ascii_lowercase();
    let what = Packet {
        stray: proto == "TCP" && (flag("ACK") || flag("FIN") || flag("RST")),
        prefix: prefix.trim().to_owned(),
        way,
        src: get("SRC")?.parse().ok()?,
        dst: get("DST")?.parse().ok()?,
        dpt: get("DPT").and_then(|p| p.parse().ok()),
        proto,
    };
    Some(Stop {
        verdict: match BLOCKING.iter().any(|w| lower.contains(w)) {
            true => Verdict::Blocked,
            false => Verdict::Logged,
        },
        what: What::Packet(what),
        serial: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(fields: &[(&str, &str)]) -> Entry {
        let mut e = Entry::default();
        for (k, v) in fields {
            e.fields.insert((*k).into(), (*v).into());
        }
        e
    }

    fn kernel(line: &str) -> Option<Stop> {
        stop(&entry(&[
            ("_TRANSPORT", "kernel"),
            ("SYSLOG_FACILITY", "0"),
            ("MESSAGE", line),
        ]))
    }

    fn audited(line: &str) -> Option<Stop> {
        stop(&entry(&[
            ("_TRANSPORT", "audit"),
            ("_AUDIT_ID", "7"),
            ("MESSAGE", line),
        ]))
    }

    fn armor(s: Option<Stop>) -> (Verdict, AppArmor) {
        match s.expect("a stop") {
            Stop {
                verdict,
                what: What::AppArmor(a),
                ..
            } => (verdict, a),
            other => panic!("{other:?}"),
        }
    }

    fn se(s: Option<Stop>) -> (Verdict, SeLinux) {
        match s.expect("a stop") {
            Stop {
                verdict,
                what: What::SeLinux(a),
                ..
            } => (verdict, a),
            other => panic!("{other:?}"),
        }
    }

    fn pkt(line: &str) -> (Verdict, Packet) {
        match kernel(line).expect(line) {
            Stop {
                verdict,
                what: What::Packet(p),
                ..
            } => (verdict, p),
            other => panic!("{other:?}"),
        }
    }

    // Ubuntu, Debian and openSUSE write these; a wrong verb or mode here misleads about what broke
    #[test]
    fn apparmor_lines_from_both_transports_tell_the_same_and_complain_mode_is_no_block() {
        let body = r#"apparmor="DENIED" operation="open" class="file" profile="/usr/sbin/cupsd" name="/etc/shadow" pid=812 comm="cupsd" requested_mask="r" denied_mask="r" fsuid=0 ouid=0"#;
        let (v, a) = armor(kernel(&format!("audit: type=1400 audit(1735600000.123:91): {body}")));
        assert_eq!(v, Verdict::Blocked);
        assert_eq!(
            (a.profile.as_str(), a.program.as_deref(), a.name.as_deref()),
            ("/usr/sbin/cupsd", Some("cupsd"), Some("/etc/shadow"))
        );
        assert_eq!(a.denied.as_deref(), Some("r"));
        assert_eq!(armor(audited(&format!("AVC {body}"))), (v, a));

        let complain = body.replace("DENIED", "ALLOWED");
        assert_eq!(
            armor(audited(&format!("AVC {complain}"))).0,
            Verdict::WouldBlock,
            "complain mode lets it through"
        );
        let status = r#"AVC apparmor="STATUS" operation="profile_load" profile="unconfined" name="x""#;
        assert_eq!(audited(status), None);
    }

    // Ubuntu 24.04's commonest denials carry no file name, and D-Bus ones come from dbus-daemon
    #[test]
    fn apparmor_capability_userns_network_and_dbus_denials_are_read() {
        let cap = r#"audit: type=1400 audit(1.2:3): apparmor="DENIED" operation="capable" class="cap" profile="unprivileged_userns" pid=4 comm="bwrap" capability=12  capname="net_admin""#;
        assert_eq!(armor(kernel(cap)).1.capability.as_deref(), Some("net_admin"));
        let net = r#"AVC apparmor="DENIED" operation="create" class="net" profile="snap.vlc.vlc" comm="vlc" family="inet" sock_type="stream" protocol=6 requested_mask="create" denied_mask="create""#;
        let a = armor(audited(net)).1;
        assert_eq!(
            (a.family.as_deref(), a.sock_type.as_deref()),
            (Some("inet"), Some("stream"))
        );
        let dbus = r#"USER_AVC pid=700 uid=103 auid=4294967295 ses=4294967295 msg='apparmor="DENIED" operation="dbus_method_call"  bus="system" path="/org/freedesktop/UPower" interface="org.freedesktop.DBus.Properties" member="GetAll" mask="send" name="org.freedesktop.UPower" pid=900 label="snap.firefox.firefox" peer_label="unconfined"  exe="/usr/bin/dbus-daemon" sauid=103 hostname=? addr=? terminal=?'"#;
        let a = armor(audited(dbus)).1;
        assert_eq!(
            (a.profile.as_str(), a.peer.as_deref()),
            ("snap.firefox.firefox", Some("GetAll"))
        );
    }

    // a file name with a space arrives as hex, and shown raw nobody could tell which file it is
    #[test]
    fn hex_encoded_names_are_decoded_and_quoted_text_is_left_alone() {
        let line = "AVC apparmor=\"DENIED\" operation=\"open\" profile=\"firefox\" name=2F686F6D652F616C65782F4D7920446F63 comm=576562 436F6E denied_mask=\"r\"";
        let a = armor(audited(line)).1;
        assert_eq!(a.name.as_deref(), Some("/home/alex/My Doc"));
        assert_eq!(a.program.as_deref(), Some("Web"));
        let quoted = r#"AVC apparmor="DENIED" operation="open" profile="p" name="CAFE" comm="x""#;
        assert_eq!(armor(audited(quoted)).1.name.as_deref(), Some("CAFE"));
    }

    // Fedora, RHEL and openSUSE Tumbleweed
    #[test]
    fn selinux_denials_give_domain_port_and_mode() {
        let line = r#"audit: type=1400 audit(1735600001.456:512): avc:  denied  { name_connect } for  pid=1201 comm="httpd" dest=8080 scontext=system_u:system_r:httpd_t:s0 tcontext=system_u:object_r:http_cache_port_t:s0 tclass=tcp_socket permissive=0"#;
        let (v, a) = se(kernel(line));
        assert_eq!(v, Verdict::Blocked);
        assert_eq!(
            (a.source_type(), a.program.as_deref(), a.port),
            ("httpd_t", Some("httpd"), Some(8080))
        );
        assert_eq!(
            (a.permission.as_str(), a.class.as_str(), a.target_type()),
            ("name_connect", "tcp_socket", "http_cache_port_t")
        );

        let file = r#"AVC avc:  denied  { read open } for  pid=9 comm="nginx" path="/srv/site/index.html" dev="dm-0" ino=5 scontext=system_u:system_r:httpd_t:s0 tcontext=unconfined_u:object_r:user_home_t:s0 tclass=file permissive=1"#;
        let (v, a) = se(audited(file));
        assert_eq!(v, Verdict::WouldBlock, "permissive mode lets it through");
        assert_eq!(
            (a.permission.as_str(), a.name.as_deref()),
            ("read", Some("/srv/site/index.html"))
        );

        let bus = r#"USER_AVC pid=1 uid=81 msg='avc:  denied  { send_msg } for msgtype=method_return dest=:1.5 spid=1 tpid=2 scontext=system_u:system_r:abrt_t:s0 tcontext=system_u:system_r:init_t:s0 tclass=dbus permissive=0  exe="/usr/bin/dbus-broker" sauid=81 hostname=? addr=? terminal=?'"#;
        assert_eq!(se(audited(bus)).1.source_type(), "abrt_t");
    }

    // the same record reaches journald twice when the audit socket is on and no auditd runs
    #[test]
    fn both_transports_name_the_same_record_by_its_number() {
        let body = r#"apparmor="DENIED" operation="open" profile="p" name="/x""#;
        let printed = kernel(&format!("audit: type=1400 audit(1.000:7): {body}")).unwrap();
        assert_eq!(printed.serial, audited(&format!("AVC {body}")).unwrap().serial);
    }

    #[test]
    fn firewall_lines_of_ufw_firewalld_nftables_iptables_and_suse_are_read() {
        let ufw = "[UFW BLOCK] IN=enp3s0 OUT= MAC=aa:bb SRC=203.0.113.9 DST=192.0.2.1 LEN=60 TOS=0x00 PREC=0x00 TTL=51 ID=1 DF PROTO=TCP SPT=40000 DPT=22 WINDOW=64240 RES=0x00 SYN URGP=0 ";
        let (v, p) = pkt(ufw);
        assert_eq!(
            (v, p.way, p.proto.as_str(), p.dpt, p.stray),
            (Verdict::Blocked, Way::In, "TCP", Some(22), false)
        );
        for prefix in [
            "filter_IN_public_REJECT: ",
            "FINAL_REJECT: ",
            "STATE_INVALID_DROP: ",
            "nft-drop: ",
            "IPTables-Dropped: ",
            "SFW2-INext-DROP-DEFLT ",
            "denied ",
        ] {
            assert_eq!(
                pkt(&ufw.replace("[UFW BLOCK] ", prefix)).0,
                Verdict::Blocked,
                "{prefix}"
            );
        }
        for prefix in ["[UFW ALLOW] ", "[UFW AUDIT] ", "incoming: ", ""] {
            assert_eq!(pkt(&ufw.replace("[UFW BLOCK] ", prefix)).0, Verdict::Logged, "{prefix}");
        }
        let out = "[UFW BLOCK] IN= OUT=wlan0 SRC=2001:db8::1 DST=2001:db8::2 LEN=80 TC=0 HOPLIMIT=64 FLOWLBL=0 PROTO=UDP SPT=5000 DPT=53 LEN=40 ";
        assert_eq!(pkt(out).1.way, Way::Out);
        let docker =
            "drop: IN=docker0 OUT=eth0 SRC=172.17.0.2 DST=192.0.2.7 LEN=60 PROTO=ICMP TYPE=8 CODE=0 ID=1 SEQ=1 ";
        assert_eq!((pkt(docker).1.way, pkt(docker).1.dpt), (Way::Through, None));
        let late = "[UFW BLOCK] IN=eth0 OUT= MAC=aa SRC=198.51.100.4 DST=192.0.2.1 LEN=52 PROTO=TCP SPT=443 DPT=51234 WINDOW=0 RES=0x00 ACK FIN URGP=0 ";
        assert!(
            pkt(late).1.stray,
            "a late packet is no try to reach a port of this computer"
        );
        let unreachable = "[UFW BLOCK] IN=eth0 OUT= SRC=198.51.100.4 DST=192.0.2.1 LEN=88 PROTO=ICMP TYPE=3 CODE=3 [SRC=192.0.2.1 DST=198.51.100.4 LEN=60 PROTO=UDP SPT=1 DPT=2 LEN=40 ] ";
        assert_eq!(pkt(unreachable).1.proto, "ICMP");
        assert_eq!(kernel("usb 1-1: Product: IN=1 SRC=me"), None);
    }

    // any program can write these texts to the journal; believing them would let it invent blocks
    #[test]
    fn a_line_from_an_ordinary_program_is_not_believed() {
        let armor = r#"audit: type=1400 audit(1.2:3): apparmor="DENIED" operation="open" profile="p" name="/x""#;
        let wall = "[UFW BLOCK] IN=eth0 OUT= SRC=203.0.113.9 DST=192.0.2.1 LEN=60 PROTO=TCP SPT=1 DPT=22 ";
        for line in [armor, wall, &format!("type=AVC msg={armor}")] {
            for transport in ["syslog", "journal", "stdout"] {
                let forged = entry(&[
                    ("_TRANSPORT", transport),
                    ("_UID", "1000"),
                    ("_COMM", "auditd"),
                    ("SYSLOG_IDENTIFIER", "kernel"),
                    ("MESSAGE", line),
                ]);
                assert_eq!(stop(&forged), None, "{transport}: {line}");
            }
        }
        let kmsg = entry(&[("_TRANSPORT", "kernel"), ("SYSLOG_FACILITY", "1"), ("MESSAGE", wall)]);
        assert_eq!(stop(&kmsg), None, "written to /dev/kmsg, not by the kernel");
        let daemon = entry(&[
            ("_TRANSPORT", "syslog"),
            ("_UID", "0"),
            ("_COMM", "audisp-syslog"),
            ("MESSAGE", &format!("type=AVC msg={armor}")),
        ]);
        assert!(stop(&daemon).is_some(), "the audit daemon's own lines count");
    }
}
