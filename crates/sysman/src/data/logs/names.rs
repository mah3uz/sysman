use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use super::accounts::{self, Account};

/// Words a log uses in their plain sense; as a name they are hidden only where a name must stand.
const WORDS: &[&str] = &[
    "admin", "all", "and", "audio", "backup", "cron", "default", "for", "group", "guest", "home", "id", "is", "linux",
    "local", "login", "mail", "manager", "name", "network", "none", "null", "server", "service", "session", "slice",
    "system", "test", "the", "unit", "unknown", "user", "users", "video", "wheel", "with",
];
/// What installers call a computer nobody named, and names that are the distribution's.
const UNNAMED: &[&str] = &[
    "arch",
    "manjaro",
    "cachyos",
    "endeavouros",
    "gentoo",
    "alpine",
    "raspberrypi",
    "pop-os",
    "mint",
    "localhost",
    "archlinux",
    "archiso",
    "debian",
    "ubuntu",
    "fedora",
    "opensuse",
    "nixos",
    "linux",
    "unknown",
];
const UNITS: &[&str] = &[
    ".service",
    ".scope",
    ".socket",
    ".slice",
    ".timer",
    ".mount",
    ".automount",
    ".target",
    ".path",
    ".device",
    ".swap",
];
const PRIVATE: &[&str] = &[
    ".local",
    ".lan",
    ".home.arpa",
    ".internal",
    ".localdomain",
    ".intranet",
    ".corp",
];

const NAME: &str = r#"["'(<]?([\w][\w.\\-]*\$?)"#;

static USERS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"/(?:var/)?home/([^/\s:;,'\x22()\[\]<>]+)".to_string(),
        r"/run/media/([^/\s:;,'\x22()\[\]<>]+)".into(),
        format!(r"(?i)\b(?:invalid|illegal|authenticating|unknown) user {NAME}"),
        format!(r"(?i)\b(?:failed|accepted|postponed) \S+ for {NAME} from "),
        format!(
            r"(?i)\b(?:opened|closed|failure|failed|denied|granted|changed|expired|logged in) for (?:user )?{NAME}"
        ),
        format!(r"(?i)\bsession \S+ of user {NAME}"),
        format!(r"(?i)\b(?:by|user) {NAME}\(uid="),
        format!(r"\b(?:ruser|user|logname|acct|USER|USERNAME|LOGNAME|SUDO_USER)={NAME}"),
        format!(r"\bunix-user:{NAME}"),
        r"(?:^|: )\s*([\w][\w.\\-]*) : (?:TTY=|\d+ incorrect|user NOT|command not|a password)".into(),
    ]
    .iter()
    .map(|p| Regex::new(p).expect("a fixed pattern"))
    .collect()
});

static HOSTS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"\brhost=([\w][\w.-]*)",
        r"\bfrom ([\w][\w.-]*) port \d",
        r"(?i)\bhost ?name(?: set)? to ['\x22<]([^'\x22>]+)",
        r"(?i)\bhostname[=:] ?['\x22]?([\w][\w.-]*)",
    ]
    .iter()
    .map(|p| Regex::new(p).expect("a fixed pattern"))
    .collect()
});

static MAIL: LazyLock<Regex> = LazyLock::new(|| pattern(r"([\w.+-]+)@([\w-]+(?:\.[\w-]+)*\.[A-Za-z]{2,})"));
static DOTTED: LazyLock<Regex> = LazyLock::new(|| pattern(r"[\w-]+(?:\.[\w-]+)+"));
static V4: LazyLock<Regex> = LazyLock::new(|| pattern(r"\d{1,3}(?:\.\d{1,3}){3}"));
static V6: LazyLock<Regex> = LazyLock::new(|| pattern(r"[0-9A-Fa-f]*:[0-9A-Fa-f.]*:[0-9A-Fa-f:.]*"));
static ARPA: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)(?:[0-9a-f]\.){4,32}ip6\.arpa"));
static MAC: LazyLock<Regex> = LazyLock::new(|| {
    let hex = "[0-9A-Fa-f]{2}";
    pattern(&format!(
        "(?:{hex}:){{5,19}}{hex}|(?:{hex}-){{5}}{hex}|(?:{hex}_){{5}}{hex}"
    ))
});
static CARD: LazyLock<Regex> = LazyLock::new(|| pattern(r"\b(?:en|wl|ww)x([0-9a-f]{12})\b"));

fn pattern(p: &str) -> Regex {
    Regex::new(p).expect("a fixed pattern")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    User,
    Host,
    Ip,
    Mac,
}

impl Kind {
    fn stem(self) -> &'static str {
        match self {
            Kind::User => "user",
            Kind::Host => "host",
            Kind::Ip => "ip",
            Kind::Mac => "mac",
        }
    }
}

type Who = (Kind, String);

/// Replaces who and where by stand-ins, one for each and the same one every time.
///
/// Every text has to be learnt before the first is hidden: a name may stand alone lines before the one that tells it is
/// a name.
#[derive(Default)]
pub struct Names {
    system: HashSet<String>,
    /// Each spelling, how it is found, and whose it is.
    known: HashMap<String, (Regex, Who)>,
    domains: HashSet<String>,
    given: HashMap<Who, usize>,
    asked: HashSet<u32>,
}

impl Names {
    /// The accounts and names of this computer. Reads files, so call it from a background task.
    pub fn of_this_computer() -> Names {
        let mut names = Names::new(&accounts::everyone());
        let own = accounts::own_name();
        own.iter().for_each(|n| names.user(n));
        let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
        let host = read("/proc/sys/kernel/hostname");
        names.host(host.trim());
        let info = read("/etc/machine-info");
        let pretty = info.lines().find_map(|l| l.strip_prefix("PRETTY_HOSTNAME="));
        let own_host = (Kind::Host, short(host.trim()));
        for alias in pretty.into_iter().chain([read("/etc/machine-id").as_str()]) {
            names.add(alias.trim().trim_matches('"'), own_host.clone());
        }
        names
    }

    fn new(accounts: &[Account]) -> Names {
        let mut names = Names::default();
        for a in accounts {
            if !a.person() {
                names.system.insert(a.name.to_lowercase());
                continue;
            }
            names.user(&a.name);
            let who = (Kind::User, a.name.to_lowercase());
            names.add(&a.full, who.clone());
            for part in a.full.split_whitespace().filter(|p| p.chars().count() > 2) {
                names.add(part, who.clone());
            }
        }
        names
    }

    /// An account of a directory server is not among this computer's own.
    pub fn account(&mut self, uid: u32) {
        if accounts::is_person(uid) && self.asked.insert(uid) {
            accounts::user_name(uid).iter().for_each(|n| self.user(n));
        }
    }

    pub fn user(&mut self, name: &str) {
        let key = name.to_lowercase();
        if self.is_person(&key) {
            self.add(name, (Kind::User, key.clone()));
            self.add(&name.replace('-', r"\x2d"), (Kind::User, key));
        }
    }

    pub fn host(&mut self, name: &str) {
        let who = (Kind::Host, short(name));
        if !is_host(name) {
            return;
        }
        if let Some((first, domain)) = name.split_once('.') {
            self.add(first, who.clone());
            if domain.contains('.') {
                self.domains.insert(format!(".{}", domain.to_lowercase()));
            }
        }
        self.add(name, who);
    }

    fn add(&mut self, spelling: &str, who: Who) {
        let key = spelling.to_lowercase();
        if key.chars().count() < 2 || WORDS.contains(&key.as_str()) || self.known.contains_key(&key) {
            return;
        }
        if let Ok(found) = Regex::new(&format!("(?i){}", regex::escape(spelling))) {
            self.known.insert(key, (found, who));
        }
    }

    fn is_person(&self, key: &str) -> bool {
        let digits = key.bytes().all(|b| b.is_ascii_digit());
        !key.is_empty() && !digits && !matches!(key, "root" | "unknown" | "null") && !self.system.contains(key)
    }

    pub fn learn(&mut self, text: &str) {
        for line in text.lines() {
            for (who, at) in self.told(line) {
                match who.0 {
                    Kind::User => self.user(&line[at]),
                    _ => self.host(&line[at]),
                }
            }
        }
    }

    /// Names that stand where a line can only hold a name.
    fn told(&self, line: &str) -> Vec<(Who, Range<usize>)> {
        let named = |all: &'static [Regex]| {
            let found = all.iter().flat_map(|r| r.captures_iter(line));
            found.filter_map(|c| {
                let m = c.get(1)?;
                // A name can hold a full stop, but at its end it is the sentence's.
                let name = m.as_str().trim_end_matches(['.', '-', '\\']);
                Some((name, m.start()..m.start() + name.len()))
            })
        };
        let users = named(&USERS).filter(|(n, _)| self.is_person(&n.to_lowercase()));
        let users = users.map(|(n, at)| (self.user_of(n), at));
        let hosts = named(&HOSTS).filter(|(n, _)| is_host(n) && !is_address(n));
        users.chain(hosts.map(|(n, at)| ((Kind::Host, short(n)), at))).collect()
    }

    fn user_of(&self, name: &str) -> Who {
        let key = name.to_lowercase();
        match self.known.get(&key) {
            Some((_, who)) => who.clone(),
            None => (Kind::User, key),
        }
    }

    pub fn hide(&mut self, text: &str) -> String {
        text.split('\n')
            .map(|l| self.hide_line(l))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn hide_line(&mut self, line: &str) -> String {
        let mut found = self.told(line);
        for (word, who) in self.known.values() {
            let at = word.find_iter(line).map(|m| m.range());
            found.extend(at.filter(|at| apart(line, at)).map(|at| (who.clone(), at)));
        }
        self.mails(line, &mut found);
        addresses(line, &mut found);
        found.sort_by_key(|(_, at)| (at.start, usize::MAX - at.end));
        let (mut out, mut to) = (String::with_capacity(line.len()), 0);
        for (who, at) in found {
            if at.start < to {
                continue;
            }
            out.push_str(&line[to..at.start]);
            out.push_str(&self.stand_in(who));
            to = at.end;
        }
        out + &line[to..]
    }

    fn mails(&self, line: &str, found: &mut Vec<(Who, Range<usize>)>) {
        for c in MAIL.captures_iter(line) {
            let (user, host) = (c.get(1).expect("in the pattern"), c.get(2).expect("in the pattern"));
            if !UNITS.iter().any(|u| host.as_str().ends_with(u)) {
                found.push((self.user_of(user.as_str()), user.range()));
                found.push(((Kind::Host, short(host.as_str())), host.range()));
            }
        }
        for m in DOTTED.find_iter(line) {
            let name = m.as_str().to_lowercase();
            let own = self.domains.iter().any(|d| name.ends_with(d.as_str()));
            if own || PRIVATE.iter().any(|d| name.ends_with(d)) {
                found.push(((Kind::Host, short(&name)), m.range()));
            }
        }
    }

    fn stand_in(&mut self, who: Who) -> String {
        let stem = who.0.stem();
        let next = 1 + self.given.keys().filter(|(kind, _)| *kind == who.0).count();
        format!("{stem}{}", self.given.entry(who).or_insert(next))
    }
}

/// `box` and `box.example.org` are one computer.
fn short(host: &str) -> String {
    let host = host.to_lowercase();
    let first = host.split('.').next().unwrap_or_default();
    first.to_string()
}

fn is_host(name: &str) -> bool {
    let first = short(name);
    !first.is_empty() && !UNNAMED.contains(&first.as_str())
}

fn is_address(text: &str) -> bool {
    text.parse::<IpAddr>().is_ok()
}

/// Whether what is at `at` is a word of its own; `_`, `-` and the like part two words.
fn apart(line: &str, at: &Range<usize>) -> bool {
    let before = line[..at.start].chars().next_back();
    let after = line[at.end..].chars().next();
    !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
}

fn addresses(line: &str, found: &mut Vec<(Who, Range<usize>)>) {
    for m in V4.find_iter(line) {
        let (before, after) = (&line[..m.start()], &line[m.end()..]);
        let longer = after.starts_with(|c: char| c.is_ascii_digit())
            || after
                .strip_prefix('.')
                .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))
            || before.ends_with(|c: char| c.is_ascii_digit() || c == '.' || c == 'v');
        let parts: Vec<u8> = m.as_str().split('.').filter_map(|p| p.parse().ok()).collect();
        if let (false, &[a, b, c, d]) = (longer, &parts[..]) {
            address(IpAddr::V4(Ipv4Addr::new(a, b, c, d)), m.range(), found);
        }
    }
    let macs: Vec<_> = MAC.find_iter(line).filter(|m| apart(line, &m.range())).collect();
    for m in V6.find_iter(line) {
        let letter = |c: char| c.is_alphanumeric();
        // A label of another alphabet can stand before the address with one colon between them.
        let label = match line[..m.start()].ends_with(letter) {
            true => m.as_str().find(':').map_or(0, |i| i + 1),
            false => 0,
        };
        let cut = line[m.end()..].starts_with(letter);
        let Some((ip, at)) = (!cut).then(|| v6(&m.as_str()[label..])).flatten() else {
            continue;
        };
        let from = m.start() + label;
        let at = from + at.start..from + at.end;
        if !macs.iter().any(|m| m.start() <= at.start && at.end <= m.end()) {
            address(ip, at, found);
        }
    }
    for m in ARPA.find_iter(line) {
        found.push(((Kind::Ip, m.as_str().to_lowercase()), m.range()));
    }
    for m in macs {
        let octets = m.len().div_ceil(3);
        // A firewall logs both cards and the protocol in one: receiver, sender, two octets more.
        let cards: &[usize] = if octets == 14 { &[6, 6] } else { &[octets] };
        let mut from = m.start();
        for n in cards {
            card(line, from..from + n * 3 - 1, found);
            from += n * 3;
        }
    }
    for c in CARD.captures_iter(line) {
        card(line, c.get(1).expect("in the pattern").range(), found);
    }
}

fn address(ip: IpAddr, at: Range<usize>, found: &mut Vec<(Who, Range<usize>)>) {
    let ip = ip.to_canonical();
    let known = match ip {
        IpAddr::V4(v4) => v4.is_broadcast() || v4.octets()[0] == 255,
        IpAddr::V6(_) => false,
    };
    if !known && !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast() {
        found.push(((Kind::Ip, ip.to_string()), at));
    }
}

/// The longest address in a run of its letters: a label before it or a full stop after it can look like part of it.
fn v6(run: &str) -> Option<(IpAddr, Range<usize>)> {
    let starts = std::iter::once(0).chain(run.match_indices(':').flat_map(|(i, _)| [i, i + 1]));
    starts
        .flat_map(|from| {
            let ends = std::iter::once(run.len()).chain(run.rmatch_indices([':', '.']).map(|(i, _)| i));
            ends.filter(move |to| *to > from).map(move |to| from..to)
        })
        .find_map(|at| Some((IpAddr::V6(run[at.clone()].parse::<Ipv6Addr>().ok()?), at)))
}

fn card(line: &str, at: Range<usize>, found: &mut Vec<(Who, Range<usize>)>) {
    let hex: String = line[at.clone()].chars().filter(char::is_ascii_hexdigit).collect();
    let hex = hex.to_lowercase();
    if !hex.bytes().all(|b| b == b'0') && !hex.bytes().all(|b| b == b'f') {
        found.push(((Kind::Mac, hex), at));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(name: &str, uid: u32, full: &str) -> Account {
        Account {
            name: name.into(),
            uid,
            full: full.into(),
        }
    }

    fn names() -> Names {
        let accounts = [
            account("root", 0, "Super User"),
            account("postgres", 88, "PostgreSQL"),
            account("maria", 1000, "Maria O'Neill"),
            account("user", 1001, ""),
        ];
        let mut names = Names::new(&accounts);
        names.host("thinkpad.office.example.org");
        names
    }

    fn hidden(text: &str) -> String {
        let mut names = names();
        names.learn(text);
        names.hide(text)
    }

    #[track_caller]
    fn hides(pairs: &[(&str, &str)]) {
        for (text, want) in pairs {
            assert_eq!(hidden(text), *want, "of {text}");
        }
    }

    #[test]
    fn a_sample_keeps_nothing_of_who_and_where_and_the_same_one_gets_the_same_stand_in() {
        let sample = "\
Accepted publickey for maria from 192.168.1.20 port 50212 ssh2: ED25519
pam_unix(sshd:session): session opened for user maria(uid=1000) by maria(uid=0)
    maria : TTY=pts/1 ; PWD=/home/maria/notes ; USER=root ; COMMAND=/usr/bin/ls
Failed password for invalid user oscar from 2001:db8::17 port 4022 ssh2
oscar tried again from 192.168.1.20 and [2001:DB8:0:0::17]:22
[UFW BLOCK] IN=enp5s0 MAC=aa:bb:cc:00:11:22:de:ad:be:ef:00:01:08:00 SRC=192.168.1.20 DST=10.0.0.4
wlan0: authenticated with de:ad:be:ef:00:01, dev_DE_AD_BE_EF_00_01
THINKPAD systemd[1]: Mounted home-maria-Music.mount for Maria O'Neill
mail from maria@office.example.org to oscar@example.com";
        let text = hidden(sample);
        for left in [
            "maria", "Maria", "Neill", "oscar", "192.168", "10.0.0", "2001", "de:ad", "AD_BE", "THINK", "office",
            "example",
        ] {
            assert!(!text.contains(left), "{left} is left in:\n{text}");
        }
        assert!(text.starts_with("Accepted publickey for user1 from ip1 port 50212"));
        assert!(text.contains("PWD=/home/user1/notes ; USER=root"));
        assert!(text.contains("invalid user user2 from ip2 port 4022"));
        assert!(text.contains("user2 tried again from ip1 and [ip2]:22"), "{text}");
        assert!(text.contains("MAC=mac1:mac2:08:00 SRC=ip1 DST=ip3"));
        assert!(text.contains("authenticated with mac2, dev_mac2"));
        assert!(text.contains("host1 systemd[1]: Mounted home-user1-Music.mount for user1"));
    }

    #[test]
    fn a_name_is_hidden_even_before_the_line_that_tells_it_is_one() {
        let mut names = names();
        let lines = ["quota of oscar is used up", "session opened for user oscar(uid=1003)"];
        lines.iter().for_each(|l| names.learn(l));
        assert_eq!(names.hide(lines[0]), "quota of user1 is used up");
    }

    #[test]
    fn what_tells_nothing_about_anyone_stays() {
        for text in [
            "listening on 127.0.0.1:631 and [::1]:631, 0.0.0.0 and :: too",
            "session opened for user root(uid=0) by root(uid=0)",
            "Accepted peer for postgres from local",
            "of user 1000 to 255.255.255.0, 224.0.0.251 and ff02::fb",
            "std::vector at 12:34:56, pci 0000:01:00.0, usb 1-2:1.0",
            "link 00:00:00:00:00:00 and ff:ff:ff:ff:ff:ff",
            "Started getty@tty1.service and user@1000.service - User Manager.",
            "a user service of the user session failed",
            "NVIDIA 580.95.05.12.1 loaded, mesa v26.1.0.2",
            "marian and mariadb are other words",
            "maria's own",
        ] {
            let want = text.replace("maria's", "user1's");
            assert_eq!(hidden(text), want);
        }
    }

    #[test]
    fn addresses_are_found_in_the_forms_a_log_writes_them() {
        hides(&[
            ("addr:fe80::1c2:3ff:fe04:5%wlan0: no route", "addr:ip1%wlan0: no route"),
            ("from ::ffff:10.1.2.3 and 10.1.2.3.", "from ip1 and ip1."),
            ("seen ::ffff:127.0.0.1", "seen ::ffff:127.0.0.1"),
            ("route 192.168.1.0/24 via 192.168.1.1", "route ip1/24 via ip2"),
            ("src 2001:db8:1:2:3:4:5:6: refused", "src ip1: refused"),
            ("enx00e04c680001 is 00:e0:4c:68:00:01", "enxmac1 is mac1"),
            ("AA-BB-CC-00-11-22 joined", "mac1 joined"),
        ]);
    }

    #[test]
    fn an_account_with_an_everyday_name_is_hidden_only_where_a_name_stands() {
        hides(&[(
            "session opened for user user(uid=1001), user data in /home/user/x",
            "session opened for user user1(uid=1001), user data in /home/user1/x",
        )]);
    }

    #[test]
    fn computers_of_the_same_network_are_hidden_with_this_one() {
        hides(&[
            (
                "thinkpad asked db2.office.example.org and nas.lan, not archlinux.org",
                "host1 asked host2 and host3, not archlinux.org",
            ),
            (
                "authentication failure; ruser=bob rhost=gate.example.net",
                "authentication failure; ruser=user1 rhost=host1",
            ),
            ("Hostname set to <thinkpad>.", "Hostname set to <host1>."),
        ]);
        let mut unnamed = Names::default();
        unnamed.host("arch");
        assert_eq!(unnamed.hide("Arch Linux on arch"), "Arch Linux on arch");
    }

    #[test]
    fn a_stand_in_is_never_taken_for_a_name_and_replaced_again() {
        let mut names = names();
        names.learn("Accepted password for user1 from 10.0.0.1 port 1");
        let text = names.hide("maria and user1");
        assert_eq!(text, "user1 and user2");
    }
}
