use gpui_kit_assets::IconName;

use super::super::list::when;
use crate::charts::format::{plural, thousands};
use crate::charts::trend::clock;
use crate::data::activity::{Ended, Lane, LaneKind, Mark, SpanKind, Subject as Whose, Why};
use crate::data::desktop::{Program, Who};
use crate::data::logs::now_us;

pub const US: i64 = 1_000_000;

pub fn kind(kind: LaneKind) -> &'static str {
    match kind {
        LaneKind::SignIns => "Sign-ins",
        LaneKind::Rights => "Administrator",
        LaneKind::Programs => "Programs",
        LaneKind::Connections => "Connections",
        LaneKind::Accounts => "Accounts",
        LaneKind::Crashes => "Crashes",
        LaneKind::Packages => "Packages",
    }
}

pub fn icon(kind: LaneKind) -> IconName {
    match kind {
        LaneKind::SignIns => IconName::User,
        LaneKind::Rights => IconName::ShieldCheck,
        LaneKind::Programs => IconName::SquareTerminal,
        LaneKind::Connections => IconName::ArrowLeftRight,
        LaneKind::Accounts => IconName::KeyRound,
        LaneKind::Crashes => IconName::TriangleAlert,
        LaneKind::Packages => IconName::Archive,
    }
}

/// How many of a kind, as in "12 programs".
pub fn many(kind: LaneKind, n: u64) -> String {
    let (one, more) = match kind {
        LaneKind::SignIns => ("sign-in line", "sign-in lines"),
        LaneKind::Rights => ("use of administrator rights", "uses of administrator rights"),
        LaneKind::Programs => ("program started", "programs started"),
        LaneKind::Connections => ("connection", "connections"),
        LaneKind::Accounts => ("change to accounts", "changes to accounts"),
        LaneKind::Crashes => ("crash", "crashes"),
        LaneKind::Packages => ("change to packages", "changes to packages"),
    };
    plural(n as usize, one, more)
}

pub fn span(kind: SpanKind) -> &'static str {
    match kind {
        SpanKind::Off => "Off",
        SpanKind::Asleep => "Asleep",
        SpanKind::NotRecorded => "Not recorded",
    }
}

/// The subject as the field names it: what it is, then which.
pub fn whose(whose: &Whose, person: Option<&str>) -> (&'static str, String) {
    match whose {
        Whose::Everything => ("", "Everything".into()),
        Whose::User(uid) => ("user", person.map_or_else(|| uid.to_string(), str::to_owned)),
        Whose::Program(name) => ("program", name.clone()),
        Whose::Process { pid, .. } => (
            "process",
            person.map_or_else(|| pid.to_string(), |n| format!("{n} {pid}")),
        ),
        Whose::Unit(name) if name.ends_with(".service") => ("service", name.clone()),
        Whose::Unit(name) => ("unit", name.clone()),
        Whose::Session(id) => ("session", id.clone()),
    }
}

/// The program or service a subject is, as its card is found.
pub fn who<'a>(whose: &'a Whose, person: Option<&'a str>) -> Option<Who<'a>> {
    match whose {
        Whose::Program(of) => {
            let name = of.rsplit('/').next().unwrap_or(of);
            Some(Who::Program(Program::file(name, of)))
        }
        Whose::Process { .. } => Some(Who::Program(Program::new(person?, ""))),
        Whose::Unit(name) => Some(Who::Unit(name)),
        _ => None,
    }
}

/// Beside "Not recorded", so in small letters.
fn one_of(whose: &Whose) -> &'static str {
    match whose {
        Whose::Everything => "computer",
        Whose::User(_) => "user",
        Whose::Program(_) => "program",
        Whose::Process { .. } => "process",
        Whose::Unit(_) => "service",
        Whose::Session(_) => "session",
    }
}

fn at(second: i64) -> String {
    when((second * US).max(0) as u64)
}

/// What keeps a lane from being the whole truth.
pub fn why(why: &Why, of: &Whose) -> String {
    match why {
        Why::Off => "Not recorded: switched off in Settings, Collector".into(),
        Why::Starting => "Not recorded yet: the recording is just starting".into(),
        Why::Paused => "Not recorded: paused, as the disk is nearly full".into(),
        Why::Unsupported(reason) => format!("Not recorded: this system does not report programs that start ({reason})"),
        Why::Failed(reason) => format!("Not recorded: {reason}"),
        Why::CollectorSilent => "Not known: the collector does not answer and nothing is stored".into(),
        Why::TooOld => "Not recorded: the collector is from before this was recorded".into(),
        Why::NeverRecorded => "None was ever recorded".into(),
        Why::NotKept(since) => format!("Not kept that long: the records begin {}", at(*since)),
        Why::OwnJournalOnly => "Only your own entries: the others need the system journal".into(),
        Why::ReadOnlyFrom(from) => format!("Too many lines: read only from {} on", at(*from)),
        Why::Unreadable(reason) => format!("Not known: the journal could not be read ({reason})"),
        Why::NotForSubject => format!("Not known: these records do not say which {}", one_of(of)),
        Why::SubjectPartly => format!("Some records do not say which {}", one_of(of)),
    }
}

pub fn nothing(lane: &Lane, of: &Whose) -> String {
    match &lane.limit {
        None => "Nothing in this time".into(),
        Some(limit @ (Why::OwnJournalOnly | Why::ReadOnlyFrom(_) | Why::SubjectPartly)) => {
            format!("Nothing in this time. {}", why(limit, of))
        }
        Some(limit) => why(limit, of),
    }
}

pub fn notes(lane: &Lane, of: &Whose, from: i64) -> Option<String> {
    let mut notes: Vec<String> = lane.limit.iter().map(|l| why(l, of)).collect();
    if let Some(since) = lane.since.filter(|since| *since > from + 60) {
        notes.push(format!("Recorded since {}", at(since)));
    }
    if lane.hourly_only {
        notes.push("Some hours are kept only as a count".into());
    }
    if let Some(lost) = lane.missed {
        let missed = lost.events + lost.records;
        if missed > 0 {
            notes.push(format!(
                "{} missed since the collector started",
                plural(missed as usize, "start or end was", "starts and ends were")
            ));
        }
        let unnamed = lost.nameless + lost.hidden;
        if unnamed > 0 {
            let without = plural(unnamed as usize, "program has", "programs have");
            notes.push(format!(
                "{without} no name, as it ended or was hidden before it was read"
            ));
        }
    }
    (!notes.is_empty()).then(|| notes.join(" · "))
}

fn signal(n: i32) -> String {
    let name = match n {
        1 => "hangup",
        2 => "interrupted",
        3 => "quit",
        6 => "aborted",
        9 => "killed",
        11 => "memory fault",
        13 => "broken pipe",
        15 => "asked to end",
        n => return format!("Signal {n}"),
    };
    format!("Signal {n}, {name}")
}

pub fn ended(kind: LaneKind, ended: Ended) -> String {
    match (ended, kind) {
        (Ended::Ok, _) => "Ended well".into(),
        (Ended::Code(code), _) => format!("Exit code {code}"),
        (Ended::Signal(n), _) => signal(n),
        (Ended::Failed, LaneKind::SignIns) => "Did not get in".into(),
        (Ended::Failed, LaneKind::Crashes) => "Crashed".into(),
        (Ended::Failed, _) => "Failed".into(),
        (Ended::Refused, _) => "Refused".into(),
    }
}

/// To the second, and with its day unless that is today.
pub fn moment(t_us: i64) -> String {
    let (t, now) = (t_us.div_euclid(US) as f64, (now_us() / US as u64) as f64);
    let today = clock(t, "%F") == clock(now, "%F");
    clock(t, if today { "%H:%M:%S" } else { "%b %-d %H:%M:%S" })
}

pub fn between(from_us: i64, to_us: i64) -> String {
    format!("{} – {}", moment(from_us), clock((to_us / US) as f64, "%H:%M:%S"))
}

pub fn lasted(m: &Mark) -> Option<String> {
    span_of(m.t_us, m.end_us)
}

pub fn span_of(from_us: i64, to_us: Option<i64>) -> Option<String> {
    let us = to_us? - from_us;
    let seconds = us / US;
    Some(match us {
        ..0 => return None,
        _ if us < US => format!("{} ms", (us / 1000).max(1)),
        _ if seconds < 60 => format!("{seconds} s"),
        _ if seconds < 3600 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => crate::charts::format::duration(seconds as u64),
    })
}

/// A mark as one sentence, for a screen reader and as what is copied.
pub fn sentence(kind: LaneKind, m: &Mark) -> String {
    let mut parts = vec![moment(m.t_us), self::kind(kind).to_owned(), m.title.clone()];
    parts.extend((!m.detail.is_empty()).then(|| m.detail.clone()));
    parts.extend(m.ended.map(|e| ended(kind, e).to_lowercase()));
    parts.extend(
        lasted(m)
            .filter(|_| kind == LaneKind::Programs)
            .map(|l| format!("lasted {l}")),
    );
    parts.join(", ")
}

pub fn failed(n: u64) -> Option<String> {
    (n > 0).then(|| format!("{} did not end well", thousands(n as i64)))
}
