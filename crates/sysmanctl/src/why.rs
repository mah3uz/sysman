use std::fmt::Write;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use jiff::tz::TimeZone;
use serde::Serialize;
use sysman_data::cause::{self, Action, Answer, Cause, Outcome, Source as Read, Start, Thing, Try};
use sysman_data::now::{self, Mounted};
use sysman_data::units;
use sysman_data::why::{self, Why};

use crate::common::{
    self, More, NotRead, Options, Report, command_line, named, naming, outside, rfc3339, short, unit_named, word,
};

pub const HELP: &str = "sysmanctl why THING|WORDS [--limit N] [--json]
A PID or the exact name of a running program: why it runs, what started it, what would start it
again. An exact unit (sshd.service) or mount point, or words: the likely causes, best first, with
the evidence and how sure. Words that are understood: slow, hot, fan, battery, disk full, boot,
changed, crashed, turned off, internet, sound, bluetooth, wifi, screen, printer, camera,
computer, or the name of a program or service. Nothing is repaired; commands are only shown.
Example: sysmanctl why slow";

pub const UNDERSTOOD: &str = "slow, hot, fan, battery, disk full, boot, changed, crashed, turned off, internet, sound, \
                          bluetooth, wifi, screen, printer, camera, computer, a program or service name";
const PROGRAMS: usize = 5;
pub const CAUSES: usize = 5;
const LOOKED: usize = 10;
const WAIT: Duration = Duration::from_secs(10);
const ENDINGS: [&str; 9] = [
    ".service",
    ".socket",
    ".timer",
    ".mount",
    ".automount",
    ".swap",
    ".path",
    ".scope",
    ".target",
];
const SANDBOXED: &str = "Why a program runs can't be told from here: only the sandbox's own processes are seen.";

#[derive(Debug, Serialize)]
pub struct Running {
    pub pid: u32,
    pub name: String,
    pub why: String,
    /// From what started it down to the program.
    pub chain: Vec<String>,
    pub unit: Option<String>,
    pub if_ended: Option<String>,
    pub facts: Vec<String>,
    pub evidence: Vec<(String, String)>,
    pub see: Vec<String>,
    /// Names from outside that the sentences above may hold.
    #[serde(skip)]
    names: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Proof {
    pub source: &'static str,
    pub at: Option<String>,
    pub text: String,
}

#[derive(Debug, Serialize)]
pub struct Command {
    pub says: String,
    pub command: String,
}

#[derive(Debug, Serialize)]
pub struct Likely {
    pub about: String,
    pub cause: String,
    pub sure: &'static str,
    pub why: Vec<String>,
    pub evidence: Vec<Proof>,
    pub results: Vec<String>,
    pub see: Vec<Command>,
    /// Never run by this program.
    pub a_person_can: Vec<String>,
    #[serde(skip)]
    shown: String,
}

#[derive(Debug, Serialize)]
pub struct Looked {
    pub name: String,
    pub state: String,
    #[serde(skip)]
    shown: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Data {
    pub asked: String,
    pub mode: &'static str,
    pub summary: String,
    /// False when the time ran out or something could not be read.
    pub complete: bool,
    pub processes: Vec<Running>,
    pub about: Vec<String>,
    pub causes: Vec<Likely>,
    pub looked_at: Vec<Looked>,
    pub read: Vec<&'static str>,
    pub outside_the_computer: Vec<String>,
    pub more: Vec<More>,
    pub not_read: Vec<NotRead>,
    #[serde(skip)]
    names: Vec<String>,
}

trait Source {
    /// Running processes of this exact name, oldest first.
    fn named(&self, name: &str) -> Vec<u32>;
    fn running(&self, pid: u32) -> Option<(String, Why)>;
    fn mounted(&self, path: &str) -> std::io::Result<Option<Mounted>>;
    fn is_own_unit(&self, name: &str) -> bool;
    /// What the unit calls itself, which `why` puts into its sentence.
    fn description(&self, unit: &str, user: bool) -> Option<String>;
    /// The answer, and whether it was read to the end.
    fn causes(&self, start: &Start) -> (Answer, bool);
}

struct Live;

fn comm(pid: u32) -> String {
    let comm = fs::read(format!("/proc/{pid}/comm")).unwrap_or_default();
    String::from_utf8_lossy(&comm).trim().to_owned()
}

impl Source for Live {
    fn named(&self, name: &str) -> Vec<u32> {
        let own = std::process::id();
        let mut found: Vec<(u64, u32)> = fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
            .filter(|pid| *pid != own)
            .filter(|pid| {
                let line = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
                let first = line.split(|b| *b == 0).next().unwrap_or_default();
                let program = Path::new(std::ffi::OsStr::from_bytes(first)).file_name();
                comm(*pid) == name || program.is_some_and(|p| p.as_bytes() == name.as_bytes())
            })
            .map(|pid| (sysman_data::open_files::start_time(pid).unwrap_or(0), pid))
            .collect();
        found.sort_unstable();
        found.into_iter().map(|f| f.1).collect()
    }

    fn running(&self, pid: u32) -> Option<(String, Why)> {
        let start = sysman_data::open_files::start_time(pid)?;
        Some((comm(pid), why::explain(pid, start, &[])))
    }

    fn mounted(&self, path: &str) -> std::io::Result<Option<Mounted>> {
        now::mounted(path)
    }

    fn is_own_unit(&self, name: &str) -> bool {
        let has = |user| {
            let list = units::connect(user).and_then(|m| units::list(&*m, user));
            list.is_ok_and(|l| l.iter().any(|u| u.name == name))
        };
        !has(false) && has(true)
    }

    fn description(&self, unit: &str, user: bool) -> Option<String> {
        let id = units::Id {
            name: unit.to_owned(),
            user,
        };
        let (read, _) = units::read(&*units::connect(user).ok()?, &id).ok()?;
        Some(read.description)
    }

    fn causes(&self, start: &Start) -> (Answer, bool) {
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        thread::spawn(move || {
            thread::sleep(WAIT);
            stop.store(true, Ordering::Relaxed);
        });
        let answer = cause::find(start, &cancel, &mut |_| {});
        (answer, !cancel.load(Ordering::Relaxed))
    }
}

/// One step of the chain: a unit, or a program's name with its PID.
fn link(text: &str) -> (&str, String) {
    if let Some((unit, times)) = text.rsplit_once(" · restarted ")
        && times
            .trim_end_matches('s')
            .strip_suffix(" time")
            .is_some_and(|n| n.parse::<u64>().is_ok())
    {
        return (unit, format!("{} · restarted {times}", unit_named(unit)));
    }
    if let Some((name, pid)) = text.rsplit_once(' ')
        && pid.parse::<u32>().is_ok()
    {
        return (name, format!("{} {pid}", named(name)));
    }
    let unit = ENDINGS.iter().chain(&[".slice"]).any(|e| text.ends_with(e));
    let shown = match text {
        "…" => text.to_owned(),
        _ if unit => unit_named(text),
        _ => named(text),
    };
    (text, shown)
}

fn running(pid: u32, name: &str, why: Why, description: Option<String>) -> Running {
    let user = if why.actions.user { " --user" } else { "" };
    let unit = why.actions.unit.as_deref();
    let mut see = Vec::new();
    if let Some(unit) = unit {
        see.push(format!("sysmanctl services {}{user}", word(&outside(unit))));
    }
    see.push(format!("sysmanctl files {pid}"));
    let mut facts: Vec<String> = why.facts.iter().chain(&why.notes).map(|f| outside(f)).collect();
    if let Some(command) = &why.actions.container_command {
        facts.push(format!("a person can run: {}", outside(command)));
    }
    let names = why
        .chain
        .iter()
        .map(|c| outside(link(c).0))
        .chain(description.map(|d| outside(&d)))
        .collect();
    Running {
        names,
        pid,
        name: outside(name),
        why: outside(&why.sentence),
        chain: why.chain.iter().map(|c| outside(c)).collect(),
        unit: unit.map(outside),
        if_ended: why.if_you_end.as_deref().map(outside),
        facts,
        evidence: why.evidence.iter().map(|(k, v)| (outside(k), outside(v))).collect(),
        see,
    }
}

fn explain(source: &dyn Source, pids: &[u32], options: &Options, data: &mut Data) -> bool {
    data.mode = "process";
    if options.here.own_processes {
        data.summary = SANDBOXED.into();
        return false;
    }
    let mut shown: Vec<u32> = pids.to_vec();
    let limit = options.limit.unwrap_or(PROGRAMS);
    data.more.extend(common::cut(
        &mut shown,
        limit,
        "processes",
        &format!("sysmanctl why {}", word(&data.asked)),
    ));
    data.processes = shown
        .into_iter()
        .filter_map(|pid| {
            let (name, why) = source.running(pid)?;
            let unit = why.actions.unit.as_deref();
            let description = unit.and_then(|u| source.description(u, why.actions.user));
            Some(running(pid, &name, why, description))
        })
        .collect();
    data.complete = true;
    let count = pids.len();
    data.summary = match (data.processes.first(), count) {
        (None, _) => format!("There is no process {}.", data.asked),
        (Some(_), 1) => "1 process.".into(),
        _ => format!("{count} processes are called that."),
    };
    !data.processes.is_empty()
}

fn command_of(action: &Action) -> String {
    let unit = |verb: &str, id: &units::Id| {
        let user = if id.user { " --user" } else { "" };
        format!("systemctl{user} {verb} {}", word(&outside(&id.name)))
    };
    match action {
        Action::Restart(id) => unit("restart", id),
        Action::Start(id) => unit("start", id),
        Action::End { pid, .. } => format!("kill {pid}"),
    }
}

/// The command of this program that shows more of the thing.
fn more_of(thing: &Thing) -> Option<String> {
    let of = |command: &str, name: &str| format!("sysmanctl {command} {}", word(name));
    match thing {
        Thing::Unit { name, user: false } => Some(of("services", name)),
        Thing::Unit { name, user: true } => Some(format!("{} --user", of("services", name))),
        Thing::Program(name) => Some(of("processes", name)),
        Thing::Mount(mount) => Some(of("files", mount)),
        Thing::Process { pid, .. } => Some(format!("sysmanctl why {pid}")),
        Thing::Computer | Thing::Device(_) => None,
    }
}

fn label(thing: &Thing, label: &str) -> String {
    match thing {
        Thing::Computer => outside(label),
        Thing::Unit { .. } => unit_named(label),
        _ => named(label),
    }
}

fn likely(c: &Cause, tz: &TimeZone) -> Likely {
    let mut see: Vec<Command> = Vec::new();
    let mut a_person_can = Vec::new();
    for t in &c.tries {
        match t {
            Try::Look { command, says } => see.push(Command {
                says: outside(says),
                command: command_line(command),
            }),
            Try::Copy { command, says } => {
                a_person_can.push(format!("run: {} ({})", command_line(command), outside(says)))
            }
            Try::Act { action, says } => a_person_can.push(format!("run: {} ({})", command_of(action), outside(says))),
            Try::Say(says) => a_person_can.push(outside(says)),
        }
    }
    if let Some(command) = more_of(&c.thing) {
        see.push(Command {
            says: "More about it".into(),
            command,
        });
    }
    Likely {
        shown: label(&c.thing, &c.label),
        about: outside(&c.label),
        cause: outside(&c.sentence),
        sure: c.sure.words(),
        why: c.why.iter().map(|w| outside(w)).collect(),
        evidence: c
            .evidence
            .iter()
            .map(|e| Proof {
                source: e.source.title(),
                at: e.at_us.map(|t| rfc3339(t, tz)),
                text: outside(&e.text),
            })
            .collect(),
        results: c.results.iter().map(|r| outside(r)).collect(),
        see,
        a_person_can,
    }
}

fn no_unit(name: &str, answer: &Answer) -> String {
    let name = outside(name).replace('”', "'");
    if answer.unread.iter().any(|u| u.source == Read::UserServices) {
        format!("There is no unit of the system called “{name}”, and your own could not be read.")
    } else {
        format!("There is no unit called “{name}”.")
    }
}

fn mount(source: &dyn Source, path: &str, options: &Options, tz: &TimeZone, data: &mut Data) -> Result<bool, String> {
    let shown = outside(path).replace('”', "'");
    let mounted = match source.mounted(path) {
        Ok(Some(mounted)) => mounted,
        Ok(None) => {
            return Err(format!(
                "{} is not a mount point. Who uses it, {}",
                named(path),
                common::see(&format!("sysmanctl files {}", word(path)))
            ));
        }
        Err(e) => {
            data.mode = "causes";
            data.summary = "The mounts could not be read.".into();
            data.not_read.push(NotRead::new("mounts", outside(&e.to_string())));
            return Ok(false);
        }
    };
    let Some(watched) = mounted.watched else {
        data.mode = "causes";
        data.summary = format!(
            "“{shown}” is mounted ({}). sysman does not watch this mount, so nothing is recorded of it.",
            unit_named(&mounted.file_system)
        );
        data.not_read.push(NotRead::new(
            "what may be wrong with it",
            "known only for disks that are watched",
        ));
        return Ok(false);
    };
    let start = Start::Thing {
        thing: Thing::Mount(watched.clone()),
        at_us: None,
    };
    let answered = causes(source, &start, options, tz, data)?;
    if watched != path {
        let same = format!(
            "“{shown}” is on the same disk as “{}”; this is about that disk.",
            outside(&watched).replace('”', "'")
        );
        data.about.insert(0, same);
    }
    Ok(answered)
}

fn causes(
    source: &dyn Source,
    start: &Start,
    options: &Options,
    tz: &TimeZone,
    data: &mut Data,
) -> Result<bool, String> {
    data.mode = "causes";
    let (answer, ended) = source.causes(start);
    let blind = answer
        .unread
        .iter()
        .any(|u| matches!(u.source, Read::SystemServices | Read::Programs));
    if matches!(answer.outcome, Outcome::NotKnown(_)) && ended && !blind {
        return Err(format!(
            "Not understood: {}. Understood are: {UNDERSTOOD}.",
            named(&data.asked)
        ));
    }
    let unread: Vec<_> = answer.unread.iter().filter(|u| cause::matters(&answer, u)).collect();
    data.complete = ended && unread.is_empty();
    let limit = options.limit.unwrap_or(CAUSES);
    let command = format!("sysmanctl why {}", word(&data.asked));
    let mut found: Vec<&Cause> = answer.causes.iter().collect();
    data.more.extend(common::cut(&mut found, limit, "causes", &command));
    data.summary = if found.is_empty() {
        match (start, &answer.outcome) {
            (
                Start::Thing {
                    thing: Thing::Unit { name, .. },
                    ..
                },
                Outcome::NotPresent(_),
            ) => no_unit(name, &answer),
            _ => {
                let (title, detail) = cause::summed_up(&answer);
                format!("{title}. {detail}").trim_end().to_owned()
            }
        }
    } else {
        "What may be behind it, the most likely first:".into()
    };
    if !ended {
        data.summary = format!(
            "Incomplete: not all was read within {} seconds. {}",
            WAIT.as_secs(),
            data.summary
        );
    }
    let mut looked: Vec<Looked> = answer
        .looked_at
        .iter()
        .filter(|l| l.thing != Thing::Computer && !answer.causes.iter().any(|c| c.thing == l.thing))
        .map(|l| Looked {
            shown: label(&l.thing, &l.label),
            name: outside(&l.label),
            state: outside(&l.state),
        })
        .collect();
    data.more.extend(common::cut(
        &mut looked,
        options.limit.unwrap_or(LOOKED),
        "things looked at",
        &command,
    ));
    data.looked_at = looked;
    let causes = answer.causes.iter().map(|c| &c.label);
    data.names = causes
        .chain(answer.looked_at.iter().map(|l| &l.label))
        .chain(&answer.names)
        .map(|l| outside(l))
        .collect();
    data.causes = found.into_iter().map(|c| likely(c, tz)).collect();
    data.about = answer.about.iter().map(|a| outside(a)).collect();
    data.read = answer.read.iter().map(|s| s.title()).collect();
    data.outside_the_computer = answer.outside.iter().map(|o| outside(o)).collect();
    data.not_read
        .extend(unread.iter().map(|u| NotRead::new(u.source.title(), outside(&u.why))));
    Ok(!answer.read.is_empty())
}

fn text(data: &Data) -> String {
    let mut out = format!("{}\n", data.summary);
    let quoted = |text: &str| text.replace('"', "'");
    for p in &data.processes {
        let said = |sentence: &str| naming(sentence, &p.names);
        let _ = writeln!(out, "{} {}: {}", p.pid, named(&p.name), said(&p.why));
        for step in &p.chain {
            let _ = writeln!(out, "  from: {}", link(step).1);
        }
        for fact in &p.facts {
            let _ = writeln!(out, "  {}", said(fact));
        }
        for (key, value) in &p.evidence {
            let _ = writeln!(out, "  {key}: \"{}\"", quoted(value));
        }
        if let Some(ended) = &p.if_ended {
            let _ = writeln!(out, "  if ended: {}", said(ended));
        }
        for see in &p.see {
            let _ = writeln!(out, "  {}", common::see(see));
        }
    }
    let said = |sentence: &str| naming(sentence, &data.names);
    for line in &data.about {
        let _ = writeln!(out, "{}", said(line));
    }
    for (i, c) in data.causes.iter().enumerate() {
        let _ = writeln!(out, "{}. {} ({}): {}", i + 1, c.shown, c.sure, said(&c.cause));
        for why in &c.why {
            let _ = writeln!(out, "   {}", said(why));
        }
        for e in &c.evidence {
            let at = e.at.as_ref().map(|t| format!(" {}", short(t))).unwrap_or_default();
            let _ = writeln!(out, "   {}{at}: \"{}\"", e.source, quoted(&e.text));
        }
        for result in &c.results {
            let _ = writeln!(out, "   so: {}", said(result));
        }
        for see in &c.see {
            let _ = writeln!(out, "   {}", common::see(&see.command));
        }
        for can in &c.a_person_can {
            let lead = if can.starts_with("run: ") {
                "a person can"
            } else {
                "to try:"
            };
            let _ = writeln!(out, "   {lead} {}", said(can));
        }
    }
    if !data.looked_at.is_empty() {
        let looked: Vec<String> = data
            .looked_at
            .iter()
            .map(|l| {
                if l.state.is_empty() {
                    l.shown.clone()
                } else {
                    format!("{} ({})", l.shown, l.state)
                }
            })
            .collect();
        let _ = writeln!(out, "Also looked at, and not named as a cause: {}.", looked.join(", "));
    }
    if !data.read.is_empty() {
        let _ = writeln!(out, "Read: {}.", data.read.join(", "));
    }
    for line in &data.outside_the_computer {
        let _ = writeln!(out, "Outside the computer: {}", said(line));
    }
    for more in &data.more {
        let _ = writeln!(out, "{}", more.line());
    }
    common::not_read_text(&mut out, &data.not_read);
    out
}

fn answer(source: &dyn Source, options: &Options, tz: &TimeZone, data: &mut Data) -> Result<bool, String> {
    let asked = data.asked.clone();
    let one = options.words.len() == 1;
    if one && asked.bytes().all(|b| b.is_ascii_digit()) {
        let pid = asked.parse().map_err(|_| format!("{asked} is not a PID."))?;
        return Ok(explain(source, &[pid], options, data));
    }
    let thing = |thing| Start::Thing { thing, at_us: None };
    if one && ENDINGS.iter().any(|e| asked.ends_with(e)) {
        let user = source.is_own_unit(&asked);
        let description = source.description(&asked, user);
        let unit = thing(Thing::Unit { name: asked, user });
        let answered = causes(source, &unit, options, tz, data);
        data.names.extend(description.map(|d| outside(&d)));
        return answered;
    }
    if one && asked.starts_with('/') {
        let path = match asked.trim_end_matches('/') {
            "" => "/",
            path => path,
        };
        return mount(source, path, options, tz, data);
    }
    if one {
        let pids = source.named(&asked);
        if !pids.is_empty() {
            return Ok(explain(source, &pids, options, data));
        }
    }
    causes(source, &Start::Words(asked), options, tz, data)
}

fn report(source: &dyn Source, options: &Options, now_us: u64, tz: &TimeZone) -> Result<Report, String> {
    if options.words.is_empty() {
        return Err("Say what, as in sysmanctl why slow or sysmanctl why sshd.".into());
    }
    let mut data = Data {
        asked: options.words.join(" "),
        ..Data::default()
    };
    let answered = answer(source, options, tz, &mut data)?;
    Ok(Report {
        answered,
        text: common::render(options, "why", (now_us, tz), &data, || text(&data)),
    })
}

pub fn run(options: &Options) -> Result<Report, String> {
    report(&Live, options, common::now_us(), &TimeZone::system())
}

#[cfg(test)]
mod tests {
    use crate::common::tests::{HOSTILE, only_quoted};
    use sysman_data::cause::made_up::ask_about;
    use sysman_data::why::{Actions, Cause as Origin};

    use super::*;
    use crate::common::Format;
    use crate::here::Here;
    use crate::moment::tests::understood;

    macro_rules! case {
        ($name:literal) => {
            include_str!(concat!("../../data/src/cause/cases/", $name, ".toml"))
        };
    }

    struct Fake {
        ended: bool,
    }

    impl Source for Fake {
        fn named(&self, name: &str) -> Vec<u32> {
            if name == "editor" {
                (1..=7).collect()
            } else {
                Vec::new()
            }
        }

        fn running(&self, _: u32) -> Option<(String, Why)> {
            let why = Why {
                cause: Origin::Orphan,
                sentence: "Started by \u{1b}[1ma script token=s3cretvalue123".into(),
                chain: vec!["systemd".into(), "editor".into()],
                if_you_end: Some("It stays ended.".into()),
                evidence: vec![("cgroup".into(), "/user.slice".into())],
                notes: Vec::new(),
                facts: Vec::new(),
                actions: Actions {
                    unit: Some("editor.service".into()),
                    user: true,
                    ..Actions::default()
                },
            };
            Some(("editor".into(), why))
        }

        fn mounted(&self, path: &str) -> std::io::Result<Option<Mounted>> {
            let mounted = |file_system: &str, watched: Option<&str>| Mounted {
                file_system: file_system.into(),
                watched: watched.map(str::to_owned),
            };
            match path {
                "/" | "/home" => Ok(Some(mounted("btrfs", Some("/")))),
                "/run" => Ok(Some(mounted("tmpfs", None))),
                "/unread" => Err(std::io::Error::other("no /proc")),
                _ => Ok(None),
            }
        }

        fn is_own_unit(&self, _: &str) -> bool {
            false
        }

        fn description(&self, _: &str, _: bool) -> Option<String> {
            None
        }

        fn causes(&self, start: &Start) -> (Answer, bool) {
            let cancel = AtomicBool::new(false);
            (cause::find(start, &cancel, &mut |_| {}), self.ended)
        }
    }

    const ALL: Fake = Fake { ended: true };

    fn asked(source: &Fake, format: Format, words: &str, here: Here) -> Result<Report, String> {
        let options = Options {
            format,
            words: words.split(' ').map(str::to_owned).collect(),
            here,
            ..Options::default()
        };
        report(source, &options, 0, &TimeZone::UTC)
    }

    fn shown(words: &str, format: Format) -> String {
        asked(&ALL, format, words, Here::default()).unwrap().text
    }

    #[test]
    fn several_of_a_name_show_the_first_five_and_say_how_many_more() {
        let text = shown("editor", Format::Text);
        assert!(
            text.starts_with("7 processes are called that.\n1 \"editor\": Started by a script"),
            "{text}"
        );
        assert!(
            text.contains("2 more of the processes. Show all: sysmanctl why editor --limit 7"),
            "{text}"
        );
        assert!(!text.contains("s3cret") && !text.contains('\u{1b}'), "{text}");
        assert!(text.contains("see: sysmanctl services editor.service --user"), "{text}");
        for line in text.lines().filter_map(|l| l.trim().strip_prefix("see: ")) {
            understood(line);
        }
        let json: serde_json::Value = serde_json::from_str(&shown("editor", Format::Json)).unwrap();
        assert_eq!(json["processes"].as_array().unwrap().len(), 5);
        assert!(text.contains(json["processes"][0]["why"].as_str().unwrap()), "{text}");
    }

    #[test]
    fn a_sandbox_is_not_told_why_from_its_own_process_numbers() {
        let here = Here {
            limited: true,
            own_processes: true,
            ..Here::default()
        };
        let report = asked(&ALL, Format::Text, "7", here).unwrap();
        assert!(
            !report.answered && report.text.contains("can't be told"),
            "{}",
            report.text
        );
        assert!(!report.text.contains("Started by"), "{}", report.text);
    }

    #[test]
    fn advice_without_a_command_is_a_sentence_of_its_own() {
        ask_about(&[case!("no_sound_since_an_update_replaced_the_running_kernel")]);
        let text = shown("no sound", Format::Text);
        assert!(
            text.contains("\n   to try: Save your work and restart the computer."),
            "{text}"
        );
        assert!(!text.contains("a person can Save"), "{text}");
    }

    #[test]
    fn causes_come_with_evidence_and_repairs_are_only_named() {
        ask_about(&[case!("no_sound_because_the_sound_service_stopped_with_an_error")]);
        let text = shown("no sound", Format::Text);
        assert!(text.contains("\n1. ") && text.contains("(Very likely)"), "{text}");
        assert!(text.contains("a person can run: systemctl"), "{text}");
        assert!(text.contains("Read: "), "{text}");
        let json: serde_json::Value = serde_json::from_str(&shown("no sound", Format::Json)).unwrap();
        let cause = json["causes"][0]["cause"].as_str().unwrap();
        assert!(text.replace('"', "").contains(cause), "{text}");
        for see in json["causes"][0]["see"].as_array().unwrap() {
            let command = see["command"].as_str().unwrap();
            if command.starts_with("sysmanctl") {
                understood(command);
            }
        }
    }

    #[test]
    fn a_name_in_a_cause_asked_by_words_stays_inside_its_quotes() {
        ask_about(&[
            r#"unit = [{ name = "web.service", description = "Web shop server", load = "loaded", active = "failed", sub = "failed", result = "exit-code", exit_status = 1, since_ago = "3m" }]"#,
        ]);
        let text = shown("web", Format::Text);
        assert!(text.contains(r#""Web shop server" (web.service)"#), "{text}");
    }

    #[test]
    fn an_answer_that_ran_out_of_time_is_marked() {
        ask_about(&[case!("why_is_it_slow_now_when_nothing_is_unusual")]);
        let report = asked(&Fake { ended: false }, Format::Text, "slow", Here::default()).unwrap();
        assert!(report.text.starts_with("Incomplete: "), "{}", report.text);
    }

    #[test]
    fn words_nobody_understands_are_refused_with_the_list_and_each_listed_one_is_understood() {
        ask_about(&[case!("a_word_no_thing_here_has")]);
        let why = asked(&ALL, Format::Text, "frobnicate", Here::default()).err().unwrap();
        assert!(why.contains("Understood are: slow, ") && !why.contains('\n'), "{why}");
        for words in UNDERSTOOD.rsplit_once(", a program").unwrap().0.split(", ") {
            ask_about(&[case!("why_is_it_slow_now_when_nothing_is_unusual")]);
            assert!(asked(&ALL, Format::Text, words, Here::default()).is_ok(), "{words}");
        }
    }

    #[test]
    fn what_is_there_or_was_not_read_is_never_said_to_be_gone() {
        // an agent told that a mount is gone mounts it again, or restores what it held
        ask_about(&[case!("what_fills_the_disk")]);
        let ask = |words: &str| asked(&ALL, Format::Text, words, Here::default()).unwrap();
        let home = ask("/home").text;
        assert!(
            home.contains("“/home” is on the same disk as “/”; this is about that disk."),
            "{home}"
        );
        assert!(!home.contains("not here"), "{home}");
        assert!(!ask("/").text.contains("same disk"));
        let run = ask("/run");
        assert!(
            run.text.starts_with("“/run” is mounted (tmpfs). sysman does not watch"),
            "{}",
            run.text
        );
        assert!(!run.answered);
        assert!(ask("/unread").text.starts_with("The mounts could not be read.\n"));

        let never = ask("nosuch.service").text;
        assert!(
            never.starts_with("There is no unit called “nosuch.service”.\n"),
            "{never}"
        );
        ask_about(&["words = \"slow\"\n[unread]\nuser_units = \"no bus\""]);
        let half = ask("nosuch.service").text;
        assert!(half.starts_with("There is no unit of the system called “nosuch.service”, and your own could"));
        ask_about(&["words = \"slow\"\n[unread]\nsystem_units = \"no bus\""]);
        let unread = ask("sshd.service").text;
        assert!(
            unread.starts_with("sysman could not read what it needs") && !unread.contains("no unit"),
            "{unread}"
        );
        let json = asked(&ALL, Format::Json, "sshd.service", Here::default()).unwrap().text;
        assert!(json.contains("\"complete\":false"), "{json}");
    }

    #[test]
    fn a_folder_that_is_no_mount_is_refused_with_the_command_that_answers() {
        let why = asked(&ALL, Format::Text, "/srv/data", Here::default()).err().unwrap();
        assert!(why.contains("sysmanctl files /srv/data"), "{why}");
    }

    struct Hostile;

    impl Source for Hostile {
        fn named(&self, _: &str) -> Vec<u32> {
            vec![1]
        }

        fn running(&self, _: u32) -> Option<(String, Why)> {
            let why = Why {
                cause: Origin::Orphan,
                sentence: format!("System service {HOSTILE} (a.service)."),
                chain: vec![
                    HOSTILE.into(),
                    format!("{HOSTILE} · restarted 2 times"),
                    format!("{HOSTILE} 12"),
                ],
                if_you_end: Some(format!("It stays stopped until something asks for {HOSTILE}.")),
                evidence: vec![("cgroup".into(), HOSTILE.into())],
                notes: Vec::new(),
                facts: vec![format!("Runs in the container {HOSTILE}.")],
                actions: Actions {
                    unit: Some(HOSTILE.into()),
                    ..Actions::default()
                },
            };
            Some((HOSTILE.into(), why))
        }

        fn mounted(&self, _: &str) -> std::io::Result<Option<Mounted>> {
            Ok(Some(Mounted {
                file_system: HOSTILE.into(),
                watched: None,
            }))
        }

        fn is_own_unit(&self, _: &str) -> bool {
            false
        }

        fn description(&self, _: &str, _: bool) -> Option<String> {
            Some(HOSTILE.into())
        }

        fn causes(&self, _: &Start) -> (Answer, bool) {
            unreachable!()
        }
    }

    #[test]
    fn a_hostile_name_stays_inside_its_quotes() {
        let ask = |words: &str| {
            let options = Options {
                words: vec![words.into()],
                ..Options::default()
            };
            report(&Hostile, &options, 0, &TimeZone::UTC).unwrap().text
        };
        only_quoted(&ask("editor"));
        only_quoted(&ask("/mnt"));
        let thing = Thing::Program(HOSTILE.into());
        let cause = Likely {
            shown: label(&thing, HOSTILE),
            about: HOSTILE.into(),
            cause: format!("{HOSTILE} crashed."),
            sure: "Very likely",
            why: vec![format!("{HOSTILE} is using it.")],
            evidence: Vec::new(),
            results: vec![format!("{HOSTILE} stopped.")],
            see: Vec::new(),
            a_person_can: vec![format!("run: kill 5 (End {HOSTILE}.)")],
        };
        let data = Data {
            names: vec![HOSTILE.into()],
            about: vec![format!("You opened {HOSTILE} today.")],
            causes: vec![cause],
            looked_at: vec![Looked {
                shown: label(&thing, HOSTILE),
                name: HOSTILE.into(),
                state: String::new(),
            }],
            ..Data::default()
        };
        only_quoted(&text(&data));
    }
}
