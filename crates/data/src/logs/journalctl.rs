use jiff::tz::TimeZone;

use super::index::{COMM_BYTES, is_exe};
use super::query::{BootRef, Conditions, JOURNAL, Moment, Part, Query, level_name, tokens, written};
use super::{Index, time};

/// What `journalctl` can be asked for a query, and where its answer would differ.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Command {
    pub line: String,
    /// Conditions of the query it cannot be given.
    pub leaves_out: Vec<String>,
    pub notes: Vec<String>,
}

impl Command {
    pub fn is_exact(&self) -> bool {
        self.leaves_out.is_empty() && self.notes.is_empty()
    }
}

/// Matches that `journalctl` joins with AND; matches of one field in a row are alternatives.
type Row = Vec<(&'static str, String)>;

/// `text` is what `q` was read from. `range` holds when the query has no times: since when, and which boot.
pub fn journalctl(
    q: &Query,
    text: &str,
    (since, boot): (Option<Moment>, Option<String>),
    index: &Index,
    tz: &TimeZone,
) -> Command {
    let mut out = Command::default();
    let mut args: Vec<String> = vec!["journalctl".into()];
    let c = &q.only;
    let when = |m: &Moment| match m.ago_us {
        Some(_) => format!("-{}", time::write(m, tz)),
        None => match time::write(m, tz).replace('T', " ").strip_suffix('Z') {
            Some(utc) => format!("{utc} UTC"),
            None => time::write(m, tz).replace('T', " "),
        },
    };
    match q.window() {
        Some((from, to)) => {
            let from = q.since.filter(|m| m.us == from).unwrap_or(Moment::at(from));
            let to = to.map(|to| q.until.filter(|m| m.us == to).unwrap_or(Moment::at(to)));
            if from.us > 0 {
                args.push(format!("--since={}", when(&from)));
            }
            args.extend(to.map(|to| format!("--until={}", when(&to))));
        }
        None => args.extend(since.map(|m| format!("--since={}", when(&m)))),
    }
    let boots: Vec<String> = match (boot, &c.boots[..]) {
        (Some(id), []) => vec![id],
        (None, [one]) => vec![match one {
            BootRef::Id(id) => id.clone(),
            BootRef::Back(n) => format!("-{n}"),
        }],
        (None, []) => vec![],
        _ => {
            out.leaves_out.extend(named(text, &["boot"]));
            vec![]
        }
    };
    for boot in boots {
        args.extend(match boot.as_str() {
            "" | "-0" => vec!["-b".to_string()],
            id => vec!["-b".to_string(), id.to_string()],
        });
    }
    if let Some(p) = c.max_priority.filter(|p| *p < 7) {
        args.extend(["-p".to_string(), level_name(p).to_string()]);
    }
    if c.max_priority == Some(6) {
        out.notes
            .push("Entries that give no level count as info here, and journalctl leaves them out.".into());
    }
    if !c.units.is_empty() {
        for unit in &c.units {
            args.extend(["-u".to_string(), unit.clone(), format!("--user-unit={unit}")]);
        }
        out.notes.push(
            "journalctl has its own rules for which entries are a unit’s, and takes only your own user units.".into(),
        );
    }
    for id in &c.sources {
        args.extend(["-t".to_string(), id.clone()]);
    }
    if let Some(grep) = grep(q) {
        args.extend(grep);
    }
    if !c.patterns.is_empty() || !q.not.patterns.is_empty() {
        out.notes
            .push("journalctl reads patterns by the rules of PCRE2, which differ in rare cases.".into());
    }
    let rows = rows(q, text, index, &mut out);
    let rows = rows.iter().map(|row| {
        let row = row.iter().map(|(field, value)| match *field {
            "" => value.clone(),
            field => format!("{field}={value}"),
        });
        row.map(|m| quoted(&m)).collect::<Vec<_>>().join(" ")
    });
    let matches = rows.collect::<Vec<_>>().join(" + ");
    out.line = args.iter().map(|a| quoted(a)).collect::<Vec<_>>().join(" ");
    if !matches.is_empty() {
        out.line = format!("{} {matches}", out.line);
    }
    out.leaves_out.extend(named(text, &["cat", "group"]));
    let hidden = tokens(text)
        .into_iter()
        .filter(|t| t.not && matches!(t.part, Part::Key(_) | Part::Field(_)));
    out.leaves_out.extend(hidden.map(|t| written(true, &t.part, &t.value)));
    if q.findings.is_some() {
        out.leaves_out.push("the chosen finding".into());
    }
    if c.files.iter().any(|f| f != JOURNAL) {
        out.leaves_out
            .push("the log files, which are not in the journal".into());
    }
    if !index.transactions().is_empty() && takes_packages(c) {
        out.leaves_out
            .push("package changes, which are not in the journal".into());
    }
    out
}

fn takes_packages(c: &Conditions) -> bool {
    c.units.is_empty()
        && c.sources.is_empty()
        && c.exes.is_empty()
        && c.apps.is_empty()
        && c.users.is_empty()
        && c.groups.is_empty()
        && c.pids.is_empty()
        && c.sessions.is_empty()
        && c.runs.is_empty()
        && c.fields.is_empty()
        && c.max_priority.is_none_or(|p| p >= 6)
}

fn named(text: &str, keys: &[&str]) -> Vec<String> {
    let of = tokens(text).into_iter().filter(|t| !t.not);
    of.filter(|t| matches!(t.part, Part::Key(k) if keys.contains(&k)))
        .map(|t| written(false, &t.part, &t.value))
        .collect()
}

/// The field matches as alternatives, each holding every condition, as `+` is the only OR between fields.
fn rows(q: &Query, text: &str, index: &Index, out: &mut Command) -> Vec<Row> {
    let c = &q.only;
    let each = |field: &'static str, values: &[String]| -> Row { values.iter().map(|v| (field, v.clone())).collect() };
    let numbers = |v: &[u32]| -> Vec<String> { v.iter().map(u32::to_string).collect() };
    let apps: Vec<String> = c
        .apps
        .iter()
        .map(|a| a.get(..COMM_BYTES).unwrap_or(a).to_string())
        .collect();
    let exes: Vec<String> = c
        .exes
        .iter()
        .flat_map(|e| match e.contains('/') {
            true => vec![e.clone()],
            false => index.exes(|n| is_exe(n, e)),
        })
        .collect();
    let accounts = &q.names.accounts;
    let users: Vec<u32> = c.users.iter().filter_map(|u| accounts.uid(u).ok()?).collect();
    let (users, pids) = (numbers(&users), numbers(&c.pids));
    let runs: Vec<String> = c.runs.iter().filter(|r| r.len() == 32).cloned().collect();
    let run_fields = [
        "_SYSTEMD_INVOCATION_ID",
        "INVOCATION_ID",
        "USER_INVOCATION_ID",
        "OBJECT_SYSTEMD_INVOCATION_ID",
    ];
    let kinds: [(&str, bool, Vec<Row>); 6] = [
        ("app", c.apps.is_empty(), vec![each("_COMM", &apps)]),
        ("exe", c.exes.is_empty(), vec![each("_EXE", &exes)]),
        (
            "session",
            c.sessions.is_empty(),
            vec![each("_AUDIT_SESSION", &numbers(&c.sessions))],
        ),
        (
            "user",
            c.users.is_empty(),
            vec![each("_UID", &users), each("_AUDIT_LOGINUID", &users)],
        ),
        (
            "pid",
            c.pids.is_empty(),
            vec![each("_PID", &pids), each("COREDUMP_PID", &pids)],
        ),
        ("run", c.runs.is_empty(), run_fields.map(|f| each(f, &runs)).to_vec()),
    ];
    let fields: Row = c.fields.iter().map(|(f, v)| ("", format!("{f}={v}"))).collect();
    let mut rows: Vec<Row> = vec![fields];
    for (key, unasked, alternatives) in kinds {
        if unasked {
            continue;
        }
        let taken = |a: &Row| a.iter().any(|(f, _)| c.fields.iter().any(|(x, _)| x == f));
        if alternatives.iter().any(|a| a.is_empty() || taken(a)) {
            out.leaves_out.extend(named(text, &[key]));
            continue;
        }
        rows = alternatives
            .iter()
            .flat_map(|a| rows.iter().map(move |r| r.iter().chain(a).cloned().collect()))
            .collect();
    }
    rows.retain(|r| !r.is_empty());
    rows
}

fn grep(q: &Query) -> Option<Vec<String>> {
    let plain = |c: &Conditions| -> Vec<(String, bool)> {
        let texts = c.text.iter().map(|t| (regex::escape(t), true));
        let patterns = c.patterns.iter().map(|p| {
            let (source, ignore_case) = p.source();
            (source.to_string(), ignore_case)
        });
        texts.chain(patterns).collect()
    };
    let (only, not) = (plain(&q.only), plain(&q.not));
    let (pattern, any_case) = match (&only[..], &not[..]) {
        ([], []) => return None,
        ([(one, any_case)], []) => (one.clone(), *any_case),
        _ => {
            let look = |sign: &str, (p, any_case): &(String, bool)| {
                let case = if *any_case { "(?i)" } else { "" };
                format!("(?{sign}(?s:.*)(?:{case}{p}))")
            };
            let all = only
                .iter()
                .map(|p| look("=", p))
                .chain(not.iter().map(|p| look("!", p)));
            (format!("^{}", all.collect::<String>()), false)
        }
    };
    let case = if any_case { "no" } else { "yes" };
    Some(vec![format!("--case-sensitive={case}"), "-g".into(), pattern])
}

pub(super) fn quoted(arg: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "-_=./:@+,".contains(c);
    if !arg.is_empty() && arg.chars().all(safe) {
        return arg.to_string();
    }
    match arg.split_once('=').filter(|(name, _)| name.chars().all(safe)) {
        Some((name, value)) => format!("{name}='{}'", value.replace('\'', r"'\''")),
        None => format!("'{}'", arg.replace('\'', r"'\''")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(text: &str) -> Command {
        let tz = TimeZone::UTC;
        let q = Query::parse(text, 1_800_000_000_000_000, &tz);
        assert_eq!(q.problems, [], "{text}");
        journalctl(&q, text, (None, Some(String::new())), &Index::default(), &tz)
    }

    #[test]
    fn a_command_says_what_the_query_says() {
        for (text, line) in [
            ("", "journalctl -b"),
            ("prio:warning", "journalctl -b -p warning"),
            ("source:sudo app:sudo", "journalctl -b -t sudo _COMM=sudo"),
            ("app:web-content-server", "journalctl -b _COMM=web-content-ser"),
            (
                "user:1000 session:2",
                "journalctl -b _AUDIT_SESSION=2 _UID=1000 + _AUDIT_SESSION=2 _AUDIT_LOGINUID=1000",
            ),
            (
                "exe:/usr/bin/sudo exe:/bin/su",
                "journalctl -b _EXE=/usr/bin/sudo _EXE=/bin/su",
            ),
            ("since:2h", "journalctl --since=-2h -b"),
            ("since:2026-12-30T08:00", "journalctl --since='2026-12-30 08:00:00' -b"),
            ("\"it's 10%\"", r"journalctl -b --case-sensitive=no -g 'it'\''s 10%'"),
            (
                "disk -usb",
                "journalctl -b --case-sensitive=yes -g '^(?=(?s:.*)(?:(?i)disk))(?!(?s:.*)(?:(?i)usb))'",
            ),
        ] {
            let command = asked(text);
            assert_eq!(command.line, line);
            assert!(command.is_exact(), "{text}: {command:?}");
        }
    }

    #[test]
    fn what_a_command_cannot_say_is_named() {
        for (text, left) in [
            ("cat:kernel -unit:sshd", vec!["cat:kernel", "-unit:sshd"]),
            ("group:0 prio:err", vec!["group:0"]),
            ("-prio:warning -app:x", vec!["-prio:warning", "-app:x"]),
            ("run:0123abcd", vec!["run:0123abcd"]),
            ("user:1000 _UID=0", vec!["user:1000"]),
        ] {
            let command = asked(text);
            assert_eq!(
                command.leaves_out, left,
                "a wider command must not pass for the same one"
            );
            assert!(!command.is_exact());
        }
        assert!(!asked("unit:sshd").is_exact());
    }
}
