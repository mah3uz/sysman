use std::collections::HashMap;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use schema::activity::{self, ActivityMode, ActivityState, Lost};
use serde::{Deserialize, Serialize};

use super::{CONVERT_EVERY, Db, HOUR, forget_unused, hour, intern, save, saved};
use crate::config::Activity;
use crate::execs::{Batch, Counts, How, Program, Record, Stage};

const KEPT: &str = "history/programs";
const ROWS_A_STEP: i64 = 1000;
const SEC_US: i64 = 1_000_000;
/// What a row takes beside its command line, and a row of `exec_hourly` all in all.
const ROW_BYTES: u64 = 48;
const HOUR_ROW_BYTES: u64 = 62;
/// Rows go a little late, so that looking for them costs nothing in between.
const LATE_S: i64 = 600;
const BATCH_S: i64 = 5;
const SPANS: usize = 100;

/// What the socket says of the recording, kept apart from the database, which a long step can hold.
#[derive(Default)]
pub struct Status(Mutex<activity::Activity>);

impl Status {
    pub fn get(&self) -> activity::Activity {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn set(&self, change: impl FnOnce(&mut activity::Activity)) {
        change(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

#[derive(Default)]
pub(super) struct Programs {
    limits: Activity,
    batches: Option<Receiver<Batch>>,
    /// Starts not added yet to their rows of `exec_hourly`, which are there.
    hours: HashMap<HourKey, Hour>,
    kept: Kept,
    unsaved: bool,
    /// Since the start: what the capture lost, and records that could not be written.
    counts: Counts,
    unwritten: u64,
    mode: Option<ActivityMode>,
    /// The time of the newest sample or batch.
    pub(super) now: Option<i64>,
    saved_at: i64,
    trimming: bool,
    status: Arc<Status>,
}

/// Counted while written and removed, as counting the rows reads all of them; now and then that corrects it.
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    programs: Size,
    hours: Size,
    counts_only: Vec<(i64, i64)>,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Size {
    rows: u64,
    bytes: u64,
}

impl Size {
    fn add(&mut self, rows: u64, bytes: u64) {
        self.rows += rows;
        self.bytes += bytes;
    }

    fn remove(&mut self, rows: u64, bytes: u64) {
        self.rows = self.rows.saturating_sub(rows);
        self.bytes = self.bytes.saturating_sub(bytes);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct HourKey {
    t: i64,
    uid: i64,
    program: i64,
    parent: i64,
    unit: i64,
}

#[derive(Clone, Copy)]
struct Hour {
    count: i64,
    failed: i64,
    first_us: i64,
    last_us: i64,
}

impl Hour {
    fn of(count: i64, failed: bool, t_us: i64) -> Self {
        Self {
            count,
            failed: failed.into(),
            first_us: t_us,
            last_us: t_us,
        }
    }

    fn add(&mut self, other: Self) {
        self.count += other.count;
        self.failed += other.failed;
        self.first_us = self.first_us.min(other.first_us);
        self.last_us = self.last_us.max(other.last_us);
    }
}

fn add(hours: &mut HashMap<HourKey, Hour>, key: HourKey, hour: Hour) {
    hours.entry(key).and_modify(|h| h.add(hour)).or_insert(hour);
}

/// Whether nothing of this record may be stored, as a delete of these times took it.
pub(super) fn deleted(times: &[(i64, i64)], r: &Record) -> bool {
    let start = r.t_us.div_euclid(SEC_US);
    let end = match r.stage {
        Stage::Finished(end) | Stage::Ended(end) => end.t_us.div_euclid(SEC_US),
        Stage::Running => start,
    };
    // the row of one that ran on through the deleted time was kept, and only learns its end
    let spared = |from: i64, to: i64| matches!(r.stage, Stage::Ended(_)) && start < from && end >= to;
    times
        .iter()
        .any(|&(from, to)| end >= from && start < to && !spared(from, to))
}

/// Ids are looked up once a batch and not remembered longer, as pruning may drop the row.
#[derive(Default)]
struct Names {
    programs: HashMap<Arc<Program>, i64>,
    units: HashMap<String, i64>,
}

impl Names {
    fn program(&mut self, tx: &Transaction, program: Option<&Arc<Program>>) -> Result<i64> {
        let Some(program) = program else {
            return Ok(0);
        };
        if let Some(id) = self.programs.get(program) {
            return Ok(*id);
        }
        let text = |name: &Option<String>| name.clone().unwrap_or_default();
        let id = intern(
            tx,
            "SELECT id FROM programs WHERE exe = ?1 AND comm = ?2",
            "INSERT INTO programs (exe, comm) VALUES (?1, ?2)",
            [text(&program.exe), text(&program.comm)],
        )?;
        self.programs.insert(program.clone(), id);
        Ok(id)
    }

    fn unit(&mut self, tx: &Transaction, unit: Option<&String>) -> Result<i64> {
        let Some(unit) = unit else {
            return Ok(0);
        };
        if let Some(id) = self.units.get(unit) {
            return Ok(*id);
        }
        let id = intern(
            tx,
            "SELECT id FROM units WHERE name = ?1",
            "INSERT INTO units (name) VALUES (?1)",
            [unit],
        )?;
        self.units.insert(unit.clone(), id);
        Ok(id)
    }
}

impl Db {
    /// Without `batches` nothing new comes, and what is stored still expires.
    pub fn keep_programs(&mut self, limits: Activity, batches: Option<Receiver<Batch>>) -> Result<Arc<Status>> {
        let on = batches.is_some();
        self.programs.status.set(|now| {
            now.state = if on {
                ActivityState::Starting
            } else {
                ActivityState::Off
            };
            now.command_lines = limits.command_lines;
            now.max_bytes = u64::from(limits.max_mb) << 20;
        });
        self.programs.limits = limits;
        self.programs.batches = batches;
        match saved(&self.conn, KEPT)? {
            Some(kept) => self.programs.kept = kept,
            None => self.count_programs()?,
        }
        self.report_programs()?;
        Ok(self.programs.status.clone())
    }

    pub(super) fn records_programs(&self) -> bool {
        self.programs.batches.is_some()
    }

    /// Writes one batch that waits, if there is one; false once none is left.
    pub(super) fn take_programs(&mut self, now: i64) -> Result<bool> {
        let Some(batches) = &self.programs.batches else {
            return Ok(false);
        };
        match batches.try_recv() {
            Ok(batch) => self.write_programs(batch, now).map(|()| true),
            Err(TryRecvError::Empty) => Ok(false),
            Err(TryRecvError::Disconnected) => {
                self.programs.batches = None;
                self.programs.status.set(|now| {
                    if now.state == ActivityState::On {
                        now.state = ActivityState::Failed;
                        now.reason = Some("it stopped by itself; sysmand's own log says why".into());
                    }
                });
                Ok(false)
            }
        }
    }

    pub(super) fn write_programs(&mut self, batch: Batch, now: i64) -> Result<()> {
        let p = &mut self.programs;
        p.now = Some(now);
        p.counts = batch.counts;
        p.mode = Some(match batch.lighter {
            true => ActivityMode::Counts,
            false => ActivityMode::Full,
        });
        let paused = self.reduced;
        p.status.set(|now| match now.state {
            ActivityState::On if paused => {
                now.state = ActivityState::Paused;
                now.reason = Some("the disk is nearly full".into());
            }
            ActivityState::Paused if !paused => (now.state, now.reason) = (ActivityState::On, None),
            _ => {}
        });
        let records = batch.records.len() as u64;
        let written = match paused {
            true => Ok(()),
            false => self.add_programs(batch, now),
        };
        if written.is_err() {
            self.programs.unwritten += records;
        }
        self.report_programs()?;
        written?;
        // as samples do each minute, unless there are none
        match (now - self.programs.saved_at).abs() >= 60 {
            true => self.write_hours(),
            false => Ok(()),
        }
    }

    fn add_programs(&mut self, batch: Batch, now: i64) -> Result<()> {
        let Batch {
            mut records, lighter, ..
        } = batch;
        // in the order of the key, which fills the pages
        records.sort_by_key(|r| (r.t_us, r.pid));
        let p = &mut self.programs;
        let (mut stored, mut hourly) = (Size::default(), Size::default());
        let mut starts = HashMap::new();
        let mut held = Vec::new();
        let tx = self.conn.transaction()?;
        let mut names = Names::default();
        for r in &records {
            let gone = deleted(&self.erasure.programs, r);
            if let Stage::Ended(end) = r.stage {
                let status = match end.how {
                    How::Exited(status) => Some(status.0),
                    How::Replaced | How::Unseen => None,
                };
                if gone {
                    tx.prepare_cached("DELETE FROM execs WHERE t_us = ?1 AND pid = ?2")?
                        .execute(params![r.t_us, r.pid])?;
                    continue;
                }
                let key = tx
                    .prepare_cached(
                        "UPDATE execs SET t_end_us = ?3, status = ?4 WHERE t_us = ?1 AND pid = ?2
                         RETURNING uid, program_id, parent_id, unit_id",
                    )?
                    .query_row(params![r.t_us, r.pid, end.t_us, status], |row| {
                        Ok(HourKey {
                            t: hour(r.t_us.div_euclid(SEC_US)),
                            uid: row.get(0)?,
                            program: row.get(1)?,
                            parent: row.get(2)?,
                            unit: row.get(3)?,
                        })
                    })
                    .optional()?;
                if let Some(key) = key.filter(|_| status.is_some_and(|s| s != 0)) {
                    held.push((key, Hour::of(0, true, r.t_us)));
                }
                continue;
            }
            if gone {
                continue;
            }
            let (end, status) = match r.stage {
                Stage::Finished(end) => match end.how {
                    How::Exited(status) => (Some(end.t_us), Some(status.0)),
                    How::Replaced | How::Unseen => (Some(end.t_us), None),
                },
                _ => (None, None),
            };
            let key = HourKey {
                t: hour(r.t_us.div_euclid(SEC_US)),
                uid: r.uid.map_or(-1, i64::from),
                program: names.program(&tx, r.program.as_ref())?,
                parent: names.program(&tx, r.parent.as_ref())?,
                unit: match lighter {
                    true => 0,
                    false => names.unit(&tx, r.unit.as_ref())?,
                },
            };
            if !lighter {
                tx.prepare_cached(
                    "INSERT OR REPLACE INTO execs
                       (t_us, pid, ppid, uid, program_id, parent_id, unit_id, cmdline, t_end_us, status)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                )?
                .execute(params![
                    r.t_us,
                    r.pid,
                    r.ppid.unwrap_or(0),
                    key.uid,
                    key.program,
                    key.parent,
                    key.unit,
                    r.cmdline,
                    end,
                    status
                ])?;
                stored.add(1, ROW_BYTES + r.cmdline.as_ref().map_or(0, |c| c.len() as u64));
            }
            add(&mut starts, key, Hour::of(1, status.is_some_and(|s| s != 0), r.t_us));
        }
        // a new row goes with its programs, as it alone says that their names are in use; an old one can wait
        for (key, hour) in starts {
            if p.hours.contains_key(&key) || has_hour(&tx, &key)? {
                held.push((key, hour));
            } else {
                tx.prepare_cached("INSERT INTO exec_hourly VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)")?
                    .execute(params![
                        key.t,
                        key.uid,
                        key.program,
                        key.parent,
                        key.unit,
                        hour.count,
                        hour.failed,
                        hour.first_us,
                        hour.last_us
                    ])?;
                hourly.add(1, HOUR_ROW_BYTES);
            }
        }
        tx.commit()?;
        for (key, hour) in held {
            add(&mut p.hours, key, hour);
        }
        p.kept.programs.add(stored.rows, stored.bytes);
        p.kept.hours.add(hourly.rows, hourly.bytes);
        if lighter && !records.is_empty() {
            p.kept.span(now);
        }
        p.unsaved = true;
        Ok(())
    }

    /// Adds the starts held in memory to their hours.
    pub(super) fn write_hours(&mut self) -> Result<()> {
        let p = &mut self.programs;
        if !p.unsaved {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        for (key, hour) in &p.hours {
            tx.prepare_cached(
                "UPDATE exec_hourly SET count = count + ?6, failed = failed + ?7,
                   first_us = min(first_us, ?8), last_us = max(last_us, ?9)
                 WHERE t = ?1 AND uid = ?2 AND program_id = ?3 AND parent_id = ?4 AND unit_id = ?5",
            )?
            .execute(params![
                key.t,
                key.uid,
                key.program,
                key.parent,
                key.unit,
                hour.count,
                hour.failed,
                hour.first_us,
                hour.last_us
            ])?;
        }
        save(&tx, KEPT, &p.kept)?;
        tx.commit()?;
        p.hours = HashMap::new();
        p.unsaved = false;
        p.saved_at = p.now.unwrap_or_default();
        Ok(())
    }

    /// Removes a few rows that are too old, or the oldest while there are too many.
    pub(super) fn trim_programs(&mut self) -> Result<Option<Duration>> {
        let Some(now) = self.programs.now else {
            return Ok(None);
        };
        let limits = &self.programs.limits;
        let raw_from = now - i64::from(limits.raw_hours) * HOUR;
        // no sooner than the programs of that hour, whose names it keeps
        let hours_from = hour(raw_from.min(now - i64::from(limits.days) * 86400));
        let max = u64::from(limits.max_mb) << 20;
        let bytes = self.programs_bytes();
        if !self.programs.trimming {
            let (program, hour) = self.oldest_programs()?;
            let late = program.is_some_and(|t| t < raw_from - LATE_S) || hour.is_some_and(|t| t < hours_from);
            if !late && bytes <= max / 100 * 95 {
                return Ok(None);
            }
            self.programs.trimming = true;
        }
        if self.drop_programs(raw_from)?
            || self.drop_hour(hours_from)?
            || bytes > max / 100 * 90
                && (self.drop_programs(now - HOUR)? || self.drop_hour(hour(now))? || self.drop_programs(i64::MAX)?)
        {
            return Ok(Some(CONVERT_EVERY));
        }
        self.programs.trimming = false;
        self.report_programs()?;
        Ok(None)
    }

    /// A few of the oldest programs from before `before`; false if there are none.
    pub(super) fn drop_programs(&mut self, before: i64) -> Result<bool> {
        let tx = self.conn.transaction()?;
        let last: Option<i64> = tx
            .prepare_cached("SELECT t_us FROM execs ORDER BY t_us LIMIT 1 OFFSET ?1")?
            .query_row([ROWS_A_STEP - 1], |r| r.get(0))
            .optional()?;
        let before = before.saturating_mul(SEC_US).min(last.map_or(i64::MAX, |t| t + 1));
        let (rows, text): (i64, i64) = tx
            .prepare_cached("SELECT count(*), coalesce(sum(octet_length(cmdline)), 0) FROM execs WHERE t_us < ?1")?
            .query_row([before], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if rows == 0 {
            return Ok(false);
        }
        tx.prepare_cached("DELETE FROM execs WHERE t_us < ?1")?
            .execute([before])?;
        tx.commit()?;
        let rows = rows as u64;
        self.programs.kept.programs.remove(rows, rows * ROW_BYTES + text as u64);
        self.programs.unsaved = true;
        Ok(true)
    }

    /// The oldest hour of counts from before `before`, unless a program of it is still stored.
    pub(super) fn drop_hour(&mut self, before: i64) -> Result<bool> {
        let (program, oldest) = self.oldest_programs()?;
        let before = before.min(program.map_or(i64::MAX, hour));
        let Some(oldest) = oldest.filter(|t| *t < before) else {
            return Ok(false);
        };
        self.write_hours()?;
        let tx = self.conn.transaction()?;
        let rows = tx.execute("DELETE FROM exec_hourly WHERE t = ?1", [oldest])? as u64;
        forget_unused(&tx)?;
        tx.commit()?;
        self.programs.kept.hours.remove(rows, rows * HOUR_ROW_BYTES);
        self.programs.unsaved = true;
        Ok(true)
    }

    /// The first hour after `after` with a part in the times: counted again from the programs left of it.
    pub(super) fn recount_hour(&mut self, from: i64, to: i64, after: i64) -> Result<Option<(i64, u64)>> {
        self.write_hours()?;
        let tx = self.conn.transaction()?;
        let hour: Option<i64> = tx.query_row(
            "SELECT min(t) FROM exec_hourly WHERE t > ?1 AND t < ?2",
            [after.max(from - HOUR), to],
            |r| r.get(0),
        )?;
        let Some(hour) = hour else {
            return Ok(None);
        };
        let rows = tx.execute("DELETE FROM exec_hourly WHERE t = ?1", [hour])?;
        tx.execute(
            "INSERT INTO exec_hourly
             SELECT ?1, uid, program_id, parent_id, unit_id, count(*), sum(coalesce(status, 0) <> 0), min(t_us), max(t_us)
             FROM execs WHERE t_us >= ?1 * 1000000 AND t_us < (?1 + 3600) * 1000000
             GROUP BY uid, program_id, parent_id, unit_id",
            [hour],
        )?;
        tx.commit()?;
        Ok(Some((hour, rows as u64)))
    }

    /// After a delete: what is left, and no word of how busy the deleted time was.
    pub(super) fn forget_program_times(&mut self, from: i64, to: i64) -> Result<()> {
        let spans = std::mem::take(&mut self.programs.kept.counts_only);
        self.programs.kept.counts_only = spans
            .into_iter()
            .flat_map(|(a, b)| [(a, b.min(from)), (a.max(to), b)])
            .filter(|(a, b)| a < b)
            .collect();
        self.count_programs()?;
        self.write_hours()?;
        self.report_programs()
    }

    /// Reads all of both tables.
    pub(super) fn count_programs(&mut self) -> Result<()> {
        self.programs.kept.programs = counted(&self.conn, "execs")?;
        self.programs.kept.hours = counted(&self.conn, "exec_hourly")?;
        self.programs.unsaved = true;
        Ok(())
    }

    pub(super) fn programs_bytes(&self) -> u64 {
        self.programs.kept.programs.bytes + self.programs.kept.hours.bytes
    }

    /// Of the programs and of their hourly counts, in seconds.
    pub(super) fn oldest_programs(&self) -> Result<(Option<i64>, Option<i64>)> {
        let first =
            |sql: &str| -> Result<Option<i64>> { Ok(self.conn.prepare_cached(sql)?.query_row([], |r| r.get(0))?) };
        let program = first("SELECT min(t_us) FROM execs")?.map(|t| t.div_euclid(SEC_US));
        Ok((program, first("SELECT min(t) FROM exec_hourly")?))
    }

    fn report_programs(&self) -> Result<()> {
        let p = &self.programs;
        let (program, hour) = self.oldest_programs()?;
        let rows = |size: Size, oldest| activity::Rows {
            rows: size.rows,
            bytes: size.bytes,
            oldest,
        };
        p.status.set(|now| {
            now.mode = p.mode;
            now.lost = Lost {
                events: p.counts.events_lost,
                records: p.counts.records_refused + p.unwritten,
                nameless: p.counts.nameless,
                hidden: p.counts.hidden,
            };
            now.programs = rows(p.kept.programs, program);
            now.hours = rows(p.kept.hours, hour);
            now.counts_only.clone_from(&p.kept.counts_only);
        });
        Ok(())
    }
}

impl Kept {
    fn span(&mut self, now: i64) {
        let from = now - BATCH_S;
        match self.counts_only.last_mut() {
            Some(last) if last.1 >= from - BATCH_S => last.1 = last.1.max(now),
            _ => self.counts_only.push((from, now)),
        }
        if self.counts_only.len() > SPANS {
            self.counts_only.remove(0);
        }
    }
}

fn has_hour(tx: &Transaction, key: &HourKey) -> Result<bool> {
    let mut find = tx.prepare_cached(
        "SELECT 1 FROM exec_hourly WHERE t = ?1 AND uid = ?2 AND program_id = ?3 AND parent_id = ?4 AND unit_id = ?5",
    )?;
    Ok(find.exists([key.t, key.uid, key.program, key.parent, key.unit])?)
}

fn counted(conn: &Connection, table: &str) -> Result<Size> {
    let sql =
        "SELECT coalesce(sum(ncell), 0), coalesce(sum(pgsize), 0) FROM dbstat WHERE aggregate = TRUE AND name = ?1";
    let (rows, bytes): (i64, i64) = conn.query_row(sql, [table], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(Size {
        rows: rows as u64,
        bytes: bytes as u64,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use std::path::Path;
    use std::sync::mpsc::{TrySendError, sync_channel};
    use std::thread;
    use std::time::Instant;

    use serde_json::json;

    use super::super::erase::tests::erase;
    use super::super::tests::{NOON, conn, conns, count, on_disk, open, proc_row, proc_sample, sample, work};
    use super::super::{Writer, history};
    use super::*;
    use crate::execs::{End, QUEUE, Status as Wait};

    const TOP: i64 = NOON / HOUR * HOUR;

    fn keep(db: &mut Db, limits: Activity) -> Arc<Status> {
        db.keep_programs(limits, None).unwrap()
    }

    fn named(name: &str) -> Option<Arc<Program>> {
        Some(Arc::new(Program {
            exe: Some(format!("/usr/bin/{name}")),
            comm: Some(name.into()),
        }))
    }

    /// One that ran for half a second from `t` on.
    pub fn ran(t: i64, pid: u32, name: &str) -> Record {
        Record {
            t_us: t * SEC_US,
            pid,
            ppid: Some(10),
            uid: Some(1000),
            program: named(name),
            parent: named("make"),
            cmdline: Some(format!("{name} --flag")),
            unit: Some(format!("{name}.scope")),
            stage: Stage::Finished(ended(t * SEC_US + SEC_US / 2, 0)),
        }
    }

    fn ended(t_us: i64, status: u32) -> End {
        End {
            t_us,
            how: How::Exited(Wait(status)),
        }
    }

    pub fn batch(records: Vec<Record>) -> Batch {
        Batch {
            records,
            lighter: false,
            counts: Counts::default(),
        }
    }

    pub fn starts(db: &Db) -> Vec<(i64, i64)> {
        let mut read = db
            .conn
            .prepare("SELECT t_us, pid FROM execs ORDER BY t_us, pid")
            .unwrap();
        let rows = read
            .query_map([], |r| Ok((r.get::<_, i64>(0)? / SEC_US, r.get(1)?)))
            .unwrap();
        rows.map(Result::unwrap).collect()
    }

    /// Hour, name, unit, count, failed and the last start of each row.
    pub fn hours(db: &Db) -> Vec<(i64, String, i64, i64, i64)> {
        db.conn
            .prepare(
                "SELECT t, comm, count, failed, last_us FROM exec_hourly JOIN programs ON id = program_id
                 ORDER BY t, comm, unit_id",
            )
            .unwrap()
            .query_map([], |r| {
                let last: i64 = r.get(4)?;
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, last / SEC_US))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn one<T: rusqlite::types::FromSql>(db: &Db, sql: &str) -> T {
        db.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn in_files(dir: &Path, mark: &str) -> bool {
        std::fs::read_dir(dir).unwrap().any(|f| {
            let bytes = std::fs::read(f.unwrap().path()).unwrap();
            bytes.windows(mark.len()).any(|w| w == mark.as_bytes())
        })
    }

    #[test]
    fn a_program_is_one_row_and_one_more_in_its_hour() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        keep(&mut db, Activity::default());
        let mut failed = ran(TOP + 2, 71, "cc");
        failed.stage = Stage::Finished(ended((TOP + 3) * SEC_US, 256));
        let mut other = ran(TOP + 4, 72, "cc");
        (other.uid, other.unit, other.program, other.cmdline) = (None, None, None, None);
        // a PID used again within the same second is another program
        let again = Record {
            t_us: (TOP + 1) * SEC_US + 700_000,
            ..ran(TOP + 1, 70, "cc")
        };
        db.write_programs(batch(vec![other, failed, again, ran(TOP + 1, 70, "cc")]), TOP + 5)
            .unwrap();
        db.write_programs(batch(vec![ran(TOP + 9, 70, "cc")]), TOP + 10)
            .unwrap();
        assert_eq!(
            starts(&db),
            [
                (TOP + 1, 70),
                (TOP + 1, 70),
                (TOP + 2, 71),
                (TOP + 4, 72),
                (TOP + 9, 70)
            ]
        );
        db.flush().unwrap();
        assert_eq!(hours(&db), [(TOP, "cc".into(), 4, 1, TOP + 9)]);
        assert_eq!(
            one::<i64>(&db, "SELECT uid FROM execs WHERE pid = 72"),
            -1,
            "uid 0 would say root"
        );
        assert_eq!(
            one::<i64>(&db, "SELECT program_id + unit_id FROM execs WHERE pid = 72"),
            0
        );
        assert_eq!(one::<i64>(&db, "SELECT status FROM execs WHERE pid = 71"), 256);
        assert_eq!(
            (count(&db, "programs"), count(&db, "units")),
            (2, 1),
            "names are stored once"
        );
    }

    #[test]
    fn the_end_of_a_long_program_completes_its_row_and_its_failure_its_hour() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        keep(&mut db, Activity::default());
        let mut long = ran(TOP + 3500, 70, "server");
        long.stage = Stage::Running;
        db.write_programs(batch(vec![long.clone()]), TOP + 3515).unwrap();
        long.stage = Stage::Ended(ended((TOP + 9000) * SEC_US, 11));
        let mut lost = ran(TOP + 3600, 71, "lost");
        lost.stage = Stage::Ended(ended((TOP + 9000) * SEC_US, 0));
        db.write_programs(batch(vec![long, lost]), TOP + 9001).unwrap();
        db.flush().unwrap();
        assert_eq!(one::<i64>(&db, "SELECT t_end_us FROM execs"), (TOP + 9000) * SEC_US);
        assert_eq!(hours(&db), [(TOP, "server".into(), 1, 1, TOP + 3500)]);
    }

    #[test]
    fn a_burst_leaves_counts_only_and_says_of_which_time() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let status = keep(&mut db, Activity::default());
        db.write_programs(batch(vec![ran(TOP, 1, "cc")]), TOP + 5).unwrap();
        for at in [20, 25] {
            let many = (0..1000).map(|pid| ran(TOP + at - 2, pid, "cc")).collect();
            let lighter = Batch {
                lighter: true,
                ..batch(many)
            };
            db.write_programs(lighter, TOP + at).unwrap();
        }
        let said = status.get();
        assert_eq!(said.mode, Some(ActivityMode::Counts));
        assert_eq!(
            said.counts_only,
            [(TOP + 15, TOP + 25)],
            "or the gap in the rows would say that nothing ran"
        );
        db.write_programs(batch(vec![ran(TOP + 30, 1, "cc")]), TOP + 31)
            .unwrap();
        db.flush().unwrap();
        assert_eq!(status.get().mode, Some(ActivityMode::Full));
        assert_eq!(starts(&db), [(TOP, 1), (TOP + 30, 1)]);
        let counted: Vec<i64> = hours(&db).iter().map(|h| h.2).collect();
        assert_eq!(counted, [2000, 2], "those without a unit apart");
        drop(db);
        assert_eq!(keep(&mut open(&dir), Activity::default()).get().counts_only.len(), 1);
    }

    #[test]
    fn programs_that_come_too_fast_for_the_disk_cost_no_sample() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let (tx, rx) = sync_channel(QUEUE);
        db.keep_programs(Activity::default(), Some(rx)).unwrap();
        let mut writer = Writer::spawn(db);
        let shared = writer.shared();
        let mut refused = 0;
        let from = crate::daemon::unix_now() as i64 - 200;
        shared.with(|_| {
            for n in 0..50 {
                match tx.try_send(batch((0..100).map(|pid| ran(from + n, pid, "cc")).collect())) {
                    Err(TrySendError::Full(_)) => refused += 1,
                    sent => sent.unwrap(),
                }
                writer.send(sample(from + n * 2, 1.0));
            }
        });
        assert_eq!(refused, 50 - QUEUE, "nobody waited for room");
        let stored = || {
            shared.flush().unwrap();
            shared.with(|db| {
                (
                    super::super::tests::readings(&db.conn, store::Kind::Points).len(),
                    starts(db).len(),
                )
            })
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        while stored() != (50, (50 - refused) * 100) {
            assert!(Instant::now() < deadline, "{:?}", stored());
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn samples_that_wait_are_written_before_programs() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let (tx, batches) = sync_channel(QUEUE);
        db.keep_programs(Activity::default(), Some(batches)).unwrap();
        let shared = super::super::Shared(Arc::new(Mutex::new(db)));
        let (samples, rx) = sync_channel(5);
        (0..5).for_each(|n| samples.send(sample(TOP + n, 1.0)).unwrap());
        tx.send(batch(vec![ran(TOP, 1, "cc")])).unwrap();
        tx.send(batch(vec![ran(TOP, 2, "cc")])).unwrap();
        drop(samples);
        super::super::serve(shared.clone(), rx, true);
        shared.with(|db| {
            assert_eq!(
                (db.newest, count(db, "execs")),
                (TOP + 4, 2),
                "no batch waits for the next sample"
            );
            assert!(db.programs.now > Some(TOP + 4), "the batches came last");
        });
    }

    #[test]
    fn what_cannot_be_written_is_counted_and_holds_up_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let status = keep(&mut db, Activity::default());
        db.conn
            .execute_batch("CREATE TRIGGER full BEFORE INSERT ON execs BEGIN SELECT RAISE(ABORT, 'full'); END")
            .unwrap();
        assert!(
            db.write_programs(batch(vec![ran(TOP, 1, "cc"), ran(TOP, 2, "cc")]), TOP + 5)
                .is_err()
        );
        db.write(&sample(TOP + 6, 1.0)).unwrap();
        db.conn.execute_batch("DROP TRIGGER full").unwrap();
        let mut late = batch(vec![ran(TOP + 7, 3, "cc")]);
        late.counts.records_refused = 40;
        late.counts.events_lost = 3;
        db.write_programs(late, TOP + 10).unwrap();
        assert_eq!((status.get().lost.records, status.get().lost.events), (42, 3));
        db.flush().unwrap();
        assert_eq!(hours(&db)[0].2, 1, "what has no row is not counted either");
    }

    #[test]
    fn a_nearly_full_disk_pauses_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let status = keep(&mut db, Activity::default());
        status.set(|now| now.state = ActivityState::On);
        on_disk(&mut db, 1000 << 30, 1 << 30);
        db.write(&sample(TOP, 1.0)).unwrap();
        db.write_programs(batch(vec![ran(TOP, 1, "cc")]), TOP + 5).unwrap();
        assert_eq!((count(&db, "execs"), status.get().state), (0, ActivityState::Paused));
        on_disk(&mut db, 1000 << 30, 500 << 30);
        db.write(&sample(TOP + 60, 1.0)).unwrap();
        db.write_programs(batch(vec![ran(TOP + 61, 1, "cc")]), TOP + 65)
            .unwrap();
        assert_eq!(
            (count(&db, "execs"), status.get().state, status.get().reason),
            (1, ActivityState::On, None)
        );
    }

    #[test]
    fn the_capture_ending_by_itself_is_said() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let (tx, rx) = sync_channel(QUEUE);
        let status = db.keep_programs(Activity::default(), Some(rx)).unwrap();
        status.set(|now| now.state = ActivityState::On);
        tx.try_send(batch(vec![ran(TOP, 1, "cc")])).unwrap();
        drop(tx);
        assert!(db.take_programs(TOP).unwrap(), "what it still gave comes first");
        assert!(!db.take_programs(TOP).unwrap());
        assert_eq!(
            (status.get().state, db.records_programs()),
            (ActivityState::Failed, false)
        );
        assert_eq!(count(&db, "execs"), 1);
    }

    #[test]
    fn rows_expire_with_the_recording_off_and_take_their_names_along() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        keep(&mut db, Activity::default());
        let day = 86400;
        db.write_programs(batch(vec![ran(TOP, 1, "early"), ran(TOP + 2 * HOUR, 2, "late")]), TOP)
            .unwrap();
        drop(db);
        let mut db = open(&dir);
        let status = keep(
            &mut db,
            Activity {
                enabled: false,
                ..Activity::default()
            },
        );
        assert_eq!(
            (status.get().state, status.get().programs.rows),
            (ActivityState::Off, 2)
        );
        db.write(&sample(TOP + day + HOUR, 1.0)).unwrap();
        work(&mut db);
        assert_eq!(
            (starts(&db), hours(&db).len()),
            (vec![(TOP + 2 * HOUR, 2)], 2),
            "programs for a day"
        );
        db.write(&sample(TOP + 7 * day + HOUR, 1.0)).unwrap();
        work(&mut db);
        assert_eq!(count(&db, "execs"), 0);
        let left: Vec<String> = hours(&db).into_iter().map(|h| h.1).collect();
        assert_eq!(
            (left, count(&db, "programs")),
            (vec!["late".to_string()], 2),
            "counts for seven"
        );
        db.write(&sample(TOP + 9 * day, 1.0)).unwrap();
        work(&mut db);
        for table in ["exec_hourly", "programs", "units"] {
            assert_eq!(count(&db, table), 0, "{table}");
        }
    }

    #[test]
    fn a_program_still_stored_keeps_its_name_whatever_else_is_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        keep(
            &mut db,
            Activity {
                days: 1,
                raw_hours: 48,
                ..Activity::default()
            },
        );
        db.write(&conns(TOP, vec![conn(1, 1)])).unwrap();
        db.write_programs(batch(vec![ran(TOP, 1, "cc")]), TOP + 5).unwrap();
        // the same hour, whose row is there and whose counts wait in memory
        db.write_programs(batch(vec![ran(TOP + 6, 2, "cc")]), TOP + 10).unwrap();
        db.write(&sample(TOP + 40 * HOUR, 1.0)).unwrap();
        work(&mut db);
        erase(&mut db, &["connections"], None, None);
        assert_eq!(count(&db, "execs"), 2);
        let lost = "SELECT count(*) FROM execs WHERE program_id NOT IN (SELECT id FROM programs)
                    OR parent_id NOT IN (SELECT id FROM programs) OR unit_id NOT IN (SELECT id FROM units)";
        assert_eq!(one::<i64>(&db, lost), 0, "its id would be given to another program");
    }

    #[test]
    fn an_hour_stays_as_long_as_a_program_of_it_does() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        keep(&mut db, Activity::default());
        db.write_programs(batch(vec![ran(TOP + 60, 1, "cc")]), TOP + 65)
            .unwrap();
        assert!(!db.drop_hour(TOP + HOUR).unwrap());
        assert!(db.drop_programs(TOP + HOUR).unwrap() && db.drop_hour(TOP + HOUR).unwrap());
        assert_eq!((count(&db, "exec_hourly"), count(&db, "programs")), (0, 0));
    }

    #[test]
    fn an_hour_counted_again_does_not_count_twice_what_waited_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        keep(&mut db, Activity::default());
        db.write_programs(batch(vec![ran(TOP + 60, 1, "cc")]), TOP + 65)
            .unwrap();
        db.write_programs(batch(vec![ran(TOP + 66, 2, "cc")]), TOP + 70)
            .unwrap();
        db.recount_hour(TOP, TOP + 10, i64::MIN).unwrap();
        db.flush().unwrap();
        assert_eq!(hours(&db)[0].2, 2);
    }

    #[test]
    fn a_kill_leaves_every_program_with_its_name_and_its_hour() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        keep(&mut db, Activity::default());
        db.write_programs(batch(vec![ran(TOP, 1, "cc")]), TOP + 5).unwrap();
        db.write_programs(batch(vec![ran(TOP + 6, 2, "cc"), ran(TOP + 6, 3, "ld")]), TOP + 10)
            .unwrap();
        // not flushed, as after a kill
        drop(db);
        let mut db = open(&dir);
        keep(&mut db, Activity::default());
        let names: Vec<_> = hours(&db).into_iter().map(|h| (h.1, h.2)).collect();
        assert_eq!(
            names,
            [("cc".into(), 1), ("ld".into(), 1)],
            "at most the last minute's counts are short"
        );
        db.write_programs(batch(vec![ran(TOP + 20, 4, "cc")]), TOP + 25)
            .unwrap();
        db.flush().unwrap();
        assert_eq!(hours(&db)[0].2, 2, "and it goes on in the same row");
    }

    #[test]
    fn the_oldest_go_first_at_the_limit_and_the_counts_outlive_the_programs() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let status = keep(
            &mut db,
            Activity {
                max_mb: 2,
                ..Activity::default()
            },
        );
        let max = 2 << 20;
        let sizes =
            "SELECT coalesce(sum(pgsize), 0) FROM dbstat WHERE aggregate = TRUE AND name IN ('execs', 'exec_hourly')";
        let mut t = TOP;
        for n in 0..400 {
            t += 60;
            let records = (0..60)
                .map(|i| {
                    let mut r = ran(t - 5 + i64::from(i % 5), i, "cc");
                    r.cmdline = Some("x".repeat((n * 7 + i as usize * 13) % 200));
                    r
                })
                .collect();
            db.write_programs(batch(records), t).unwrap();
            let mut steps = 0;
            while let Some(_pause) = db.trim_programs().unwrap() {
                steps += 1;
                assert!(steps < 50);
            }
            let size: i64 = one(&db, sizes);
            assert!(size <= max, "{size} bytes after {n}");
        }
        assert!(count(&db, "execs") > 4000, "nor is far less kept");
        assert_eq!(starts(&db).last().unwrap().0, t - 1);
        assert_eq!(hours(&db)[0].0, TOP, "counts take little");
        let said = status.get();
        assert_eq!(
            said.programs.oldest,
            starts(&db).first().map(|s| s.0),
            "how far back it really goes"
        );
        let exact: i64 = one(&db, sizes);
        let told = (said.programs.bytes + said.hours.bytes) as i64;
        assert!((told - exact).abs() < exact / 8, "{told} told, {exact} taken");
        assert_eq!(said.programs.rows as i64, count(&db, "execs"));
    }

    #[test]
    fn one_step_of_a_long_cut_is_small() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        keep(&mut db, Activity::default());
        for n in 0..5 {
            let many = (0..1000).map(|pid| ran(TOP + n, pid, "cc")).collect();
            db.write_programs(batch(many), TOP + n).unwrap();
        }
        db.programs.now = Some(TOP + 25 * HOUR);
        assert!(db.trim_programs().unwrap().is_some());
        assert_eq!(count(&db, "execs"), 4000, "samples wait while a step runs");
    }

    #[test]
    fn they_count_inside_the_limit_of_the_whole_history_and_go_before_what_was_measured() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        keep(&mut db, Activity::default());
        for minute in 0..(9 * 60) {
            let t = NOON - 9 * HOUR + minute * 60;
            db.write(&proc_sample(t, vec![proc_row(7, 50, 1.0)])).unwrap();
            let long = |pid| Record {
                cmdline: Some("x".repeat(200)),
                ..ran(t, pid, "cc")
            };
            db.write_programs(batch((0..40).map(long).collect()), t).unwrap();
        }
        db.flush().unwrap();
        work(&mut db);
        let points = super::super::tests::readings(&db.conn, store::Kind::Points).len();
        db.retention.max_mb = Some(5);
        work(&mut db);
        assert!(db.used().unwrap() <= 5 << 20);
        let oldest = starts(&db)[0].0;
        assert!(
            (NOON - 8 * HOUR..NOON - 5 * HOUR).contains(&oldest),
            "the last hours stay: {}",
            NOON - oldest
        );
        assert_eq!(
            super::super::tests::readings(&db.conn, store::Kind::Points).len(),
            points
        );
    }

    #[test]
    fn the_sizes_of_the_kinds_add_up_with_the_programs_in_them() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        keep(&mut db, Activity::default());
        let many = (0..5000).map(|pid| ran(TOP, pid, "cc")).collect();
        db.write_programs(batch(many), TOP).unwrap();
        db.write(&sample(TOP + 10, 1.0)).unwrap();
        work(&mut db);
        let said = db.status.latest().unwrap();
        assert_eq!(said.kinds.len(), history::KINDS.len());
        let sum: u64 = said.kinds.values().map(|k| k.bytes).sum();
        assert!(
            sum <= said.used_bytes && sum > said.used_bytes / 10 * 8,
            "{sum} of {}",
            said.used_bytes
        );
        assert!(said.kinds["processes"].bytes >= db.programs_bytes() && db.programs_bytes() > 250_000);
        assert_eq!(said.kinds["processes"].oldest, Some(TOP), "no process was sampled");
    }

    #[test]
    fn a_delete_takes_the_programs_of_its_time_and_counts_the_cut_hours_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        keep(&mut db, Activity::default());
        let mut across = ran(TOP + 590, 5, "markacross");
        across.stage = Stage::Finished(ended((TOP + 700) * SEC_US, 0));
        let mut on = ran(TOP + 580, 6, "on");
        on.stage = Stage::Running;
        let times = [
            (10, "cc"),
            (600, "markgone"),
            (4000, "markgone"),
            (7300, "cc"),
            (7400, "cc"),
        ];
        let mut all: Vec<_> = times
            .iter()
            .zip(20..)
            .map(|((t, name), pid)| ran(TOP + t, pid, name))
            .collect();
        all.extend([across, on.clone()]);
        let lighter = Batch {
            lighter: true,
            ..batch(vec![ran(TOP + 650, 9, "markgone")])
        };
        db.write_programs(lighter, TOP + 655).unwrap();
        db.write_programs(batch(all), TOP + 7400).unwrap();
        assert!(in_files(dir.path(), "markgone"));
        let done = erase(&mut db, &["processes"], Some(TOP + 600), Some(TOP + 7300));
        assert!(done.rows > 0);
        assert_eq!(
            starts(&db),
            [(TOP + 10, 20), (TOP + 580, 6), (TOP + 7300, 23), (TOP + 7400, 24)]
        );
        assert_eq!(
            hours(&db),
            [
                (TOP, "cc".into(), 1, 0, TOP + 10),
                (TOP, "on".into(), 1, 0, TOP + 580),
                (TOP + 7200, "cc".into(), 2, 0, TOP + 7400)
            ]
        );
        assert!(
            !in_files(dir.path(), "mark"),
            "neither a name nor a command line is left in the files"
        );
        let said = db.programs.status.get();
        assert_eq!((said.programs.rows, said.hours.rows), (4, 3));
        assert_eq!(said.counts_only, [], "nor that it was busy then");

        on.stage = Stage::Ended(ended((TOP + 8000) * SEC_US, 0));
        db.write_programs(batch(vec![on]), TOP + 8001).unwrap();
        assert_eq!(
            one::<i64>(&db, "SELECT t_end_us FROM execs WHERE pid = 6"),
            (TOP + 8000) * SEC_US
        );
    }

    #[test]
    fn what_was_held_when_its_time_was_deleted_does_not_come_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let (tx, rx) = sync_channel(QUEUE);
        db.keep_programs(Activity::default(), Some(rx)).unwrap();
        let running = |t, pid, name: &str| Record {
            stage: Stage::Running,
            ..ran(t, pid, name)
        };
        db.write(&sample(TOP + 1000, 1.0)).unwrap();
        db.write_programs(
            batch(vec![running(TOP, 1, "before"), running(TOP + 300, 2, "markrow")]),
            TOP + 990,
        )
        .unwrap();
        // one waits in the queue, and the capture holds two that still run and one that has ended
        tx.try_send(batch(vec![ran(TOP + 500, 3, "markqueue")])).unwrap();
        erase(&mut db, &["processes"], Some(TOP + 200), Some(TOP + 1000));
        let end = |r: Record, t: i64| Record {
            stage: Stage::Ended(ended(t * SEC_US, 1)),
            ..r
        };
        let held = vec![
            ran(TOP + 990, 4, "markheld"),
            running(TOP + 600, 5, "markruns"),
            end(running(TOP, 1, "before"), TOP + 900),
            end(running(TOP + 300, 2, "markrow"), TOP + 5000),
            ran(TOP + 1100, 6, "after"),
        ];
        tx.try_send(batch(held)).unwrap();
        while db.take_programs(TOP + 5000).unwrap() {}
        db.flush().unwrap();
        assert_eq!(
            starts(&db),
            [(TOP + 1100, 6)],
            "the end of the first was in the deleted time"
        );
        assert!(hours(&db).iter().all(|h| !h.1.starts_with("mark")), "{:?}", hours(&db));
        assert!(!in_files(dir.path(), "mark"), "not even for a moment");
        assert_eq!(db.programs.status.get().lost.records, 0, "deleted is not lost");
    }

    #[test]
    fn a_delete_of_everything_leaves_no_program() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        keep(&mut db, Activity::default());
        // as from a clock that was ahead for a while
        let ahead = ran(TOP + 40 * 86400, 2, "mark");
        db.write_programs(batch(vec![ran(TOP, 1, "mark"), ahead]), TOP + 5)
            .unwrap();
        db.write(&json!({"type": "events", "t": TOP + 5, "events": []}))
            .unwrap();
        erase(&mut db, &[], None, None);
        for table in ["execs", "exec_hourly", "programs", "units"] {
            assert_eq!(count(&db, table), 0, "{table}");
        }
        assert!(!in_files(dir.path(), "mark"));
    }
}
