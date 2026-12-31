use std::fmt::Write;
use std::path::Path;

use anyhow::Result;
use jiff::tz::TimeZone;
use serde::Serialize;
use sysman_config::{Config, Retention};
use sysman_data::events;
use sysman_data::format::bytes;
use sysman_data::history::{History, db_path};
use sysman_data::logs::Moment;
use sysman_data::logs::time;
use sysman_data::processes_at::{self, Gap, Grain};

use crate::changes::{self, kind_name};
use crate::common::{self, More, NotRead, Options, Report, named, outside, rfc3339, short, word};
use crate::logs::{self, Group};

pub const HELP: &str = "sysmanctl moment WHEN [--limit N] [--json]
What was going on at one time: the busiest programs, load and memory, what happened within
10 minutes and the warnings and errors of the log within 2 minutes.
WHEN: 19:40 (yesterday if still to come), \"yesterday 22:10\", tue 09:00, 2h,
\"2026-12-01 14:00\".
Example: sysmanctl moment \"yesterday 22:10\"";

pub const LIMIT: usize = 10;
const BUSIEST: usize = 5;
const SECOND: u64 = 1_000_000;
const EVENTS_S: i64 = 600;
const LOG_US: u64 = 120 * SECOND;

#[derive(Debug, Serialize)]
pub struct Process {
    pub name: String,
    pub pid: u32,
    pub cpu_pct: f64,
    pub memory_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct Happening {
    pub time: String,
    pub kind: &'static str,
    pub text: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Data {
    pub time: String,
    /// Why nothing, or less, is known of this time.
    pub state: Option<String>,
    /// When the processes below were read.
    pub processes_at: Option<String>,
    /// They are the averages of the minute that began then.
    pub minute_average: bool,
    pub load: Option<f64>,
    pub memory_used_bytes: Option<u64>,
    pub memory_total_bytes: Option<u64>,
    pub cpu_temp_c: Option<f64>,
    pub by_processor: Vec<Process>,
    pub by_memory: Vec<Process>,
    /// False when some of it could not be read.
    pub complete: bool,
    /// Null when they could not be read, as the log below.
    pub events: Option<Vec<Happening>>,
    pub events_see: Option<String>,
    pub log: Option<Vec<Group>>,
    #[serde(skip)]
    pub log_whole: bool,
    pub log_read_since: Option<String>,
    pub log_see: Option<String>,
    pub more: Vec<More>,
    pub not_read: Vec<NotRead>,
}

struct Ask<'a> {
    path: &'a Path,
    t_us: u64,
    now_us: u64,
    keep_days: u32,
    limit: Option<usize>,
    tz: &'a TimeZone,
}

fn written(us: u64, tz: &TimeZone) -> String {
    time::write(&Moment::at(us), tz)
}

/// What the gap means, and whether it is from before anything was recorded.
fn gap(gap: Gap, tz: &TimeZone) -> (String, bool) {
    let date = |t: i64| short(&rfc3339(t.max(0) as u64 * SECOND, tz));
    let why = match gap {
        Gap::BeforeRecording(began) => format!("Nothing was recorded yet: sysman began on {}.", date(began)),
        Gap::Deleted => "This time was deleted from the history.".into(),
        Gap::TooOld(days) => format!("Processes are kept for {days} days; this time is older."),
        Gap::KeptFrom(first) => format!("Processes are kept from {} on; this time is older.", date(first)),
        Gap::Asleep => "The computer was asleep.".into(),
        Gap::Off => "The computer was off.".into(),
        Gap::NoCollector => "The collector was not running.".into(),
        Gap::Unknown => "The processes were not recorded then; nothing tells why.".into(),
    };
    (why, matches!(gap, Gap::BeforeRecording(_)))
}

fn busiest(rows: &[schema::processes::Process], by: impl Fn(&schema::processes::Process) -> f64) -> Vec<Process> {
    let mut rows: Vec<_> = rows.iter().filter(|p| by(p) > 0.).collect();
    rows.sort_by(|a, b| by(b).total_cmp(&by(a)).then(a.pid.cmp(&b.pid)));
    rows.into_iter()
        .take(BUSIEST)
        .map(|p| Process {
            name: outside(&p.comm),
            pid: p.pid,
            cpu_pct: p.cpu_pct,
            memory_bytes: p.rss_bytes,
        })
        .collect()
}

/// Fills in what the history has of the time; true if it began only after it.
fn recorded(ask: &Ask, data: &mut Data) -> Result<bool> {
    let (t, tz) = ((ask.t_us / SECOND) as i64, ask.tz);
    let at = processes_at::read(ask.path, t, None, ask.keep_days, (ask.now_us / SECOND) as i64)?;
    let before_all = match at.found {
        Ok(snapshot) => {
            data.processes_at = Some(rfc3339(snapshot.t.max(0) as u64 * SECOND, tz));
            data.minute_average = snapshot.grain == Grain::Minute;
            data.by_processor = busiest(&snapshot.rows, |p| p.cpu_pct);
            data.by_memory = busiest(&snapshot.rows, |p| p.rss_bytes as f64);
            false
        }
        Err(why) => {
            let (why, before_all) = gap(why, tz);
            data.state = Some(why);
            before_all
        }
    };
    let history = History::open(ask.path)?;
    let mean =
        |path: &str| -> Result<Option<f64>> { Ok(history.series(path, t - 60, t + 60, 1)?.first().map(|b| b.avg)) };
    data.load = mean("/system/load/0")?;
    data.memory_used_bytes = mean("/memory/used_bytes")?.map(|v| v as u64);
    data.memory_total_bytes = mean("/memory/total_bytes")?.map(|v| v as u64);
    data.cpu_temp_c = mean("/cpu/temp_c")?;
    match events::between(&history, t - EVENTS_S, t + EVENTS_S)? {
        Some(found) => {
            let events = found
                .iter()
                .map(|e| Happening {
                    time: rfc3339(e.t_us(), tz),
                    kind: kind_name(sysman_data::changes::Kind::Event(e.kind)).trim_start_matches("event_"),
                    text: outside(&e.summary),
                })
                .collect();
            data.events = Some(events);
        }
        None => data
            .not_read
            .push(NotRead::new("events", "the collector that wrote the history kept none")),
    }
    Ok(before_all)
}

/// `log` searches the system log for a query, with so many groups.
fn data(ask: &Ask, log: impl FnOnce(&str, usize) -> Result<(logs::Data, bool), String>) -> (Data, bool) {
    let tz = ask.tz;
    let limit = ask.limit.unwrap_or(LIMIT);
    let mut data = Data {
        time: rfc3339(ask.t_us, tz),
        ..Data::default()
    };
    let history = ask.path.exists();
    let mut before_all = false;
    if history {
        match recorded(ask, &mut data) {
            Ok(before) => before_all = before,
            Err(e) => data.not_read.push(NotRead::new("history", outside(&format!("{e:#}")))),
        }
        let since = written(ask.t_us.saturating_sub(EVENTS_S as u64 * SECOND), tz);
        data.events_see = Some(format!("sysmanctl changes --since {}", word(&since)));
    } else {
        data.not_read
            .push(NotRead::new("history", "sysmand has not recorded any yet"));
    }
    let command = format!("sysmanctl moment {}", word(&written(ask.t_us, tz)));
    let events = data.events.as_mut();
    data.more = events
        .and_then(|e| common::cut(e, limit, "events", &command))
        .into_iter()
        .collect();

    let range = format!(
        "since:{} until:{}",
        written(ask.t_us.saturating_sub(LOG_US), tz),
        written(ask.t_us + LOG_US, tz)
    );
    let mut readable = false;
    match log(&format!("{range} prio:warning"), limit) {
        Ok((found, answered)) => {
            readable = answered;
            data.log = found.groups.filter(|_| answered);
            data.log_whole = found.not_read.is_empty();
            data.log_read_since = found.read_since;
            data.more.extend(found.more);
            data.not_read.extend(found.not_read);
        }
        Err(why) => data.not_read.push(NotRead::new("log", why)),
    }
    data.complete = data.not_read.is_empty() && data.log_read_since.is_none();
    data.log_see = Some(format!("sysmanctl logs {}", word(&range)));
    (data, !before_all && (history || readable))
}

fn process_line(p: &Process) -> String {
    let memory = bytes(p.memory_bytes as f64);
    let name = named(&p.name);
    format!("  {name} (pid {}): {:.1}% processor, {memory}", p.pid, p.cpu_pct)
}

fn text(data: &Data) -> String {
    let mut out = format!("At {}:\n", short(&data.time));
    if let Some(state) = &data.state {
        let _ = writeln!(out, "{state}");
    }
    let size = |b: u64| bytes(b as f64);
    let mut facts = Vec::new();
    facts.extend(data.load.map(|l| format!("load {l:.1}")));
    facts.extend(data.memory_used_bytes.map(|used| {
        let of = data
            .memory_total_bytes
            .map_or_else(String::new, |t| format!(" of {}", size(t)));
        format!("memory used {}{of}", size(used))
    }));
    facts.extend(data.cpu_temp_c.map(|c| format!("processor {c:.0} °C")));
    if !facts.is_empty() {
        let _ = writeln!(out, "{}", facts.join(", "));
    }
    if let Some(at) = &data.processes_at {
        let kind = if data.minute_average {
            "averages of the minute from"
        } else {
            "read at"
        };
        let at = at.get(11..19).unwrap_or(at);
        for (by, list) in [("processor", &data.by_processor), ("memory", &data.by_memory)] {
            let _ = writeln!(out, "Busiest by {by} ({kind} {at}):");
            for p in list {
                let _ = writeln!(out, "{}", process_line(p));
            }
        }
    }
    let more = |of: &str| data.more.iter().find(|m| m.of == of);
    out.push_str(match &data.events {
        None => "Events could not be read.\n",
        Some(none) if none.is_empty() => "No event recorded within 10 minutes.\n",
        Some(_) => "Within 10 minutes:\n",
    });
    for e in data.events.iter().flatten() {
        let _ = writeln!(out, "  {}  {}", short(&e.time), named(&e.text));
    }
    if let Some(more) = more("events") {
        let _ = writeln!(out, "  {}", more.line());
    }
    if let Some(see) = &data.events_see {
        let _ = writeln!(out, "  {}", common::see(see));
    }
    out.push_str(match &data.log {
        None => "The log could not be read.\n",
        Some(none) if none.is_empty() && data.log_whole => "No warning or error found in the log within 2 minutes.\n",
        Some(none) if none.is_empty() => {
            "No warning or error found within 2 minutes in what could be read of the log.\n"
        }
        Some(_) => "Warnings and errors within 2 minutes:\n",
    });
    if let Some(since) = &data.log_read_since {
        let _ = writeln!(
            out,
            "  Incomplete: only what was logged from {} on was looked at.",
            short(since)
        );
    }
    for g in data.log.iter().flatten() {
        let _ = writeln!(out, "  {}", g.line());
    }
    if let Some(more) = more("groups") {
        let _ = writeln!(out, "  {}", more.line());
    }
    if let Some(see) = &data.log_see {
        let _ = writeln!(out, "  {}", common::see(see));
    }
    common::not_read_text(&mut out, &data.not_read);
    out
}

fn report(ask: &Ask, options: &Options, log: impl FnOnce(&str, usize) -> Result<(logs::Data, bool), String>) -> Report {
    let (data, answered) = data(ask, log);
    Report {
        answered,
        text: common::render(options, "moment", (ask.now_us, ask.tz), &data, || text(&data)),
    }
}

/// The moment asked for in whole seconds, or what to say where it is still to come.
fn moment(typed: &str, now_us: u64, tz: &TimeZone) -> Result<Result<u64, (u64, String)>, String> {
    let bad = || format!("No time in {typed:?}; try 19:40, \"yesterday 22:10\", 2h or \"2026-12-01 14:00\".");
    let us = changes::when(typed, now_us, tz).ok_or_else(bad)? / SECOND * SECOND;
    let later = || format!("{} is still to come; nothing is known of it.", short(&rfc3339(us, tz)));
    Ok(if us > now_us { Err((us, later())) } else { Ok(us) })
}

pub fn run(options: &Options) -> Result<Report, String> {
    let now_us = common::now_us();
    let tz = TimeZone::system();
    if options.words.is_empty() {
        return Err("Say when, as in sysmanctl moment 19:40.".into());
    }
    let t_us = match moment(&options.words.join(" "), now_us, &tz)? {
        Ok(us) => us,
        Err((us, state)) => {
            let data = Data {
                time: rfc3339(us, &tz),
                state: Some(state.clone()),
                ..Data::default()
            };
            return Ok(Report {
                answered: false,
                text: common::render(options, "moment", (now_us, &tz), &data, || state),
            });
        }
    };
    let retention = Config::load(&sysman_config::config_path()).map_or_else(|_| Retention::default(), |c| c.retention);
    let ask = Ask {
        path: &db_path(),
        t_us,
        now_us,
        keep_days: retention.proc_rollup_days,
        limit: options.limit,
        tz: &tz,
    };
    Ok(report(&ask, options, |query, limit| {
        logs::read(query, true, Some(limit), &options.stop, now_us, &tz)
    }))
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::common::tests::{HOSTILE, only_quoted};
    use sysman_data::logs::fake::entry;
    use sysman_data::processes_at::tests::{T, history, scans};

    use super::*;
    use crate::common::Format;

    fn us(t: i64) -> u64 {
        t as u64 * SECOND
    }

    fn event(t: i64, kind: &str, summary: &str) -> String {
        format!("INSERT INTO events VALUES ({t}, '{kind}', 'k{t}', NULL, '{summary}', '{{}}');")
    }

    fn made_up(events: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        history(
            &[
                ((1, 1, T - 500, "init"), scans(T, T + 100), vec![]),
                ((2, 40, T - 100, "backup"), scans(T, T + 100), vec![]),
            ],
            events,
        )
    }

    fn found(query: &str, limit: usize) -> Result<(logs::Data, bool), String> {
        let at = us(T + 50);
        let groups = logs::of_entries(query, &[entry(at, 3, "disk", "read error", &[])], at, limit);
        Ok((groups, true))
    }

    fn shown(path: &Path, t: i64, format: Format, limit: Option<usize>) -> Report {
        let ask = Ask {
            path,
            t_us: us(t),
            now_us: us(T + 3600),
            keep_days: 7,
            limit,
            tz: &TimeZone::UTC,
        };
        let options = Options {
            format,
            ..Options::default()
        };
        report(&ask, &options, found)
    }

    /// Takes a command line apart as a shell would, and hands it to sysmanctl's own parser.
    pub(crate) fn understood(command: &str) {
        let mut words = Vec::new();
        let (mut word, mut quoted) = (String::new(), false);
        for c in command.chars() {
            match c {
                '\'' => quoted = !quoted,
                ' ' if !quoted => words.push(std::mem::take(&mut word)),
                c => word.push(c),
            }
        }
        words.push(word);
        assert_eq!(words.remove(0), "sysmanctl", "{command}");
        let Ok(crate::Asked::Run(named, options)) = crate::parse(&words) else {
            panic!("{command}");
        };
        let now = us(T + 3600);
        match named {
            crate::Command::Logs => {
                logs::ask(&options.words.join(" "), now, &TimeZone::UTC).expect(command);
            }
            crate::Command::Moment => {
                moment(&options.words.join(" "), now, &TimeZone::UTC)
                    .expect(command)
                    .expect(command);
            }
            crate::Command::Changes => {
                changes::when(options.since.as_deref().unwrap(), now, &TimeZone::UTC).expect(command);
            }
            crate::Command::Processes | crate::Command::Services | crate::Command::Connections => {}
            crate::Command::Files => assert!(!options.words.is_empty() || options.deleted, "{command}"),
            crate::Command::Boot => {}
            crate::Command::Why => assert!(!options.words.is_empty(), "{command}"),
            _ => panic!("{command}"),
        }
    }

    #[test]
    fn a_recorded_moment_tells_what_ran_and_what_happened_with_the_time_in_every_command() {
        let events = event(T + 40, "crash", "editor crashed") + &event(T + 1000, "crash", "much later");
        let (_dir, path) = made_up(&events);
        let report = shown(&path, T + 50, Format::Text, None);
        let text = &report.text;
        assert!(report.answered, "{text}");
        assert!(
            text.contains("Busiest by processor (read at 22:14:10):\n  \"backup\" (pid 40): 2.0% processor"),
            "{text}"
        );
        assert!(
            text.contains("editor crashed") && !text.contains("much later"),
            "{text}"
        );
        assert!(
            text.contains("1x err \"disk\", 2023-11-14 22:14 to 2023-11-14 22:14: \"read error\""),
            "{text}"
        );
        assert!(
            text.contains("see: sysmanctl changes --since 2023-11-14T22:04:10\n"),
            "{text}"
        );
        let range = "see: sysmanctl logs 'since:2023-11-14T22:12:10 until:2023-11-14T22:16:10'";
        assert!(text.contains(range), "{text}");
        for line in text.lines().filter_map(|l| l.trim().strip_prefix("see: ")) {
            understood(line);
        }
        let json: serde_json::Value = serde_json::from_str(&shown(&path, T + 50, Format::Json, None).text).unwrap();
        assert_eq!(json["command"], "moment");
        assert_eq!(json["by_processor"][0]["name"], "backup");
        assert_eq!(json["by_memory"][0]["memory_bytes"], 2000);
        assert_eq!(json["events"][0]["kind"], "crash");
        assert_eq!(json["events"][0]["text"], "editor crashed");
        assert_eq!(json["log"][0]["quoted"], "read error");
        understood(json["log_see"].as_str().unwrap());
        understood(json["events_see"].as_str().unwrap());
    }

    #[test]
    fn what_could_not_be_read_is_not_told_as_nothing_happened() {
        let dir = tempfile::tempdir().unwrap();
        let damaged = dir.path().join("history.db");
        std::fs::write(
            &damaged,
            "not a database, but long enough to be looked at as one".repeat(20),
        )
        .unwrap();
        let said = |path: &Path, format, log: Result<(logs::Data, bool), String>| {
            let ask = Ask {
                path,
                t_us: us(T),
                now_us: us(T + 3600),
                keep_days: 7,
                limit: None,
                tz: &TimeZone::UTC,
            };
            let options = Options {
                format,
                ..Options::default()
            };
            report(&ask, &options, |_, _| log).text
        };
        let empty = || logs::of_entries("prio:warning", &[], us(T), 5);
        let text = said(&damaged, Format::Text, Err("no journal".into()));
        assert!(
            text.contains("\nEvents could not be read.\n") && !text.contains("No event"),
            "{text}"
        );
        assert!(
            text.contains("\nThe log could not be read.\n") && !text.contains("No warning"),
            "{text}"
        );
        for log in [Err("no journal".into()), Ok((empty(), false))] {
            let json: serde_json::Value = serde_json::from_str(&said(&damaged, Format::Json, log)).unwrap();
            assert!(json["events"].is_null() && json["log"].is_null(), "{json}");
            assert_eq!(json["complete"], false);
        }
        let mut part = empty();
        part.not_read.push(NotRead::new("system journal", "only your own"));
        let (_dir, path) = made_up("");
        let text = said(&path, Format::Text, Ok((part, true)));
        assert!(text.contains("\nNo event recorded within 10 minutes.\n"), "{text}");
        assert!(
            text.contains("within 2 minutes in what could be read of the log."),
            "{text}"
        );
        let whole: serde_json::Value = serde_json::from_str(&said(&path, Format::Json, Ok((empty(), true)))).unwrap();
        assert_eq!(
            (&whole["complete"], &whole["log"]),
            (&true.into(), &serde_json::json!([]))
        );
    }

    #[test]
    fn a_cut_list_of_events_names_a_command_that_is_understood() {
        let events = event(T + 40, "crash", "one") + &event(T + 41, "crash", "two");
        let (_dir, path) = made_up(&events);
        let text = shown(&path, T + 50, Format::Text, Some(1)).text;
        let more = text.lines().find(|l| l.contains("more of the events")).expect("cut");
        understood(more.split_once("Show all: ").unwrap().1);
    }

    #[test]
    fn a_time_without_readings_says_why_and_not_that_nothing_ran() {
        let said = |events: &str, t: i64| {
            let (_dir, path) = made_up(events);
            let report = shown(&path, t, Format::Text, None);
            assert!(!report.text.contains("Busiest"), "{}", report.text);
            (report.text, report.answered)
        };
        let (text, answered) = said(&event(T + 110, "suspend", ""), T + 900);
        assert!(text.contains("\nThe computer was asleep.\n") && answered, "{text}");
        let (text, _) = said(&event(T + 110, "boot_end", ""), T + 900);
        assert!(text.contains("\nThe computer was off.\n"), "{text}");
        let (text, _) = said("", T + 900);
        assert!(text.contains("\nThe collector was not running.\n"), "{text}");
        let began = format!("INSERT INTO meta VALUES ({}, '{{}}');", T - 100);
        let (text, answered) = said(&began, T - 3600);
        assert!(
            text.contains("Nothing was recorded yet: sysman began on 2023-11-14 22:11.") && !answered,
            "{text}"
        );
    }

    #[test]
    fn when_is_the_last_such_time_and_the_future_is_told_apart_from_nonsense() {
        // a Thursday, 15:00
        let now = 1_798_729_200 * SECOND;
        let at = |typed: &str| moment(typed, now, &TimeZone::UTC);
        let ago = |s: u64| Ok(Ok(now - s * SECOND));
        assert_eq!(at("14:00"), ago(3600));
        assert_eq!(
            at("19:40"),
            ago(19 * 3600 + 20 * 60),
            "yesterday's, as today's is to come"
        );
        assert_eq!(at("yesterday 15:00"), ago(86_400));
        assert!(at("today 19:40").unwrap().unwrap_err().1.contains("still to come"));
        assert!(at("soon").is_err());
    }

    #[test]
    fn a_hostile_name_stays_inside_its_quotes() {
        let process = Process {
            name: HOSTILE.into(),
            pid: 2,
            cpu_pct: 1.,
            memory_bytes: 1,
        };
        let at = us(T);
        let log = logs::of_entries("prio:warning", &[entry(at, 3, HOSTILE, "m", &[])], at, 5);
        let data = Data {
            time: "2023-11-14T22:14:10+00:00".into(),
            processes_at: Some("2023-11-14T22:14:10+00:00".into()),
            by_processor: vec![process],
            events: Some(vec![Happening {
                time: "2023-11-14T22:14:10+00:00".into(),
                kind: "crash",
                text: format!("{HOSTILE} crashed"),
            }]),
            log: log.groups,
            ..Data::default()
        };
        only_quoted(&text(&data));
    }
}
