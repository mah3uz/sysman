use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use rusqlite::Connection;
use schema::history::{CRASH_LOG, Delete, Deletion, DeletionState, KINDS};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use store::{Erase, Kind};

use super::{
    COUNTED_TO, Db, HOUR, Measuring, RETRY, ReadAhead, SIZES, Shared, Sizes, WAL_LIMIT, forget_unused, hour, rolled,
    save, saved,
};
use crate::crashlog::CrashLog;
use crate::daemon::unix_now;
use crate::events::Event;

const DELETION: &str = "history/deletion";
const EVENTS_DELETED: &str = "history/events_deleted";
const ROWS_A_STEP: usize = 1000;
const ROOM_EVERY: Duration = Duration::from_secs(60);
const READER_EVERY: Duration = Duration::from_secs(1);
/// By then a sample has come from after the request, unless none come at all.
const LAST_SAMPLE: Duration = Duration::from_secs(120);
const LAST_MINUTE: Duration = Duration::from_secs(300);
/// Far from the ends, so that rounding cannot overflow.
const EVER: i64 = i64::MIN / 4;

/// The times the events thread is asked to forget, as it remembers more than the events it has written.
#[derive(Clone, Default)]
pub struct Forget(Arc<Mutex<Option<(i64, i64)>>>);

impl Forget {
    fn ask(&self, times: (i64, i64)) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(times);
    }

    pub fn asked(&self) -> Option<(i64, i64)> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Unless another delete has asked since.
    pub fn done(&self, times: (i64, i64)) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_if(|asked| *asked == times);
    }
}

/// Rows with a time of their own, by the kind they belong to: deleted from `?1` until before `?2`, a few at once.
const ROWS: [(&str, &str); 6] = [
    (
        "points",
        "DELETE FROM snapshots WHERE (module, t) IN (
           SELECT module, t FROM snapshots WHERE t >= ?1 AND t < ?2 LIMIT 200)",
    ),
    (
        "points",
        "DELETE FROM errors WHERE (t, module) IN (SELECT t, module FROM errors WHERE t >= ?1 AND t < ?2 LIMIT 1000)",
    ),
    (
        "processes",
        "DELETE FROM execs WHERE (t_us, pid) IN (
           SELECT t_us, pid FROM execs WHERE t_us >= ?1 * 1000000 AND t_us < ?2 * 1000000 LIMIT 1000)",
    ),
    (
        "processes",
        "DELETE FROM execs WHERE t_us < min(?1, ?2) * 1000000 AND t_end_us >= ?1 * 1000000",
    ),
    (
        // one that covers more than a moment goes when any of it does; an open alert is still needed to close it
        "events",
        "DELETE FROM events WHERE (t, kind, key) IN (
           SELECT t, kind, key FROM (
             SELECT t, kind, key, CASE WHEN json_valid(data) THEN data ELSE '{}' END AS d FROM events WHERE t < ?2)
           WHERE max(t, coalesce(json_extract(d, '$.ended'), json_extract(d, '$.last_us') / 1000000, t)) >= ?1
             AND NOT (kind = 'alert' AND json_extract(d, '$.ended') IS NULL) LIMIT 1000)",
    ),
    ("meta", "DELETE FROM meta WHERE t >= ?1 AND t < ?2"),
];

#[derive(Default)]
pub(super) struct Erasure {
    running: Option<Running>,
    /// Times whose events are deleted; the journal still has them, and it is read again after a restart.
    events: Vec<(i64, i64)>,
    /// The same for programs that started, of which the capture still holds some.
    pub(super) programs: Vec<(i64, i64)>,
    /// A minute of connections comes only when it is over.
    minutes: Option<(i64, i64, Instant)>,
    unused_series: HashSet<i64>,
    unused_procs: HashSet<i64>,
    pub(super) forget: Forget,
    /// What it still has to say it forgot, before the file is rewritten without it.
    forgetting: Option<(i64, i64)>,
    last: Option<Deletion>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    job: Deletion,
    bytes_before: u64,
}

struct Running {
    saved: Saved,
    erase: Erase,
    stage: Stage,
}

enum Stage {
    Held,
    /// The record done last, and the last one that was there when the delete began: later ones are always coming.
    Recent(i64, i64),
    Packed(usize, i64),
    Connections(i64),
    Rows(usize),
    /// The hour of program counts done last.
    Hours(i64),
    Names(Names),
    Rewrite(ReadAhead),
    Log,
}

enum Names {
    Series(usize, i64),
    NoSeries,
    Procs(usize, i64),
    NoProcs,
    Times,
}

#[derive(Debug, PartialEq)]
pub(super) enum Next {
    Go,
    Wait(Duration),
    Done,
}

const SERIES_KINDS: [Kind; 3] = [Kind::Points, Kind::Minute, Kind::Quarter];
const PROC_KINDS: [Kind; 2] = [Kind::ProcPoints, Kind::ProcMinute];

impl Erasure {
    pub(super) fn saved(conn: &Connection) -> Result<Self> {
        let last: Option<Saved> = saved(conn, DELETION)?;
        let events: Vec<(i64, i64)> = saved(conn, EVENTS_DELETED)?.unwrap_or_default();
        let job = last.as_ref().map(|s| s.job.clone());
        let running = last.filter(|s| s.job.state != DeletionState::Done).map(Running::new);
        let forgetting = running.as_ref().and_then(Running::forgets);
        let forget = Forget::default();
        forgetting.into_iter().for_each(|times| forget.ask(times));
        Ok(Self {
            forget,
            forgetting,
            last: job,
            running,
            events,
            ..Self::default()
        })
    }

    pub(super) fn took(&self, e: &Event) -> bool {
        self.events.iter().any(|(from, to)| match e.kind.as_str() {
            "alert" => e.t < *to && e.data["ended"].as_i64().is_some_and(|end| end >= *from && end < *to),
            _ => e.t >= *from && e.t < *to,
        })
    }

    pub(super) fn forgot(&mut self, times: &Value) {
        if self.forgetting.is_some_and(|asked| *times == json!([asked.0, asked.1])) {
            self.forgetting = None;
        }
    }

    pub(super) fn took_minute(&self, t: i64) -> bool {
        self.minutes
            .is_some_and(|(from, to, until)| t + 60 > from && t < to && Instant::now() < until)
    }

    pub(super) fn uses_series(&mut self, ids: impl IntoIterator<Item = i64>) {
        for id in ids {
            self.unused_series.remove(&id);
        }
    }

    pub(super) fn uses_proc(&mut self, id: i64) {
        self.unused_procs.remove(&id);
    }
}

impl Running {
    fn new(saved: Saved) -> Self {
        let has = |name: &str| saved.job.kinds.iter().any(|k| k == name);
        let mut kinds = Vec::new();
        for (name, of) in [
            ("points", &[Kind::Points][..]),
            ("minutes", &[Kind::Minute]),
            ("quarters", &[Kind::Quarter]),
            ("processes", &PROC_KINDS),
        ] {
            if has(name) {
                kinds.extend(of);
            }
        }
        let erase = Erase {
            kinds,
            from: saved.job.from.unwrap_or(EVER),
            to: saved.job.to,
        };
        Self {
            saved,
            erase,
            stage: Stage::Held,
        }
    }

    fn has(&self, name: &str) -> bool {
        let kinds = &self.saved.job.kinds;
        match name {
            // what the collector was and measured then belongs to no kind, so it goes with all of them
            "meta" => KINDS.iter().all(|k| kinds.iter().any(|have| have == k)),
            _ => kinds.iter().any(|k| k == name),
        }
    }

    /// The deleted time as far as it is over.
    fn forgets(&self) -> Option<(i64, i64)> {
        let until = self.erase.to.min(self.saved.job.asked + 2);
        self.has("events").then_some((self.erase.from, until))
    }

    fn series(&self) -> bool {
        SERIES_KINDS.iter().any(|k| self.erase.kinds.contains(k))
    }

    fn save(&mut self, tx: &Connection, rows: u64) -> Result<()> {
        self.saved.job.rows += rows;
        save(tx, DELETION, &self.saved)
    }
}

fn applied(kind: &str, erase: &Erase) -> (i64, i64) {
    let (from, to) = (erase.from, erase.to);
    match kind {
        "minutes" => erase.times(Kind::Minute).unwrap_or((from, to)),
        "quarters" => erase.times(Kind::Quarter).unwrap_or((from, to)),
        "processes" => erase.times(Kind::ProcMinute).unwrap_or((from, to)),
        "connections" => (hour(from), hour(to + HOUR - 1)),
        _ => (from, to),
    }
}

fn joined(mut all: Vec<(i64, i64)>, new: (i64, i64)) -> Vec<(i64, i64)> {
    all.push(new);
    all.sort_unstable();
    let mut out: Vec<(i64, i64)> = Vec::new();
    for (from, to) in all {
        match out.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => out.push((from, to)),
        }
    }
    out
}

impl Db {
    /// Takes a request on, so that it is done even after a kill or a power cut from here on, or refuses it.
    fn begin_erasure(&mut self, request: Delete, now: f64) -> Result<Deletion> {
        ensure!(self.erasure.running.is_none(), "another delete is still running");
        let kinds: Vec<String> = KINDS.iter().chain([&CRASH_LOG]).map(|k| (*k).to_owned()).collect();
        let kinds = match request.kinds {
            None => kinds,
            Some(some) => {
                if let Some(odd) = some.iter().find(|k| !kinds.contains(k)) {
                    bail!("unknown kind {odd:?}; known: {}", kinds.join(", "));
                }
                kinds.into_iter().filter(|k| some.contains(k)).collect()
            }
        };
        ensure!(!kinds.is_empty(), "no kinds to delete");
        // a sample's time is rounded, so one from this very moment can carry the next second
        let present = now as i64 + 2;
        let to = request
            .to
            .unwrap_or(i64::MAX)
            .min(present.max(self.newest_recorded()?.saturating_add(1)));
        if let Some(from) = request.from {
            ensure!(
                request.to.is_none_or(|to| from < to),
                "nothing to delete: `from` is not before `to`"
            );
            ensure!(from < to, "nothing to delete: `from` is in the future");
        }
        ensure!(to > EVER, "nothing to delete: nothing is that old");
        ensure!(
            !store::converting(&self.conn)?,
            "a history from an older version is still being converted; delete again once that is done"
        );
        let last: Option<Saved> = saved(&self.conn, DELETION)?;
        let mut new = Saved {
            job: Deletion {
                id: last.map_or(1, |s| s.job.id + 1),
                state: DeletionState::Deleting,
                kinds,
                from: request.from.filter(|from| *from > EVER),
                to,
                applied: BTreeMap::new(),
                asked: now as i64,
                rows: 0,
                log_lines: 0,
                freed_bytes: 0,
                pause_ms: 0,
                error: None,
            },
            bytes_before: self.bytes_on_disk(),
        };
        let mut running = Running::new(new.clone());
        for kind in &new.job.kinds {
            let (from, to) = applied(kind, &running.erase);
            let from = new.job.from.map(|_| from);
            new.job.applied.insert(kind.clone(), (from, to));
        }
        running.saved = new.clone();
        // a clock that was ahead for a while leaves times in the future, in which nothing new may be lost
        let until = to.min(present);
        let events = match running.has("events") {
            true => joined(self.erasure.events.clone(), (running.erase.from, until)),
            false => self.erasure.events.clone(),
        };
        // the crash log is deleted outside the database, so a power cut must not take the request back
        self.conn.pragma_update(None, "synchronous", "FULL")?;
        let written = (|| -> Result<()> {
            let tx = self.conn.transaction()?;
            running.save(&tx, 0)?;
            save(&tx, EVENTS_DELETED, &events)?;
            if !running.erase.kinds.is_empty() {
                let counted: i64 = saved(&tx, COUNTED_TO)?.unwrap_or(i64::MIN);
                save(&tx, COUNTED_TO, &counted.max(until - 1))?;
            }
            Ok(tx.commit()?)
        })();
        self.conn.pragma_update(None, "synchronous", "NORMAL")?;
        written?;
        if running.has("events") {
            self.erasure.events = events;
            self.erasure.forgetting = running.forgets();
            let asked = self.erasure.forgetting.into_iter();
            asked.for_each(|times| self.erasure.forget.ask(times));
        }
        if running.has("connections") {
            self.erasure.minutes = Some((running.erase.from, until, Instant::now() + LAST_MINUTE));
        }
        if running.has("processes") {
            let before = std::mem::take(&mut self.erasure.programs);
            self.erasure.programs = joined(before, (running.erase.from, until));
        }
        self.erasure.running = Some(running);
        self.erasure.last = Some(new.job.clone());
        Ok(new.job)
    }

    fn newest_recorded(&self) -> Result<i64> {
        let other: Option<i64> = self.conn.query_row(
            "SELECT max(t) FROM (SELECT max(t) AS t FROM events UNION ALL SELECT max(t) FROM meta
               UNION ALL SELECT max(t) FROM conn_hourly UNION ALL SELECT max(t) FROM errors
               UNION ALL SELECT max(t) FROM exec_hourly UNION ALL SELECT max(t_us) / 1000000 FROM execs)",
            [],
            |r| r.get(0),
        )?;
        Ok(self.newest.max(other.unwrap_or(i64::MIN)))
    }

    fn bytes_on_disk(&self) -> u64 {
        let path = self.conn.path().unwrap_or_default();
        let size = |suffix: &str| std::fs::metadata(format!("{path}{suffix}")).map_or(0, |m| m.len());
        size("") + size("-wal")
    }

    /// Does the next part of the delete that is running.
    fn erase_some(&mut self) -> Result<Next> {
        let Some(mut running) = self.erasure.running.take() else {
            return Ok(Next::Done);
        };
        let next = (|| -> Result<Next> {
            self.conn.pragma_update(None, "secure_delete", true)?;
            self.erase_part(&mut running)
        })();
        self.conn.pragma_update(None, "secure_delete", "fast")?;
        let job = &mut running.saved.job;
        match &next {
            Err(e) => job.error = Some(format!("{e:#}")),
            Ok(Next::Go | Next::Done) if job.state != DeletionState::WaitingForRoom => job.error = None,
            _ => {}
        }
        if let Ok(Next::Done) = next {
            job.state = DeletionState::Done;
            job.freed_bytes += running.saved.bytes_before.saturating_sub(self.bytes_on_disk());
            save(&self.conn, DELETION, &running.saved)?;
        }
        self.erasure.last = Some(running.saved.job.clone());
        if let Ok(Next::Done) = next {
            self.report()?;
        } else {
            self.erasure.running = Some(running);
        }
        next
    }

    fn log_erased(&mut self, erased: Result<(u64, u64)>) -> Result<Next> {
        let Some(running) = &mut self.erasure.running else {
            return Ok(Next::Done);
        };
        let job = &mut running.saved.job;
        job.error = erased.as_ref().err().map(|e| format!("{e:#}"));
        if let Ok((lines, bytes)) = &erased {
            job.log_lines += lines;
            job.freed_bytes += bytes;
        }
        self.erasure.last = Some(job.clone());
        save(&self.conn, DELETION, &running.saved)?;
        erased.map(|_| Next::Go)
    }

    fn erase_part(&mut self, r: &mut Running) -> Result<Next> {
        match &mut r.stage {
            Stage::Held => {
                self.erase_held(r)?;
                let last: Option<i64> = self.conn.query_row("SELECT max(n) FROM recent", [], |r| r.get(0))?;
                r.stage = Stage::Recent(i64::MIN, last.unwrap_or(i64::MIN));
            }
            Stage::Recent(n, last) => {
                let (n, last) = (*n, *last);
                let erase = r.erase.clone();
                r.stage = match erase.kinds.is_empty() {
                    true => Stage::Connections(i64::MIN),
                    false => match erase.recent(&mut self.conn, n, |tx, rows| r.save(tx, rows))?.next {
                        Some(n) if n <= last => Stage::Recent(n, last),
                        _ => Stage::Packed(0, i64::MIN),
                    },
                };
            }
            Stage::Packed(i, key) => {
                let (i, key) = (*i, *key);
                let erase = r.erase.clone();
                r.stage = match erase.kinds.get(i) {
                    None => Stage::Connections(i64::MIN),
                    Some(kind) => {
                        let step = erase.packed(&mut self.conn, *kind, key, |tx, rows| r.save(tx, rows))?;
                        match step.next {
                            Some(key) => Stage::Packed(i, key),
                            None => Stage::Packed(i + 1, i64::MIN),
                        }
                    }
                };
            }
            Stage::Connections(after) => {
                let after = *after;
                let next = match r.has("connections") {
                    true => self.erase_connections(r, after)?,
                    false => None,
                };
                r.stage = next.map_or(Stage::Rows(0), Stage::Connections);
            }
            Stage::Rows(i) => {
                let i = *i;
                if let Some((kind, sql)) = ROWS.get(i) {
                    let tx = self.conn.transaction()?;
                    let rows = match r.has(kind) {
                        true => tx.execute(sql, [r.erase.from, r.erase.to])?,
                        false => 0,
                    };
                    r.save(&tx, rows as u64)?;
                    tx.commit()?;
                    r.stage = Stage::Rows(if rows == 0 { i + 1 } else { i });
                } else {
                    r.stage = Stage::Hours(i64::MIN);
                }
            }
            Stage::Hours(after) => {
                let after = *after;
                let next = match r.has("processes") {
                    true => self.recount_hour(r.erase.from, r.erase.to, after)?,
                    false => None,
                };
                r.stage = match next {
                    Some((hour, rows)) => {
                        r.save(&self.conn, rows)?;
                        Stage::Hours(hour)
                    }
                    None => {
                        let tx = self.conn.transaction()?;
                        forget_unused(&tx)?;
                        tx.commit()?;
                        Stage::Names(Names::Series(0, i64::MAX))
                    }
                };
            }
            Stage::Names(names) => {
                let next = match names {
                    Names::Series(i, key) => self.look_for_names(&SERIES_KINDS, *i, *key, |e| &mut e.unused_series)?,
                    Names::Procs(i, key) => self.look_for_names(&PROC_KINDS, *i, *key, |e| &mut e.unused_procs)?,
                    _ => None,
                };
                let next = match (names, next) {
                    (Names::Series(..), Some((i, key))) => Some(Names::Series(i, key)),
                    (Names::Procs(..), Some((i, key))) => Some(Names::Procs(i, key)),
                    (Names::Series(..), None) => Some(Names::NoSeries),
                    (Names::Procs(..), None) => Some(Names::NoProcs),
                    (Names::NoSeries, _) => Some(match self.drop_names(r, "series", |e| &mut e.unused_series)? {
                        true => Names::NoSeries,
                        false => Names::Procs(0, i64::MAX),
                    }),
                    (Names::NoProcs, _) => Some(match self.drop_names(r, "procs", |e| &mut e.unused_procs)? {
                        true => Names::NoProcs,
                        false => Names::Times,
                    }),
                    (Names::Times, _) => {
                        self.erase_times(r)?;
                        None
                    }
                };
                r.stage = next.map_or_else(|| Stage::Rewrite(ReadAhead::default()), Stage::Names);
            }
            Stage::Rewrite(_) if self.erasure.forgetting.is_some() => {
                r.saved.job.error = Some("waiting for the events thread, which remembers more than it wrote".into());
                return Ok(Next::Wait(READER_EVERY));
            }
            Stage::Rewrite(read_ahead) => {
                // once in a temporary file and once in the write-ahead log
                let (needs, free) = (self.used()? * 2 + WAL_LIMIT as u64, (self.disk)()?.free);
                if free < needs {
                    if self.shorten()? {
                        return Ok(Next::Go);
                    }
                    let job = &mut r.saved.job;
                    job.state = DeletionState::WaitingForRoom;
                    job.error = Some(format!(
                        "deleted, but remains can still be in the file until it is rewritten, which needs {} MB of free \
                         disk space; there are {} MB. It is done by itself once there is room",
                        needs / 1_000_000,
                        free / 1_000_000
                    ));
                    save(&self.conn, DELETION, &r.saved)?;
                    return Ok(Next::Wait(ROOM_EVERY));
                }
                let started = Instant::now();
                r.saved.job.state = DeletionState::Rewriting;
                if self.rewrite(read_ahead)? {
                    r.saved.job.pause_ms = started.elapsed().as_millis() as u64;
                    r.stage = Stage::Log;
                }
            }
            Stage::Log => {
                let started = Instant::now();
                if !self.empty_log()? {
                    r.saved.job.error = Some("waiting for a program that is reading the history".into());
                    return Ok(Next::Wait(READER_EVERY));
                }
                r.saved.job.pause_ms += started.elapsed().as_millis() as u64;
                return Ok(Next::Done);
            }
        }
        Ok(Next::Go)
    }

    /// Writes what is in memory, so that all there is can be deleted in one place, and drops what is still being added up.
    fn erase_held(&mut self, r: &mut Running) -> Result<()> {
        self.flush()?;
        let erase = &r.erase;
        let processes = r.has("processes");
        let alive: Vec<(i64, i64)> = match processes {
            true => self
                .alive
                .iter()
                .map(|(id, t)| {
                    (
                        *id,
                        if *t >= erase.from && *t < erase.to {
                            erase.to
                        } else {
                            *t
                        },
                    )
                })
                .collect(),
            false => self.alive.clone(),
        };
        let ids = |table: &str, wanted: bool| -> Result<HashSet<i64>> {
            if !wanted {
                return Ok(HashSet::new());
            }
            let mut read = self.conn.prepare(&format!("SELECT id FROM {table}"))?;
            let ids = read.query_map([], |r| r.get(0))?;
            Ok(ids.collect::<rusqlite::Result<_>>()?)
        };
        let (mut series, mut procs) = (ids("series", r.series())?, ids("procs", processes)?);
        let tx = self.conn.transaction()?;
        erase.part(&tx, &rolled(Kind::Minute, &self.minute, i64::MAX))?;
        if alive != self.alive {
            store::set_alive(&tx, &alive)?;
        }
        tx.commit()?;
        self.alive = alive;
        self.minute.retain(|(_, t), _| erase.spares(Kind::Minute, *t));
        self.proc_minute.retain(|(_, t), _| erase.spares(Kind::ProcMinute, *t));
        // names met again from here on are taken out by the lookups that put them back into the maps
        if r.series() {
            self.series.clear();
            self.minute.keys().chain(self.quarters.keys()).for_each(|(id, _)| {
                series.remove(id);
            });
        }
        if processes {
            // one that still runs keeps its row: only its first scan says where it came from
            let live: HashSet<i64> = self.alive.iter().map(|(id, _)| *id).collect();
            self.procs.retain(|_, (id, _)| live.contains(id));
            self.without_origin.retain(|id| live.contains(id));
            procs.retain(|id| !live.contains(id));
            self.proc_minute.keys().for_each(|(id, _)| {
                procs.remove(id);
            });
        }
        self.erasure.unused_series = series;
        self.erasure.unused_procs = procs;
        Ok(())
    }

    /// One hour after `after`: its minutes in the range go, and the hour is added up again from those that stay.
    fn erase_connections(&mut self, r: &mut Running, after: i64) -> Result<Option<i64>> {
        let (from, to) = (r.erase.from, r.erase.to);
        let tx = self.conn.transaction()?;
        let hour: Option<i64> = tx.query_row(
            "SELECT min(t) FROM conn_hourly WHERE t > ?1 AND t < ?2",
            [after.max(from - HOUR), to],
            |r| r.get(0),
        )?;
        let Some(hour) = hour else {
            return Ok(None);
        };
        let end = hour + HOUR;
        let mut rows = tx.execute(
            "DELETE FROM conn_1m WHERE t >= ?1 AND t < ?2 AND t + 60 > ?3 AND t < ?4",
            [hour, end, from, to],
        )?;
        rows += tx.execute("DELETE FROM conn_hourly WHERE t = ?1", [hour])?;
        tx.execute(
            "INSERT INTO conn_hourly
             SELECT ?1, owner_id, dir, proto, remote, port, sum(count), sum(failed), sum(rx), sum(tx),
               sum(retransmits), min(rtt_min_us)
             FROM conn_1m WHERE t >= ?1 AND t < ?2 GROUP BY owner_id, dir, proto, remote, port",
            [hour, end],
        )?;
        r.save(&tx, rows as u64)?;
        tx.commit()?;
        Ok(Some(hour))
    }

    fn look_for_names(
        &mut self,
        kinds: &[Kind],
        i: usize,
        key: i64,
        unused: impl Fn(&mut Erasure) -> &mut HashSet<i64>,
    ) -> Result<Option<(usize, i64)>> {
        let unused = unused(&mut self.erasure);
        if (i, key) == (0, i64::MAX) {
            store::strike_recent(&self.conn, kinds, unused)?;
        }
        let Some(kind) = kinds.get(i) else {
            return Ok(None);
        };
        Ok(Some(match store::strike_packed(&self.conn, *kind, key, unused)? {
            Some(key) => (i, key),
            None => (i + 1, i64::MAX - 1),
        }))
    }

    fn drop_names(
        &mut self,
        r: &mut Running,
        table: &str,
        unused: impl Fn(&mut Erasure) -> &mut HashSet<i64>,
    ) -> Result<bool> {
        let some: Vec<i64> = unused(&mut self.erasure).iter().copied().take(ROWS_A_STEP).collect();
        let tx = self.conn.transaction()?;
        let mut drop = tx.prepare_cached(&format!("DELETE FROM {table} WHERE id = ?1"))?;
        let mut rows = 0;
        for id in &some {
            rows += drop.execute([id])?;
        }
        std::mem::drop(drop);
        r.save(&tx, rows as u64)?;
        tx.commit()?;
        let unused = unused(&mut self.erasure);
        some.iter().for_each(|id| {
            unused.remove(id);
        });
        Ok(!some.is_empty())
    }

    /// What stays of the names says no longer when in the deleted time they were seen, nor what was measured then.
    fn erase_times(&mut self, r: &mut Running) -> Result<()> {
        let (from, to) = (r.erase.from, r.erase.to);
        let tx = self.conn.transaction()?;
        if r.has("processes") {
            tx.execute(
                "UPDATE procs SET last_t = CASE WHEN first_t < ?1 THEN ?1 - 1 ELSE ?2 END
                 WHERE last_t >= ?1 AND last_t < ?2",
                [from, to],
            )?;
            tx.execute(
                "UPDATE procs SET first_t = ?2 WHERE first_t >= ?1 AND first_t < ?2",
                [from, to],
            )?;
            tx.execute(
                "DELETE FROM cgroups WHERE NOT EXISTS (SELECT 1 FROM procs WHERE cgroup_id = cgroups.id)",
                [],
            )?;
        }
        tx.execute("DELETE FROM events_state WHERE name = ?1", [SIZES])?;
        tx.commit()?;
        if r.has("processes") {
            self.forget_program_times(from, to)?;
        }
        self.sizes = Sizes::default();
        self.upkeep.measuring = Measuring::default();
        Ok(())
    }

    /// Gives free pages back to the disk; false once there are none.
    fn shorten(&mut self) -> Result<bool> {
        let free = self.pages("freelist_count")?;
        if free > 0 {
            let mut vacuum = self.conn.prepare("PRAGMA incremental_vacuum(1024)")?;
            let mut rows = vacuum.query([])?;
            while rows.next()?.is_some() {}
        }
        let less = self.pages("freelist_count")? < free;
        if !less {
            self.empty_log()?;
        }
        Ok(less)
    }

    /// False while a reader still needs what the write-ahead log holds.
    fn empty_log(&self) -> Result<bool> {
        self.conn.busy_timeout(Duration::from_millis(100))?;
        let busy = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0));
        self.conn.busy_timeout(Duration::from_secs(5))?;
        Ok(busy? == 0)
    }
}

pub struct Eraser {
    db: Shared,
    log: Arc<Mutex<CrashLog>>,
    /// Kept apart from the database, which the rewrite holds for a while.
    last: Mutex<Option<Deletion>>,
}

impl Eraser {
    /// Goes on with a delete that a stop, a kill or a power cut left unfinished.
    pub fn start(db: Shared, log: Arc<Mutex<CrashLog>>) -> Arc<Self> {
        let last = db.with(|db| db.erasure.last.clone());
        let unfinished = last.clone().filter(|job| job.state != DeletionState::Done);
        let eraser = Arc::new(Self {
            db,
            log,
            last: Mutex::new(last),
        });
        if let Some(job) = unfinished {
            eraser.spawn(job);
        }
        eraser
    }

    pub fn ask(self: &Arc<Self>, mut request: Value) -> Result<Deletion> {
        if let Some(fields) = request.as_object_mut() {
            fields.remove("cmd");
        }
        let request = Delete::deserialize(request)?;
        let mut last = self.last();
        if let Some(job) = last.as_ref().filter(|job| job.state != DeletionState::Done) {
            bail!("delete {} is still running", job.id);
        }
        let job = self.free_db()?.begin_erasure(request, unix_now())?;
        *last = Some(job.clone());
        self.spawn(job.clone());
        Ok(job)
    }

    /// The delete with this id, or the last one; those before it are not remembered.
    pub fn status(&self, id: Option<u64>) -> Option<Deletion> {
        self.last().clone().filter(|job| id.is_none_or(|id| id == job.id))
    }

    fn last(&self) -> MutexGuard<'_, Option<Deletion>> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn free_db(&self) -> Result<MutexGuard<'_, Db>> {
        self.db
            .soon()
            .context("the history is busy just now; nothing was deleted, try again in a minute")
    }

    fn spawn(self: &Arc<Self>, job: Deletion) {
        let eraser = self.clone();
        let spawned = thread::Builder::new()
            .name("delete".into())
            .spawn(move || eraser.run(&job));
        if let Err(e) = spawned {
            eprintln!("delete: {e}; it goes on at the next start");
        }
    }

    fn run(&self, job: &Deletion) {
        let started = Instant::now();
        // samples come in order, so after this one none from before it is still on its way
        let until = job.to.min(job.asked + 2);
        while started.elapsed() < LAST_SAMPLE && self.db.with(|db| db.newest) < until {
            thread::sleep(Duration::from_millis(100));
        }
        self.log.lock().unwrap_or_else(PoisonError::into_inner).restart_day();
        let mut log = job.kinds.iter().any(|k| k == CRASH_LOG);
        loop {
            let started = Instant::now();
            let next = self.advance(job, &mut log);
            let pause = match next {
                Ok(Next::Done) => return,
                Ok(Next::Wait(pause)) => pause,
                // as long as it worked, so that samples come in between
                Ok(Next::Go) => started
                    .elapsed()
                    .clamp(Duration::from_millis(1), Duration::from_secs(1)),
                Err(e) => {
                    eprintln!("delete: {e:#}; it is tried again in ten minutes");
                    RETRY
                }
            };
            thread::sleep(pause);
        }
    }

    fn advance(&self, job: &Deletion, log: &mut bool) -> Result<Next> {
        let next = if *log {
            let erased = CrashLog::erase(&self.log, job.from.unwrap_or(EVER), job.to).context("the crash log");
            *log = erased.is_err();
            self.db.with(|db| db.log_erased(erased))
        } else {
            self.db.with(Db::erase_some)
        };
        let job = self.db.with(|db| db.erasure.last.clone());
        *self.last() = job;
        next
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::path::Path;

    use store::KINDS as STORED;

    use super::super::programs::tests as programs;
    use super::super::tests::{
        NOON, conn, conns, count, event, on_disk, open, proc_row, proc_sample, readings, recorded, sample, single_rows,
        stored, work,
    };
    use super::*;
    use crate::conn_history::Row;

    fn request(kinds: &[&str], from: Option<i64>, to: Option<i64>) -> Delete {
        let kinds = (!kinds.is_empty()).then(|| kinds.iter().map(|k| (*k).to_owned()).collect());
        Delete { kinds, from, to }
    }

    fn forgetful(db: &mut Db) -> &mut Db {
        if let Some((from, to)) = db.erasure.forget.asked() {
            db.write(&json!({"type": "events", "t": to, "forgot": [from, to]}))
                .unwrap();
        }
        db
    }

    fn finish(db: &mut Db) -> Deletion {
        while forgetful(db).erase_some().unwrap() != Next::Done {}
        db.erasure.last.clone().unwrap()
    }

    pub fn erase(db: &mut Db, kinds: &[&str], from: Option<i64>, to: Option<i64>) -> Deletion {
        let now = db.newest.max(db.newest_recorded().unwrap()) as f64;
        db.begin_erasure(request(kinds, from, to), now).unwrap();
        finish(db)
    }

    const MINUTES: i64 = 1440;
    const DAY: i64 = NOON - MINUTES * 60;

    fn mark(kind: char, minute: i64) -> String {
        format!("mark{kind}{minute:05}")
    }

    fn marks(dir: &Path) -> HashSet<(char, i64)> {
        let mut found = HashSet::new();
        for file in std::fs::read_dir(dir).unwrap() {
            let bytes = std::fs::read(file.unwrap().path()).unwrap();
            for at in memchr(&bytes, b"mark") {
                let mark = bytes.get(at + 4..at + 10).and_then(|m| std::str::from_utf8(m).ok());
                let minute = mark.and_then(|m| m.get(1..)?.parse().ok());
                found.extend(mark.and_then(|m| m.chars().next()).zip(minute));
            }
        }
        found
    }

    fn memchr<'a>(bytes: &'a [u8], what: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
        let starts = bytes.iter().enumerate().filter(|(_, b)| **b == what[0]);
        starts.map(|(at, _)| at).filter(|at| bytes[*at..].starts_with(what))
    }

    /// A day in which each minute has a program, a connection, an event and an error of its own, and each hour a device.
    fn a_day(dir: &tempfile::TempDir) -> Db {
        let mut db = open(dir);
        for minute in 0..=MINUTES {
            let t = DAY + minute * 60;
            let mut short = proc_row(50_000 + minute as u32, 7, minute as f64);
            short["comm"] = mark('p', minute).into();
            short["cmdline"] = format!("/usr/bin/{} --with {}", mark('p', minute), "x".repeat(80)).into();
            short["cgroup"] = format!("/user.slice/{}", mark('p', minute)).into();
            let mut long: Vec<Value> = (0..20)
                .map(|pid| proc_row(pid, 50, (minute * pid as i64) as f64 / 7.0))
                .collect();
            long.push(short);
            let mut s = proc_sample(t, long);
            let device = mark('s', minute / 60 * 60);
            let noise: serde_json::Map<String, Value> = (0..40)
                .map(|i| (format!("t{i}"), ((minute * 7919 + i * 104_729) as f64).sin().into()))
                .collect();
            s["hwmon"] = json!({ "chip": noise, device: {"rx": minute} });
            s["processes"]["note"] = mark('r', minute).into();
            s["errors"] = json!({"gpu": mark('r', minute)});
            db.write(&s).unwrap();
            let rows = (0..5).map(|n| {
                let mut row: Row = conn(1, minute as u64);
                let mut address = [n; 16];
                address[..10].copy_from_slice(mark('c', minute).as_bytes());
                row.remote = Some(std::net::Ipv6Addr::from(address).into());
                let program = row.owner.program.as_mut().unwrap();
                (program.exe, program.comm) = (format!("/opt/{}", mark('c', minute)), mark('c', minute));
                row.owner.unit = Some(format!("{}.scope", mark('c', minute)));
                row
            });
            db.write(&conns(t, rows.collect())).unwrap();
            let mut e = event(t, "unit_failed", json!({"last_us": t * 1_000_000}));
            e["events"][0]["summary"] = mark('e', minute).into();
            db.write(&e).unwrap();
            if minute % 60 == 30 {
                work(&mut db);
            }
        }
        db.write(&json!({"type": "meta", "t": DAY + 60, "host": mark('m', 1)}))
            .unwrap();
        db
    }

    /// The end of each block, which has its checksum, by whether all of it is in `[from, to)`.
    fn block_ends(db: &Db, spare: impl Fn(Kind, i64) -> bool) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for (kind, table) in [
            (Kind::Points, "packed_points"),
            (Kind::Minute, "packed_rollup_1m"),
            (Kind::Quarter, "packed_rollup_15m"),
            (Kind::ProcPoints, "packed_proc_points"),
            (Kind::ProcMinute, "packed_proc_rollup_1m"),
        ] {
            let mut read = db.conn.prepare(&format!("SELECT data FROM {table}")).unwrap();
            let blocks = read.query_map([], |r| r.get::<_, Vec<u8>>(0)).unwrap();
            for data in blocks.map(Result::unwrap) {
                let rows = store::decode(kind, &data).unwrap();
                if !rows.keys().iter().all(|(_, t)| spare(kind, *t)) {
                    out.push(data[data.len() - 14..].to_vec());
                }
            }
        }
        out
    }

    fn in_files(dir: &Path, ends: &[Vec<u8>]) -> usize {
        let mut all = HashSet::new();
        for file in std::fs::read_dir(dir).unwrap() {
            let bytes = std::fs::read(file.unwrap().path()).unwrap();
            let firsts: HashSet<&[u8]> = ends.iter().map(|e| &e[..]).collect();
            for part in bytes.windows(14) {
                if firsts.contains(part) {
                    all.insert(part.to_vec());
                }
            }
        }
        all.len()
    }

    fn copy(from: &tempfile::TempDir) -> tempfile::TempDir {
        let to = tempfile::tempdir().unwrap();
        for file in std::fs::read_dir(from.path()).unwrap() {
            let file = file.unwrap();
            if !file.file_name().to_string_lossy().ends_with("-shm") {
                std::fs::copy(file.path(), to.path().join(file.file_name())).unwrap();
            }
        }
        to
    }

    #[test]
    fn nothing_of_what_was_deleted_can_be_found_in_the_files_and_all_the_rest_is_as_it_was() {
        let day = tempfile::tempdir().unwrap();
        drop(a_day(&day));
        let all = marks(day.path());
        let (from, to) = (DAY + 400 * 60 + 13, DAY + 770 * 60 + 5);
        // letters of the kinds, and the minutes that have a part in the range
        let cases: [(&[&str], &str, bool); 7] = [
            (&[], "sprcem", false),
            (&[], "sprcem", true),
            (&["points", "minutes", "quarters"], "sr", true),
            (&["processes"], "p", true),
            (&["connections"], "c", true),
            (&["events"], "e", true),
            (&["points", "minutes", "quarters"], "sr", false),
        ];
        for (kinds, letters, ranged) in cases {
            let case = format!("{kinds:?} {ranged}");
            let dir = copy(&day);
            let mut db = open(&dir);
            let (from, to) = (ranged.then_some(from), ranged.then_some(to));
            let begun = db.begin_erasure(request(kinds, from, to), NOON as f64).unwrap();
            let e = db.erasure.running.as_ref().unwrap().erase.clone();
            let gone = |(kind, minute): &(char, i64)| {
                let t = DAY + minute * 60;
                letters.contains(*kind)
                    && match kind {
                        's' => t >= e.from && (t + 3600).min(NOON + 1) <= e.to,
                        'c' => t + 60 > e.from && t < e.to,
                        _ => t >= e.from && t < e.to,
                    }
            };
            let before: Vec<_> = STORED.map(|k| readings(&db.conn, k)).into();
            let ends = block_ends(&db, |kind, t| e.times(kind).is_none_or(|(a, b)| t < a || t >= b));
            assert!(
                in_files(dir.path(), &ends) >= ends.len() * 9 / 10,
                "{case}: {} blocks can be found by their end",
                ends.len()
            );

            let done = finish(&mut db);
            assert_eq!(
                (done.state, done.id, &done.error),
                (DeletionState::Done, begun.id, &None)
            );
            assert!(done.rows > 0 && (ranged || done.freed_bytes > 0), "{case}: {done:?}");
            assert_eq!(in_files(dir.path(), &ends), 0, "{case}: blocks left of {}", ends.len());
            let left = marks(dir.path());
            let mut wrong: Vec<_> = left.iter().filter(|m| gone(m)).collect();
            wrong.sort();
            assert!(wrong.is_empty(), "{case}: still in the file: {wrong:?}");
            let mut lost: Vec<_> = all.iter().filter(|m| !gone(m) && !left.contains(m)).collect();
            lost.sort();
            assert!(lost.is_empty(), "{case}: {lost:?} were not to be deleted");

            for (kind, before) in STORED.into_iter().zip(before) {
                let mut kept = store::Readings::new(kind);
                for (i, (_, t)) in before.keys().iter().enumerate() {
                    if e.times(kind).is_none_or(|(a, b)| *t < a || *t >= b) {
                        kept.push_row(&before, i);
                    }
                }
                assert!(
                    readings(&db.conn, kind) == kept,
                    "{case}: {kind:?} outside the range, bit for bit"
                );
            }
            if kinds.is_empty() && !ranged {
                let mut tables = db
                    .conn
                    .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name <> 'events_state'")
                    .unwrap();
                let tables = tables.query_map([], |r| r.get::<_, String>(0)).unwrap();
                for table in tables.map(Result::unwrap) {
                    // the collector was not running in this copy, so nothing is alive either
                    assert_eq!(count(&db, &table), 0, "{table} is as in a new history");
                }
            }
        }
    }

    #[test]
    fn a_kill_at_any_moment_leaves_a_delete_that_goes_on_and_never_one_that_claims_to_be_done() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        recorded(&mut db, 9);
        let programs = (0..2000).map(|n| programs::ran(NOON - 9 * HOUR + i64::from(n) * 16, n, "cc"));
        db.write_programs(programs::batch(programs.collect()), NOON).unwrap();
        let (from, to) = (NOON - 7 * HOUR - 100, NOON - HOUR - 100);
        let all = |db: &Db| {
            let state: Vec<_> = STORED.map(|k| readings(&db.conn, k)).into();
            let tables = ["conn_1m", "conn_hourly"].map(|t| stored(db, t));
            let rows = ["procs", "events", "series", "errors", "snapshots", "cgroups"].map(|t| count(db, t));
            (state, tables, rows, programs::starts(db), programs::hours(db))
        };
        db.begin_erasure(request(&[], Some(from), Some(to)), NOON as f64)
            .unwrap();
        let mut kills = vec![copy(&dir)];
        let mut steps = 0;
        let mut last = "";
        while forgetful(&mut db).erase_some().unwrap() != Next::Done {
            steps += 1;
            let stage = match db.erasure.running.as_ref().unwrap().stage {
                Stage::Held => "held",
                Stage::Recent(..) => "recent",
                Stage::Packed(..) => "packed",
                Stage::Connections(_) => "connections",
                Stage::Rows(_) => "rows",
                Stage::Hours(_) => "hours",
                Stage::Names(_) => "names",
                Stage::Rewrite(_) => "rewrite",
                Stage::Log => "log",
            };
            if std::mem::replace(&mut last, stage) != stage || steps % 25 == 0 {
                kills.push(copy(&dir));
            }
        }
        let want = all(&db);
        assert!(kills.len() > 8, "{} of {steps} steps", kills.len());
        for (i, dir) in kills.iter().enumerate() {
            let mut db = open(dir);
            let job = db.erasure.last.clone().unwrap();
            assert_ne!(job.state, DeletionState::Done, "kill {i}");
            assert!(
                db.begin_erasure(request(&[], None, None), NOON as f64).is_err(),
                "kill {i}"
            );
            assert_eq!(finish(&mut db).state, DeletionState::Done);
            assert!(all(&db) == want, "kill {i} ends as if there had been none");
        }
        drop(db);
        let db = open(&dir);
        assert_eq!(
            db.erasure.last.clone().unwrap().state,
            DeletionState::Done,
            "known after a restart"
        );
        assert!(db.erasure.running.is_none());
    }

    #[test]
    fn without_room_the_rows_go_at_once_and_what_may_remain_is_said_until_it_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        recorded(&mut db, 4);
        on_disk(&mut db, 400 << 20, 40 << 20);
        db.begin_erasure(request(&[], None, None), NOON as f64).unwrap();
        while forgetful(&mut db).erase_some().unwrap() == Next::Go {}
        let job = db.erasure.last.clone().unwrap();
        assert_eq!(job.state, DeletionState::WaitingForRoom);
        assert!(
            job.error
                .as_ref()
                .is_some_and(|e| e.contains("remains") && e.contains("MB")),
            "{job:?}"
        );
        assert_eq!((count(&db, "events"), readings(&db.conn, Kind::Points).len()), (0, 0));
        assert_eq!(
            db.pages("freelist_count").unwrap(),
            0,
            "free pages went back to the disk"
        );
        db.write(&sample(NOON + 60, 5.0)).unwrap();
        let mut db = {
            drop(db);
            open(&dir)
        };
        on_disk(&mut db, 1000 << 30, 500 << 30);
        let done = finish(&mut db);
        assert_eq!((done.state, done.error), (DeletionState::Done, None));
        assert_eq!(
            readings(&db.conn, Kind::Points).len(),
            1,
            "what came after the request stays"
        );
    }

    #[test]
    fn a_reader_of_the_old_log_puts_the_end_off_and_not_the_samples() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        recorded(&mut db, 1);
        let reader = Connection::open(dir.path().join("h.db")).unwrap();
        reader.execute_batch("BEGIN; SELECT count(*) FROM recent").unwrap();
        db.begin_erasure(request(&[], None, None), NOON as f64).unwrap();
        while forgetful(&mut db).erase_some().unwrap() == Next::Go {}
        assert_ne!(db.erasure.last.as_ref().unwrap().state, DeletionState::Done);
        db.write(&sample(NOON + 60, 5.0)).unwrap();
        assert_eq!(db.erase_some().unwrap(), Next::Wait(READER_EVERY));
        drop(reader);
        assert_eq!(finish(&mut db).state, DeletionState::Done);
        assert_eq!(readings(&db.conn, Kind::Points).len(), 1);
    }

    #[test]
    fn what_makes_no_sense_or_comes_too_early_is_refused_and_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let now = unix_now() as i64 / 3600 * 3600;
        single_rows(&dir, now - 7200);
        let mut db = open(&dir);
        let refused = |db: &mut Db, kinds: &[&str], from, to| {
            let e = db.begin_erasure(request(kinds, from, to), now as f64).unwrap_err();
            assert!(db.erasure.running.is_none() && saved::<Saved>(&db.conn, DELETION).unwrap().is_none());
            e.to_string()
        };
        assert!(refused(&mut db, &["points", "pionts"], None, None).contains("unknown kind \"pionts\""));
        assert!(refused(&mut db, &[], Some(9), Some(8)).contains("not before"));
        assert!(refused(&mut db, &[], Some(9), Some(9)).contains("not before"));
        assert!(refused(&mut db, &[], Some(now + 100), None).contains("future"));
        assert!(refused(&mut db, &[], None, None).contains("still being converted"));
        assert!(
            serde_json::from_value::<Delete>(json!({"form": 1})).is_err(),
            "a misspelt field is not everything"
        );
        assert!(serde_json::from_value::<Delete>(json!({"from": "1"})).is_err());
        work(&mut db);
        assert_eq!(erase(&mut db, &[], None, None).id, 1);
        assert_eq!(erase(&mut db, &[], None, None).id, 2);
    }

    #[test]
    fn what_was_deleted_does_not_come_back_from_the_crash_log_or_an_open_minute() {
        // with older readings left, the crash log is read again from the newest of them
        for from in [None, Some(NOON + 50)] {
            let dir = tempfile::tempdir().unwrap();
            let log = dir.path().join("log");
            let mut ring = CrashLog::open(log.clone(), 1).unwrap();
            let mut db = open(&dir);
            let mut write = |db: &mut Db, t: i64| {
                ring.write(&sample(t, 1.0), true).unwrap();
                db.write(&sample(t, 1.0)).unwrap();
            };
            for t in (NOON..NOON + 100).step_by(10) {
                write(&mut db, t);
            }
            db.begin_erasure(
                request(&["points", "minutes", "quarters"], from, None),
                (NOON + 90) as f64,
            )
            .unwrap();
            finish(&mut db);
            std::mem::forget(db);
            let mut db = open(&dir);
            db.refill(&log).unwrap();
            let times = |db: &Db, kind| readings(&db.conn, kind).keys().iter().map(|k| k.1).collect::<Vec<_>>();
            let mut left: Vec<i64> = from.map_or(Vec::new(), |from| (NOON..from).step_by(10).collect());
            assert_eq!(times(&db, Kind::Points), left, "the crash log still has them");
            write(&mut db, NOON + 100);
            db.write(&sample(NOON + 180, 1.0)).unwrap();
            db.flush().unwrap();
            left.extend([NOON + 100, NOON + 180]);
            assert_eq!(times(&db, Kind::Points), left);
            assert_eq!(times(&db, Kind::Minute), [NOON + 60]);
            let minutes = readings(&db.conn, Kind::Minute);
            assert_eq!(minutes.int(0, store::minute::COUNT), Some(1), "only the later sample");
        }
    }

    #[test]
    fn an_open_alert_is_still_closed_and_no_deleted_event_is_written_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let told = |db: &Db| {
            let mut read = db.conn.prepare("SELECT kind, t FROM events ORDER BY kind, t").unwrap();
            let rows = read
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                .unwrap();
            rows.map(Result::unwrap).collect::<Vec<_>>()
        };
        let over = event(NOON - 500, "alert", json!({"ended": NOON - 300}));
        let crash = event(NOON - 5000, "crash", json!({"last_us": (NOON - 700) * 1_000_000}));
        let unit = event(NOON - 400, "unit_failed", json!({"count": 2}));
        for e in [
            &over,
            &crash,
            &unit,
            &event(NOON - 600, "alert", json!({"ended": null})),
        ] {
            db.write(e).unwrap();
        }
        db.write(&event(NOON - 9000, "boot", json!({}))).unwrap();
        db.begin_erasure(request(&["events"], Some(NOON - 1000), None), NOON as f64)
            .unwrap();
        finish(&mut db);
        let left = [("alert".to_string(), NOON - 600), ("boot".to_string(), NOON - 9000)];
        assert_eq!(told(&db), left, "a crash loop that goes on into the range goes with it");
        db.write(&unit).unwrap();
        assert_eq!(told(&db), left, "one that was still on its way");
        let mut db = {
            drop(db);
            open(&dir)
        };
        db.write(&over).unwrap();
        db.write(&unit).unwrap();
        assert_eq!(
            told(&db),
            left,
            "the journal is read again, but its events stay deleted"
        );
        db.write(&event(NOON - 600, "alert", json!({"ended": NOON + 50})))
            .unwrap();
        let ended: i64 = (db.conn)
            .query_row(
                "SELECT json_extract(data, '$.ended') FROM events WHERE kind = 'alert'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ended, NOON + 50);
        db.write(&event(NOON + 60, "unit_failed", json!({}))).unwrap();
        assert_eq!(told(&db).len(), 3);
    }

    #[test]
    fn a_process_that_still_runs_keeps_its_row_but_not_when_it_was_seen() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let mut first = proc_row(7, 50, 1.0);
        first["cgroup"] = "/app".into();
        db.write(&proc_sample(NOON, vec![first, proc_row(8, 60, 1.0)])).unwrap();
        db.write(&proc_sample(NOON + 60, vec![proc_row(7, 50, 1.0)])).unwrap();
        let to = erase(&mut db, &["processes"], None, None).to;
        let rows = |db: &Db| -> Vec<(i64, i64, i64, String)> {
            let mut read = db
                .conn
                .prepare("SELECT pid, first_t, last_t, path FROM procs JOIN cgroups ON cgroups.id = cgroup_id")
                .unwrap();
            let rows = read.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)));
            rows.unwrap().map(Result::unwrap).collect()
        };
        assert_eq!(rows(&db), [(7, to, to, "/app".into())]);
        assert_eq!(count(&db, "procs"), 1);
        db.write(&proc_sample(
            NOON + 120,
            vec![proc_row(7, 50, 2.0), proc_row(9, 70, 1.0)],
        ))
        .unwrap();
        assert_eq!(count(&db, "procs"), 2);
        assert_eq!(readings(&db.conn, Kind::ProcPoints).len(), 2);
    }

    #[test]
    fn what_is_recorded_between_the_steps_of_a_delete_keeps_its_readings_and_their_names() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        recorded(&mut db, 3);
        // each is met before the delete, and again only at one of its steps
        let met = |t: i64, n: i64| {
            let mut s = proc_sample(t, vec![proc_row(1000 + n as u32, 50, t as f64)]);
            s["hwmon"] = json!({"chip": {format!("met{n}"): t}});
            s
        };
        for n in 0..200 {
            db.write(&met(NOON + n, n)).unwrap();
        }
        db.write(&sample(NOON + 200, 1.0)).unwrap();
        db.begin_erasure(request(&[], None, None), (NOON + 200) as f64).unwrap();
        let mut steps = 0;
        while forgetful(&mut db).erase_some().unwrap() != Next::Done {
            steps += 1;
            assert!(steps < 200, "it never ends while samples come");
            db.write(&met(NOON + 240 + steps * 60, steps)).unwrap();
            db.write(&conns(NOON + 240 + steps * 60, vec![conn(1, 5)])).unwrap();
            if steps % 7 == 0 {
                work(&mut db);
            }
        }
        db.flush().unwrap();
        assert!(steps > 20, "{steps} steps");
        let named = |kind, sql: &str| {
            let rows = readings(&db.conn, kind);
            let mut name = db.conn.prepare(sql).unwrap();
            let named = rows.keys().iter().map(|(id, t)| {
                let name: Option<String> = name.query_row([id], |r| r.get(0)).ok();
                (*t, name.unwrap_or_default())
            });
            let mut named: Vec<_> = named.collect();
            named.sort();
            named
        };
        let want =
            |name: &dyn Fn(i64) -> String| -> Vec<_> { (1..=steps).map(|n| (NOON + 240 + n * 60, name(n))).collect() };
        let mut points = named(Kind::Points, "SELECT path FROM series WHERE id = ?1");
        assert!(
            points.iter().all(|(_, name)| !name.is_empty()),
            "a reading without its name"
        );
        points.retain(|(_, name)| name.contains("met"));
        assert_eq!(points, want(&|n| format!("/hwmon/chip/met{n}")));
        assert_eq!(
            named(Kind::ProcPoints, "SELECT CAST(pid AS TEXT) FROM procs WHERE id = ?1"),
            want(&|n| (1000 + n).to_string())
        );
        assert_eq!(stored(&db, "conn_1m").len(), steps as usize);
    }

    #[test]
    fn a_delete_is_not_done_while_the_events_thread_can_still_write_what_it_remembers() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let remembers = |ports: &str| json!({"type": "events", "t": NOON, "events": [], "state": {"ports": ports}});
        db.write(&remembers("markh00001")).unwrap();
        for kind in ["account", "port"] {
            let mut e = event(NOON - 5, kind, json!({}));
            e["events"][0]["summary"] = "markh00001".into();
            db.write(&e).unwrap();
        }
        db.begin_erasure(request(&["events"], None, None), NOON as f64).unwrap();
        while db.erase_some().unwrap() == Next::Go {}
        assert_eq!(db.erase_some().unwrap(), Next::Wait(READER_EVERY));
        let job = db.erasure.last.clone().unwrap();
        assert!(job.state != DeletionState::Done && job.error.is_some(), "{job:?}");
        drop(db);
        let mut db = open(&dir);
        let asked = db.erasure.forget.asked().expect("asked again after a restart");
        assert_eq!(asked, (EVER, NOON + 2));
        db.write(&json!({"type": "events", "t": NOON, "forgot": [1, 2]}))
            .unwrap();
        while db.erase_some().unwrap() == Next::Go {}
        assert_ne!(
            db.erasure.last.as_ref().unwrap().state,
            DeletionState::Done,
            "another's answer"
        );
        db.write(&remembers("{}")).unwrap();
        assert_eq!(finish(&mut db).state, DeletionState::Done);
        assert_eq!((count(&db, "events"), marks(dir.path())), (0, HashSet::new()));
        assert_eq!(
            db.events_state().unwrap()["ports"],
            "{}",
            "or all that is open would be learned anew"
        );
    }

    #[test]
    fn a_delete_of_everything_keeps_what_the_user_silenced() {
        // the row that says why is gone, but the user said no to the alert, not to its history
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        recorded(&mut db, 3);
        let list = json!({"last_id": 1, "entries": [{"id": 1, "rule": "oom", "entity": "chrome"}]});
        db.keep_quiet(&list).unwrap();
        erase(&mut db, &[], None, None);
        assert_eq!(count(&db, "events"), 0);
        drop(db);
        let kept = open(&dir).events_state().unwrap().remove(crate::db::QUIET).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&kept).unwrap(), list);
    }
}
