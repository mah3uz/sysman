use std::collections::{BTreeMap, BTreeSet};

use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};

use super::super::inspector::length;
use super::list::{Item, Key, Row};
use crate::charts::trend::clock;
use crate::data::timers::{DayRun, Outcome, Timer, What};
use crate::ui::widgets::mark::Tone;

pub const DAY_US: u64 = 24 * 3600 * 1_000_000;
const MINUTE_US: u64 = 60 * 1_000_000;
/// Closer than this, marks of one job would touch, so they are drawn as one bar.
const JOIN_US: u64 = 8 * MINUTE_US;
/// A job that runs oftener than hourly meets every other one, which tells nobody anything.
const OFTEN: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Day {
    Yesterday,
    #[default]
    Today,
    Tomorrow,
}

impl Day {
    pub const ALL: [Day; 3] = [Self::Yesterday, Self::Today, Self::Tomorrow];

    pub fn label(self) -> &'static str {
        match self {
            Self::Yesterday => "Yesterday",
            Self::Today => "Today",
            Self::Tomorrow => "Tomorrow",
        }
    }

    pub fn start_us(self, now_us: u64, tz: &TimeZone) -> u64 {
        let days = match self {
            Self::Yesterday => -1,
            Self::Today => 0,
            Self::Tomorrow => 1,
        };
        Timestamp::from_microsecond(now_us as i64)
            .and_then(|t| t.to_zoned(tz.clone()).checked_add(days.days()))
            .and_then(|z| z.start_of_day())
            .ok()
            .and_then(|z| u64::try_from(z.timestamp().as_microsecond()).ok())
            .unwrap_or(now_us)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Planned,
    Running,
    Ran(Tone),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    pub from: f32,
    pub to: f32,
    pub mark: Mark,
    pub tip: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lane {
    /// `None` when the log names a job no table that may be read has.
    pub key: Option<Key>,
    pub name: String,
    pub runs: usize,
    pub bars: Vec<Bar>,
    pub meets: Vec<(f32, f32)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Meeting {
    pub from_us: u64,
    pub names: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Strip {
    pub from_us: u64,
    pub lanes: Vec<Lane>,
    pub meetings: Vec<Meeting>,
    pub often: bool,
}

struct Run {
    from: u64,
    to: u64,
    took: Option<u64>,
    mark: Mark,
    said: &'static str,
}

struct Together {
    from: u64,
    to: u64,
    lanes: BTreeSet<usize>,
}

fn minute(us: u64) -> u64 {
    us / MINUTE_US * MINUTE_US
}

fn hm(us: u64) -> String {
    clock((us / 1_000_000) as f64, "%H:%M")
}

/// How a run on record went, by the unit's last run, which is the only one systemd remembers.
fn went(row: Option<&Row>, run: &DayRun, now_us: u64) -> (Mark, &'static str, u64) {
    let end = run.start_us + run.took_us.unwrap_or(0);
    if run.planned {
        return (Mark::Planned, "planned", end);
    }
    let of = match row.map(|r| &r.item) {
        Some(Item::Timer(t)) => t.run.as_ref(),
        _ => return (Mark::Ran(Tone::Quiet), "started, no result is recorded", end),
    };
    let same = of.filter(|r| r.start_us.is_some_and(|s| s.abs_diff(run.start_us) < MINUTE_US));
    match same.map(|r| &r.outcome) {
        Some(Outcome::Running) => (Mark::Running, "still running", now_us.max(end)),
        Some(Outcome::Succeeded) => (Mark::Ran(Tone::Good), "succeeded", end),
        Some(Outcome::Failed(_)) => (Mark::Ran(Tone::Bad), "failed", end),
        None => (Mark::Ran(Tone::Quiet), "started, its result is no longer known", end),
    }
}

/// The last runs that something other than the timer began.
pub fn by_hand(timers: &[Timer], from_us: u64) -> impl Iterator<Item = DayRun> {
    timers.iter().filter_map(move |t| {
        let run = t.run.as_ref()?;
        let start_us = run.start_us.filter(|s| (from_us..from_us + DAY_US).contains(s))?;
        let own = t.last_us.is_some_and(|last| last.abs_diff(start_us) < MINUTE_US);
        (!own).then(|| DayRun {
            what: What::Timer {
                name: t.name.clone(),
                user: t.user,
            },
            start_us,
            took_us: run.took_us,
            planned: false,
        })
    })
}

/// The stretches in which two or more jobs run, to the minute where a length is not known.
fn together(lanes: &[Vec<Run>]) -> Vec<Together> {
    let mut edges: Vec<(u64, bool, usize)> = Vec::new();
    for (i, runs) in lanes.iter().enumerate().filter(|(_, runs)| runs.len() <= OFTEN) {
        for r in runs {
            let minute = minute(r.from);
            edges.push((minute, true, i));
            edges.push((r.to.max(minute + MINUTE_US), false, i));
        }
    }
    edges.sort_unstable();
    let mut active: BTreeMap<usize, usize> = BTreeMap::new();
    let mut out: Vec<Together> = Vec::new();
    let mut open = false;
    for (at, begins, lane) in edges {
        if begins {
            *active.entry(lane).or_default() += 1;
            if active.len() > 1 {
                if !open {
                    out.push(Together {
                        from: at,
                        to: at,
                        lanes: BTreeSet::new(),
                    });
                    open = true;
                }
                out.last_mut().expect("just opened").lanes.extend(active.keys());
            }
        } else if let Some(n) = active.get_mut(&lane) {
            *n -= 1;
            if *n == 0 {
                active.remove(&lane);
            }
            if open && active.len() < 2 {
                out.last_mut().expect("it is open").to = at;
                open = false;
            }
        }
    }
    out
}

pub fn strip(rows: &[Row], runs: &[DayRun], from_us: u64, now_us: u64) -> Strip {
    let of = |what: &What| {
        rows.iter().find(|r| match (what, &r.item) {
            (What::Timer { name, user }, Item::Timer(t)) => t.name == *name && t.user == *user,
            (What::Cron { user, command }, Item::Job(j)) => j.is(user, command),
            _ => false,
        })
    };
    let mut lanes: Vec<(Option<&Row>, String, Vec<Run>)> = Vec::new();
    for run in runs {
        let row = of(&run.what);
        let name = match (&run.what, row) {
            (_, Some(row)) => row.name(),
            (What::Timer { name, .. }, _) => name.clone(),
            (What::Cron { user, command }, _) => format!("{user}: {}", crate::data::startup::clean(command)),
        };
        let at = lanes.iter().position(|(r, n, _)| match (r, row) {
            (Some(a), Some(b)) => a.key == b.key,
            (None, None) => *n == name,
            _ => false,
        });
        let at = at.unwrap_or_else(|| {
            lanes.push((row, name, Vec::new()));
            lanes.len() - 1
        });
        let (mark, said, to) = went(row, run, now_us);
        lanes[at].2.push(Run {
            from: run.start_us,
            to,
            took: run.took_us,
            mark,
            said,
        });
    }
    let all: Vec<Vec<Run>> = lanes.iter_mut().map(|(.., runs)| std::mem::take(runs)).collect();
    let meetings = together(&all);
    let mut order: Vec<usize> = (0..lanes.len()).collect();
    order.sort_by_key(|&i| {
        let urgent = lanes[i].0.is_none_or(|r| r.rank() > 1);
        let alone = !meetings.iter().any(|m| m.lanes.contains(&i));
        (urgent, alone, all[i].first().map(|r| r.from), i)
    });
    let share = |us: u64| (us.saturating_sub(from_us) as f64 / DAY_US as f64).clamp(0., 1.) as f32;
    let name = |i: usize| lanes[i].1.clone();
    let drawn = order.iter().map(|&i| {
        let mine = || meetings.iter().filter(move |m| m.lanes.contains(&i));
        Lane {
            key: lanes[i].0.map(|r| r.key.clone()),
            name: name(i),
            runs: all[i].len(),
            bars: joined(&all[i])
                .into_iter()
                .map(|runs| {
                    let (first, last) = (&runs[0], &runs[runs.len() - 1]);
                    let with: BTreeSet<usize> = mine()
                        .filter(|m| m.from < last.to.max(minute(last.from) + MINUTE_US) && minute(first.from) < m.to)
                        .flat_map(|m| m.lanes.iter().copied())
                        .filter(|l| *l != i)
                        .collect();
                    let with: Vec<String> = with.into_iter().map(name).collect();
                    let with = match with.is_empty() {
                        true => String::new(),
                        false => format!(" · at the same time as {}", crate::data::cron::list(&with)),
                    };
                    Bar {
                        from: share(first.from),
                        to: share(last.to),
                        mark: first.mark,
                        tip: format!("{} · {}{with}", lanes[i].1, said(runs)),
                    }
                })
                .collect(),
            meets: mine()
                .map(|m| {
                    // a minute is no length known, so it is drawn as the moment its marks are
                    let to = if m.to - m.from > MINUTE_US { m.to } else { m.from };
                    (share(m.from), share(to))
                })
                .collect(),
        }
    });
    Strip {
        from_us,
        lanes: drawn.collect(),
        meetings: meetings
            .iter()
            .map(|m| Meeting {
                from_us: m.from,
                names: m.lanes.iter().copied().map(name).collect(),
            })
            .collect(),
        often: all.iter().any(|runs| runs.len() > OFTEN),
    }
}

fn joined(runs: &[Run]) -> Vec<&[Run]> {
    runs.chunk_by(|a, b| a.mark == b.mark && b.from.saturating_sub(a.to) < JOIN_US)
        .collect()
}

fn said(runs: &[Run]) -> String {
    let (first, last) = (&runs[0], &runs[runs.len() - 1]);
    if runs.len() > 1 {
        return format!(
            "{} times from {} to {}, {}",
            runs.len(),
            hm(first.from),
            hm(last.from),
            first.said
        );
    }
    let took = first.took.map(|us| match first.mark {
        Mark::Planned => format!(", took {} last time", length(us)),
        _ => format!(", took {}", length(us)),
    });
    format!("{} {}{}", hm(first.from), first.said, took.unwrap_or_default())
}

pub fn summary(strip: &Strip, day: Day, now_us: u64) -> String {
    let word = day.label().to_lowercase();
    let jobs = strip.lanes.len();
    if jobs == 0 {
        return match day {
            Day::Yesterday => format!("No run on record {word}"),
            _ => format!("Nothing runs {word}"),
        };
    }
    let verb = match (day, jobs) {
        (Day::Yesterday, _) => "ran",
        (_, 1) => "runs",
        _ => "run",
    };
    let jobs = format!("{jobs} job{} {verb} {word}", if jobs == 1 { "" } else { "s" });
    let next = strip
        .meetings
        .iter()
        .find(|m| m.from_us >= now_us)
        .or(strip.meetings.last());
    let Some(m) = next else {
        return format!("{jobs}, none known to overlap");
    };
    let names = match &m.names[..] {
        [a, b] => format!("{a} and {b}"),
        [a, rest @ ..] => format!("{a} and {} others", rest.len()),
        [] => String::new(),
    };
    match strip.meetings.len() {
        1 => format!("{jobs}, two or more together at {}: {names}", hm(m.from_us)),
        n => format!(
            "{jobs}, two or more together {n} times, as at {}: {names}",
            hm(m.from_us)
        ),
    }
}
