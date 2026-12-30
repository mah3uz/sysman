use std::time::{Duration, Instant};

use journal::Entry;
use journal::categories::ids;
use journal::reader::{Access, Fields, Filter, Seek};

use super::Id;
use crate::data::logs::{access, open_journal};

pub const STARTING: &str = "7d4958e842da4a758f6c1cdc7b36dcc5";
pub const STARTED: &str = "39f53479d3a045ac8e11786248231fbf";
pub const START_FAILED: &str = "be02cf6855d2428ba40df7e9d022f03d";
pub const PROCESS_EXIT: &str = "98e322203f7a4ed290d09fe03c09fe15";
const SUCCESS: &str = "7ad2d189f7e94e70a38c781354912448";

const LIFE_ENTRIES: usize = 200;
const LINES: usize = 8;
const LINE_LIMIT: usize = 400;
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
    if cfg!(test) {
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
    if cfg!(test) {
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
    if cfg!(test) {
        return Err(LogError::Failed("not read in tests".into()));
    }
    let of = if id.user { "USER_INVOCATION_ID" } else { "INVOCATION_ID" };
    let life = last(&life_filter(id, uid).any([(of, run)]), Seek::Tail, LIFE_ENTRIES)?;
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
    let filter = Filter::default().any(messages.map(|m| ("MESSAGE_ID", m)));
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
    crate::data::startup::clean(&out).chars().take(LINE_LIMIT).collect()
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
        let Some(invocation) = e.get("INVOCATION_ID").or_else(|| e.get("USER_INVOCATION_ID")) else {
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

/// Statuses from 200 up are systemd's own, for a program it could not start.
pub fn exit_status(status: i32) -> String {
    let reason = match status {
        200 => "its working directory could not be opened",
        203 => "the program could not be run; its file may be missing or not executable",
        208..=209 => "its input or output could not be set up",
        216 => "its group does not exist or could not be used",
        217 => "its user does not exist or could not be used",
        226 => "its private view of the file system could not be set up",
        238..=243 => "one of its directories or credentials could not be set up",
        _ => return format!("the program exited with status {status}"),
    };
    format!("{reason} (status {status})")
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

    #[test]
    fn log_text_cannot_colour_or_break_the_page() {
        assert_eq!(plain("\u{1b}[31mred\u{1b}[0m\ttext\u{202e}"), "red text ");
    }
}
