use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use journal::reader::{self, Access, Fields, Filter, Journal, Seek};

use super::*;
use crate::boot::said::{is_last, usual_ones};
use crate::boot::{Boot, Recorded};
use crate::changes::{self, Stop, kernel};
use crate::logs::{access, current_boot_id, open_journal};

const LINES: usize = 20_000;
const HABIT: usize = 4;
const MAX_BYTES: usize = 4096;
const UNIT_FIELDS: &[&str] = &[
    MONOTONIC,
    "MESSAGE_ID",
    "MESSAGE",
    "UNIT",
    "USER_UNIT",
    "UNIT_RESULT",
    "JOB_RESULT",
    "_BOOT_ID",
    "_PID",
    "_UID",
    "_COMM",
    "KERNEL_USEC",
    "INITRD_USEC",
    "USERSPACE_USEC",
];
const LINE_FIELDS: &[&str] = &[
    MONOTONIC,
    "MESSAGE",
    "PRIORITY",
    "_TRANSPORT",
    "_SYSTEMD_UNIT",
    "_SYSTEMD_USER_UNIT",
    "SYSLOG_IDENTIFIER",
    "_COMM",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum With {
    Start(String),
    /// The first of these with the kernel that runs now, else the first.
    Usual(Vec<String>),
    Before,
}

/// The starts there are to compare this one with: all but the one that is this one.
pub fn before<'a>(boots: &'a [Recorded], boot: Option<&Boot>, this: &str) -> &'a [Recorded] {
    match boots.split_last() {
        Some((last, before)) if last.id == this || boot.is_some_and(|b| is_last(boots, b)) => before,
        _ => boots,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unfinished {
    pub id: String,
    pub began_us: u64,
}

/// Newest first, the earlier starts that never reported that they had started up.
pub fn unfinished(starts: &[reader::Boot], finished: &[Recorded], this: &str) -> Vec<Unfinished> {
    let done: HashSet<&str> = finished.iter().map(|r| r.id.as_str()).collect();
    // the oldest start in the journal may only have lost that line when old entries were removed
    let kept = starts.iter().skip(1).rev();
    kept.filter(|b| b.id != this && !done.contains(b.id.as_str()))
        .map(|b| Unfinished {
            id: b.id.clone(),
            began_us: b.first_us,
        })
        .collect()
}

pub fn read_unfinished(finished: &[Recorded]) -> Vec<Unfinished> {
    let starts = open_journal().and_then(|mut journal| journal.boots());
    unfinished(&starts.unwrap_or_default(), finished, &current_boot_id())
}

/// A usual start when enough were recorded, else the one before.
pub fn with(before: &[Recorded]) -> With {
    match (usual_ones(before), before.last()) {
        (ids, _) if !ids.is_empty() => With::Usual(ids),
        (_, Some(last)) => With::Start(last.id.clone()),
        (_, None) => With::Before,
    }
}

/// The units that failed while this computer started.
pub fn failed_at_start() -> Result<Vec<Failed>, String> {
    if access() == Access::OwnOnly {
        return Err("What failed at start is in the system journal, which this user may not read.".into());
    }
    let id = current_boot_id();
    let cancel = AtomicBool::new(false);
    let mut side = Side::default();
    open_journal()
        .and_then(|mut journal| read_units(&mut journal, &id, &Stop::new(&cancel), &mut side))
        .map_err(unreadable)?;
    let mut failed: Vec<Failed> = side
        .units
        .iter()
        .filter_map(|(key, ran)| {
            let (since, at_us, why) = ran.failed.as_ref()?;
            let end = if key.user { side.user_finished } else { side.finished };
            end.is_none_or(|end| *since <= end).then(|| Failed {
                name: ran.name.clone(),
                which: Which::This,
                why: why.clone(),
                recovered: ran.recovered,
                at_us: *at_us,
            })
        })
        .collect();
    failed.sort_by_key(|f| (f.recovered, f.at_us));
    Ok(failed)
}

/// Lets go of the journal as soon as nobody waits for the answer.
#[derive(Default)]
pub struct Reading(Arc<AtomicBool>);

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Reading {
    pub fn job(&self, with: With) -> impl FnOnce() -> Result<Comparison, String> + Send + 'static {
        let stop = self.0.clone();
        move || read(&with, &stop)
    }
}

fn read(with: &With, cancel: &AtomicBool) -> Result<Comparison, String> {
    let (this, earlier, habit) = match with {
        With::Before => {
            let (this, earlier) = super::kernel_log::read(&Stop::new(cancel))?;
            (this, earlier, Habit::default())
        }
        With::Start(id) => sides(id, cancel)?,
        With::Usual(ids) => {
            let id = usual(ids, &Stop::new(cancel)).map_err(unreadable)?;
            sides(&id.ok_or("There is no earlier start to compare with.")?, cancel)?
        }
    };
    let changes = changes::made(earlier.at_us, this.at_us, cancel);
    Ok(compare(&this, &earlier, &habit, changes))
}

fn unreadable(e: anyhow::Error) -> String {
    format!("The journal could not be read ({e:#}).")
}

fn usual(ids: &[String], stop: &Stop) -> anyhow::Result<Option<String>> {
    let mut journal = open_journal()?;
    let now = kernel::version_of(&mut journal, &current_boot_id())?;
    for id in ids {
        if stop.now() {
            break;
        }
        if now.is_some() && kernel::version_of(&mut journal, id)? == now {
            return Ok(Some(id.clone()));
        }
    }
    Ok(ids.first().cloned())
}

fn sides(id: &str, cancel: &AtomicBool) -> Result<(Side, Side, Habit), String> {
    if access() == Access::OwnOnly {
        return Err("The system journal may not be read by this user. Join the systemd-journal group and sign in again to compare starts.".into());
    }
    let this = current_boot_id();
    thread::scope(|s| {
        let now = s.spawn(|| side(&this, &Stop::new(cancel)));
        let before = s.spawn(|| habit(id, &Stop::new(cancel)));
        let then = side(id, &Stop::new(cancel)).map_err(unreadable)?;
        let now = now.join().unwrap_or_else(|_| anyhow::bail!("it ended early"));
        let now = now.map_err(unreadable)?;
        let before = before.join().ok().and_then(Result::ok).unwrap_or_default();
        match (now, then) {
            (Some(now), Some(then)) => Ok((now, then, before)),
            (None, _) => Err("This start is not in the journal.".into()),
            (_, None) => Err("That start is no longer in the journal: old entries are removed to make room.".into()),
        }
    })
}

pub(super) fn side(id: &str, stop: &Stop) -> anyhow::Result<Option<Side>> {
    let own = Filter::default().any([("_BOOT_ID", id)]);
    let mut journal = open_journal()?;
    journal.set_data_threshold(MAX_BYTES)?;
    journal.set_filter(&own)?;
    journal.seek(Seek::Head)?;
    let Some(first) = journal.next(Fields::Only(&[MONOTONIC]))? else {
        return Ok(None);
    };
    journal.seek(Seek::Tail)?;
    let last = journal.previous(Fields::Only(&[MONOTONIC]))?;
    let mut side = Side {
        at_us: first.t_us,
        to_us: last.and_then(|e| e.monotonic_us()).unwrap_or(0).min(WITHIN_US),
        ..Side::default()
    };

    read_units(&mut journal, id, stop, &mut side)?;
    let (kernel, whole) = Lines::read(&mut journal, id, WITHIN_US, stop)?;
    side.kernel = kernel;
    side.cut |= !whole;
    if !side.kernel.whole() {
        side.from_us = first.monotonic_us().unwrap_or(0);
    }
    journal.set_data_threshold(MAX_BYTES)?;
    read_lines(&mut journal, id, stop, &mut side)?;
    if let Some(timed) = &side.timed {
        side.at_us = timed.finished_us;
    }
    Ok(Some(side))
}

fn habit(id: &str, stop: &Stop) -> anyhow::Result<Habit> {
    let mut journal = open_journal()?;
    journal.set_data_threshold(MAX_BYTES)?;
    let boots = journal.boots()?;
    let at = boots.iter().position(|b| b.id == id).unwrap_or(0);
    let mut habit = Habit::default();
    for boot in boots[..at].iter().rev().take(HABIT) {
        read_units(&mut journal, &boot.id, stop, &mut habit.seen)?;
        read_lines(&mut journal, &boot.id, stop, &mut habit.seen)?;
        habit.starts += 1;
    }
    Ok(habit)
}

fn read_units(journal: &mut Journal, id: &str, stop: &Stop, side: &mut Side) -> anyhow::Result<()> {
    let messages = [
        STARTING,
        STARTED,
        START_FAILED,
        ids::UNIT_FAILURE,
        STARTUP_FINISHED,
        USER_FINISHED,
    ];
    let units = Filter::default()
        .any([("_BOOT_ID", id)])
        .any(messages.map(|m| ("MESSAGE_ID", m)));
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    each(journal, &units, UNIT_FIELDS, stop, side, |side, e, _| {
        if journal::findings::trusted_manager_entry(e, me) {
            side.note_unit(e);
        }
    })
}

fn read_lines(journal: &mut Journal, id: &str, stop: &Stop, side: &mut Side) -> anyhow::Result<()> {
    let warnings = Filter::default()
        .any([("_BOOT_ID", id)])
        .any(["0", "1", "2", "3", "4"].map(|p| ("PRIORITY", p)));
    each(journal, &warnings, LINE_FIELDS, stop, side, |side, e, since| {
        side.note_line(e, since)
    })
}

fn each(
    journal: &mut Journal,
    filter: &Filter,
    fields: &[&str],
    stop: &Stop,
    side: &mut Side,
    mut note: impl FnMut(&mut Side, &Entry, u64),
) -> anyhow::Result<()> {
    journal.set_filter(filter)?;
    journal.seek(Seek::Head)?;
    let mut lines = 0;
    let mut last = 0;
    while let Some(e) = journal.next(Fields::Only(fields))? {
        let since = e.monotonic_us().unwrap_or(last);
        if since > WITHIN_US {
            break;
        }
        if lines == LINES || stop.now() {
            side.cut = true;
            side.to_us = side.to_us.min(last);
            break;
        }
        note(side, &e, since);
        (last, lines) = (since, lines + 1);
    }
    Ok(())
}
