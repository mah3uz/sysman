//! What fits at the cursor of a command line, for the shell completions of all three programs.

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

use journal::categories::Category;
use sysman_data::cases::{self, State};
use sysman_data::events;
use sysman_data::history::{History, db_path};
use sysman_data::logs::{JOURNAL, KEYS, LEVELS, Part, written};
use sysman_data::text::invisible;
use sysman_data::units::{self, Unit};

use crate::common::{outside, shorten};
use crate::{Command, HELP, agent, logs, why};

const WAIT: Duration = Duration::from_millis(450);
const FILES_WAIT: Duration = Duration::from_millis(300);
const MOST: usize = 200;
const ABOUT_CHARS: usize = 70;
/// Starts a line that is no answer but says what the shell completes itself.
const FILES: &str = "\tfiles";

const BASE: &[&str] = &["--json", "--limit", "--help"];
const GLOBAL: &[&str] = &["--json", "--limit", "--help", "--version"];
const TIMES: [(&str, &str); 7] = [
    ("15m", "15 minutes ago"),
    ("1h", "an hour ago"),
    ("6h", "6 hours ago"),
    ("1d", "a day ago"),
    ("7d", "a week ago"),
    ("today", "since midnight"),
    ("yesterday", "since the midnight before"),
];
const SCREENS: [&str; 4] = ["disk", "processes", "logs", "explorer"];
const KINDS: [&str; 5] = ["alert", "oom", "port", "crash", "boot_end"];
/// Those sysman can install, known here because asking for them runs other programs.
const OFFERED: [&str; 4] = ["Claude", "Codex", "OpenCode", "goose"];

pub fn run(args: &[String]) {
    std::panic::set_hook(Box::new(|_| {}));
    let [program, at, dashes, words @ ..] = args else {
        return;
    };
    let (Ok(at), "--") = (at.parse(), dashes.as_str()) else {
        return;
    };
    let (program, words) = (program.clone(), words.to_vec());
    let lines = gather(WAIT, move |out| answer(&program, &words, at, out));
    let _closed = std::io::stdout().lock().write_all(lines.as_bytes());
}

/// What the work sends within the time, one answer on each line.
fn gather(limit: Duration, work: impl FnOnce(Sender<String>) + Send + 'static) -> String {
    let until = Instant::now() + limit;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || work(tx));
    let mut seen = HashSet::new();
    let mut out = String::new();
    while let Ok(line) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
        let value = line.split('\t').next().unwrap_or_default().to_owned();
        if (line == FILES || seen.insert(value)) && seen.len() <= MOST {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

struct Out {
    cur: String,
    to: Sender<String>,
}

impl Out {
    fn give<V: AsRef<str>, A: AsRef<str>>(&self, answers: impl IntoIterator<Item = (V, A)>) {
        for (value, about) in answers {
            let value = value.as_ref();
            if value.starts_with(&self.cur) && clean(value) {
                let about = shorten(&outside(about.as_ref()), ABOUT_CHARS);
                let _gone = self.to.send(format!("{value}\t{about}"));
            }
        }
    }

    /// A name from the system, which the programs would read as an option if it began like one.
    fn names(&self, answers: impl IntoIterator<Item = (String, String)>) {
        self.give(answers.into_iter().filter(|(name, _)| !name.starts_with('-')));
    }

    fn options(&self, options: &[&str]) {
        self.give(options.iter().map(|o| (*o, about(o))));
    }

    fn files(&self) {
        let _gone = self.to.send(FILES.into());
    }
}

/// A name with these could not be typed back as it is, and a terminal might obey it.
fn clean(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(|c| c.is_control() || invisible(c))
}

fn answer(program: &str, words: &[String], at: usize, to: Sender<String>) {
    if at == 0 || at > words.len() {
        return;
    }
    let cur = words.get(at).cloned().unwrap_or_default();
    let before: Vec<&str> = words[1..at].iter().map(String::as_str).collect();
    let line: Vec<&str> = words
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != 0 && *i != at)
        .map(|(_, w)| w.as_str())
        .collect();
    let out = Out { cur, to };
    match program {
        "sysmanctl" => sysmanctl(&before, &line, &out),
        "sysman" => sysman(&before, &line, &out),
        "sysmand" => sysmand(&before, &line, &out),
        _ => {}
    }
}

fn sysman(before: &[&str], line: &[&str], out: &Out) {
    match before {
        [] => out.give([
            ("--open", "show a screen"),
            ("ask", "ask what is wrong with this computer"),
            ("mark", "remember this moment"),
            ("--help", about("--help")),
        ]),
        ["--open"] => out.give(SCREENS.map(|s| (s, "screen"))),
        ["mark"] => out.options(&["--help"]),
        ["ask", rest @ ..] if !rest.contains(&"--") => match rest {
            [.., "--unit"] => {
                let user = line.contains(&"--user");
                out.names(unit_answers(units_of(&[user]), |_| true));
            }
            [.., "--pid"] => out.names(pid_answers()),
            [.., "--event"] => out.give(KINDS.map(|k| (k, "kind of event"))),
            ["--event", kind] => out.names(event_keys(kind)),
            [] => out.options(&["--unit", "--user", "--pid", "--event", "--help"]),
            ["--user"] => out.options(&["--unit"]),
            ["--unit", _] => out.options(&["--user"]),
            _ => {}
        },
        _ => {}
    }
}

fn sysmand(before: &[&str], line: &[&str], out: &Out) {
    if before.last() == Some(&"--config") {
        return out.files();
    }
    let used = |o: &str| line.contains(&o);
    let reads = used("--once") || used("--log");
    let free = ["--config", "--once", "--log", "--help"].into_iter();
    let free = free.filter(|o| !used(o) && !(reads && matches!(*o, "--once" | "--log")));
    out.options(&free.collect::<Vec<_>>());
}

fn sysmanctl(before: &[&str], line: &[&str], out: &Out) {
    let mut command = None;
    let mut positionals = Vec::new();
    let mut ended = false;
    let mut words = before.iter();
    while let Some(word) = words.next() {
        if *word == "--" && !ended {
            ended = true;
        } else if word.starts_with('-') && !ended {
            if takes_value(word) && words.next().is_none() {
                return values(command, word, out);
            }
        } else if command.is_none() {
            command = Command::named(word);
        } else {
            positionals.push(*word);
        }
    }
    let Some(command) = command else {
        if !out.cur.starts_with('-') {
            out.give(commands());
        }
        if !ended && (out.cur.is_empty() || out.cur.starts_with('-')) {
            out.options(&unused(GLOBAL, line));
        }
        return;
    };
    let options = unused(&options_of(command, positionals.first().copied()), line);
    // `logs` also takes `-unit:x`, which leaves lines out
    if !ended && out.cur.starts_with('-') {
        out.options(&options);
        if command != Command::Logs || out.cur.starts_with("--") {
            return;
        }
    }
    let first = positionals.is_empty();
    let number = out.cur.starts_with(|c: char| c.is_ascii_digit());
    let user = line.contains(&"--user");
    match command {
        Command::Why if first && number => out.names(pid_answers()),
        Command::Why if first => {
            out.give(
                why::UNDERSTOOD
                    .split(", ")
                    .filter_map(|w| (w != "a program or service name").then_some((w, "likely causes"))),
            );
            let all = units_of(&[false, true]);
            let (failed, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|u| units::rank(u) == 0);
            out.names(unit_answers(failed, |_| true));
            out.names(program_answers());
            out.names(unit_answers(rest, |_| true));
        }
        Command::Files if first && !line.contains(&"--deleted") => {
            if number {
                out.names(pid_answers());
            } else {
                out.files();
            }
        }
        Command::Processes if number => out.names(pid_answers()),
        Command::Processes => out.names(program_answers()),
        Command::Connections => {
            out.names(program_answers());
            out.names(unit_answers(units_of(&[false, true]), |u| u.kind == "service"));
        }
        Command::Services => {
            let managers: &[bool] = if user { &[true] } else { &[false, true] };
            out.names(unit_answers(units_of(managers), |u| u.kind == "service"));
        }
        Command::Logs if line.contains(&"--files") => out.names(log_files()),
        Command::Logs => log_words(out),
        Command::Moment if first => out.give(TIMES),
        Command::Agent if first => out.give([
            ("status", "what was found and written"),
            ("setup", "show the files, ask, write them"),
            ("remove", "take away what sysman wrote"),
        ]),
        Command::Assistants => match positionals[..] {
            [] => out.give([
                ("list", "each one, and what comes next"),
                ("connect", "install or connect one"),
                ("update", "one, or all"),
                ("check", "whether it starts"),
                ("remove", "take away what sysman installed"),
                ("first", "the one Ask uses first"),
            ]),
            [sub] => {
                let found = sysman_data::agent::present();
                let ready: Vec<&str> = found.iter().filter(|a| a.hosting.is_ok()).map(|a| a.name).collect();
                let root = sysman_config::data_dir().join("assistants");
                out.names(assistant_names(sub, &ready, &root));
            }
            _ => {}
        },
        Command::Case => match positionals[..] {
            [] => out.give([
                ("list", "the cases, newest first"),
                ("add", "open one"),
                ("show", "all of one"),
                ("note", "write a note"),
                ("tried", "say what was tried"),
                ("close", "say how it ended"),
                ("remove", "remove one"),
            ]),
            ["show" | "note" | "tried" | "remove"] => out.names(case_ids(false)),
            ["close"] => out.names(case_ids(true)),
            _ => {}
        },
        Command::About | Command::Now | Command::Boot | Command::Mcp if !ended && out.cur.is_empty() => {
            out.options(&options);
        }
        _ => {}
    }
}

fn options_of(command: Command, sub: Option<&str>) -> Vec<&'static str> {
    let own: &[&str] = match command {
        Command::Agent if sub == Some("setup") => return vec!["--for", "--replace", "--help"],
        Command::Agent | Command::Mcp => return vec!["--help"],
        Command::Assistants if matches!(sub, Some("connect" | "install" | "update" | "remove")) => {
            return vec!["--json", "--yes", "--help"];
        }
        Command::Assistants => return vec!["--json", "--help"],
        Command::Processes => &["--by"],
        Command::Services => &["--failed", "--all", "--user"],
        Command::Connections => &["--listening"],
        Command::Files => &["--deleted"],
        Command::Boot => &["--compare"],
        Command::Changes => &["--since"],
        Command::Logs => &["--similar", "--files"],
        Command::Case => match sub {
            Some("show") => &["--report"],
            Some("add") => &["--title", "--moment", "--unit", "--by"],
            Some("note") => &["--by"],
            Some("tried") => &["--what", "--command", "--helped", "--by"],
            Some("close") => &["--cause", "--fix", "--helped", "--by"],
            _ => &[],
        },
        Command::About | Command::Now | Command::Why | Command::Moment => &[],
    };
    own.iter().chain(BASE).copied().collect()
}

/// `--unit` may be given more than once.
fn unused<'a>(options: &[&'a str], line: &[&str]) -> Vec<&'a str> {
    let free = |o: &&str| *o == "--unit" || !line.contains(o);
    options.iter().copied().filter(free).collect()
}

fn takes_value(option: &str) -> bool {
    matches!(
        option,
        "--limit"
            | "--since"
            | "--by"
            | "--for"
            | "--title"
            | "--moment"
            | "--unit"
            | "--what"
            | "--command"
            | "--helped"
            | "--cause"
            | "--fix"
    )
}

fn values(command: Option<Command>, option: &str, out: &Out) {
    match (command, option) {
        (Some(Command::Processes), "--by") => out.give([
            ("cpu", "processor time"),
            ("memory", "memory held"),
            ("disk", "disk read and written"),
            ("started", "newest first"),
        ]),
        (Some(Command::Case), "--helped") => out.give([("yes", "it helped"), ("no", "it did not"), ("unknown", "")]),
        (Some(Command::Case), "--unit") => out.names(unit_answers(units_of(&[false, true]), |_| true)),
        (Some(Command::Case), "--moment") | (Some(Command::Changes), "--since") => out.give(TIMES),
        (Some(Command::Agent), "--for") => out.names(agent::found_names()),
        _ => {}
    }
}

fn assistant_names(sub: &str, ready: &[&str], root: &Path) -> Vec<(String, String)> {
    let installed = |name: &str| {
        let versions = std::fs::read_dir(root.join(name.to_lowercase()));
        versions
            .into_iter()
            .flatten()
            .flatten()
            .any(|v| v.path().join("sysman.json").is_file())
    };
    let names: Vec<&str> = match sub {
        "connect" | "install" => OFFERED.into_iter().filter(|n| !ready.contains(n)).collect(),
        "update" | "remove" => OFFERED.into_iter().filter(|n| installed(n)).collect(),
        "check" | "first" => ready.to_vec(),
        _ => vec![],
    };
    names.into_iter().map(|n| (n.to_lowercase(), n.to_owned())).collect()
}

fn about(option: &str) -> &'static str {
    match option {
        "--json" => "one JSON object instead of text",
        "--limit" => "lines of each list",
        "--help" => "tell more",
        "--version" => "the version",
        "--by" => "order, or who writes",
        "--failed" => "failed ones only",
        "--all" => "also those that do not run",
        "--user" => "your own services",
        "--listening" => "the open ports",
        "--deleted" => "deleted files that take space",
        "--compare" => "against the starts before",
        "--since" => "from when on",
        "--similar" => "count like lines together",
        "--files" => "the log files",
        "--for" => "one agent only",
        "--replace" => "also over pages you changed",
        "--yes" => "do not ask",
        "--title" => "what the problem is",
        "--moment" => "when it happened",
        "--unit" => "a service or unit",
        "--what" => "what was tried",
        "--command" => "the command that was run",
        "--helped" => "whether it helped",
        "--cause" => "what caused it",
        "--fix" => "what fixed it",
        "--report" => "to paste into a bug report",
        "--pid" => "a process",
        "--event" => "an event of the history",
        "--config" => "config file",
        "--once" => "print one reading, write nothing",
        "--log" => "print the crash log",
        _ => "",
    }
}

fn commands() -> impl Iterator<Item = (&'static str, &'static str)> {
    Command::ALL.into_iter().map(|c| {
        let name = c.name();
        let listed = HELP
            .lines()
            .find_map(|l| l.strip_prefix("  ")?.strip_prefix(name)?.strip_prefix(' '));
        let about = listed.and_then(|l| l.split("sysmanctl ").next()).unwrap_or_default();
        (name, about.trim())
    })
}

fn units_of(managers: &[bool]) -> Vec<Unit> {
    let mut all: Vec<Unit> = managers
        .iter()
        .filter_map(|&user| units::list(&*units::connect(user).ok()?, user).ok())
        .flatten()
        .collect();
    all.sort_by(units::order);
    all
}

fn unit_answers(all: Vec<Unit>, keep: impl Fn(&Unit) -> bool) -> impl Iterator<Item = (String, String)> {
    all.into_iter().filter(move |u| keep(u)).map(|u| {
        let state = if u.active.is_empty() { "not loaded" } else { &u.active };
        let about = format!("{state}: {}", u.description);
        (u.name, about)
    })
}

struct Running {
    pid: u32,
    name: String,
    own: bool,
}

/// Your own first, then by number.
fn running() -> Vec<Running> {
    use std::os::unix::fs::MetadataExt;
    let own_pid = std::process::id();
    let me = rustix::process::getuid().as_raw();
    let entries = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    let mut all: Vec<Running> = entries
        .filter_map(|e| {
            let pid = e.file_name().to_str()?.parse().ok().filter(|p| *p != own_pid)?;
            let comm = std::fs::read(e.path().join("comm")).ok()?;
            let name = String::from_utf8_lossy(&comm).trim_end_matches('\n').to_owned();
            let own = e.metadata().is_ok_and(|m| m.uid() == me);
            Some(Running { pid, name, own })
        })
        .collect();
    all.sort_by_key(|r| (!r.own, r.pid));
    all
}

fn pid_answers() -> impl Iterator<Item = (String, String)> {
    running().into_iter().map(|r| (r.pid.to_string(), r.name))
}

fn program_answers() -> impl Iterator<Item = (String, String)> {
    let mut seen = HashSet::new();
    let names = running().into_iter().filter(move |r| seen.insert(r.name.clone()));
    names.map(|r| (r.name, if r.own { "your program" } else { "program" }.to_owned()))
}

fn case_ids(open_only: bool) -> impl Iterator<Item = (String, String)> {
    let cases = cases::heads().map(|all| all.cases).unwrap_or_default();
    let cases = cases.into_iter().filter(move |c| !open_only || c.state == State::Open);
    cases.map(|c| (c.id, format!("{}: {}", c.state.words(), c.title)))
}

fn event_keys(kind: &str) -> Vec<(String, String)> {
    let history = History::open(&db_path());
    history.and_then(|h| events::keys(&h, kind, MOST)).unwrap_or_default()
}

fn log_files() -> impl Iterator<Item = (String, String)> {
    let mut options = logs::file_options();
    options.limit = FILES_WAIT;
    let found = journal::files::allowed_sources(&options);
    found.sources.into_iter().filter_map(|s| {
        let path = s.path.to_str()?.to_owned();
        Some((path, s.program))
    })
}

/// `key:` while the key is typed, then what that key takes.
fn log_words(out: &Out) {
    let not = if out.cur.starts_with('-') { "-" } else { "" };
    let Some((key, _)) = out.cur[not.len()..].split_once(':') else {
        return out.give(KEYS.map(|k| (format!("{not}{k}:"), key_about(k))));
    };
    let Some(key) = KEYS.into_iter().find(|k| *k == key) else {
        return;
    };
    let give = |all: &mut dyn Iterator<Item = (String, String)>| {
        let spelled = |value: &str| written(!not.is_empty(), &Part::Key(key), value);
        out.give(all.map(|(value, about)| (spelled(&value), about)));
    };
    let fixed = |all: &[(&str, &str)]| {
        all.iter()
            .map(|(v, a)| (v.to_string(), a.to_string()))
            .collect::<Vec<_>>()
    };
    match key {
        "unit" => give(&mut unit_answers(units_of(&[false, true]), |_| true)),
        "since" | "until" | "around" => give(&mut fixed(&TIMES).into_iter()),
        "prio" => give(&mut LEVELS.iter().map(|l| (l.to_string(), "and worse".to_owned()))),
        "cat" => give(
            &mut Category::ALL
                .iter()
                .map(|c| (c.key().to_owned(), "category".to_owned())),
        ),
        "boot" => give(&mut fixed(&[("0", "this start"), ("-1", "the one before"), ("-2", "two before")]).into_iter()),
        "file" => {
            let journal = (JOURNAL.to_owned(), "the system log".to_owned());
            give(&mut std::iter::once(journal).chain(log_files()));
        }
        "pid" => give(&mut pid_answers()),
        "source" => give(&mut program_answers()),
        "user" => give(&mut account_names("/etc/passwd")),
        "group" => give(&mut account_names("/etc/group")),
        _ => {}
    }
}

fn key_about(key: &str) -> &'static str {
    match key {
        "file" => "a log file",
        "unit" => "of a service or unit",
        "source" => "who wrote the line",
        "cat" => "category",
        "prio" => "this level and worse",
        "boot" => "of one start",
        "user" => "of a user",
        "group" => "of a group",
        "exe" => "path of a program",
        "app" => "of an application",
        "pid" => "of a process",
        "session" => "of a sign-in",
        "run" => "of one run of a service",
        "since" => "from a time on",
        "until" => "up to a time",
        "around" => "near a time",
        _ => "",
    }
}

fn account_names(file: &str) -> impl Iterator<Item = (String, String)> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let names: Vec<_> = text
        .lines()
        .filter_map(|l| l.split(':').next().filter(|n| !n.is_empty()))
        .map(|n| (n.to_owned(), String::new()))
        .collect();
    names.into_iter()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use sysman_data::logs::Query;

    use super::*;

    const SYSMAN: &str = include_str!("../../sysman/src/main.rs");
    const SYSMAND: &str = include_str!("../../sysmand/src/main.rs");
    const REQUEST: &str = include_str!("../../sysman/src/request.rs");

    fn offered(program: &str, line: &str) -> Vec<String> {
        let words: Vec<String> = line.split(' ').map(str::to_owned).collect();
        let at = words.len() - 1;
        let (program, all) = (program.to_owned(), words);
        let lines = gather(Duration::from_secs(5), move |to| answer(&program, &all, at, to));
        lines
            .lines()
            .map(|l| l.split('\t').next().unwrap().to_owned())
            .collect()
    }

    fn all_offered(program: &str, lines: &[&str]) -> BTreeSet<String> {
        lines.iter().flat_map(|l| offered(program, l)).collect()
    }

    fn usage(source: &str) -> &str {
        let text = source.split_once("const USAGE: &str = ").unwrap().1;
        text.split_once("\";").unwrap().0
    }

    fn options(text: &str) -> BTreeSet<String> {
        text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .filter(|w| w.starts_with("--") && w.len() > 2)
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn sysman_is_offered_all_that_its_usage_and_parser_take() {
        let got = all_offered(
            "sysman",
            &["sysman ", "sysman ask ", "sysman --open ", "sysman ask --event "],
        );
        let mut taken = options(usage(SYSMAN));
        taken.insert("--help".into());
        assert_eq!(
            got.iter()
                .filter(|w| w.starts_with("--"))
                .cloned()
                .collect::<BTreeSet<_>>(),
            taken
        );
        let commands = usage(SYSMAN)
            .lines()
            .filter(|l| l.starts_with("usage: ") || l.starts_with(' '))
            .filter_map(|l| l.split_once("sysman ")?.1.split("  ").next()?.split_whitespace().next())
            .filter(|w| w.chars().all(|c| c.is_ascii_lowercase()));
        for command in commands {
            assert!(got.contains(command), "{command}");
        }
        let parser = SYSMAN.split("#[cfg(test)]\nmod tests").next().unwrap();
        let screens = parser
            .split("[\"--open\", \"")
            .skip(1)
            .map(|s| s.split('"').next().unwrap());
        let kinds = REQUEST
            .split_once("impl EventKind")
            .unwrap()
            .1
            .split_once("fn name(self)")
            .unwrap()
            .1
            .split("\n    }\n")
            .next()
            .unwrap();
        let kinds = kinds.split("=> \"").skip(1).map(|s| s.split('"').next().unwrap());
        for word in screens.chain(kinds) {
            assert!(got.contains(word), "{word}");
        }
    }

    #[test]
    fn sysmand_is_offered_all_that_its_usage_takes() {
        let mut taken = options(usage(SYSMAND));
        taken.insert("--help".into());
        assert_eq!(all_offered("sysmand", &["sysmand "]), taken);
    }

    #[test]
    fn what_is_on_the_line_is_not_offered_again_and_a_double_dash_ends_options() {
        let got = offered("sysmanctl", "sysmanctl --json processes -");
        assert!(
            got.contains(&"--by".into()) && !got.contains(&"--json".into()),
            "{got:?}"
        );
        assert_eq!(offered("sysmanctl", "sysmanctl processes -- -"), Vec::<String>::new());
        assert_eq!(
            offered("sysmanctl", "sysmanctl processes --limit "),
            Vec::<String>::new()
        );
        assert_eq!(offered("sysmand", "sysmand --once -"), ["--config", "--help"]);
        assert_eq!(offered("sysman", "sysman ask --user "), ["--unit"]);
        assert_eq!(offered("sysman", "sysman ask --unit x.service "), ["--user"]);
        assert_eq!(offered("sysman", "sysman ask why is it "), Vec::<String>::new());
    }

    #[test]
    fn fixed_words_stand_where_they_can_be_typed() {
        assert_eq!(
            offered("sysmanctl", "sysmanctl case "),
            ["list", "add", "show", "note", "tried", "close", "remove"]
        );
        assert_eq!(
            offered("sysmanctl", "sysmanctl case tried c1 --helped "),
            ["yes", "no", "unknown"]
        );
        assert_eq!(offered("sysmanctl", "sysmanctl agent "), ["status", "setup", "remove"]);
        assert_eq!(offered("sysmanctl", "sysmanctl processes --by m"), ["memory"]);
        assert!(offered("sysmanctl", "sysmanctl why sl").contains(&"slow".into()));
        assert!(!offered("sysmanctl", "sysmanctl case show c1 -").contains(&"--fix".into()));
        assert!(commands().all(|(name, about)| !name.is_empty() && !about.is_empty()));
    }

    #[test]
    fn an_assistant_is_offered_only_where_the_command_can_do_something_with_it() {
        assert_eq!(
            offered("sysmanctl", "sysmanctl assistants "),
            ["list", "connect", "update", "check", "remove", "first"]
        );
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("codex/1.0")).unwrap();
        std::fs::write(root.path().join("codex/1.0/sysman.json"), "{}").unwrap();
        let names = |sub| {
            let all = assistant_names(sub, &["Claude"], root.path());
            all.into_iter().map(|(name, _)| name).collect::<Vec<_>>()
        };
        assert_eq!(names("connect"), ["codex", "opencode", "goose"]);
        assert_eq!(names("remove"), ["codex"]);
        assert_eq!(names("update"), ["codex"]);
        assert_eq!(names("first"), ["claude"]);
    }

    #[test]
    fn the_names_and_folders_kept_here_are_those_sysman_installs() {
        let catalogue = include_str!("../../data/src/agent/setup/catalogue.rs");
        let of = |key: &str| {
            let after = catalogue.split(key).skip(1);
            after.filter_map(|s| s.split('"').next()).collect::<Vec<_>>()
        };
        assert_eq!(of("\n            name: \""), OFFERED);
        assert_eq!(of("\n            id: \""), OFFERED.map(str::to_lowercase));
    }

    #[test]
    fn what_is_offered_for_a_search_of_the_log_is_understood_by_it() {
        let now = 1_800_000_000_000_000;
        let understood = |word: &str| {
            let query = Query::parse(word, now, &jiff::tz::TimeZone::UTC);
            assert!(query.problems.is_empty(), "{word}: {:?}", query.problems);
        };
        assert_eq!(offered("sysmanctl", "sysmanctl logs ").len(), KEYS.len());
        for key in ["since", "until", "around", "prio", "cat", "boot"] {
            let got = offered("sysmanctl", &format!("sysmanctl logs {key}:"));
            assert!(!got.is_empty(), "{key}");
            got.iter().for_each(|w| understood(w));
        }
        assert_eq!(offered("sysmanctl", "sysmanctl logs -prio:er"), ["-prio:err"]);
        for (time, _) in TIMES {
            assert!(
                crate::changes::when(time, now, &jiff::tz::TimeZone::UTC).is_some(),
                "{time}"
            );
        }
    }

    #[test]
    fn names_from_outside_cannot_break_the_answer() {
        let lines = gather(Duration::from_secs(5), |to| {
            let out = Out { cur: String::new(), to };
            let about = "a\tb\nc \u{1b}[31md\u{202e}";
            out.names(
                ["$(x) 'y\"", "a\tb", "a\nb", "\u{1b}]0;t\u{7}", "-.mount", ""]
                    .map(|n| (n.to_owned(), about.to_owned())),
            );
        });
        assert_eq!(lines, "$(x) 'y\"\ta b c d\n");
    }

    #[test]
    fn what_is_slow_is_left_out_and_what_came_is_kept() {
        let started = Instant::now();
        let lines = gather(Duration::from_millis(50), |to| {
            to.send("first\t".into()).unwrap();
            thread::sleep(Duration::from_secs(60));
        });
        assert_eq!(lines, "first\t\n");
        assert!(started.elapsed() < Duration::from_secs(5));
        let many = gather(Duration::from_secs(5), |to| {
            (0..MOST * 2).for_each(|n| to.send(format!("{n}\t")).unwrap());
        });
        assert_eq!(many.lines().count(), MOST);
    }
}
