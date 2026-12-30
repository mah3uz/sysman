//! Every timer of the system and user managers, with its schedule, its last run and whether it is late, and the runs of
//! timers and cron jobs that fall in one day.

#[cfg(test)]
mod tests;

use std::cmp::Ordering;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

use super::cron::{self, Fields, Started, When, list};
use super::units::{self, Manager, ReadError, get};
use super::why::Props;

/// Past its time by this much, on top of the accuracy it allows itself, a waiting timer is late.
const LATE_AFTER_US: u64 = 60 * 1_000_000;
const DAY_US: u64 = 24 * 3600 * 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Running,
    Succeeded,
    /// systemd's `Result`: `exit-code`, `signal`, `timeout`, …
    Failed(String),
}

/// The last run of the unit a timer starts, however it was started. systemd forgets it at reboot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub start_us: Option<u64>,
    pub took_us: Option<u64>,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    pub words: Option<String>,
    pub original: String,
    /// A calendar schedule that could be read, and its time zone if it names one.
    calendar: Option<(Fields, Option<String>)>,
    /// The gap of a schedule that repeats from the last run.
    every_us: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Timer {
    pub name: String,
    pub user: bool,
    pub description: String,
    /// The unit it starts.
    pub unit: String,
    pub active: bool,
    pub file_state: String,
    pub persistent: bool,
    pub next_us: Option<u64>,
    pub last_us: Option<u64>,
    pub run: Option<Run>,
    pub schedule: Vec<Schedule>,
    /// The timer or the unit it starts has failed.
    pub failed: bool,
    pub overdue: bool,
    /// Why some of the above could not be read.
    pub unread: Option<String>,
}

impl Timer {
    pub fn enabled(&self) -> bool {
        self.file_state.starts_with("enabled")
    }
}

/// Failed, overdue, then the soonest next run.
pub fn order(a: &Timer, b: &Timer) -> Ordering {
    let key = |t: &Timer| (!t.failed, !t.overdue, t.next_us.unwrap_or(u64::MAX));
    (key(a), &a.name, a.user).cmp(&(key(b), &b.name, b.user))
}

/// The wall clock and `CLOCK_MONOTONIC`, which stands still while the machine sleeps, read together.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    pub real_us: u64,
    pub monotonic_us: u64,
}

impl Clock {
    pub fn now() -> Self {
        let mut at = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: the pointer is to a timespec that lives through the call.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut at) };
        Self {
            real_us: u64::try_from(Timestamp::now().as_microsecond()).unwrap_or(0),
            monotonic_us: at.tv_sec as u64 * 1_000_000 + at.tv_nsec as u64 / 1000,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Timers {
    pub timers: Vec<Timer>,
    /// (user manager, why it could not be read)
    pub unavailable: Vec<(bool, String)>,
}

/// Blocking; call it off the UI thread. Loading a disabled timer to read it is all it changes.
pub fn load() -> Timers {
    let mut out = Timers::default();
    for user in [false, true] {
        match units::connect(user).and_then(|m| read(&*m, user, Clock::now())) {
            Ok(timers) => out.timers.extend(timers),
            Err(reason) => out.unavailable.push((user, reason)),
        }
    }
    out.timers.sort_by(order);
    out
}

pub fn read(manager: &dyn Manager, user: bool, clock: Clock) -> Result<Vec<Timer>, String> {
    let listed = manager.list_units()?;
    let (files, files_error) = match manager.list_unit_files() {
        Ok(files) => (units::unit_files(files), None),
        Err(e) => (Default::default(), Some(e)),
    };
    let mut names: Vec<&str> = listed
        .iter()
        .filter(|u| u.load != "not-found")
        .map(|u| u.name.as_str())
        .chain(files.keys().map(String::as_str))
        .filter(|n| n.strip_suffix(".timer").is_some_and(|stem| !stem.ends_with('@')))
        .collect();
    names.sort_unstable();
    names.dedup();
    let mut out = Vec::new();
    // one unanswered call stands for the rest, or each would wait out its time limit
    let mut silent: Option<String> = None;
    let mut ask = |name: &str, unread: &mut Option<String>| {
        let result = match &silent {
            Some(reason) => Err(ReadError::Failed(reason.clone())),
            None => manager.properties(name),
        };
        match result {
            Ok(props) => Some(props),
            Err(ReadError::Gone) => None,
            Err(ReadError::Failed(reason)) => {
                *unread = Some(reason.clone());
                silent = Some(reason);
                None
            }
        }
    };
    for name in names {
        let row = listed.iter().find(|u| u.name == name);
        let mut timer = Timer {
            name: name.to_owned(),
            user,
            description: row.map(|r| r.description.clone()).unwrap_or_default(),
            active: row.is_some_and(|r| r.active == "active"),
            file_state: files.get(name).cloned().unwrap_or_default(),
            failed: row.is_some_and(|r| r.active == "failed"),
            unread: files_error.clone(),
            ..Timer::default()
        };
        // a masked unit has nothing to read
        if !timer.file_state.starts_with("masked")
            && let Some(props) = ask(name, &mut timer.unread)
        {
            fill(&mut timer, &props, clock);
            if !timer.unit.is_empty()
                && let Some(service) = ask(&timer.unit, &mut timer.unread)
            {
                timer.run = last_run(&service);
                timer.failed |= matches!(
                    &timer.run,
                    Some(Run {
                        outcome: Outcome::Failed(_),
                        ..
                    })
                );
            }
        }
        out.push(timer);
    }
    out.sort_by(order);
    Ok(out)
}

fn set(value: Option<u64>) -> Option<u64> {
    value.filter(|v| *v != 0 && *v != u64::MAX)
}

fn fill(timer: &mut Timer, props: &Props, clock: Clock) {
    let text = |key| get::<String>(props, key).unwrap_or_default();
    let number = |key| set(get::<u64>(props, key));
    if timer.description.is_empty() {
        timer.description = text("Description");
    }
    if timer.file_state.is_empty() {
        timer.file_state = text("UnitFileState");
    }
    timer.unit = text("Unit");
    timer.persistent = get(props, "Persistent").unwrap_or_default();
    timer.failed |= !matches!(text("Result").as_str(), "" | "success");
    timer.last_us = number("LastTriggerUSec");
    let from_monotonic =
        number("NextElapseUSecMonotonic").map(|at| (clock.real_us + at).saturating_sub(clock.monotonic_us));
    timer.next_us = number("NextElapseUSecRealtime").into_iter().chain(from_monotonic).min();
    let late = LATE_AFTER_US + get::<u64>(props, "AccuracyUSec").unwrap_or_default();
    // while its unit runs the timer is not waiting, and keeps the time that has just passed
    timer.overdue = timer.active
        && text("SubState") == "waiting"
        && timer
            .next_us
            .is_some_and(|next| clock.real_us.saturating_sub(next) > late);
    let calendar = get::<Vec<(String, String, u64)>>(props, "TimersCalendar").unwrap_or_default();
    let monotonic = get::<Vec<(String, u64, u64)>>(props, "TimersMonotonic").unwrap_or_default();
    timer.schedule = calendar
        .into_iter()
        .map(|(key, spec, _)| on_calendar(&key, &spec))
        .chain(monotonic.into_iter().map(|(key, gap, _)| on_monotonic(&key, gap)))
        .collect();
}

fn last_run(props: &Props) -> Option<Run> {
    let text = |key| get::<String>(props, key).unwrap_or_default();
    let number = |key| set(get::<u64>(props, key));
    let (active, sub, result) = (text("ActiveState"), text("SubState"), text("Result"));
    let start_us = number("InactiveExitTimestamp");
    let running = active == "activating" || active == "deactivating" || sub == "running";
    let outcome = if running {
        Outcome::Running
    } else if !matches!(result.as_str(), "" | "success") {
        Outcome::Failed(result)
    } else if active == "failed" {
        Outcome::Failed("failed".to_owned())
    } else if start_us.is_some() {
        Outcome::Succeeded
    } else {
        // `Result` reads "success" for a unit that has never run
        return None;
    };
    let began = number("InactiveExitTimestampMonotonic");
    // a unit that stays active after its program exits has no newer inactive time
    let took_us = began.filter(|_| !running).and_then(|began| {
        ["InactiveEnterTimestampMonotonic", "ExecMainExitTimestampMonotonic"]
            .into_iter()
            .find_map(|key| number(key)?.checked_sub(began))
    });
    Some(Run {
        start_us,
        took_us,
        outcome,
    })
}

/// A span as systemd writes it (`1h 30min`) or in words.
fn span(us: u64, words: bool) -> String {
    let mut left = us;
    let mut parts = Vec::new();
    for (size, short, long) in [
        (DAY_US * 7, "w", "week"),
        (DAY_US, "d", "day"),
        (3_600_000_000, "h", "hour"),
        (60_000_000, "min", "minute"),
        (1_000_000, "s", "second"),
        (1000, "ms", "millisecond"),
    ] {
        let n = left / size;
        left %= size;
        if n > 0 {
            parts.push(match words {
                true => format!("{n} {long}{}", if n == 1 { "" } else { "s" }),
                false => format!("{n}{short}"),
            });
        }
    }
    if parts.is_empty() {
        return if words { "0 seconds".into() } else { "0".into() };
    }
    if words { list(&parts) } else { parts.join(" ") }
}

fn on_monotonic(key: &str, gap: u64) -> Schedule {
    let after = |what: &str| Some(format!("{} after {what}", span(gap, true)));
    let (words, repeats) = match key {
        "OnBootUSec" => (after("the machine starts"), false),
        "OnStartupUSec" => (after("the service manager starts"), false),
        "OnActiveUSec" => (after("the timer is started"), false),
        "OnUnitActiveUSec" => (after("it last started"), true),
        "OnUnitInactiveUSec" => (after("it last finished"), true),
        _ => (None, false),
    };
    let name = key.strip_suffix("USec").unwrap_or(key);
    Schedule {
        words,
        original: format!("{name}Sec={}", span(gap, false)),
        calendar: None,
        every_us: repeats.then_some(gap),
    }
}

fn on_calendar(key: &str, spec: &str) -> Schedule {
    let calendar = calendar(spec);
    let words = calendar.as_ref().and_then(|(fields, zone)| {
        let words = fields.words()?;
        Some(match zone {
            Some(zone) => format!("{words} ({zone} time)"),
            None => words,
        })
    });
    Schedule {
        words,
        original: format!("{key}={spec}"),
        calendar,
        every_us: None,
    }
}

/// `[weekdays] year-month-day hour:minute[:second] [zone]`, or a shorthand. `None` for what `Fields` cannot hold: a
/// year, days counted from a month's end, seconds other than zero.
fn calendar(spec: &str) -> Option<(Fields, Option<String>)> {
    let mut words: Vec<&str> = spec.split_whitespace().collect();
    let zone = words
        .last()
        .filter(|w| words.len() > 1 && (**w == "UTC" || w.contains('/') && w.starts_with(char::is_alphabetic)))
        .map(|w| (*w).to_owned());
    if zone.is_some() {
        words.pop();
    }
    if let [word] = words[..] {
        let full = match word.to_ascii_lowercase().as_str() {
            "minutely" => "*-*-* *:*:00",
            "hourly" => "*-*-* *:00:00",
            "daily" => "*-*-* 00:00:00",
            "weekly" => "Mon *-*-* 00:00:00",
            "monthly" => "*-*-01 00:00:00",
            "quarterly" => "*-01,04,07,10-01 00:00:00",
            "semiannually" => "*-01,07-01 00:00:00",
            "yearly" | "annually" => "*-01-01 00:00:00",
            _ => "",
        };
        if !full.is_empty() {
            words = full.split_whitespace().collect();
        }
    }
    let weekdays = match words.first() {
        Some(w) if w.starts_with(char::is_alphabetic) => Some(words.remove(0)),
        _ => None,
    };
    let [date, time] = words[..] else {
        return None;
    };
    let mut date = date.split('-');
    let (year, month, day) = (date.next()?, date.next()?, date.next()?);
    let mut time = time.split(':');
    let (hour, minute) = (time.next()?, time.next()?);
    let second = time.next().unwrap_or("00");
    if year != "*" || date.next().is_some() || !matches!(second, "0" | "00") || time.next().is_some() {
        return None;
    }
    Some((
        Fields {
            minutes: values(minute, 0, 59)?,
            hours: values(hour, 0, 23)? as u32,
            days: values(day, 1, 31)? as u32,
            months: values(month, 1, 12)? as u16,
            weekdays: weekdays.map_or(Some(0x7f), weekday_set)?,
            either_day: false,
            fixed: !minute.starts_with('*') && !hour.starts_with('*'),
        },
        zone,
    ))
}

/// `*`, `a`, `a..b`, each with an optional `/step`, joined by commas.
fn values(text: &str, min: u32, max: u32) -> Option<u64> {
    let mut mask = 0;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, Some(step.parse::<usize>().ok().filter(|s| *s > 0)?)),
            None => (part, None),
        };
        let (from, to) = match range.split_once("..") {
            Some((a, b)) => (a.parse().ok()?, b.parse().ok()?),
            None if range == "*" => (min, max),
            None => {
                let at = range.parse().ok()?;
                (at, if step.is_some() { max } else { at })
            }
        };
        if from < min || to > max || from > to {
            return None;
        }
        for n in (from..=to).step_by(step.unwrap_or(1)) {
            mask |= 1u64 << n;
        }
    }
    Some(mask)
}

fn weekday_set(text: &str) -> Option<u8> {
    const NAMES: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    let day = |name: &str| {
        let short = name.get(..3)?.to_ascii_lowercase();
        NAMES.iter().position(|n| *n == short)
    };
    let mut set = 0;
    for part in text.split(',').filter(|p| !p.is_empty()) {
        let (from, to) = part.split_once("..").unwrap_or((part, part));
        for i in day(from)?..=day(to)? {
            set |= 1 << ((i + 1) % 7);
        }
    }
    Some(set)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    Timer { name: String, user: bool },
    Cron { user: String, command: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayRun {
    pub what: What,
    pub start_us: u64,
    pub took_us: Option<u64>,
    /// Still to come, by the schedule.
    pub planned: bool,
}

/// The runs inside the 24 hours from `from_us`: what has happened (a timer's last trigger, cron's starts from the
/// journal) and what the schedules still name after `now_us`. Later timer runs carry no random delay.
pub fn day(
    timers: &[Timer],
    jobs: &[cron::Job],
    started: &[Started],
    from_us: u64,
    now_us: u64,
    tz: &TimeZone,
) -> Vec<DayRun> {
    let end_us = from_us + DAY_US;
    let inside = |t: u64| (from_us..end_us).contains(&t);
    let stamp = |us: u64| Timestamp::from_microsecond(us as i64).unwrap_or(Timestamp::MIN);
    let micros = |t: Timestamp| u64::try_from(t.as_microsecond()).unwrap_or(0);
    let mut out = Vec::new();
    for timer in timers {
        let what = What::Timer {
            name: timer.name.clone(),
            user: timer.user,
        };
        let mut push = |start_us, took_us, planned| {
            out.push(DayRun {
                what: what.clone(),
                start_us,
                took_us,
                planned,
            });
        };
        let took = timer.run.as_ref().and_then(|r| r.took_us);
        if let Some(last) = timer.last_us.filter(|t| inside(*t)) {
            // the unit's run is this trigger's only if it began with it
            let same = timer
                .run
                .as_ref()
                .is_some_and(|r| r.start_us.is_some_and(|s| s.abs_diff(last) < LATE_AFTER_US));
            push(last, took.filter(|_| same), false);
        }
        if !timer.active {
            continue;
        }
        let next = timer.next_us.filter(|t| *t > now_us);
        // the calendar is read from the next run on, which systemd may have delayed past its nominal time
        let after = next.unwrap_or(now_us).max(from_us.saturating_sub(1));
        let mut planned: Vec<u64> = next.into_iter().collect();
        for schedule in &timer.schedule {
            if let Some((fields, zone)) = &schedule.calendar {
                let zone = match zone {
                    Some(name) => TimeZone::get(name).ok(),
                    None => Some(tz.clone()),
                };
                let Some(zone) = zone else { continue };
                planned.extend(fields.runs(&zone, stamp(after)).map(micros).take_while(|t| *t < end_us));
            }
            if let (Some(gap), Some(next)) = (schedule.every_us.filter(|g| *g >= LATE_AFTER_US), next) {
                // from the last start, so the run's own length adds to the gap
                let gap = gap + took.unwrap_or(0);
                planned.extend((1..).map(|i| next + i * gap).take_while(|t| *t < end_us));
            }
        }
        planned.sort_unstable();
        planned.dedup();
        for start in planned.into_iter().filter(|t| inside(*t)) {
            push(start, took, true);
        }
    }
    let after = stamp(now_us.max(from_us.saturating_sub(1)));
    let end = stamp(from_us).checked_add(SignedDuration::from_hours(24)).ok();
    for job in jobs.iter().filter(|j| matches!(j.when, When::Cron(_))) {
        for at in job.runs_until(tz, after, end, usize::MAX) {
            out.push(DayRun {
                what: What::Cron {
                    user: job.user.clone(),
                    command: job.command.clone(),
                },
                start_us: micros(at.timestamp()),
                took_us: None,
                planned: true,
            });
        }
    }
    out.extend(started.iter().filter(|s| inside(s.t_us)).map(|s| DayRun {
        what: What::Cron {
            user: s.user.clone(),
            command: s.command.clone(),
        },
        start_us: s.t_us,
        took_us: None,
        planned: false,
    }));
    out.sort_by_key(|r| r.start_us);
    out
}
