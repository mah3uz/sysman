use std::time::{Duration, Instant};

use journal::Entry;
use journal::categories::ids;
use journal::findings::trusted_manager_entry;
use journal::reader::{Access, Fields, Filter, Seek};
use serde::Deserialize;

use super::{Exit, Id};
use crate::logs::{access, open_journal};

pub const STARTING: &str = "7d4958e842da4a758f6c1cdc7b36dcc5";
pub const STARTED: &str = "39f53479d3a045ac8e11786248231fbf";
pub const START_FAILED: &str = "be02cf6855d2428ba40df7e9d022f03d";
pub const PROCESS_EXIT: &str = "98e322203f7a4ed290d09fe03c09fe15";
const SUCCESS: &str = "7ad2d189f7e94e70a38c781354912448";

const LIFE_ENTRIES: usize = 200;
const LINES: usize = 8;
const LINE_LIMIT: usize = 400;
const LAST_WORDS: usize = 60;
const LAST_WORDS_READ: usize = 200;
const LAST_WORDS_TIME: Duration = Duration::from_secs(2);
const EARLIER_RUNS: usize = 3;
const NEAR_BEFORE_US: u64 = 15 * 60_000_000;
const NEAR_AFTER_US: u64 = 2 * 60_000_000;
/// The journal can take in the last words of a program after the note of its end.
const LATE_US: u64 = 2_000_000;
const TOO_OFTEN: &str = "Start request repeated too quickly.";
const TIME_LIMIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq)]
pub enum Ending {
    /// No end was written: it still runs, or the machine went down with it.
    Open,
    Clean,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub invocation: String,
    pub start_us: u64,
    pub end_us: Option<u64>,
    pub ending: Ending,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub t_us: u64,
    pub priority: u8,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Log {
    /// Oldest first.
    pub runs: Vec<Run>,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogError {
    NotPermitted,
    Failed(String),
}

/// `failed_run` asks for that run's last lines of any priority, as few programs mark why they die as an error.
pub fn read(id: &Id, failed_run: Option<&str>) -> Result<Log, LogError> {
    if cfg!(any(test, feature = "test-support")) {
        return Err(LogError::Failed("not read in tests".into()));
    }
    if !id.user && access() == Access::OwnOnly {
        return Err(LogError::NotPermitted);
    }
    let uid = unsafe { libc::getuid() };
    let life = last(&life_filter(id, uid), Seek::Tail, LIFE_ENTRIES)?;
    let whole = life.len() < LIFE_ENTRIES;
    let lines = last(&lines_filter(id, uid, failed_run), Seek::Tail, LINES)?;
    Ok(Log {
        runs: runs(&life, whole),
        lines: lines.iter().map(line).collect(),
    })
}

/// The runs before and after a moment. `uid` is whose manager runs it, for a user's unit.
pub fn runs_around(id: &Id, uid: u32, at_us: u64) -> Result<Vec<Run>, LogError> {
    if cfg!(any(test, feature = "test-support")) {
        return Err(LogError::Failed("not read in tests".into()));
    }
    let filter = life_filter(id, uid);
    let mut life = last(&filter, Seek::Realtime(at_us), LIFE_ENTRIES / 2)?;
    let whole = life.len() < LIFE_ENTRIES / 2;
    life.extend(step(&filter, Seek::Realtime(at_us + 1), LIFE_ENTRIES / 2, true)?);
    Ok(runs(&life, whole))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Failure {
    /// The last error the unit itself wrote in that run.
    pub line: Option<String>,
    pub why: Option<String>,
}

pub fn failure(id: &Id, uid: u32, run: &str) -> Result<Failure, LogError> {
    if cfg!(any(test, feature = "test-support")) {
        return Err(LogError::Failed("not read in tests".into()));
    }
    let life = last(
        &life_filter(id, uid).any([(run_field(id), run)]),
        Seek::Tail,
        LIFE_ENTRIES,
    )?;
    let errors = Filter::default()
        .any([("_SYSTEMD_INVOCATION_ID", run)])
        .any(["0", "1", "2", "3"].map(|p| ("PRIORITY", p)));
    Ok(Failure {
        line: last(&errors, Seek::Tail, 1)?.first().map(|e| plain(e.message())),
        why: runs(&life, true).into_iter().find_map(|r| match r.ending {
            Ending::Failed(why) => Some(why),
            _ => None,
        }),
    })
}

/// A run that ended badly, with what was written during it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Failed {
    pub start_us: u64,
    pub end_us: u64,
    /// systemd's own word for it, as in `Result=`.
    pub result: String,
    /// The number of an exit or of a signal; `result` says which.
    pub status: Option<i32>,
    /// `ExecStart` and the like: which of its commands ended badly.
    pub step: String,
    /// It never ran, as something it needs did not start.
    pub dependency: bool,
    pub too_often: bool,
    /// Oldest first.
    pub said: Vec<Said>,
    /// This run wrote nothing itself, so these are the words of the one before, which failed too.
    pub said_before: bool,
    /// How many failed one after another, this one included.
    pub in_a_row: u32,
    pub first_us: u64,
    /// When its last good run was started: an update while it ran only counts from the next start.
    pub worked_us: Option<u64>,
    /// The log was read to its start, so nothing older is known to it.
    pub whole: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Said {
    pub t_us: u64,
    pub priority: u8,
    /// Without passwords.
    pub text: String,
    /// The service manager about it, not the program itself.
    pub by_manager: bool,
}

/// The failed run nearest to `at_us`, else the latest. `main` is the last main process with its run.
pub fn failed(id: &Id, uid: u32, main: Option<(&str, u32)>, at_us: Option<u64>) -> Result<Option<Failed>, LogError> {
    if cfg!(any(test, feature = "test-support")) {
        return Err(LogError::Failed("not read in tests".into()));
    }
    if !id.user && access() == Access::OwnOnly {
        return Err(LogError::NotPermitted);
    }
    let filter = life_filter(id, uid);
    let to = at_us.map_or(Seek::Tail, |t| Seek::Realtime(t.saturating_add(NEAR_AFTER_US)));
    let life = last(&filter, to, LIFE_ENTRIES)?;
    let whole = life.len() < LIFE_ENTRIES;
    let all = runs(&life, whole);
    let Some((mut out, at)) = ended(&life, &all, whole, at_us) else {
        return Ok(None);
    };
    if out.worked_us.is_none() && !whole && !out.dependency {
        let good = life_filter_of(id, uid, &[SUCCESS]);
        let good = last(&good, Seek::Realtime(out.first_us), 1)?.pop();
        if let Some(run) = good.as_ref().and_then(run_of) {
            let start = life_filter_of(id, uid, &[STARTING, STARTED]).any([(run_field(id), run)]);
            out.worked_us = last(&start, Seek::Realtime(out.first_us), 2)?.first().map(|e| e.t_us);
        }
    }
    let Some(at) = at else {
        return Ok(Some(out));
    };
    for (n, run) in all[..=at]
        .iter()
        .rev()
        .take(EARLIER_RUNS.min(out.in_a_row as usize))
        .enumerate()
    {
        let entries = last_words(id, uid, run, main)?;
        out.too_often |= n == 0
            && entries
                .iter()
                .any(|e| by_manager(e, id, uid) && e.message() == TOO_OFTEN);
        let said = said(&entries, id, run, main, uid);
        if n == 0 {
            out.said = said;
        } else if said.iter().any(|s| !s.by_manager) {
            (out.said, out.said_before) = (said, true);
        }
        if out.said.iter().any(|s| !s.by_manager) {
            break;
        }
    }
    Ok(Some(out))
}

fn run_field(id: &Id) -> &'static str {
    if id.user { "USER_INVOCATION_ID" } else { "INVOCATION_ID" }
}

fn run_of(e: &Entry) -> Option<&str> {
    e.get("INVOCATION_ID").or_else(|| e.get("USER_INVOCATION_ID"))
}

/// The place in `all` is missing for one that never ran.
fn ended(life: &[Entry], all: &[Run], whole: bool, at_us: Option<u64>) -> Option<(Failed, Option<usize>)> {
    let id = |e: &Entry| e.get("MESSAGE_ID").unwrap_or_default().to_owned();
    let near = |t: u64| at_us.is_none_or(|at| t + NEAR_BEFORE_US >= at && t <= at + NEAR_AFTER_US);
    let far = |t: u64| at_us.map_or(0, |at| t.abs_diff(at));
    let last = life
        .iter()
        .rev()
        .find(|e| [STARTING, STARTED, START_FAILED].contains(&id(e).as_str()));
    let held = last.filter(|e| e.get("JOB_RESULT") == Some("dependency") && near(e.t_us));
    let failed = |r: &Run| matches!(r.ending, Ending::Failed(_));
    let ends = all.iter().enumerate().filter(|(_, r)| failed(r));
    let ends = ends.filter_map(|(i, r)| Some((i, r.end_us.filter(|t| near(*t))?)));
    let at = ends.rev().min_by_key(|(_, t)| far(*t));
    if let Some(e) = held.filter(|e| at.is_none_or(|(_, t)| far(e.t_us) <= far(t))) {
        return Some((
            Failed {
                start_us: e.t_us,
                end_us: e.t_us,
                first_us: e.t_us,
                dependency: true,
                in_a_row: 1,
                ..Failed::default()
            },
            None,
        ));
    }
    let (at, end_us) = at?;
    let run = &all[at];
    let own = |e: &&Entry| run_of(e) == Some(&run.invocation);
    let of = |id_: &'static str| life.iter().filter(own).filter(move |e| id(e) == id_);
    let results: Vec<&str> = of(ids::UNIT_FAILURE).filter_map(|e| e.get("UNIT_RESULT")).collect();
    // the limit on starts only follows from what failed before
    let first = results.iter().find(|r| **r != "start-limit-hit").or(results.first());
    let mut exits = of(PROCESS_EXIT).filter(|e| e.get("COMMAND") != Some("ExecReload"));
    let bad = exits.find(|e| e.get("EXIT_CODE") != Some("exited") || e.get("EXIT_STATUS") != Some("0"));
    let row = all[..=at].iter().rev().take_while(|r| failed(r)).count();
    let started = |r: &Run| {
        let of = |e: &&Entry| run_of(e) == Some(&r.invocation);
        life.iter().filter(of).any(|e| id(e) == STARTED)
    };
    let worked = all[..=at - (row - 1)].iter().rev().nth(1);
    let worked = worked.filter(|r| r.ending == Ending::Clean || started(r));
    let out = Failed {
        start_us: run.start_us,
        end_us,
        result: first.copied().unwrap_or_default().to_owned(),
        status: bad.and_then(|e| number(e.get("EXIT_STATUS")?)),
        step: bad.and_then(|e| e.get("COMMAND")).unwrap_or_default().to_owned(),
        dependency: false,
        too_often: results.contains(&"start-limit-hit"),
        in_a_row: row as u32,
        first_us: all[at + 1 - row].start_us,
        worked_us: worked.map(|r| r.start_us),
        whole,
        ..Failed::default()
    };
    Some((out, Some(at)))
}

/// systemd writes a signal by its name.
fn number(status: &str) -> Option<i32> {
    status
        .parse()
        .ok()
        .or_else(|| (1..32).find(|n| signal(*n) == format!("SIG{status}")))
}

fn last_words(id: &Id, uid: u32, run: &Run, main: Option<(&str, u32)>) -> Result<Vec<Entry>, LogError> {
    let about = run_field(id);
    let of = [
        ("_SYSTEMD_INVOCATION_ID", run.invocation.clone()),
        (about, run.invocation.clone()),
    ];
    let main = main.filter(|(invocation, _)| *invocation == run.invocation);
    let of = of.into_iter().chain(main.map(|(_, pid)| ("_PID", pid.to_string())));
    let mut filter = Filter::default().any(of);
    if id.user {
        filter = filter.any([("_UID", uid.to_string())]);
    }
    let end = run.end_us.unwrap_or(run.start_us).saturating_add(LATE_US);
    let failed = |e: anyhow::Error| LogError::Failed(format!("{e:#}"));
    let mut journal = open_journal().map_err(failed)?;
    journal.set_filter(&filter).map_err(failed)?;
    journal.seek(Seek::Realtime(end)).map_err(failed)?;
    let started = Instant::now();
    let mut entries = Vec::new();
    while entries.len() < LAST_WORDS_READ && started.elapsed() < LAST_WORDS_TIME {
        match journal.previous(Fields::All).map_err(failed)? {
            Some(e) if e.t_us + LATE_US >= run.start_us => entries.push(e),
            _ => break,
        }
    }
    entries.reverse();
    Ok(entries)
}

// the user's own programs may call themselves systemd, so about a system service only PID 1 is believed
fn by_manager(e: &Entry, id: &Id, uid: u32) -> bool {
    trusted_manager_entry(e, uid) && (id.user || e.get("_PID") == Some("1"))
}

/// Only what journald itself knows to be of that run: any program can write an `INVOCATION_ID` field.
fn said(entries: &[Entry], id: &Id, run: &Run, main: Option<(&str, u32)>, uid: u32) -> Vec<Said> {
    let main = main.filter(|(invocation, _)| *invocation == run.invocation);
    let of = |e: &Entry| {
        if let Some(own) = e.get("_SYSTEMD_INVOCATION_ID") {
            if own == run.invocation {
                return Some(false);
            }
        } else if main.is_some_and(|(_, pid)| e.get("_PID") == Some(pid.to_string().as_str())) {
            // journald cannot tell the unit of a program that is gone before it looks
            return Some(false);
        }
        // the manager's notes with a kind of their own only say that it started and ended
        (by_manager(e, id, uid) && e.get("MESSAGE_ID").is_none() && e.message() != TOO_OFTEN).then_some(true)
    };
    let lines = entries.iter().filter_map(|e| {
        let by_manager = of(e)?;
        let text = journal::redact::line(&plain(e.message()));
        (!text.is_empty()).then(|| Said {
            t_us: e.t_us,
            priority: e.priority(),
            text,
            by_manager,
        })
    });
    let mut lines: Vec<Said> = lines.collect();
    lines.drain(..lines.len().saturating_sub(LAST_WORDS));
    lines
}

/// The last `n` entries up to `to`, oldest first.
fn last(filter: &Filter, to: Seek, n: usize) -> Result<Vec<Entry>, LogError> {
    let mut entries = step(filter, to, n, false)?;
    entries.reverse();
    Ok(entries)
}

fn step(filter: &Filter, from: Seek, n: usize, forward: bool) -> Result<Vec<Entry>, LogError> {
    let failed = |e: anyhow::Error| LogError::Failed(format!("{e:#}"));
    let mut journal = open_journal().map_err(failed)?;
    journal.set_filter(filter).map_err(failed)?;
    journal.seek(from).map_err(failed)?;
    let started = Instant::now();
    let mut entries = Vec::new();
    while entries.len() < n && started.elapsed() < TIME_LIMIT {
        let next = if forward {
            journal.next(Fields::All)
        } else {
            journal.previous(Fields::All)
        };
        match next.map_err(failed)? {
            Some(e) => entries.push(e),
            None => break,
        }
    }
    Ok(entries)
}

/// Any program can write a `UNIT` field, so only what the service manager itself wrote counts.
fn life_filter(id: &Id, uid: u32) -> Filter {
    let messages = [
        STARTING,
        STARTED,
        START_FAILED,
        PROCESS_EXIT,
        SUCCESS,
        ids::UNIT_FAILURE,
        ids::UNIT_STOPPED,
    ];
    life_filter_of(id, uid, &messages)
}

fn life_filter_of(id: &Id, uid: u32, messages: &[&str]) -> Filter {
    let filter = Filter::default().any(messages.iter().map(|m| ("MESSAGE_ID", *m)));
    if id.user {
        filter
            .any([("USER_UNIT", id.name.as_str())])
            .any([("_UID", uid.to_string())])
            .any([("_COMM", "systemd")])
    } else {
        filter.any([("UNIT", id.name.as_str())]).any([("_PID", "1")])
    }
}

fn lines_filter(id: &Id, uid: u32, failed_run: Option<&str>) -> Filter {
    let (own, about, run) = if id.user {
        ("_SYSTEMD_USER_UNIT", "USER_UNIT", "USER_INVOCATION_ID")
    } else {
        ("_SYSTEMD_UNIT", "UNIT", "INVOCATION_ID")
    };
    let filter = match failed_run {
        Some(invocation) => Filter::default().any([("_SYSTEMD_INVOCATION_ID", invocation), (run, invocation)]),
        None => Filter::default()
            .any([(own, id.name.as_str()), (about, id.name.as_str())])
            .any(["0", "1", "2", "3"].map(|p| ("PRIORITY", p))),
    };
    if id.user {
        filter.any([("_UID", uid.to_string())])
    } else {
        filter
    }
}

fn line(e: &Entry) -> Line {
    Line {
        t_us: e.t_us,
        priority: e.priority(),
        message: plain(e.message()),
    }
}

/// One line without colour codes and control characters, which programs write into the journal.
fn plain(message: &str) -> String {
    let mut out = String::new();
    let mut chars = message.trim().chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.next_if_eq(&'[').is_some() {
                while chars.next().is_some_and(|c| !c.is_ascii_alphabetic()) {}
            }
        } else {
            out.push(c);
        }
    }
    crate::startup::clean(&out).chars().take(LINE_LIMIT).collect()
}

/// `whole` is false when older entries were left unread, so the first run may lack its start.
fn runs(entries: &[Entry], whole: bool) -> Vec<Run> {
    struct Found {
        run: Run,
        began: bool,
        exit: Option<String>,
    }
    let mut found: Vec<Found> = Vec::new();
    for e in entries {
        let Some(invocation) = run_of(e) else {
            continue;
        };
        let at = found.iter().rposition(|f| f.run.invocation == invocation);
        let at = at.unwrap_or_else(|| {
            found.push(Found {
                run: Run {
                    invocation: invocation.to_owned(),
                    start_us: e.t_us,
                    end_us: None,
                    ending: Ending::Open,
                },
                began: false,
                exit: None,
            });
            found.len() - 1
        });
        let f = &mut found[at];
        match e.get("MESSAGE_ID") {
            Some(STARTING | STARTED) => f.began = true,
            Some(PROCESS_EXIT) => {
                f.run.end_us = Some(e.t_us);
                f.exit = exit(e);
            }
            Some(ids::UNIT_FAILURE) => {
                f.run.end_us = Some(e.t_us);
                let result = e.get("UNIT_RESULT").unwrap_or_default();
                f.run.ending = Ending::Failed(why(result, f.exit.as_deref()));
            }
            Some(START_FAILED) if f.run.ending == Ending::Open => {
                f.run.end_us = Some(e.t_us);
                f.run.ending = Ending::Failed("it did not start".into());
            }
            Some(SUCCESS | ids::UNIT_STOPPED) if f.run.ending == Ending::Open => {
                f.run.end_us = Some(e.t_us);
                f.run.ending = Ending::Clean;
            }
            _ => {}
        }
    }
    let cut = !whole;
    found
        .into_iter()
        .enumerate()
        .filter(|(i, f)| f.began || (*i > 0 || !cut) && f.run.ending != Ending::Open)
        .map(|(_, f)| f.run)
        .collect()
}

fn exit(e: &Entry) -> Option<String> {
    let status = e.get("EXIT_STATUS")?;
    match e.get("EXIT_CODE")? {
        "exited" => Some(exit_status(status.parse().ok()?)),
        "dumped" => Some(format!("the program crashed ({})", signal_name(status))),
        _ => Some(format!("the program was ended by {}", signal_name(status))),
    }
}

fn signal_name(status: &str) -> String {
    match status.parse() {
        Ok(n) => signal(n),
        Err(_) => format!("SIG{status}"),
    }
}

pub fn signal(n: i32) -> String {
    let name = match n {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGTRAP => "SIGTRAP",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        libc::SIGSYS => "SIGSYS",
        n => return format!("signal {n}"),
    };
    name.to_owned()
}

/// Statuses from 200 up are systemd's own, for a program it could not start; 126 and 127 are those of every shell.
pub fn known_status(status: i32) -> Option<&'static str> {
    Some(match status {
        126 => "a command in it was found but could not be run",
        127 => "a command or library it uses was not found",
        200 => "its working directory could not be opened",
        201 | 205 | 206 | 211 | 212 | 214 | 215 | 242 => "one of its limits or priorities could not be set",
        203 => "the program could not be run; its file may be missing or not executable",
        204 => "there was not enough memory to start it",
        208..=209 | 222 => "its input or output could not be set up",
        210 => "its own root directory could not be entered",
        216 => "its group does not exist or could not be used",
        217 => "its user does not exist or could not be used",
        213 | 218 | 227..=232 | 236 => "one of its security settings could not be applied",
        219 => "its place among the control groups could not be set up",
        224 => "signing in its user (PAM) did not work",
        225 => "its private network could not be set up",
        226 => "its private view of the file system could not be set up",
        233 => "its folder in /run could not be set up",
        238 => "its folder for its data could not be set up",
        239 => "its folder for its cache could not be set up",
        240 => "its folder for its logs could not be set up",
        241 => "its folder for its settings could not be set up",
        243 => "its credentials could not be set up",
        _ => return None,
    })
}

pub fn exit_status(status: i32) -> String {
    known_status(status).map_or_else(
        || format!("the program exited with status {status}"),
        |reason| format!("{reason} (status {status})"),
    )
}

pub fn how(e: Exit) -> String {
    match e.code {
        1 => exit_status(e.status),
        3 => format!("the program crashed ({})", signal(e.status)),
        _ => format!("the program was ended by {}", signal(e.status)),
    }
}

/// `exit` is what is known of the main process, which says more than systemd's one word.
pub fn why(result: &str, exit: Option<&str>) -> String {
    let known = match result {
        "exit-code" | "signal" | "core-dump" => {
            return exit.map_or_else(
                || {
                    match result {
                        "exit-code" => "the program reported an error",
                        "signal" => "the program was ended by a signal",
                        _ => "the program crashed",
                    }
                    .to_owned()
                },
                str::to_owned,
            );
        }
        "timeout" => "it did not start or stop within its time limit",
        "watchdog" => "it stopped answering, so systemd ended it",
        "start-limit-hit" => "it failed too often in a short time, so systemd stopped trying",
        "oom-kill" => "it was ended because memory ran out",
        "resources" => "systemd could not set it up; a file, user or resource it needs is missing",
        "protocol" => "it did not report that it was ready in the way it promised",
        "exec-condition" => "its start condition failed",
        "" => "systemd gave no reason",
        other => return format!("systemd reports \u{201c}{other}\u{201d}"),
    };
    known.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(t_us: u64, id: &str, run: &str, extra: &[(&str, &str)]) -> Entry {
        let fields = [("MESSAGE_ID", id), ("INVOCATION_ID", run)];
        Entry {
            t_us,
            fields: fields
                .iter()
                .chain(extra)
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    #[test]
    fn a_failed_run_says_how_its_program_ended_and_not_only_exit_code() {
        let entries = [
            entry(10, STARTING, "a", &[]),
            entry(20, PROCESS_EXIT, "a", &[("EXIT_CODE", "exited"), ("EXIT_STATUS", "1")]),
            entry(21, ids::UNIT_FAILURE, "a", &[("UNIT_RESULT", "exit-code")]),
            entry(22, START_FAILED, "a", &[("JOB_RESULT", "failed")]),
            entry(30, STARTED, "b", &[]),
            entry(40, PROCESS_EXIT, "b", &[("EXIT_CODE", "dumped"), ("EXIT_STATUS", "11")]),
            entry(41, ids::UNIT_FAILURE, "b", &[("UNIT_RESULT", "core-dump")]),
            entry(50, STARTED, "c", &[]),
        ];
        let runs = runs(&entries, true);
        let seen: Vec<_> = runs.iter().map(|r| (r.start_us, r.end_us, r.ending.clone())).collect();
        assert_eq!(
            seen,
            [
                (10, Some(21), Ending::Failed("the program exited with status 1".into())),
                (30, Some(41), Ending::Failed("the program crashed (SIGSEGV)".into())),
                (50, None, Ending::Open),
            ]
        );
    }

    #[test]
    fn a_stop_after_a_failure_does_not_turn_it_into_a_clean_end() {
        let entries = [
            entry(10, STARTED, "a", &[]),
            entry(20, ids::UNIT_FAILURE, "a", &[("UNIT_RESULT", "timeout")]),
            entry(30, ids::UNIT_STOPPED, "a", &[]),
        ];
        let runs = runs(&entries, true);
        assert!(matches!(runs[0].ending, Ending::Failed(_)));
        assert_eq!(runs[0].end_us, Some(20));
    }

    #[test]
    fn a_run_whose_start_was_not_read_is_left_out_rather_than_given_a_false_start() {
        let entries = [
            entry(20, SUCCESS, "a", &[]),
            entry(30, STARTED, "b", &[]),
            entry(40, SUCCESS, "b", &[]),
        ];
        assert_eq!(runs(&entries, false).len(), 1);
    }

    #[test]
    fn only_the_service_manager_is_believed_about_a_run() {
        let filter = life_filter(
            &Id {
                name: "a.service".into(),
                user: false,
            },
            1000,
        );
        assert!(
            filter.0.contains(&vec![("_PID".into(), "1".into())]),
            "any user can log UNIT=a.service"
        );
        let user = life_filter(
            &Id {
                name: "a.service".into(),
                user: true,
            },
            1000,
        );
        assert!(user.0.contains(&vec![("_UID".into(), "1000".into())]));
    }

    #[test]
    fn a_program_that_cannot_be_run_is_not_called_a_program_that_failed() {
        assert!(exit_status(203).starts_with("the program could not be run"));
        assert_eq!(exit_status(2), "the program exited with status 2");
        assert_eq!(why("exit-code", Some("x")), "x");
        assert!(why("new-in-systemd-300", None).contains("new-in-systemd-300"));
    }

    fn of(life: &[Entry], at: Option<u64>) -> Failed {
        ended(life, &runs(life, true), true, at).unwrap().0
    }

    fn fails(t: u64, run: &str, result: &str, status: &str) -> [Entry; 3] {
        let exit = [
            ("EXIT_CODE", "exited"),
            ("EXIT_STATUS", status),
            ("COMMAND", "ExecStart"),
        ];
        [
            entry(t, STARTED, run, &[]),
            entry(t + 1, PROCESS_EXIT, run, &exit),
            entry(t + 2, ids::UNIT_FAILURE, run, &[("UNIT_RESULT", result)]),
        ]
    }

    #[test]
    fn a_service_that_is_no_longer_tried_is_told_by_what_failed_before_that() {
        let mut life = [fails(10, "a", "exit-code", "3"), fails(20, "b", "exit-code", "3")].concat();
        life.push(entry(30, ids::UNIT_FAILURE, "b", &[("UNIT_RESULT", "start-limit-hit")]));
        let f = of(&life, None);
        assert_eq!((f.result.as_str(), f.status, f.too_often), ("exit-code", Some(3), true));
        assert_eq!((f.in_a_row, f.first_us, f.worked_us), (2, 10, None));
    }

    #[test]
    fn when_it_last_worked_is_known_from_the_run_before_the_failures() {
        let good = [entry(1, STARTED, "g", &[]), entry(5, SUCCESS, "g", &[])];
        let life = [
            &good[..],
            &fails(10, "a", "exit-code", "1"),
            &fails(20, "b", "exit-code", "1"),
        ]
        .concat();
        let f = of(&life, None);
        assert_eq!((f.in_a_row, f.first_us, f.worked_us), (2, 10, Some(1)));
        let cut = [&[entry(1, STARTING, "g", &[])][..], &fails(10, "a", "exit-code", "1")].concat();
        assert_eq!(
            of(&cut, None).worked_us,
            None,
            "a start that was cut off is no proof that it worked"
        );
    }

    #[test]
    fn a_question_about_a_moment_is_answered_by_the_failure_of_that_moment() {
        const HOUR: u64 = 3_600_000_000;
        let life = [fails(HOUR, "a", "timeout", "1"), fails(9 * HOUR, "b", "exit-code", "2")].concat();
        assert_eq!(of(&life, Some(HOUR + 5)).result, "timeout");
        assert!(ended(&life, &runs(&life, true), true, Some(5 * HOUR)).is_none());
    }

    #[test]
    fn a_service_held_back_by_another_never_ran_itself() {
        let mut life = fails(10, "a", "exit-code", "1").to_vec();
        life.push(entry(50, START_FAILED, "", &[("JOB_RESULT", "dependency")]));
        let f = of(&life, None);
        assert!(f.dependency && f.result.is_empty(), "{f:?}");
    }

    #[test]
    fn a_signal_is_read_by_its_name() {
        assert_eq!((number("KILL"), number("11"), number("odd")), (Some(9), Some(11), None));
    }

    fn message(t_us: u64, text: &str, fields: &[(&str, &str)]) -> Entry {
        let fields = fields.iter().copied().chain([("MESSAGE", text)]);
        Entry {
            t_us,
            fields: fields.map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        }
    }

    // A forged line here would become the reason sysman gives for the failure.
    #[test]
    fn no_other_program_can_put_words_into_the_mouth_of_a_failed_service() {
        let run = Run {
            invocation: "a".into(),
            start_us: 1,
            end_us: Some(9),
            ending: Ending::Failed("x".into()),
        };
        let id = Id {
            name: "x.service".into(),
            user: false,
        };
        let entries = [
            message(
                1,
                "forged by a program that calls itself systemd",
                &[
                    ("INVOCATION_ID", "a"),
                    ("_COMM", "systemd"),
                    ("_UID", "1000"),
                    ("_PID", "51"),
                ],
            ),
            message(
                2,
                "forged",
                &[
                    ("INVOCATION_ID", "a"),
                    ("UNIT", "x.service"),
                    ("_PID", "50"),
                    ("_UID", "1000"),
                ],
            ),
            message(3, "of another run", &[("_SYSTEMD_INVOCATION_ID", "b"), ("_PID", "7")]),
            message(4, "its own", &[("_SYSTEMD_INVOCATION_ID", "a"), ("_PID", "7")]),
            message(5, "gone before journald looked", &[("_PID", "7")]),
            message(6, "token=hunter2 refused", &[("_SYSTEMD_INVOCATION_ID", "a")]),
            message(
                7,
                "the manager",
                &[("INVOCATION_ID", "a"), ("_PID", "1"), ("_UID", "0")],
            ),
        ];
        let words = |main| {
            said(&entries, &id, &run, main, 1000)
                .into_iter()
                .map(|s| s.text)
                .collect::<Vec<_>>()
        };
        let with = words(Some(("a", 7)));
        assert_eq!(with[..2], ["its own", "gone before journald looked"]);
        assert!(
            !with.concat().contains("hunter2") && with[3] == "the manager",
            "{with:?}"
        );
        assert_eq!(
            words(Some(("b", 7))).len(),
            3,
            "the process of another run says nothing about this one"
        );
    }

    #[test]
    fn log_text_cannot_colour_or_break_the_page() {
        assert_eq!(plain("\u{1b}[31mred\u{1b}[0m\ttext\u{202e}"), "red text ");
    }
}
