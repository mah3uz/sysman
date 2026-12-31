use std::net::Ipv4Addr;

use journal::Entry;

use super::sessions::Session;
use super::{Book, Names, SECOND, Scope, Span, blocked, digest, now_us};
use crate::data::checks::{Guard, Guards};

const MINUTE: u64 = 60 * SECOND;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;

fn chosen() -> Option<String> {
    let none = || cfg!(test).then(|| "server".to_owned());
    std::env::var("SYSMAN_DEV_SECURITY").ok().or_else(none)
}

pub fn names() -> Names {
    let people = [(0, "root"), (1000, "alex"), (1001, "sam"), (1002, "deploy")];
    Names::new(
        move |uid| people.iter().find(|(id, _)| *id == uid).map(|(_, n)| n.to_string()),
        move |name| people.iter().any(|(_, n)| *n == name),
    )
}

type Writer = &'static [(&'static str, &'static str)];

const SSHD: Writer = &[
    ("_UID", "0"),
    ("_EXE", "/usr/lib/ssh/sshd-session"),
    ("_COMM", "sshd-session"),
];
const SDDM: Writer = &[
    ("_UID", "0"),
    ("_EXE", "/usr/lib/sddm/sddm-helper"),
    ("_COMM", "sddm-helper"),
];
const LOCK: Writer = &[("_UID", "1000"), ("_EXE", "/usr/bin/swaylock"), ("_COMM", "swaylock")];
const SUDO: Writer = &[
    ("_UID", "1000"),
    ("_EXE", "/usr/bin/sudo"),
    ("_COMM", "sudo"),
    ("_AUDIT_LOGINUID", "1000"),
];
const SUDO_SAM: Writer = &[
    ("_UID", "1001"),
    ("_EXE", "/usr/bin/sudo"),
    ("_COMM", "sudo"),
    ("_AUDIT_LOGINUID", "1001"),
];
const USERADD: Writer = &[("_UID", "0"), ("_EXE", "/usr/bin/useradd"), ("_AUDIT_LOGINUID", "1000")];
const USERMOD: Writer = &[("_UID", "0"), ("_EXE", "/usr/bin/usermod"), ("_AUDIT_LOGINUID", "1000")];
const PASSWD: Writer = &[
    ("_UID", "1000"),
    ("_EXE", "/usr/bin/passwd"),
    ("_AUDIT_LOGINUID", "1000"),
];
const POLKIT: Writer = &[
    ("_UID", "102"),
    ("_SYSTEMD_UNIT", "polkit.service"),
    ("_COMM", "polkitd"),
];
const KEYRING: Writer = &[
    ("_UID", "1000"),
    ("_EXE", "/usr/bin/gnome-keyring-daemon"),
    ("_COMM", "gnome-keyring-d"),
    ("SYSLOG_IDENTIFIER", "gnome-keyring-daemon"),
];

#[derive(Default)]
struct Lines(Vec<Entry>);

impl Lines {
    fn at(&mut self, t_us: u64, writer: Writer, message: impl Into<String>) {
        let mut e = Entry {
            t_us,
            ..Entry::default()
        };
        for (k, v) in writer {
            e.fields.insert((*k).into(), (*v).into());
        }
        e.fields.insert("SYSLOG_FACILITY".into(), "10".into());
        e.fields.insert("MESSAGE".into(), message.into());
        self.0.push(e);
    }

    fn sudo(&mut self, t_us: u64, writer: Writer, who: &str, command: &str) {
        let line = format!("{who} : TTY=pts/1 ; PWD=/home/{who} ; USER=root ; COMMAND={command}");
        self.at(t_us, writer, line);
    }

    fn home(&mut self, now: u64) {
        const WRONG: &str =
            "authentication failure; logname=alex uid=1000 euid=0 tty=/dev/pts/1 ruser=alex rhost=  user=alex";
        for day in 0..6 {
            let start = now - day * DAY - 5 * HOUR - day * 17 * MINUTE;
            self.at(
                start,
                SDDM,
                "pam_unix(sddm:session): session opened for user alex(uid=1000) by (uid=0)",
            );
            self.at(
                start + SECOND,
                KEYRING,
                "couldn't access control socket: /run/user/1000/keyring/control",
            );
            self.sudo(start + HOUR, SUDO, "alex", "/usr/bin/pacman -Syu");
            self.at(
                start + 4 * HOUR,
                SDDM,
                "pam_unix(sddm:session): session closed for user alex",
            );
        }
        let local = "authentication failure; logname= uid=0 euid=0 tty=:0 ruser= rhost=  user=alex";
        for i in 0..3 {
            self.at(
                now - 5 * HOUR - MINUTE + i * 9 * SECOND,
                SDDM,
                format!("pam_unix(sddm:auth): {local}"),
            );
        }
        self.at(now - 2 * HOUR, LOCK, "pam_unix(swaylock:auth): authentication failure; logname=alex uid=1000 euid=1000 tty= ruser= rhost=  user=alex");
        self.at(now - 3 * HOUR, SUDO, format!("pam_unix(sudo:auth): {WRONG}"));
        self.sudo(
            now - 3 * HOUR + 6 * SECOND,
            SUDO,
            "alex",
            "/usr/bin/systemctl restart cups.service",
        );
        self.sudo(
            now - 26 * HOUR,
            SUDO,
            "alex",
            "/usr/bin/mount -t cifs //192.0.2.4/photos /mnt/photos -o username=alex,password=made-up-secret",
        );
        self.at(
            now - 50 * HOUR,
            PASSWD,
            "pam_unix(passwd:chauthtok): password changed for alex",
        );
        self.at(now - 49 * HOUR, POLKIT, "Operator of unix-session:2 FAILED to authenticate to gain authorization for action org.freedesktop.packagekit.system-update for unix-process:900:12 [/usr/bin/software-center --updates] (owned by unix-user:alex)");
    }

    fn server(&mut self, now: u64) {
        for i in 0..6200u64 {
            let ip = Ipv4Addr::new(203, 0, 113, (i * i % 251) as u8);
            let ip = if i % 3 == 0 {
                Ipv4Addr::new(198, 51, 100, (i * 7 % 241) as u8)
            } else {
                ip
            };
            let t = now - (i * 97 * SECOND) % (7 * DAY) - (i % 13) * SECOND;
            if i % 4 == 0 {
                self.at(
                    t,
                    SSHD,
                    format!("Failed password for root from {ip} port {} ssh2", 30000 + i),
                );
            } else {
                self.at(
                    t,
                    SSHD,
                    format!(
                        "Failed password for invalid user hunter{i} from {ip} port {} ssh2",
                        30000 + i
                    ),
                );
            }
            if i % 40 == 0 {
                self.at(
                    t + SECOND,
                    SSHD,
                    format!(
                        "drop connection #11 from [{ip}]:{} on [192.0.2.1]:22 past MaxStartups",
                        30000 + i
                    ),
                );
            }
        }
        for day in 0..7u64 {
            let t = now - day * DAY - 2 * HOUR;
            for run in 0..9 {
                let line = "Accepted publickey for deploy from 192.0.2.44 port 40022 ssh2: ED25519 SHA256:made-up";
                self.at(t - run * HOUR, SSHD, line);
            }
            self.at(
                t,
                SSHD,
                "Accepted publickey for alex from 192.168.1.20 port 50122 ssh2: ED25519 SHA256:made-up",
            );
            self.sudo(t + MINUTE, SUDO, "alex", "/usr/bin/apt-get upgrade");
            self.sudo(
                t + 2 * MINUTE,
                SUDO,
                "alex",
                "/usr/bin/journalctl -u nginx.service --since today --no-pager --output=short-iso-precise",
            );
        }
        for i in 0..3 {
            self.at(
                now - 5 * HOUR + i * 8 * SECOND,
                SSHD,
                "Failed password for sam from 2001:db8:4f:12::9a port 52110 ssh2",
            );
        }
        self.at(
            now - 5 * HOUR + MINUTE,
            SSHD,
            "Accepted password for sam from 2001:db8:4f:12::9a port 52110 ssh2",
        );
        self.at(
            now - 30 * HOUR,
            SSHD,
            "User sam from 198.51.100.77 not allowed because not listed in AllowUsers",
        );
        self.at(
            now - 4 * HOUR,
            SUDO_SAM,
            "sam : user NOT in sudoers ; TTY=pts/2 ; PWD=/home/sam ; USER=root ; COMMAND=/usr/bin/cat /etc/shadow",
        );
        self.at(
            now - 9 * HOUR,
            USERADD,
            "new user: name=deploy, UID=1002, GID=1002, home=/home/deploy, shell=/bin/bash, from=/dev/pts/1",
        );
        self.at(now - 9 * HOUR + MINUTE, USERMOD, "add 'sam' to group 'docker'");
        self.at(
            now - 9 * HOUR + 2 * MINUTE,
            USERMOD,
            "change user 'sam' shell from '/bin/bash' to '/usr/bin/zsh'",
        );
    }
}

pub fn book(scope: &Scope) -> Option<Book> {
    let which = chosen()?;
    let now = now_us();
    let mut lines = Lines::default();
    match which.as_str() {
        "server" => lines.server(now),
        "nothing" => {}
        _ => lines.home(now),
    }
    let from = match scope.span {
        Span::Range { from_us, .. } => from_us.max(now - 40 * DAY),
        Span::Boot(_) => now - 5 * HOUR - 10 * MINUTE,
    };
    lines.0.retain(|e| e.t_us >= from);
    lines.0.sort_by_key(|e| std::cmp::Reverse(e.t_us));
    let mut book = digest(lines.0.into_iter().map(Ok), &names(), usize::MAX).ok()?;
    (book.from_us, book.to_us) = (from, now);
    let mut stopped = stopped(&which, now);
    stopped.retain(|e| e.t_us >= from);
    stopped.sort_by_key(|e| std::cmp::Reverse(e.t_us));
    let root = std::path::Path::new("/nowhere");
    let (groups, mut looked) = blocked::digest(stopped.into_iter().map(Ok), root, usize::MAX).ok()?;
    (looked.from_us, looked.guards) = (from, guards(&which));
    book.groups.extend(groups);
    book.blocked = looked;
    Some(book)
}

fn guards(which: &str) -> Guards {
    let wall = |name, logging| Guard::On {
        name,
        logging: Some(logging),
    };
    match which {
        "nothing" => Guards {
            firewall: Guard::Off,
            ..Guards::default()
        },
        "nolog" => Guards {
            selinux: Some(true),
            firewall: wall("firewalld", false),
            ..Guards::default()
        },
        "server" => Guards {
            selinux: Some(true),
            firewall: wall("firewalld", true),
            auditd: true,
            ..Guards::default()
        },
        _ => Guards {
            apparmor: true,
            firewall: wall("ufw", true),
            ..Guards::default()
        },
    }
}

fn line(t_us: u64, transport: &str, message: String) -> Entry {
    let mut e = Entry {
        t_us,
        ..Entry::default()
    };
    e.fields.insert("_TRANSPORT".into(), transport.into());
    e.fields.insert("MESSAGE".into(), message);
    e
}

fn stopped(which: &str, now: u64) -> Vec<Entry> {
    let mut out = vec![];
    let mut audit = |t: u64, text: &str| out.push(line(t, "audit", format!("AVC {text}")));
    match which {
        "nothing" | "nolog" => return out,
        "server" => {
            for i in 0..14 {
                audit(
                    now - i * 3 * HOUR - MINUTE,
                    r#"avc:  denied  { name_connect } for  pid=1201 comm="httpd" dest=8080 scontext=system_u:system_r:httpd_t:s0 tcontext=system_u:object_r:http_cache_port_t:s0 tclass=tcp_socket permissive=0"#,
                );
            }
            for i in 0..3 {
                audit(
                    now - i * DAY - 2 * HOUR,
                    r#"avc:  denied  { read } for  pid=900 comm="nginx" name="index.html" dev="dm-0" ino=5 scontext=system_u:system_r:httpd_t:s0 tcontext=unconfined_u:object_r:user_home_t:s0 tclass=file permissive=0"#,
                );
            }
        }
        _ => {
            for i in 0..23 {
                audit(
                    now - i * 7 * MINUTE - HOUR,
                    r#"apparmor="DENIED" operation="open" class="file" profile="firefox" name="/etc/shadow" pid=4242 comm="firefox" requested_mask="r" denied_mask="r" fsuid=1000 ouid=0"#,
                );
            }
            for i in 0..4 {
                audit(
                    now - i * DAY - 3 * HOUR,
                    r#"apparmor="DENIED" operation="capable" class="cap" profile="/usr/sbin/cupsd" pid=812 comm="cupsd" capability=12 capname="net_admin""#,
                );
            }
            audit(
                now - 4 * HOUR,
                r#"apparmor="ALLOWED" operation="mknod" class="file" profile="snap.vlc.vlc" name=2F686F6D652F616C65782F4D7920566964656F732F612E6D6B76 pid=51 comm="vlc" requested_mask="c" denied_mask="c""#,
            );
        }
    }
    let prefix = if which == "server" {
        "filter_IN_public_REJECT: "
    } else {
        "[UFW BLOCK] "
    };
    let mut packet = |t: u64, src: Ipv4Addr, proto: &str, port: u16, flags: &str| {
        let text = format!(
            "{prefix}IN=eth0 OUT= MAC=00:00:00:00:00:00 SRC={src} DST=192.0.2.1 LEN=60 TOS=0x00 PREC=0x00 TTL=51 ID=1 PROTO={proto} SPT=40000 DPT={port} {flags}"
        );
        out.push(line(t, "kernel", text));
    };
    let strangers = if which == "server" { 214 } else { 3 };
    for i in 0..strangers {
        let from = Ipv4Addr::new(203, 0, 113, (i % 31) as u8 + 1);
        packet(
            now - i * 11 * MINUTE - MINUTE,
            from,
            "TCP",
            22,
            "WINDOW=64240 RES=0x00 SYN URGP=0 ",
        );
    }
    for i in 0..40 {
        packet(
            now - i * 26 * MINUTE,
            Ipv4Addr::new(192, 168, 1, 1),
            "UDP",
            5350,
            "LEN=20 ",
        );
    }
    for i in 0..5 {
        packet(
            now - i * HOUR - MINUTE,
            Ipv4Addr::new(198, 51, 100, 4),
            "TCP",
            51234,
            "WINDOW=0 RES=0x00 ACK FIN URGP=0 ",
        );
    }
    out
}

pub fn sessions() -> Option<Result<Vec<Session>, String>> {
    let which = chosen()?;
    let now = now_us();
    let here = Session {
        id: "2".into(),
        user: "alex".into(),
        kind: "wayland".into(),
        desktop: "KDE".into(),
        service: "sddm".into(),
        seat: "seat0".into(),
        tty: "tty2".into(),
        since_us: now - 5 * HOUR,
        ..Session::default()
    };
    let remote = |id: u64, user: &str, host: &str, idle: Option<u64>| Session {
        id: id.to_string(),
        user: user.into(),
        remote: Some(host.into()),
        is_remote: true,
        kind: "tty".into(),
        service: "sshd".into(),
        tty: format!("pts/{id}"),
        since_us: now - id * 37 * MINUTE,
        idle_since_us: idle.map(|m| now - m * MINUTE),
        ..Session::default()
    };
    Some(match which.as_str() {
        "nologind" => Err("the name org.freedesktop.login1 is not on the system bus".into()),
        "server" => Ok(vec![
            remote(8, "sam", "2001:db8:4f:12::9a", Some(212)),
            remote(4, "alex", "192.168.1.20", None),
            remote(
                3,
                "alex",
                "a-very-long-host-name.of-the-other-side.example.org",
                Some(3),
            ),
            remote(1, "deploy", "192.0.2.44", None),
        ]),
        _ => Ok(vec![here]),
    })
}
