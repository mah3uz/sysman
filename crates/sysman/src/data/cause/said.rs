use std::sync::LazyLock;

use regex::Regex;

use crate::data::startup::clean;

const LINE_MOST: usize = 1_000;
const NAME_MOST: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trouble {
    PortTaken,
    NotAllowed,
    NotThere,
    DiskFull,
    WatchesUsedUp,
    TooManyFiles,
    Refused,
    NoSuchName,
    Expired,
    ReadOnly,
    NoMemory,
    NoLibrary,
    OtherVersion,
}

/// What a line says went wrong, and with what where it names that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clue {
    pub trouble: Trouble,
    pub path: Option<String>,
    pub port: Option<u16>,
    pub host: Option<String>,
}

impl Clue {
    pub fn is_named(&self) -> bool {
        self.path.is_some() || self.port.is_some() || self.host.is_some()
    }

    /// The port is one of this computer, not of another.
    pub fn is_here(&self) -> bool {
        let here = |h: &str| h == "localhost" || h == "::1" || h.starts_with("127.");
        self.trouble == Trouble::PortTaken || self.host.as_deref().is_none_or(here)
    }

    /// Fits behind "failed:" and "says that".
    pub fn words(&self) -> String {
        let path = self.path.as_deref();
        let host = self.host.as_deref();
        match (self.trouble, path, self.port) {
            (Trouble::PortTaken, _, Some(port)) => format!("port {port} was already in use"),
            (Trouble::PortTaken, Some(path), _) => format!("the socket {path} was already in use"),
            (Trouble::PortTaken, ..) => "the network address it wants was already in use".into(),
            (Trouble::NotAllowed, Some(path), _) => format!("it had no permission to use {path}"),
            (Trouble::NotAllowed, ..) => "it had no permission for something it needs".into(),
            (Trouble::NotThere, Some(path), _) => format!("{path} was not there"),
            (Trouble::NotThere, ..) => "a file it needs was not there".into(),
            (Trouble::DiskFull, Some(path), _) => format!("there was no space left to write {path}"),
            (Trouble::DiskFull, ..) => "there was no space left on the disk".into(),
            (Trouble::WatchesUsedUp, ..) => "the limit on watched files was reached".into(),
            (Trouble::TooManyFiles, ..) => "it had too many files open".into(),
            (Trouble::Refused, _, Some(port)) => {
                let at = host.map_or_else(String::new, |h| format!(" of {h}"));
                format!("nothing answered on port {port}{at}")
            }
            (Trouble::Refused, Some(path), _) => format!("nothing answered on {path}"),
            (Trouble::Refused, ..) => "what it connects to did not accept the connection".into(),
            (Trouble::NoSuchName, ..) => match host {
                Some(host) => format!("the address of {host} could not be looked up"),
                None => "a name on the network could not be looked up".into(),
            },
            (Trouble::Expired, ..) => "a certificate was past its date".into(),
            (Trouble::ReadOnly, Some(path), _) => format!("{path} could only be read, not written"),
            (Trouble::ReadOnly, ..) => "the place it writes to could only be read".into(),
            (Trouble::NoMemory, ..) => "it got no more memory".into(),
            (Trouble::NoLibrary, ..) => match host {
                Some(name) => format!("the library {name} was not there"),
                None => "a library it needs was not there".into(),
            },
            (Trouble::OtherVersion, ..) => "it was made for another version of a library than the one here".into(),
        }
    }
}

struct Known {
    trouble: Trouble,
    // the number and the name are the same in every language, the words only in English
    number: u8,
    name: &'static str,
    words: &'static [&'static str],
}

const fn known(trouble: Trouble, number: u8, name: &'static str, words: &'static [&'static str]) -> Known {
    Known {
        trouble,
        number,
        name,
        words,
    }
}

const KNOWN: &[Known] = &[
    known(Trouble::PortTaken, 98, "EADDRINUSE", &["address already in use"]),
    known(Trouble::NotAllowed, 13, "EACCES", &["permission denied"]),
    known(Trouble::NotThere, 2, "ENOENT", &["no such file or directory"]),
    known(Trouble::DiskFull, 28, "ENOSPC", &["no space left on device"]),
    known(Trouble::TooManyFiles, 24, "EMFILE", &["too many open files"]),
    known(Trouble::Refused, 111, "ECONNREFUSED", &["connection refused"]),
    known(Trouble::ReadOnly, 30, "EROFS", &["read-only file system"]),
    known(Trouble::NoMemory, 12, "ENOMEM", &["cannot allocate memory"]),
    known(
        Trouble::NoSuchName,
        0,
        "ENOTFOUND",
        &[
            "temporary failure in name resolution",
            "name or service not known",
            "could not resolve host",
            "no such host",
        ],
    ),
    known(
        Trouble::Expired,
        0,
        "CERT_HAS_EXPIRED",
        &["certificate has expired", "certificate expired"],
    ),
];

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a fixed pattern")
}

macro_rules! pattern {
    ($name:ident, $text:literal) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| re($text));
    };
}

pattern!(
    CODE,
    r"\((\d{1,3})(?:: |\))|(?i:errno[ =:]{1,2}|os error )(\d{1,3})\b|\b(E[A-Z]{4,}|CERT_HAS_EXPIRED)\b"
);
pattern!(
    LIBRARY,
    r"error while loading shared libraries: ([\w.+-]+): cannot open shared object file"
);
pattern!(
    VERSION,
    r"(?:: symbol lookup error: .*undefined symbol: |: version [`'][\w.]+' not found \(required by )"
);
pattern!(STEP, r"^(?:[\w@:.\\-]+: )?Failed at step (\w+) spawning ");
// what may still follow for the message to be the point of the line, and not a part of a longer sentence
pattern!(
    ENDS,
    r#"^(?:\s*\((?:(?i:os error|errno|error)[ =:]*)?\d+\))?(?:[\s.!;)\]"'`”}]|\([^()]{0,40}\))*(?: [\w.]+=.*)?$"#
);
pattern!(IN_SETTINGS, r"^\)? in /\S+:\d+$");
pattern!(
    THEN_PATH,
    r#"^[:,]? ?(?:\w+ )?["'`“]?(/[^"'`”:]+?)["'`”]?(?: -> .*)?[\s.)\]}"']*$"#
);
pattern!(THEN_PORT, r"^:? ?(?:\S*:)?(\d{1,5})[\s.)]*$");
pattern!(THEN_BIND, r"^: (?:[\w ():\[\].*]{0,80})?(?:address|on|port) \S+$");
pattern!(THEN_HOST, r#"^:? ?["']?([\w-]+(?:\.[\w-]+)*)["']?[\s.;)]*$"#);
pattern!(THEN_DATE, r"^ or is not yet valid(?:: .*)?$");
pattern!(SOMEONE, r"(?i)\b(?:from|client|by|user|peer|remote)\b");
pattern!(
    PATHS,
    r#"["'`“](/[^"'`”]+)["'`”]|(?:^|[\s"'`(=“:\[])(/[^\s"'`:,;()\[\]”]+)"#
);
// between the name of a file and what is wrong with it only such words may stand, or another thing is meant
pattern!(
    BETWEEN,
    r#"^["'`”)\]]*,?:?\s*(?:(?i:cannot|can't|could not|unable|failed|fopen|open|exec|execve|error|stat|read|write|mkdir|access|create|connect|bind)\b(?:\(\))?(?: (?:to|for|file|directory|open|stat|access|create|read|write|execute|reading|writing)\b)*:?\s*)*[(\[]*(?:\d{1,3}: ?)?$"#
);
pattern!(
    PORT,
    r#"(?:^|[\s"'(/\[])(\[[0-9a-fA-F:.]*\]|\*|::1?|[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)*)?:(\d{1,5})(?:$|[\s"'),;/\]]|[.:](?:\s|$))|(?i:\bport[ =:]{1,2})(\d{1,5})\b|\('([^']+)', (\d{1,5})\)"#
);
pattern!(
    LOOKED_UP,
    r#"(?:\blookup |\bENOTFOUND |\bhost:? ["']?)([\w-]+(?:\.[\w-]+)+)"#
);
pattern!(NAMED_LAST, r#"(?:^|[\s"'])([\w-]+(?:\.[\w-]+)+)["']?(?::\d+)?: ?$"#);

/// `None` unless the message itself is the point of the line: whoever is quoted in it does not count.
pub fn read(text: &str) -> Option<Clue> {
    let text = clean(text);
    let text = text.trim();
    if text.len() > LINE_MOST {
        return None;
    }
    let clue = |trouble| Clue {
        trouble,
        path: None,
        port: None,
        host: None,
    };
    if let Some(found) = LIBRARY
        .captures(text)
        .filter(|c| speaks(&text[..c.get(0).unwrap().start()]))
    {
        return Some(Clue {
            host: Some(found[1].to_owned()),
            ..clue(Trouble::NoLibrary)
        });
    }
    if VERSION.find(text).is_some_and(|m| speaks(&text[..m.start()])) {
        return Some(clue(Trouble::OtherVersion));
    }
    // the program is only named there, not to blame, unless running it is what did not work
    if STEP.captures(text).is_some_and(|c| &c[1] != "EXEC") {
        return None;
    }
    let (trouble, start, end) = by_words(text).or_else(|| by_code(text))?;
    let (before, after) = (&text[..start], &text[end..]);
    let mut out = clue(trouble);
    match trouble {
        Trouble::PortTaken | Trouble::Refused => {
            if let Some((host, port)) = port_in(before).or_else(|| port_in(after)).or_else(|| bare_port(after)) {
                (out.host, out.port) = (host.filter(|_| trouble == Trouble::Refused), Some(port));
            } else {
                out.path = path_before(before).or_else(|| path_after(after));
            }
        }
        Trouble::NoSuchName => {
            let name = |r: &Regex, of: &str| r.captures(of).map(|c| c[1].to_owned());
            out.host = name(&LOOKED_UP, text)
                .or_else(|| name(&THEN_HOST, after))
                .or_else(|| name(&NAMED_LAST, before));
        }
        Trouble::NotAllowed | Trouble::NotThere | Trouble::DiskFull | Trouble::ReadOnly => {
            out.path = path_before(before).or_else(|| path_after(after));
        }
        _ => {}
    }
    if trouble == Trouble::DiskFull && text.to_ascii_lowercase().contains("inotify") {
        return Some(clue(Trouble::WatchesUsedUp));
    }
    let short = |t: &String| t.len() <= NAME_MOST;
    (out.path, out.host) = (out.path.filter(short), out.host.filter(short));
    Some(out)
}

fn by_words(text: &str) -> Option<(Trouble, usize, usize)> {
    let small = text.to_ascii_lowercase();
    let all = KNOWN.iter().flat_map(|k| k.words.iter().map(move |w| (k, *w)));
    let all = all.flat_map(|(k, w)| small.match_indices(w).map(move |(at, w)| (k.trouble, at, at + w.len())));
    let mut found: Vec<_> = all.collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.1));
    found.into_iter().find(|(trouble, start, end)| {
        let (before, after) = (&text[..*start], &text[*end..]);
        let last = before.trim_end().chars().next_back();
        let begins = last.is_none_or(|c| ":([])-,=\"'“".contains(c)) || *trouble == Trouble::Expired;
        begins && speaks(before) && ends(*trouble, after)
    })
}

fn ends(trouble: Trouble, after: &str) -> bool {
    ENDS.is_match(after)
        || match trouble {
            Trouble::PortTaken => THEN_PORT.is_match(after) || THEN_BIND.is_match(after),
            Trouble::Refused => IN_SETTINGS.is_match(after),
            Trouble::NoSuchName => THEN_HOST.is_match(after),
            Trouble::Expired => THEN_DATE.is_match(after),
            _ => IN_SETTINGS.is_match(after) || THEN_PATH.is_match(after),
        }
}

fn by_code(text: &str) -> Option<(Trouble, usize, usize)> {
    CODE.captures_iter(text).find_map(|c| {
        let whole = c.get(0)?;
        let number = c.get(1).or(c.get(2)).and_then(|n| n.as_str().parse::<u8>().ok());
        let name = c.get(3).map(|n| n.as_str());
        let known = KNOWN.iter().find(|k| match name {
            Some(name) => k.name == name,
            None => k.number > 0 && Some(k.number) == number,
        })?;
        let (before, after) = (&text[..whole.start()], &text[whole.end()..]);
        // a number in brackets is only a code where something failed before it, or where it begins the message
        let plain = c.get(1).is_some() && !before.is_empty();
        let fits = !plain || before.trim_end().ends_with("failed") || before.trim_end().ends_with(':');
        // the words behind it may be of any language, so only a line that speaks of somebody else is left out
        (fits && speaks(before) && !SOMEONE.is_match(after)).then_some((known.trouble, whole.start(), whole.end()))
    })
}

/// Not inside a quotation, which holds what somebody else said.
fn speaks(before: &str) -> bool {
    let mut open: Option<(char, usize)> = None;
    let mut last = ' ';
    for (at, c) in before.char_indices() {
        let closes = |q: char| c == if q == '“' { '”' } else { q };
        match open {
            Some((q, _)) if closes(q) && last != '\\' => open = None,
            None if "\"'“".contains(c) && !last.is_alphanumeric() => open = Some((c, at)),
            _ => {}
        }
        last = c;
    }
    open.is_none_or(|(_, at)| {
        let key = before[..at]
            .trim_end()
            .trim_end_matches([':', '='])
            .trim_end_matches(['"', '\'']);
        let named = key.len() < before[..at].trim_end().len();
        named && ["msg", "message", "err", "error"].iter().any(|k| key.ends_with(k))
    })
}

fn path_before(before: &str) -> Option<String> {
    let last = PATHS.captures_iter(before).last()?;
    let path = last.get(1).or(last.get(2))?;
    BETWEEN
        .is_match(&before[path.end()..])
        .then(|| path.as_str().trim_end_matches('.').to_owned())
}

fn path_after(after: &str) -> Option<String> {
    let path = THEN_PATH.captures(after).filter(|_| !IN_SETTINGS.is_match(after))?;
    Some(path[1].trim_end_matches('.').to_owned())
}

fn port_in(part: &str) -> Option<(Option<String>, u16)> {
    let last = PORT.captures_iter(part).last()?;
    let port = last.get(2).or(last.get(3)).or(last.get(5))?.as_str().parse().ok()?;
    let host = last
        .get(1)
        .or(last.get(4))
        .map(|h| h.as_str().trim_matches(['[', ']']).to_owned());
    (port > 0).then_some((host.filter(|h| !h.is_empty()), port))
}

fn bare_port(after: &str) -> Option<(Option<String>, u16)> {
    let port = THEN_PORT.captures(after)?[1].parse().ok()?;
    (port > 0).then_some((None, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_as(text: &str) -> Option<(Trouble, String)> {
        let clue = read(text)?;
        let named = [clue.path, clue.host, clue.port.map(|p| p.to_string())];
        Some((clue.trouble, named.into_iter().flatten().collect::<Vec<_>>().join(" ")))
    }

    // Each is how a real program on some distribution writes it; a miss leaves its user without the reason.
    #[test]
    fn the_messages_of_libc_are_understood_in_the_many_ways_programs_write_them() {
        use Trouble::*;
        for (text, trouble, named) in [
            (
                "nginx: [emerg] bind() to 0.0.0.0:80 failed (98: Address already in use)",
                PortTaken,
                "80",
            ),
            (
                "nginx: [emerg] bind() to [::]:443 failed (98: Unknown error)",
                PortTaken,
                "443",
            ),
            (
                "(98)Address already in use: AH00072: make_sock: could not bind to address [::]:80",
                PortTaken,
                "80",
            ),
            (
                "(98)Die Adresse wird bereits verwendet: AH00072: make_sock: could not bind to address 0.0.0.0:80",
                PortTaken,
                "80",
            ),
            (
                "error: Bind to port 22 on 0.0.0.0 failed: Address already in use.",
                PortTaken,
                "22",
            ),
            (
                "Error: listen EADDRINUSE: address already in use :::3000",
                PortTaken,
                "3000",
            ),
            ("listen tcp :8080: bind: address already in use", PortTaken, "8080"),
            (
                r#"time="2026-12-31T10:00:00Z" level=fatal msg="listen tcp 127.0.0.1:9090: bind: address already in use" component=web"#,
                PortTaken,
                "9090",
            ),
            (
                "OSError: [Errno 98] error while attempting to bind on address ('127.0.0.1', 8000): address already in use",
                PortTaken,
                "8000",
            ),
            ("OSError: [Errno 98] Address already in use", PortTaken, ""),
            (
                "java.net.BindException: Address already in use (Bind failed)",
                PortTaken,
                "",
            ),
            ("Error: Address already in use (os error 98)", PortTaken, ""),
            (
                "PermissionError: [Errno 13] Permission denied: '/var/log/shop.log'",
                NotAllowed,
                "/var/log/shop.log",
            ),
            (
                "Error: EACCES: permission denied, open '/etc/shop/key.pem'",
                NotAllowed,
                "/etc/shop/key.pem",
            ),
            (
                "open /etc/shop/key.pem: permission denied",
                NotAllowed,
                "/etc/shop/key.pem",
            ),
            (
                "nginx: [emerg] open() \"/etc/nginx/mime.types\" failed (2: No such file or directory) in /etc/nginx/nginx.conf:14",
                NotThere,
                "/etc/nginx/mime.types",
            ),
            (
                "/usr/local/bin/backup.sh: line 3: /mnt/copy/list: No such file or directory",
                NotThere,
                "/mnt/copy/list",
            ),
            (
                "shop.service: Failed at step EXEC spawning /opt/shop/run: No such file or directory",
                NotThere,
                "/opt/shop/run",
            ),
            (
                "shop.service: Unable to locate executable '/opt/shop/run': No such file or directory",
                NotThere,
                "/opt/shop/run",
            ),
            (
                "mkdir: cannot create directory '/srv/a b': Read-only file system",
                ReadOnly,
                "/srv/a b",
            ),
            (
                "write /var/lib/x/data.db: no space left on device",
                DiskFull,
                "/var/lib/x/data.db",
            ),
            ("inotify_add_watch(/srv): No space left on device", WatchesUsedUp, ""),
            ("accept4: too many open files", TooManyFiles, ""),
            (
                "dial tcp 127.0.0.1:5432: connect: connection refused",
                Refused,
                "127.0.0.1 5432",
            ),
            ("Error: connect ECONNREFUSED 127.0.0.1:6379", Refused, "127.0.0.1 6379"),
            (
                "curl: (6) Could not resolve host: example.org",
                NoSuchName,
                "example.org",
            ),
            (
                "dial tcp: lookup db.example.org on 127.0.0.53:53: no such host",
                NoSuchName,
                "db.example.org",
            ),
            (
                "ssh: Could not resolve hostname a: Temporary failure in name resolution",
                NoSuchName,
                "",
            ),
            (
                "x509: certificate has expired or is not yet valid: current time 2026-12-31T10:00:00Z is after 2026-12-01T00:00:00Z",
                Expired,
                "",
            ),
            ("fork: Cannot allocate memory", NoMemory, ""),
            (
                "/usr/bin/shop: error while loading shared libraries: libicuuc.so.74: cannot open shared object file: No such file or directory",
                NoLibrary,
                "libicuuc.so.74",
            ),
            (
                "/opt/shop: /usr/lib/libc.so.6: version `GLIBC_2.38' not found (required by /opt/shop)",
                OtherVersion,
                "",
            ),
            (
                "/usr/bin/shop: symbol lookup error: /usr/bin/shop: undefined symbol: shop_new",
                OtherVersion,
                "",
            ),
        ] {
            assert_eq!(read_as(text), Some((trouble, named.to_owned())), "{text}");
        }
    }

    // A wrong reason costs more than none: it sends people to repair what is whole.
    #[test]
    fn a_line_that_only_holds_such_words_is_not_taken_for_a_reason() {
        for text in [
            "NvPCR 'hardware' is not initialized, cannot extend it.",
            "Invalid user (13: Permission denied) from 203.0.113.9 port 4022",
            "Failed password for invalid user /etc/shadow: Permission denied from 203.0.113.9 port 4022 ssh2",
            "GET \"/x: No such file or directory\" 404",
            "login of 'x: Permission denied' was not possible",
            "unknown command \"open /etc/shadow: permission denied\"",
            "user agent “Address already in use”",
            "unknown command \"open /etc/shadow failed (13: Permission denied)\"",
            "login failed (13: Permission denied) for user root",
            "If you see \"Address already in use\", change the port",
            "address already in use is handled by trying the next port",
            "/etc/x: No such file or directory, using the defaults",
            "shop.service: Failed at step CHDIR spawning /usr/bin/shop: No such file or directory",
            "worker (13) finished",
            "rotated 2 files (28)",
            "Die Datei fehlt",
            "",
        ] {
            assert_eq!(read_as(text), None, "{text}");
        }
    }

    #[test]
    fn a_file_is_only_named_when_the_message_is_about_that_file() {
        for text in [
            "/usr/bin/shop: settings.yml: No such file or directory",
            "/usr/bin/shop: could not start worker 3: Permission denied",
        ] {
            let clue = read(text).unwrap();
            assert_eq!(clue.path.as_deref().filter(|p| *p == "/usr/bin/shop"), None, "{text}");
        }
    }

    #[test]
    fn a_huge_or_coloured_line_is_harmless() {
        assert_eq!(read(&"/a: Permission denied ".repeat(100_000)), None);
        let clue = read("\u{1b}[31mopen /etc/\u{202e}x: permission denied\u{1b}[0m");
        assert!(clue.is_none_or(|c| !c.words().contains(['\u{1b}', '\u{202e}'])));
    }
}
