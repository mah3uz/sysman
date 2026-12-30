use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use schema::db::{ADDED_COLUMNS, AFTER_ADDED, CONNECTIONS_STORED, SCHEMA};
use schema::processes::Process;
use serde::Deserialize;
use serde_json::Value;

use schema::series::{escape, flatten};

use crate::config::{Connections, Retention};
use crate::conn_history::Row;
use crate::events::{Event, crash_summary};

const ENVELOPE: [&str; 5] = ["type", "schema", "t", "time", "errors"];

/// Merges into an existing bucket, so a bucket written before a restart is
/// combined with the one written after it instead of replaced.
fn upsert_rollup(table: &str) -> String {
    format!(
        "INSERT INTO {table} (series_id, t, min, avg, max, count) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (series_id, t) DO UPDATE SET
           min = min(min, excluded.min), max = max(max, excluded.max),
           avg = (avg * count + excluded.avg * excluded.count) / (count + excluded.count),
           count = count + excluded.count"
    )
}

#[derive(Debug, Clone, Copy)]
struct Acc {
    min: f64,
    max: f64,
    sum: f64,
    count: i64,
}

impl Acc {
    fn new(v: f64) -> Self {
        Self {
            min: v,
            max: v,
            sum: v,
            count: 1,
        }
    }

    fn add(&mut self, v: f64) {
        self.min = self.min.min(v);
        self.max = self.max.max(v);
        self.sum += v;
        self.count += 1;
    }
}

/// One process's readings in a tick; `fds` and the rates are absent for processes that cannot be inspected.
#[derive(Debug, Clone, Copy)]
struct ProcPoint {
    cpu_pct: f64,
    rss_bytes: i64,
    threads: i64,
    fds: Option<i64>,
    read_bps: Option<f64>,
    write_bps: Option<f64>,
}

#[derive(Debug, Clone, Copy)]
struct ProcAcc {
    cpu_sum: f64,
    cpu_max: f64,
    rss_sum: f64,
    rss_max: i64,
    threads_max: i64,
    fds_max: Option<i64>,
    read_sum: f64,
    read_n: i64,
    write_sum: f64,
    write_n: i64,
    count: i64,
}

impl ProcAcc {
    fn new(p: ProcPoint) -> Self {
        let mut a = Self {
            cpu_sum: 0.0,
            cpu_max: p.cpu_pct,
            rss_sum: 0.0,
            rss_max: p.rss_bytes,
            threads_max: p.threads,
            fds_max: None,
            read_sum: 0.0,
            read_n: 0,
            write_sum: 0.0,
            write_n: 0,
            count: 0,
        };
        a.add(p);
        a
    }

    fn add(&mut self, p: ProcPoint) {
        self.cpu_sum += p.cpu_pct;
        self.cpu_max = self.cpu_max.max(p.cpu_pct);
        self.rss_sum += p.rss_bytes as f64;
        self.rss_max = self.rss_max.max(p.rss_bytes);
        self.threads_max = self.threads_max.max(p.threads);
        self.fds_max = self.fds_max.max(p.fds);
        if let Some(r) = p.read_bps {
            self.read_sum += r;
            self.read_n += 1;
        }
        if let Some(w) = p.write_bps {
            self.write_sum += w;
            self.write_n += 1;
        }
        self.count += 1;
    }
}

/// Readings not yet in the database.
#[derive(Default)]
struct Held {
    points: Vec<(i64, i64, f64)>,
    proc_points: Vec<(i64, i64, ProcPoint)>,
    /// Newest time, parent and cgroup by proc id.
    seen: BTreeMap<i64, (i64, u32, Option<String>)>,
    snapshots: Vec<(String, i64, String)>,
    errors: Vec<(i64, String, String)>,
}

impl Held {
    fn bytes(&self) -> usize {
        size_of_val(&self.points[..])
            + size_of_val(&self.proc_points[..])
            + self.seen.len() * size_of::<(i64, (i64, u32, Option<String>))>()
            + self.snapshots.iter().map(|(_, _, data)| data.len()).sum::<usize>()
            + self.errors.iter().map(|(_, _, message)| message.len()).sum::<usize>()
    }
}

pub struct Db {
    conn: Connection,
    retention: Retention,
    snapshot_modules: HashSet<String>,
    series: HashMap<String, i64>,
    /// Open 1-minute buckets by (series id, bucket start); 15-minute buckets are
    /// merged in the database as each minute closes.
    minute: HashMap<(i64, i64), Acc>,
    /// (pid, start time) to (id, last_t); only processes seen within raw retention are kept.
    procs: HashMap<(i64, i64), (i64, i64)>,
    /// Open 1-minute process buckets by (proc id, bucket start).
    proc_minute: HashMap<(i64, i64), ProcAcc>,
    held: Held,
    /// The minute of the newest sample.
    current: i64,
    last_prune: i64,
    connections: Connections,
    last_connections_prune: i64,
    connection_rows_since: usize,
}

const WAL_LIMIT: i64 = 64 * 1024 * 1024;
// a page changed every minute is copied to the database once a checkpoint; leaves room for a minute below WAL_LIMIT
const WAL_PAGES: i64 = 12_000;
const HELD_MAX: usize = 8 * 1024 * 1024;

impl Db {
    pub fn open(path: &Path, retention: Retention, snapshot_modules: HashSet<String>) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        // it holds what other users' programs and units did; SQLite gives -wal and -shm the database's mode
        owner_only(path, true).with_context(|| format!("restricting {}", path.display()))?;
        for suffix in ["-wal", "-shm"] {
            let mut side = path.as_os_str().to_owned();
            side.push(suffix);
            owner_only(Path::new(&side), false)?;
        }
        let mut conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        // crash evidence lives in the crash log; the database may lose its last commits on power loss
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // the hourly prune can fill hundreds of MB of WAL, which SQLite otherwise never gives back
        conn.pragma_update(None, "journal_size_limit", WAL_LIMIT)?;
        conn.pragma_update(None, "wal_autocheckpoint", WAL_PAGES)?;
        // a page split leaves copies a later delete could not reach; "fast" wipes them only where the page is written anyway
        conn.pragma_update(None, "secure_delete", "fast")?;
        migrate(&mut conn).context("updating the database schema")?;
        let series = conn
            .prepare("SELECT path, id FROM series")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let minute = reopen_minutes(&conn, &series)?;
        // relative to the newest process rather than the clock, so the window follows the data
        let newest: Option<i64> = conn.query_row("SELECT max(last_t) FROM procs", [], |r| r.get(0))?;
        let procs: HashMap<(i64, i64), (i64, i64)> = match newest {
            Some(newest) => conn
                .prepare("SELECT pid, start_time, id, last_t FROM procs WHERE last_t >= ?1")?
                .query_map([newest - i64::from(retention.raw_hours) * 3600], |r| {
                    Ok(((r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?)))
                })?
                .collect::<rusqlite::Result<_>>()?,
            None => HashMap::new(),
        };
        let proc_minute = reopen_proc_minutes(&conn, &procs)?;
        Ok(Self {
            conn,
            retention,
            snapshot_modules,
            series,
            minute,
            procs,
            proc_minute,
            held: Held::default(),
            current: i64::MIN,
            last_prune: 0,
            connections: Connections::default(),
            last_connections_prune: 0,
            connection_rows_since: 0,
        })
    }

    pub fn keep_connections(&mut self, limits: Connections) {
        self.connections = limits;
    }

    #[cfg(test)]
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// The events thread's resume point, as it last wrote it.
    pub fn events_state(&self) -> Result<HashMap<String, String>> {
        Ok(self
            .conn
            .prepare("SELECT name, value FROM events_state")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// The recorded events of one kind from `from` on, oldest first.
    pub fn events(&self, kind: &str, from: i64) -> Result<Vec<Event>> {
        let rows = self
            .conn
            .prepare("SELECT t, kind, key, boot_id, summary, data FROM events WHERE t >= ?1 AND kind = ?2 ORDER BY t")?
            .query_map(params![from, kind], |r| {
                Ok(Event {
                    t: r.get(0)?,
                    kind: r.get(1)?,
                    key: r.get(2)?,
                    boot_id: r.get(3)?,
                    summary: r.get(4)?,
                    data: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Adds the samples a kill or a power cut kept from the database, less the process table, which is not logged.
    pub fn refill(&mut self, log_dir: &Path) -> Result<()> {
        let newest: Option<i64> = self.conn.query_row(
            "SELECT max((SELECT max(t) FROM points WHERE series_id = series.id)) FROM series",
            [],
            |r| r.get(0),
        )?;
        let Some(newest) = newest else {
            return Ok(());
        };
        let tail = crate::crashlog::tail(log_dir, crate::daemon::local_date(newest as f64))?;
        for line in tail.split(|b| *b == b'\n') {
            // the first line is cut where the tail begins, and a power cut can leave the last one unfinished
            let Ok(record) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            if record["type"] == "sample" && record["t"].as_f64().is_some_and(|t| t.round() as i64 > newest) {
                self.write(&record)?;
            }
        }
        self.flush()
    }

    pub fn write(&mut self, record: &Value) -> Result<()> {
        let t = record["t"].as_f64().context("record has no t")?.round() as i64;
        if record["type"] == "sample" {
            self.hold(t, record)?;
            return self.prune_if_due(t);
        }
        let tx = self.conn.transaction()?;
        match record["type"].as_str() {
            Some("meta") => {
                tx.execute(
                    "INSERT OR REPLACE INTO meta (t, data) VALUES (?1, ?2)",
                    params![t, record.to_string()],
                )?;
            }
            Some("events") => write_events(&tx, t, record)?,
            Some("connections") => {
                let rows = Vec::<Row>::deserialize(&record["rows"])?;
                write_connections(&tx, t, &rows)?;
                self.connection_rows_since += rows.len();
            }
            other => anyhow::bail!("unknown record type {other:?}"),
        }
        tx.commit()?;
        if record["events"]
            .as_array()
            .is_some_and(|all| all.iter().any(|e| e["kind"] == "suspend"))
        {
            self.flush()?;
        }
        self.prune_if_due(t)
    }

    fn prune_if_due(&mut self, t: i64) -> Result<()> {
        let grown = (self.connection_rows_since * CONN_ROW_BYTES) as i64 > self.max_connections() / 20;
        if t - self.last_connections_prune >= 3600 || grown {
            self.last_connections_prune = t;
            self.connection_rows_since = 0;
            // on its own, so that whatever goes wrong here costs no sample
            if let Err(e) = self.prune_connections(t) {
                eprintln!("db: pruning connection history: {e:#}");
            }
        }
        if t - self.last_prune < 3600 {
            return Ok(());
        }
        // a held reading of a process pruned here would be left without its process
        self.flush()?;
        let tx = self.conn.transaction()?;
        prune(&tx, &self.retention, t)?;
        tx.commit()?;
        let raw = t - i64::from(self.retention.raw_hours) * 3600;
        self.procs.retain(|_, (_, last)| *last >= raw);
        self.last_prune = t;
        Ok(())
    }

    /// Takes a sample into memory, and writes all that is held when its minute is a new one.
    fn hold(&mut self, t: i64, record: &Value) -> Result<()> {
        let Some(fields) = record.as_object() else {
            return Ok(());
        };
        let mut points = Vec::new();
        for (name, value) in fields.iter().filter(|(k, _)| !ENVELOPE.contains(&k.as_str())) {
            flatten(value, &mut format!("/{}", escape(name)), &mut points);
        }
        let table = match record["processes"].get("table") {
            Some(table) => Vec::<Process>::deserialize(table)?,
            None => Vec::new(),
        };
        self.add_series(&points)?;
        self.add_procs(t, &table)?;

        for (path, v) in points {
            let id = self.series[&path];
            self.held.points.push((id, t, v));
            add_point(&mut self.minute, id, t, v);
        }
        for r in table {
            let (id, last) = self.procs.get_mut(&proc_key(&r)).expect("added above");
            *last = t;
            let p = ProcPoint {
                cpu_pct: r.cpu_pct,
                rss_bytes: r.rss_bytes as i64,
                threads: r.threads as i64,
                fds: r.fds.map(|f| f as i64),
                read_bps: r.read_bps.map(|v| v as f64),
                write_bps: r.write_bps.map(|v| v as f64),
            };
            self.held.proc_points.push((*id, t, p));
            add_proc_point(&mut self.proc_minute, *id, t, p);
            let seen = self.held.seen.entry(*id).or_insert((t, r.ppid, None));
            seen.0 = t;
            seen.2 = seen.2.take().or(r.cgroup);
        }
        for (name, value) in fields.iter().filter(|(k, _)| self.snapshot_modules.contains(*k)) {
            self.held.snapshots.push((name.clone(), t, snapshot_json(name, value)));
        }
        for (module, message) in errors_of(record) {
            self.held.errors.push((t, module.into(), message.into()));
        }

        let minute = t - t.rem_euclid(60);
        if std::mem::replace(&mut self.current, minute) != minute || self.held.bytes() > HELD_MAX {
            self.flush()?;
        }
        Ok(())
    }

    fn add_series(&mut self, points: &[(String, f64)]) -> Result<()> {
        let new: Vec<&String> = points
            .iter()
            .map(|(path, _)| path)
            .filter(|p| !self.series.contains_key(*p))
            .collect();
        if new.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        let mut added = Vec::new();
        for path in new {
            tx.execute("INSERT INTO series (path) VALUES (?1)", params![path])?;
            added.push((path.clone(), tx.last_insert_rowid()));
        }
        tx.commit()?;
        self.series.extend(added);
        Ok(())
    }

    /// At once rather than with their readings, so the app finds a process as soon as it is recorded.
    fn add_procs(&mut self, t: i64, table: &[Process]) -> Result<()> {
        let new: Vec<&Process> = table
            .iter()
            .filter(|r| !self.procs.contains_key(&proc_key(r)))
            .collect();
        if new.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        let added = insert_procs(&tx, t, &new)?;
        tx.commit()?;
        self.procs.extend(added);
        Ok(())
    }

    /// Writes what is held in one transaction; what cannot be written is kept for the next try, up to `HELD_MAX`.
    pub fn flush(&mut self) -> Result<()> {
        let written = self.write_held();
        let full = self.held.bytes() > HELD_MAX;
        if written.is_ok() || full {
            self.held = Held::default();
            self.minute.retain(|(_, t), _| *t >= self.current);
            self.proc_minute.retain(|(_, t), _| *t >= self.current);
        }
        if full {
            written.context("readings dropped")
        } else {
            written
        }
    }

    fn write_held(&mut self) -> Result<()> {
        if self.held.points.is_empty() && self.held.snapshots.is_empty() && self.held.errors.is_empty() {
            return Ok(());
        }
        // in key order each page is written once, however small SQLite's page cache
        self.held.points.sort_unstable_by_key(|(id, t, _)| (*id, *t));
        self.held.proc_points.sort_unstable_by_key(|(id, t, _)| (*id, *t));
        let tx = self.conn.transaction()?;
        write_points(&tx, &self.held)?;
        write_procs(&tx, &self.held)?;
        for (module, t, data) in &self.held.snapshots {
            tx.prepare_cached("INSERT OR REPLACE INTO snapshots (module, t, data) VALUES (?1, ?2, ?3)")?
                .execute(params![module, t, data])?;
        }
        for (t, module, message) in &self.held.errors {
            write_error(&tx, *t, module, message)?;
        }
        close_minutes(&tx, &self.minute, self.current)?;
        close_proc_minutes(&tx, &self.proc_minute, self.current)?;
        tx.commit()?;
        Ok(())
    }

    fn max_connections(&self) -> i64 {
        i64::from(self.connections.max_mb) * 1024 * 1024
    }

    // also while recording is off, so that what was recorded before still expires
    fn prune_connections(&mut self, now: i64) -> Result<()> {
        let max = self.max_connections();
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM conn_1m WHERE t < ?1", [now - CONN_MINUTES_S])?;
        // whole hours, so that every row of conn_1m has its hour, by which its owner is known to be in use
        let expired = hour(now - i64::from(self.connections.days) * 86400);
        let mut deleted = tx.execute("DELETE FROM conn_hourly WHERE t < ?1", [expired])?;
        let size: i64 = tx.query_row(CONNECTIONS_STORED, [], |r| r.get(0))?;
        // early, as this is not looked at again until a twentieth of the limit may have been added
        if size > max / 10 * 9 {
            let from = oldest_kept(&tx, (size - max / 10 * 8) as f64 / size as f64)?;
            tx.execute("DELETE FROM conn_1m WHERE t < ?1", [from])?;
            deleted += tx.execute("DELETE FROM conn_hourly WHERE t < ?1", [from])?;
        }
        if deleted > 0 {
            forget_unused(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "for the storage page"))]
    pub fn delete_connections(&mut self, from: Option<i64>, to: Option<i64>) -> Result<()> {
        // otherwise the addresses stay readable in the file's free pages
        self.conn.pragma_update(None, "secure_delete", true)?;
        let result = self.delete_connections_in_steps(from.unwrap_or(i64::MIN), to.unwrap_or(i64::MAX));
        self.conn.pragma_update(None, "secure_delete", "fast")?;
        result
    }

    // small transactions, as each overwritten page goes through the write-ahead log, on a disk that may be full
    fn delete_connections_in_steps(&mut self, from: i64, to: i64) -> Result<()> {
        let hours: Vec<i64> = self
            .conn
            .prepare("SELECT DISTINCT t FROM conn_hourly WHERE t > ?1 AND t < ?2")?
            .query_map([from.saturating_sub(3600), to], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for hour in hours {
            let tx = self.conn.transaction()?;
            let end = hour + 3600;
            tx.execute(
                "DELETE FROM conn_1m WHERE t >= ?1 AND t < ?2",
                [hour.max(from), end.min(to)],
            )?;
            tx.execute("DELETE FROM conn_hourly WHERE t = ?1", [hour])?;
            tx.execute(
                "INSERT INTO conn_hourly
                 SELECT ?1, owner_id, dir, proto, remote, port, sum(count), sum(failed), sum(rx), sum(tx),
                   sum(retransmits), min(rtt_min_us)
                 FROM conn_1m WHERE t >= ?1 AND t < ?2 GROUP BY owner_id, dir, proto, remote, port",
                [hour, end],
            )?;
            tx.commit()?;
        }
        let tx = self.conn.transaction()?;
        forget_unused(&tx)?;
        tx.commit()?;
        // an app reading at this moment puts this off until the log is next reused, which is no failure
        let _ = self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        Ok(())
    }
}

const CONN_MINUTES_S: i64 = 86400;
const CONN_ROW_BYTES: usize = 256;

fn hour(t: i64) -> i64 {
    t - t.rem_euclid(3600)
}

fn write_connections(tx: &Transaction, t: i64, rows: &[Row]) -> Result<()> {
    let add = |table: &str| {
        tx.prepare_cached(&format!(
            "INSERT INTO {table} (t, owner_id, dir, proto, remote, port, count, failed, rx, tx, retransmits, rtt_min_us)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT (t, owner_id, dir, proto, remote, port) DO UPDATE SET
               count = count + excluded.count, failed = failed + excluded.failed,
               rx = rx + excluded.rx, tx = tx + excluded.tx, retransmits = retransmits + excluded.retransmits,
               rtt_min_us = coalesce(min(rtt_min_us, excluded.rtt_min_us), rtt_min_us, excluded.rtt_min_us)"
        ))
    };
    let (mut minute, mut hourly) = (add("conn_1m")?, add("conn_hourly")?);
    for r in rows {
        let unit = match &r.owner.unit {
            Some(name) => intern(
                tx,
                "SELECT id FROM units WHERE name = ?1",
                "INSERT INTO units (name) VALUES (?1)",
                [name],
            )?,
            None => 0,
        };
        let program = match &r.owner.program {
            Some(p) => intern(
                tx,
                "SELECT id FROM programs WHERE exe = ?1 AND comm = ?2",
                "INSERT INTO programs (exe, comm) VALUES (?1, ?2)",
                [&p.exe, &p.comm],
            )?,
            None => 0,
        };
        let owner = intern(
            tx,
            "SELECT id FROM conn_owners WHERE uid = ?1 AND unit_id = ?2 AND program_id = ?3",
            "INSERT INTO conn_owners (uid, unit_id, program_id) VALUES (?1, ?2, ?3)",
            [r.owner.uid.map_or(-1, i64::from), unit, program],
        )?;
        let remote = match r.remote {
            Some(IpAddr::V4(a)) => a.octets().to_vec(),
            Some(IpAddr::V6(a)) => a.octets().to_vec(),
            None => Vec::new(),
        };
        for (table, t) in [(&mut minute, t), (&mut hourly, hour(t))] {
            table.execute(params![
                t,
                owner,
                r.dir.name(),
                r.proto.name(),
                remote,
                r.port,
                r.sum.count as i64,
                r.sum.failed as i64,
                r.sum.rx as i64,
                r.sum.tx as i64,
                r.sum.retransmits as i64,
                r.sum.rtt_min_us.map(|n| n as i64)
            ])?;
        }
    }
    Ok(())
}

// ids are not remembered between records, as pruning may drop the row
fn intern<P: rusqlite::Params + Clone>(tx: &Transaction, find: &str, insert: &str, key: P) -> Result<i64> {
    let found = tx
        .prepare_cached(find)?
        .query_row(key.clone(), |r| r.get(0))
        .optional()?;
    if let Some(id) = found {
        return Ok(id);
    }
    tx.prepare_cached(insert)?.execute(key)?;
    Ok(tx.last_insert_rowid())
}

fn oldest_kept(tx: &Transaction, share: f64) -> Result<i64> {
    let hours: Vec<(i64, i64)> = tx
        .prepare(
            "SELECT t - t % 3600 AS hour, count(*)
             FROM (SELECT t FROM conn_1m UNION ALL SELECT t FROM conn_hourly) GROUP BY hour ORDER BY hour",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut left = share * hours.iter().map(|(_, n)| *n as f64).sum::<f64>();
    for (hour, n) in hours {
        if left <= 0.0 {
            return Ok(hour);
        }
        left -= n as f64;
    }
    Ok(i64::MAX)
}

fn forget_unused(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "DELETE FROM conn_owners WHERE id NOT IN (SELECT owner_id FROM conn_hourly);
         DELETE FROM units WHERE id NOT IN (SELECT unit_id FROM conn_owners UNION SELECT unit_id FROM execs
           UNION SELECT unit_id FROM exec_hourly);
         DELETE FROM programs WHERE id NOT IN (SELECT program_id FROM conn_owners UNION SELECT program_id FROM execs
           UNION SELECT parent_id FROM execs UNION SELECT program_id FROM exec_hourly
           UNION SELECT parent_id FROM exec_hourly);",
    )?;
    Ok(())
}

fn proc_key(r: &Process) -> (i64, i64) {
    (i64::from(r.pid), r.start_time as i64)
}

fn write_points(tx: &Transaction, held: &Held) -> Result<()> {
    let mut insert = tx.prepare_cached("INSERT OR REPLACE INTO points (series_id, t, value) VALUES (?1, ?2, ?3)")?;
    for (id, t, v) in &held.points {
        insert.execute(params![id, t, v])?;
    }
    Ok(())
}

fn errors_of(record: &Value) -> impl Iterator<Item = (&str, &str)> {
    let errors = record.get("errors").and_then(Value::as_object);
    errors
        .into_iter()
        .flatten()
        .map(|(module, message)| (module.as_str(), message.as_str().unwrap_or_default()))
}

fn write_error(tx: &Transaction, t: i64, module: &str, message: &str) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO errors (t, module, message) VALUES (?1, ?2, ?3)",
        params![t, module, message],
    )?;
    Ok(())
}

/// Events and the resume point they were read up to commit together, so a crash between them cannot skip events.
fn write_events(tx: &Transaction, t: i64, record: &Value) -> Result<()> {
    // A fold read again as it grows (a unit failing again, a loop's next restart, a transaction still running)
    // refines its row; a plain re-read writes the same values.
    let mut insert = tx.prepare_cached(
        "INSERT INTO events (t, kind, key, boot_id, summary, data) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (t, kind, key) DO UPDATE SET
           boot_id = excluded.boot_id, summary = excluded.summary, data = excluded.data",
    )?;
    for e in Vec::<Event>::deserialize(&record["events"])? {
        if e.kind == "crash" {
            fold_crash(tx, &e)?;
        } else {
            insert.execute(params![e.t, e.kind, e.key, e.boot_id, e.summary, e.data.to_string()])?;
        }
    }
    if let Some(state) = record.get("state").and_then(Value::as_object) {
        for (name, value) in state {
            match value.as_str() {
                Some(v) => tx.execute(
                    "INSERT OR REPLACE INTO events_state (name, value) VALUES (?1, ?2)",
                    params![name, v],
                )?,
                None => tx.execute("DELETE FROM events_state WHERE name = ?1", params![name])?,
            };
        }
    }
    for (module, message) in errors_of(record) {
        write_error(tx, t, module, message)?;
    }
    Ok(())
}

/// `table` feeds the process history; left in, every snapshot row would carry the whole process list.
/// A program's crashes in one boot share a row, so a crash loop is one row whose `count` grows. A crash no later than
/// the newest one counted was read before (a resume from earlier) and is not counted again.
fn fold_crash(tx: &Transaction, e: &Event) -> Result<()> {
    let row: Option<(i64, String)> = tx
        .prepare_cached("SELECT t, data FROM events WHERE kind = 'crash' AND key = ?1 AND boot_id IS ?2")?
        .query_row(params![e.key, e.boot_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((t, old)) = row else {
        tx.prepare_cached("INSERT INTO events (t, kind, key, boot_id, summary, data) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?
            .execute(params![e.t, e.kind, e.key, e.boot_id, e.summary, e.data.to_string()])?;
        return Ok(());
    };
    let old: Value = serde_json::from_str(&old).unwrap_or_default();
    let seen = old["last_us"].as_u64().unwrap_or(0);
    if e.data["last_us"].as_u64().is_none_or(|us| us <= seen) {
        return Ok(());
    }
    let count = old["count"].as_u64().unwrap_or(1) + 1;
    let mut data = e.data.clone();
    data["count"] = count.into();
    let signal = data["signal"].as_str().unwrap_or("unknown signal");
    let summary = crash_summary(&e.key, signal, count);
    tx.prepare_cached(
        "UPDATE events SET summary = ?1, data = ?2 WHERE t = ?3 AND kind = 'crash' AND key = ?4 AND boot_id IS ?5",
    )?
    .execute(params![summary, data.to_string(), t, e.key, e.boot_id])?;
    Ok(())
}

/// Creates what is missing: tables, then the columns added since, which `CREATE TABLE IF NOT EXISTS` leaves out of a
/// table that exists. One transaction, so a failure leaves the database as it was.
fn migrate(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // only development builds made this layout, so its rows are not carried over
    let old = "SELECT 1 FROM pragma_table_info('conn_1m') WHERE name = 'remote_id'";
    if tx.query_row(old, [], |_| Ok(())).optional()?.is_some() {
        tx.execute_batch("DROP TABLE conn_1m; DROP TABLE conn_hourly; DROP TABLE remotes")?;
    }
    tx.execute_batch(SCHEMA)?;
    let mut has = tx.prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2")?;
    for (table, column, kind) in ADDED_COLUMNS {
        if !has.exists([table, column])? {
            tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"))?;
        }
    }
    drop(has);
    tx.execute_batch(AFTER_ADDED)?;
    tx.commit()?;
    Ok(())
}

/// Creates `path` (when `create`) or narrows an existing one to mode 0600.
fn owner_only(path: &Path, create: bool) -> Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if create {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)?;
    }
    match std::fs::metadata(path) {
        Ok(m) if m.permissions().mode() & 0o077 != 0 => {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    Ok(())
}

fn snapshot_json(module: &str, value: &Value) -> String {
    match value.as_object() {
        Some(fields) if module == "processes" && fields.contains_key("table") => {
            let kept = fields.iter().filter(|(k, _)| *k != "table");
            Value::Object(kept.map(|(k, v)| (k.clone(), v.clone())).collect()).to_string()
        }
        _ => value.to_string(),
    }
}

type Known = ((i64, i64), (i64, i64));

fn insert_procs(tx: &Transaction, t: i64, new: &[&Process]) -> Result<Vec<Known>> {
    // the conflict branch covers an instance whose id was not loaded into the map at open
    let mut insert = tx.prepare_cached(
        "INSERT INTO procs (pid, start_time, comm, cmdline, user, first_t, last_t, ppid, cgroup_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8)
         ON CONFLICT (pid, start_time) DO UPDATE SET last_t = excluded.last_t,
           ppid = coalesce(ppid, excluded.ppid), cgroup_id = coalesce(cgroup_id, excluded.cgroup_id)
         RETURNING id",
    )?;
    let mut added = Vec::new();
    for r in new {
        let key = proc_key(r);
        let cgroup = r.cgroup.as_deref().map(|p| intern_cgroup(tx, p)).transpose()?;
        let cmdline = Some(r.cmdline.as_str()).filter(|c| !c.is_empty());
        let id = insert.query_row(
            params![key.0, key.1, r.comm, cmdline, r.user, t, r.ppid, cgroup],
            |row| row.get(0),
        )?;
        added.push((key, (id, t)));
    }
    Ok(added)
}

fn write_procs(tx: &Transaction, held: &Held) -> Result<()> {
    // a row recorded before ppid and cgroup were gets them once, from the first sample after the upgrade that has them
    let mut touch = tx.prepare_cached(
        "UPDATE procs SET last_t = ?2, ppid = coalesce(ppid, ?3), cgroup_id = coalesce(cgroup_id, ?4) WHERE id = ?1",
    )?;
    for (id, (t, ppid, cgroup)) in &held.seen {
        let cgroup = cgroup.as_deref().map(|p| intern_cgroup(tx, p)).transpose()?;
        touch.execute(params![id, t, ppid, cgroup])?;
    }
    let mut point = tx.prepare_cached(
        "INSERT OR REPLACE INTO proc_points (proc_id, t, cpu_pct, rss_bytes, threads, fds, read_bps, write_bps)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for (id, t, p) in &held.proc_points {
        point.execute(params![
            id,
            t,
            p.cpu_pct,
            p.rss_bytes,
            p.threads,
            p.fds,
            p.read_bps,
            p.write_bps
        ])?;
    }
    Ok(())
}

fn intern_cgroup(tx: &Transaction, path: &str) -> Result<i64> {
    let found = tx
        .prepare_cached("SELECT id FROM cgroups WHERE path = ?1")?
        .query_row([path], |r| r.get(0))
        .optional()?;
    if let Some(id) = found {
        return Ok(id);
    }
    tx.prepare_cached("INSERT INTO cgroups (path) VALUES (?1)")?
        .execute([path])?;
    Ok(tx.last_insert_rowid())
}

fn add_proc_point(minute: &mut HashMap<(i64, i64), ProcAcc>, id: i64, t: i64, p: ProcPoint) {
    minute
        .entry((id, t - t.rem_euclid(60)))
        .and_modify(|a| a.add(p))
        .or_insert_with(|| ProcAcc::new(p));
}

fn add_point(minute: &mut HashMap<(i64, i64), Acc>, id: i64, t: i64, v: f64) {
    minute
        .entry((id, t - t.rem_euclid(60)))
        .and_modify(|a| a.add(v))
        .or_insert_with(|| Acc::new(v));
}

/// Rebuilds the minutes a previous run left open from their raw points, so a
/// restart does not drop them from the rollups.
fn reopen_minutes(conn: &Connection, series: &HashMap<String, i64>) -> Result<HashMap<(i64, i64), Acc>> {
    let mut minute = HashMap::new();
    let mut last = conn.prepare("SELECT max(t) FROM rollup_1m WHERE series_id = ?1")?;
    let mut points = conn.prepare("SELECT t, value FROM points WHERE series_id = ?1 AND t >= ?2")?;
    for &id in series.values() {
        let rolled: Option<i64> = last.query_row([id], |r| r.get(0))?;
        let from = rolled.map_or(i64::MIN, |t| t + 60);
        for row in points.query_map(params![id, from], |r| Ok((r.get(0)?, r.get(1)?)))? {
            let (t, v) = row?;
            add_point(&mut minute, id, t, v);
        }
    }
    Ok(minute)
}

/// Rebuilds the process minutes a previous run left open, as `reopen_minutes` does for series.
fn reopen_proc_minutes(
    conn: &Connection,
    procs: &HashMap<(i64, i64), (i64, i64)>,
) -> Result<HashMap<(i64, i64), ProcAcc>> {
    let mut minute = HashMap::new();
    let mut last = conn.prepare("SELECT max(t) FROM proc_rollup_1m WHERE proc_id = ?1")?;
    let mut points = conn.prepare(
        "SELECT t, cpu_pct, rss_bytes, threads, fds, read_bps, write_bps FROM proc_points WHERE proc_id = ?1 AND t >= ?2",
    )?;
    for &(id, _) in procs.values() {
        let rolled: Option<i64> = last.query_row([id], |r| r.get(0))?;
        let from = rolled.map_or(i64::MIN, |t| t + 60);
        let rows = points.query_map(params![id, from], |r| {
            let p = ProcPoint {
                cpu_pct: r.get(1)?,
                rss_bytes: r.get(2)?,
                threads: r.get(3)?,
                fds: r.get(4)?,
                read_bps: r.get(5)?,
                write_bps: r.get(6)?,
            };
            Ok((r.get(0)?, p))
        })?;
        for row in rows {
            let (t, p) = row?;
            add_proc_point(&mut minute, id, t, p);
        }
    }
    Ok(minute)
}

/// Writes every 1-minute process bucket older than `current`.
fn close_proc_minutes(tx: &Transaction, minute: &HashMap<(i64, i64), ProcAcc>, current: i64) -> Result<()> {
    let mut closed: Vec<_> = minute.iter().filter(|((_, t), _)| *t < current).collect();
    if closed.is_empty() {
        return Ok(());
    }
    closed.sort_unstable_by_key(|(key, _)| **key);
    // a minute is rebuilt whole from its points on restart, so a replace never loses a half
    let mut insert = tx.prepare_cached(
        "INSERT OR REPLACE INTO proc_rollup_1m (proc_id, t, cpu_avg, cpu_max, rss_avg, rss_max, threads_max,
                                               fds_max, read_bps_avg, write_bps_avg, count)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    )?;
    for ((id, t), a) in closed {
        let n = a.count as f64;
        let read = (a.read_n > 0).then(|| a.read_sum / a.read_n as f64);
        let write = (a.write_n > 0).then(|| a.write_sum / a.write_n as f64);
        insert.execute(params![
            id,
            t,
            a.cpu_sum / n,
            a.cpu_max,
            a.rss_sum / n,
            a.rss_max,
            a.threads_max,
            a.fds_max,
            read,
            write,
            a.count
        ])?;
    }
    Ok(())
}

/// Writes every 1-minute bucket older than `current` and merges it into its 15-minute bucket.
fn close_minutes(tx: &Transaction, minute: &HashMap<(i64, i64), Acc>, current: i64) -> Result<()> {
    let mut closed: Vec<_> = minute.iter().filter(|((_, t), _)| *t < current).collect();
    if closed.is_empty() {
        return Ok(());
    }
    closed.sort_unstable_by_key(|(key, _)| **key);
    let mut m1 = tx.prepare_cached(&upsert_rollup("rollup_1m"))?;
    let mut m15 = tx.prepare_cached(&upsert_rollup("rollup_15m"))?;
    for ((id, t), a) in closed {
        let avg = a.sum / a.count as f64;
        m1.execute(params![id, t, a.min, avg, a.max, a.count])?;
        m15.execute(params![id, t - t.rem_euclid(900), a.min, avg, a.max, a.count])?;
    }
    Ok(())
}

fn prune(tx: &Transaction, r: &Retention, now: i64) -> Result<()> {
    let raw = now - i64::from(r.raw_hours) * 3600;
    let ids: Vec<i64> = tx
        .prepare("SELECT id FROM series")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    // per-series range deletes use the primary key; a bare `t < ?` would scan the whole table
    let mut points = tx.prepare_cached("DELETE FROM points WHERE series_id = ?1 AND t < ?2")?;
    let mut m1 = tx.prepare_cached("DELETE FROM rollup_1m WHERE series_id = ?1 AND t < ?2")?;
    let mut m15 = tx.prepare_cached("DELETE FROM rollup_15m WHERE series_id = ?1 AND t < ?2")?;
    for id in ids {
        points.execute(params![id, raw])?;
        m1.execute(params![id, now - i64::from(r.rollup_1m_days) * 86400])?;
        m15.execute(params![id, now - i64::from(r.rollup_15m_days) * 86400])?;
    }
    let modules: Vec<String> = tx
        .prepare("SELECT DISTINCT module FROM snapshots")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for module in modules {
        tx.execute(
            "DELETE FROM snapshots WHERE module = ?1 AND t < ?2",
            params![module, raw],
        )?;
    }
    tx.execute("DELETE FROM errors WHERE t < ?1", params![raw])?;
    tx.execute(
        // an alert still open is loaded at the next start, so that it is not announced again
        "DELETE FROM events WHERE t < ?1
         AND NOT (kind = 'alert' AND json_valid(data) AND json_extract(data, '$.ended') IS NULL)",
        params![now - i64::from(r.events_days) * 86400],
    )?;
    prune_procs(tx, r, now)
}

fn prune_procs(tx: &Transaction, r: &Retention, now: i64) -> Result<()> {
    let raw = now - i64::from(r.raw_hours) * 3600;
    let cutoff = now - i64::from(r.proc_rollup_days) * 86400;
    let ids = |sql: &str| -> Result<Vec<i64>> {
        Ok(tx
            .prepare_cached(sql)?
            .query_map([cutoff], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    };
    // per-process range deletes use the primary key; a bare `t < ?` would scan the whole table
    let mut points = tx.prepare_cached("DELETE FROM proc_points WHERE proc_id = ?1 AND t < ?2")?;
    let mut rollups = tx.prepare_cached("DELETE FROM proc_rollup_1m WHERE proc_id = ?1 AND t < ?2")?;
    for id in ids("SELECT id FROM procs WHERE last_t >= ?1")? {
        points.execute(params![id, raw])?;
        rollups.execute(params![id, cutoff])?;
    }
    for id in ids("SELECT id FROM procs WHERE last_t < ?1")? {
        points.execute(params![id, i64::MAX])?;
        rollups.execute(params![id, i64::MAX])?;
    }
    if tx.execute("DELETE FROM procs WHERE last_t < ?1", params![cutoff])? > 0 {
        // probes the procs_cgroup index once per distinct path
        tx.execute(
            "DELETE FROM cgroups WHERE NOT EXISTS (SELECT 1 FROM procs WHERE cgroup_id = cgroups.id)",
            [],
        )?;
    }
    Ok(())
}

/// Runs the database on its own thread behind a bounded queue, so a slow disk
/// or a long prune never delays the crash log.
pub struct Writer {
    tx: SyncSender<Value>,
    db: Shared,
    dropped: u64,
}

#[derive(Clone)]
pub struct Shared(Arc<Mutex<Db>>);

impl Shared {
    fn with<T>(&self, f: impl FnOnce(&mut Db) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn flush(&self) -> Result<()> {
        self.with(Db::flush)
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if let Err(e) = self.db.flush() {
            eprintln!("db: {e:#}");
        }
    }
}

impl Writer {
    pub fn spawn(db: Db) -> Self {
        let (tx, rx) = mpsc::sync_channel(64);
        let db = Shared(Arc::new(Mutex::new(db)));
        thread::Builder::new()
            .name("db".into())
            .spawn({
                let db = db.clone();
                move || serve(db, rx)
            })
            .expect("spawning the db thread");
        Self { tx, db, dropped: 0 }
    }

    pub fn shared(&self) -> Shared {
        self.db.clone()
    }

    /// For a producer that may wait for room in the queue rather than drop.
    pub fn sender(&self) -> SyncSender<Value> {
        self.tx.clone()
    }

    pub fn send(&mut self, record: Value) {
        match self.tx.try_send(record) {
            Ok(()) if self.dropped > 0 => {
                eprintln!("db: queue drained; {} records were dropped", self.dropped);
                self.dropped = 0;
            }
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                if self.dropped == 0 {
                    eprintln!("db: writer is behind; dropping records until it catches up");
                }
                self.dropped += 1;
            }
            Err(TrySendError::Disconnected(_)) => {
                if self.dropped == 0 {
                    eprintln!("db: writer thread has stopped; history is not being recorded");
                }
                self.dropped += 1;
            }
        }
    }
}

fn serve(db: Shared, rx: Receiver<Value>) {
    let mut last_error = None;
    for record in rx {
        if let Err(e) = db.with(|db| db.write(&record)) {
            let msg = format!("{e:#}");
            if last_error.as_ref() != Some(&msg) {
                eprintln!("db: {msg}");
                last_error = Some(msg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn open(dir: &tempfile::TempDir) -> Db {
        let snapshots = HashSet::from(["processes".to_string()]);
        Db::open(&dir.path().join("h.db"), Retention::default(), snapshots).unwrap()
    }

    #[test]
    fn the_database_and_its_wal_are_readable_by_the_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = |suffix: &str| dir.path().join(format!("h.db{suffix}"));
        let mode = |suffix: &str| std::fs::metadata(path(suffix)).unwrap().permissions().mode() & 0o777;
        let mut db = open(&dir);
        db.write(&sample(60, 40.0)).unwrap();
        assert_eq!(
            [mode(""), mode("-wal"), mode("-shm")],
            [0o600; 3],
            "it names other users' crashing programs, failed units and package commands"
        );
        drop(db);

        // as an older daemon, killed while running, left them
        for suffix in ["", "-wal", "-shm"] {
            if !path(suffix).exists() {
                std::fs::write(path(suffix), "").unwrap();
            }
            std::fs::set_permissions(path(suffix), std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let _db = open(&dir);
        assert_eq!(
            [mode(""), mode("-wal"), mode("-shm")],
            [0o600; 3],
            "world-readable files are narrowed on open"
        );
    }

    #[test]
    fn the_wal_shrinks_back_after_a_large_write() {
        let dir = tempfile::tempdir().unwrap();
        let wal = || std::fs::metadata(dir.path().join("h.db-wal")).unwrap().len() as i64;
        let mut db = open(&dir);
        db.conn
            .execute_batch("CREATE TABLE big (b); INSERT INTO big VALUES (zeroblob(100000000));")
            .unwrap();
        assert!(wal() > WAL_LIMIT);
        for t in 1..=3 {
            db.write(&sample(t * 60, 40.0)).unwrap();
        }
        assert!(wal() <= WAL_LIMIT, "{} bytes", wal());
    }

    fn sample(t: i64, temp: f64) -> Value {
        json!({"type": "sample", "schema": 3, "t": t as f64, "time": "x",
               "hwmon": {"k10temp/0000:00:18.3": {"temp": {"Tctl": temp}}}})
    }

    fn rollup(db: &Db, table: &str) -> Vec<(i64, f64, f64, f64, i64)> {
        db.conn
            .prepare(&format!("SELECT t, min, avg, max, count FROM {table} ORDER BY t"))
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn minute_rollup_is_written_when_the_minute_closes() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        for (t, v) in [(120, 40.0), (122, 50.0), (178, 60.0)] {
            db.write(&sample(t, v)).unwrap();
        }
        assert!(rollup(&db, "rollup_1m").is_empty(), "the minute is still open");
        db.write(&sample(180, 70.0)).unwrap();
        assert_eq!(rollup(&db, "rollup_1m"), [(120, 40.0, 50.0, 60.0, 3)]);
        assert_eq!(rollup(&db, "rollup_15m"), [(0, 40.0, 50.0, 60.0, 3)]);
    }

    /// The database as the app finds it, without what the daemon holds.
    fn times(dir: &tempfile::TempDir, table: &str) -> Vec<i64> {
        Connection::open(dir.path().join("h.db"))
            .unwrap()
            .prepare(&format!("SELECT t FROM {table} ORDER BY t"))
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn samples_wait_for_the_end_of_their_minute_and_events_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.write(&sample(120, 1.0)).unwrap();
        assert_eq!(
            times(&dir, "points"),
            [120],
            "a new daemon shows its first sample at once"
        );
        db.write(&sample(122, 1.0)).unwrap();
        db.write(&sample(178, 1.0)).unwrap();
        let event = |t: i64, kind: &str| {
            json!({"type": "events", "t": t, "events": [
                {"t": t, "kind": kind, "key": kind, "boot_id": null, "summary": "x", "data": {}}]})
        };
        db.write(&event(178, "alert")).unwrap();
        assert_eq!(
            times(&dir, "events"),
            [178],
            "an alert is on record as soon as it fires"
        );
        assert_eq!(
            times(&dir, "points"),
            [120],
            "each write costs a page per series and process, so samples share one"
        );
        db.write(&sample(180, 1.0)).unwrap();
        assert_eq!(times(&dir, "points"), [120, 122, 178, 180]);
        assert_eq!(times(&dir, "rollup_1m"), [120], "with the minute's rollup, as before");
        db.write(&sample(182, 1.0)).unwrap();
        db.write(&event(183, "suspend")).unwrap();
        assert_eq!(
            times(&dir, "points").last(),
            Some(&182),
            "the machine may not come back from a suspend"
        );
    }

    fn logged(dir: &tempfile::TempDir, records: &[Value], unfinished: &str) -> std::path::PathBuf {
        let log = dir.path().join("log");
        std::fs::create_dir_all(&log).unwrap();
        let day = crate::daemon::local_date(records[0]["t"].as_f64().unwrap());
        // more than is read back, so the reading starts within a line
        let mut text = format!(
            "{}\n",
            json!({"type": "sample", "t": 1, "cpu": {"x": "y".repeat(1000)}})
        )
        .repeat(5000);
        records.iter().for_each(|r| text.push_str(&format!("{r}\n")));
        std::fs::write(log.join(format!("{day}.jsonl")), text + unfinished).unwrap();
        log
    }

    fn ringed(dir: &tempfile::TempDir, records: &[Value]) -> std::path::PathBuf {
        let log = dir.path().join("log");
        let mut ring = crate::crashlog::CrashLog::open(log.clone(), 1).unwrap();
        ring.write(&json!({"type": "meta", "t": 1}), true).unwrap();
        for (i, record) in records.iter().enumerate() {
            ring.write(record, i % 3 == 0).unwrap();
        }
        log
    }

    #[test]
    fn a_killed_daemon_loses_nothing_the_crash_log_has() {
        a_kill_loses_nothing_in(ringed);
    }

    #[test]
    fn what_an_older_version_logged_is_read_back_after_an_update() {
        a_kill_loses_nothing_in(|dir, samples| logged(dir, samples, r#"{"type":"sample","t":17600001"#));
    }

    fn a_kill_loses_nothing_in(log: impl Fn(&tempfile::TempDir, &[Value]) -> std::path::PathBuf) {
        let base = 1_760_000_040;
        let at = |s: i64| sample(base + s, s as f64);
        let samples: Vec<Value> = [0, 2, 58, 60, 62, 64].map(at).to_vec();
        let whole = tempfile::tempdir().unwrap();
        let mut never_killed = open(&whole);
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        for s in &samples {
            never_killed.write(s).unwrap();
            db.write(s).unwrap();
        }
        drop(db);
        assert_eq!(times(&dir, "points").len(), 4, "a kill leaves the open minute out");
        let log = log(&dir, &samples);
        for _ in 0..2 {
            let mut db = open(&dir);
            let sound: String = db.conn.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
            assert_eq!(sound, "ok");
            db.refill(&log).unwrap();
            assert_eq!(times(&dir, "points").len(), 6, "and a second start adds nothing twice");
        }
        let mut db = open(&dir);
        for db in [&mut db, &mut never_killed] {
            db.write(&at(118)).unwrap();
            db.write(&at(120)).unwrap();
        }
        for table in ["rollup_1m", "rollup_15m"] {
            assert_eq!(rollup(&db, table), rollup(&never_killed, table), "{table}");
        }
    }

    #[test]
    fn every_reading_reaches_the_rollups_once_when_the_clock_jumps() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        // back by five minutes, forward by a day, back again
        let times_read = [600, 602, 300, 302, 360, 86_400, 86_402, 662, 664, 720, 86_460, 86_520];
        for t in times_read {
            db.write(&sample(t, 1.0)).unwrap();
        }
        assert_eq!(times(&dir, "points").len(), times_read.len());
        let counted: i64 = rollup(&db, "rollup_1m").iter().map(|r| r.4).sum();
        assert_eq!(counted, times_read.len() as i64 - 1, "all but the minute still open");
    }

    #[test]
    fn what_could_not_be_written_is_kept_and_written_later_but_not_without_limit() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.write(&proc_sample(120, vec![proc_row(7, 50, 1.0)])).unwrap();
        db.write(&proc_sample(130, vec![proc_row(7, 50, 1.0)])).unwrap();
        db.conn.pragma_update(None, "query_only", true).unwrap();
        assert!(db.write(&proc_sample(180, vec![proc_row(7, 50, 1.0)])).is_err());
        assert!(db.write(&proc_sample(240, vec![proc_row(7, 50, 1.0)])).is_err());
        db.conn.pragma_update(None, "query_only", false).unwrap();
        db.write(&proc_sample(300, vec![proc_row(7, 50, 1.0)])).unwrap();
        assert_eq!(times(&dir, "proc_points"), [120, 130, 180, 240, 300]);
        assert_eq!(times(&dir, "proc_rollup_1m"), [120, 180, 240]);

        db.write(&proc_sample(302, (0..1000).map(|pid| proc_row(pid, 50, 1.0)).collect()))
            .unwrap();
        db.conn.pragma_update(None, "query_only", true).unwrap();
        let rows: Vec<Value> = (0..1000).map(|pid| proc_row(pid, 50, 1.0)).collect();
        let mut largest = 0;
        for i in 6..150 {
            let _ = db.write(&proc_sample(i * 60, rows.clone()));
            largest = largest.max(db.held.bytes());
        }
        assert!(largest > HELD_MAX / 2 && largest <= HELD_MAX, "{largest} bytes held");
        assert!(db.proc_minute.len() < 100_000, "{} minutes open", db.proc_minute.len());
        db.conn.pragma_update(None, "query_only", false).unwrap();
        db.write(&proc_sample(150 * 60, rows)).unwrap();
        assert_eq!(times(&dir, "proc_points").last(), Some(&(150 * 60)));
    }

    #[test]
    fn a_minute_of_thousands_of_processes_fits_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        for t in (120..180).step_by(10) {
            db.write(&proc_sample(t, (0..5000).map(|pid| proc_row(pid, 50, 1.0)).collect()))
                .unwrap();
        }
        assert_eq!(
            count(&db, "proc_points"),
            5000,
            "only the first sample, so no early write"
        );
        assert!(db.held.bytes() < HELD_MAX / 2, "{} bytes", db.held.bytes());
        for t in 170..180 {
            let mut big = sample(t, 1.0);
            big["processes"] = json!({"count": 1, "note": "x".repeat(HELD_MAX / 8)});
            db.write(&big).unwrap();
        }
        assert!(
            count(&db, "proc_points") > 5000,
            "written early rather than held past the limit"
        );
        assert!(db.held.bytes() < HELD_MAX, "{} bytes", db.held.bytes());
    }

    #[test]
    fn a_process_pruned_while_its_readings_wait_leaves_none_behind() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.write(&proc_sample(120, vec![proc_row(7, 50, 1.0)])).unwrap();
        db.write(&proc_sample(130, vec![proc_row(7, 50, 1.0)])).unwrap();
        // the first record after eight days of suspend is an event, and it prunes
        let resumed = 130 + 8 * 86400;
        db.write(&json!({"type": "events", "t": resumed, "events": []}))
            .unwrap();
        db.write(&proc_sample(resumed + 60, vec![proc_row(8, 60, 1.0)]))
            .unwrap();
        assert_eq!(
            times(&dir, "proc_points"),
            [resumed + 60],
            "retention finds readings by their process, so one without it would stay for ever"
        );
    }

    #[test]
    fn restart_merges_into_existing_buckets_instead_of_replacing_them() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.write(&sample(120, 10.0)).unwrap();
        db.write(&sample(180, 20.0)).unwrap();
        drop(db);
        // the minute open at shutdown (t=180) must still reach the rollups, and the second
        // process's buckets must merge with the first's instead of replacing them
        let mut db = open(&dir);
        db.write(&sample(240, 30.0)).unwrap();
        db.write(&sample(300, 99.0)).unwrap();
        assert_eq!(rollup(&db, "rollup_15m"), [(0, 10.0, 20.0, 30.0, 3)]);
    }

    #[test]
    fn snapshots_only_for_declared_modules_and_errors_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let rec = json!({"type": "sample", "schema": 3, "t": 100.0, "time": "x",
                         "processes": {"count": 3, "top_cpu": [{"pid": 1}]}, "cpu": {"total_pct": 5},
                         "errors": {"gpu": "timeout"}});
        db.write(&rec).unwrap();
        let modules: Vec<String> = db
            .conn
            .prepare("SELECT module FROM snapshots")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(modules, ["processes"]);
        let msg: String = db
            .conn
            .query_row("SELECT message FROM errors WHERE module='gpu'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(msg, "timeout");
    }

    #[test]
    fn prune_drops_raw_points_but_keeps_rollups() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.write(&sample(120, 1.0)).unwrap();
        db.write(&sample(180, 2.0)).unwrap();
        // 49 h later: past raw retention (48 h), well inside rollup retention
        db.write(&sample(180 + 49 * 3600, 3.0)).unwrap();
        let points: i64 = db
            .conn
            .query_row("SELECT count(*) FROM points", [], |r| r.get(0))
            .unwrap();
        assert_eq!(points, 1);
        assert_eq!(rollup(&db, "rollup_1m").len(), 2);
    }

    fn proc_row(pid: u32, start: u64, cpu: f64) -> Value {
        json!({"pid": pid, "ppid": 1, "comm": "p", "state": "S", "threads": 2, "rss_bytes": 1000, "cpu_pct": cpu,
               "read_bps": 10, "fds": 3, "cmdline": "p --x", "user": "me", "start_time": start})
    }

    fn proc_sample(t: i64, rows: Vec<Value>) -> Value {
        json!({"type": "sample", "schema": 3, "t": t as f64, "time": "x",
               "processes": {"count": rows.len(), "top_cpu": [], "table": rows}})
    }

    fn count(db: &Db, table: &str) -> i64 {
        db.conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn reused_pid_with_a_new_start_time_is_a_separate_process() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.write(&proc_sample(100, vec![proc_row(7, 50, 1.0)])).unwrap();
        db.write(&proc_sample(110, vec![proc_row(7, 50, 1.0), proc_row(8, 60, 1.0)]))
            .unwrap();
        db.write(&proc_sample(120, vec![proc_row(7, 90, 5.0)])).unwrap();
        assert_eq!(count(&db, "procs"), 3);
        // the old instance keeps only its own two points; the pid's new owner starts clean
        let per_proc: Vec<(i64, i64)> = db
            .conn
            .prepare("SELECT p.start_time, count(*) FROM proc_points pp JOIN procs p ON p.id = pp.proc_id WHERE p.pid = 7 GROUP BY p.id ORDER BY p.start_time")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(per_proc, [(50, 2), (90, 1)]);
        let (first, last): (i64, i64) = db
            .conn
            .query_row(
                "SELECT first_t, last_t FROM procs WHERE pid = 7 AND start_time = 50",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((first, last), (100, 110));
    }

    #[test]
    fn proc_minutes_survive_a_restart_mid_minute() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.write(&proc_sample(120, vec![proc_row(7, 50, 10.0)])).unwrap();
        db.write(&proc_sample(130, vec![proc_row(7, 50, 30.0)])).unwrap();
        assert_eq!(count(&db, "proc_rollup_1m"), 0, "the minute is still open");
        db.flush().unwrap();
        drop(db);
        // the minute open at shutdown must be rebuilt from its points, not dropped
        let mut db = open(&dir);
        db.write(&proc_sample(140, vec![proc_row(7, 50, 20.0)])).unwrap();
        db.write(&proc_sample(180, vec![proc_row(7, 50, 0.0)])).unwrap();
        let (t, avg, max, rss, fds, read, write, n): (i64, f64, f64, f64, i64, f64, Option<f64>, i64) = db
            .conn
            .query_row(
                "SELECT t, cpu_avg, cpu_max, rss_avg, fds_max, read_bps_avg, write_bps_avg, count FROM proc_rollup_1m",
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            (t, avg, max, rss, fds, read, write, n),
            (120, 20.0, 30.0, 1000.0, 3, 10.0, None, 3)
        );
        assert_eq!(count(&db, "proc_points"), 4);
    }

    #[test]
    fn retention_removes_old_proc_points_rollups_and_procs() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.write(&proc_sample(120, vec![proc_row(7, 50, 1.0)])).unwrap();
        db.write(&proc_sample(180, vec![proc_row(7, 50, 1.0)])).unwrap();
        // 49 h later: past raw retention (48 h), inside the 7 days of rollups
        let later = 180 + 49 * 3600;
        db.write(&proc_sample(later, vec![proc_row(8, 60, 1.0)])).unwrap();
        assert_eq!(
            (
                count(&db, "proc_points"),
                count(&db, "proc_rollup_1m"),
                count(&db, "procs")
            ),
            (1, 2, 2)
        );
        // 8 days later: the first process is past every window
        db.write(&proc_sample(180 + 8 * 86400, vec![proc_row(8, 60, 1.0)]))
            .unwrap();
        assert_eq!(
            (
                count(&db, "proc_points"),
                count(&db, "proc_rollup_1m"),
                count(&db, "procs")
            ),
            (1, 1, 1)
        );
        assert_eq!(db.procs.len(), 1, "the in-memory map is bounded too");
    }

    /// A row as the collector hands it over on the sample that first reports the instance.
    fn first_seen(pid: u32, start: u64, ppid: u32, cgroup: &str) -> Value {
        let mut row = proc_row(pid, start, 1.0);
        row["ppid"] = ppid.into();
        row["cgroup"] = cgroup.into();
        row
    }

    /// (ppid, cgroup path) of the instance.
    fn origin(db: &Db, pid: u32, start: i64) -> (Option<i64>, Option<String>) {
        db.conn
            .query_row(
                "SELECT p.ppid, c.path FROM procs p LEFT JOIN cgroups c ON c.id = p.cgroup_id
                 WHERE p.pid = ?1 AND p.start_time = ?2",
                params![pid, start],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    }

    #[test]
    fn a_new_instance_keeps_the_cgroup_and_parent_it_was_first_seen_with() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.write(&proc_sample(
            100,
            vec![first_seen(7, 50, 300, "/system.slice/a.service")],
        ))
        .unwrap();
        // later samples carry no cgroup, and the parent may have exited and left the process to init
        let mut reparented = proc_row(7, 50, 1.0);
        reparented["ppid"] = 1.into();
        db.write(&proc_sample(110, vec![reparented])).unwrap();
        db.flush().unwrap();
        assert_eq!(
            origin(&db, 7, 50),
            (Some(300), Some("/system.slice/a.service".into())),
            "why it ran is answered by how it started"
        );
    }

    #[test]
    fn instances_in_the_same_cgroup_share_one_path_row() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let unit = "/user.slice/user-1000.slice/user@1000.service/app.slice/a.service";
        db.write(&proc_sample(
            100,
            vec![first_seen(7, 50, 1, unit), first_seen(8, 51, 7, unit)],
        ))
        .unwrap();
        db.write(&proc_sample(110, vec![first_seen(9, 52, 7, unit)])).unwrap();
        assert_eq!(
            count(&db, "cgroups"),
            1,
            "a path is stored once, however many processes ran in it"
        );
        let ids: i64 = db
            .conn
            .query_row("SELECT count(DISTINCT cgroup_id) FROM procs", [], |r| r.get(0))
            .unwrap();
        assert_eq!((count(&db, "procs"), ids), (3, 1));
    }

    #[test]
    fn retention_drops_paths_no_process_refers_to_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.write(&proc_sample(
            100,
            vec![
                first_seen(7, 50, 1, "/system.slice/gone.service"),
                first_seen(8, 51, 1, "/system.slice/shared.service"),
            ],
        ))
        .unwrap();
        let later = 100 + 2 * 86400;
        db.write(&proc_sample(
            later,
            vec![
                first_seen(9, 60, 1, "/system.slice/shared.service"),
                first_seen(10, 61, 1, "/system.slice/live.service"),
            ],
        ))
        .unwrap();
        // 8 days on: pids 7 and 8 are past the 7 days of process history, 9 and 10 are not
        db.write(&proc_sample(100 + 8 * 86400, vec![])).unwrap();
        let paths: Vec<String> = db
            .conn
            .prepare("SELECT path FROM cgroups ORDER BY path")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(paths, ["/system.slice/live.service", "/system.slice/shared.service"]);
        assert_eq!(origin(&db, 9, 60).1.as_deref(), Some("/system.slice/shared.service"));
    }

    /// `procs` as the release before cgroups were recorded created it.
    const OLD_PROCS: &str = "
        CREATE TABLE procs (
            id INTEGER PRIMARY KEY, pid INTEGER NOT NULL, start_time INTEGER NOT NULL, comm TEXT NOT NULL,
            cmdline TEXT, user TEXT, first_t INTEGER NOT NULL, last_t INTEGER NOT NULL,
            UNIQUE (pid, start_time));
        CREATE INDEX procs_comm ON procs (comm);
        CREATE INDEX procs_last ON procs (last_t);
        INSERT INTO procs (pid, start_time, comm, cmdline, user, first_t, last_t)
            VALUES (7, 50, 'old', 'old --x', 'me', 100, 200);";

    #[test]
    fn an_existing_database_is_migrated_in_place_keeping_its_rows() {
        let dir = tempfile::tempdir().unwrap();
        Connection::open(dir.path().join("h.db"))
            .unwrap()
            .execute_batch(OLD_PROCS)
            .unwrap();
        let mut db = open(&dir);
        let row: (String, i64, i64, Option<i64>, Option<i64>) = db
            .conn
            .query_row(
                "SELECT comm, first_t, last_t, ppid, cgroup_id FROM procs WHERE pid = 7",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(
            row,
            ("old".into(), 100, 200, None, None),
            "history recorded before the upgrade is kept, with nothing invented for it"
        );
        db.write(&proc_sample(300, vec![first_seen(8, 60, 1, "/init.scope")]))
            .unwrap();
        drop(db);
        // every start runs the migration; a second must change nothing and lose nothing
        let db = open(&dir);
        assert_eq!(count(&db, "procs"), 2);
        assert_eq!(origin(&db, 8, 60), (Some(1), Some("/init.scope".into())));
        let fresh_dir = tempfile::tempdir().unwrap();
        let shape = |db: &Db| -> Vec<(String, String)> {
            db.conn
                .prepare("SELECT name, type FROM pragma_table_info('procs')")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        assert_eq!(shape(&db), shape(&open(&fresh_dir)), "the app reads both the same way");
    }

    #[test]
    fn a_process_running_across_the_upgrade_gets_its_cgroup_from_the_first_sample_after_it() {
        let dir = tempfile::tempdir().unwrap();
        Connection::open(dir.path().join("h.db"))
            .unwrap()
            .execute_batch(OLD_PROCS)
            .unwrap();
        let mut db = open(&dir);
        // a restarted collector reports every running instance as first seen
        db.write(&proc_sample(
            300,
            vec![first_seen(7, 50, 1, "/system.slice/old.service")],
        ))
        .unwrap();
        assert_eq!(origin(&db, 7, 50), (Some(1), Some("/system.slice/old.service".into())));
        db.write(&proc_sample(310, vec![first_seen(7, 50, 99, "/elsewhere")]))
            .unwrap();
        db.flush().unwrap();
        assert_eq!(
            origin(&db, 7, 50),
            (Some(1), Some("/system.slice/old.service".into())),
            "a recorded origin is never overwritten"
        );
    }

    #[test]
    fn an_instance_whose_cgroup_could_not_be_read_is_stored_with_none() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.write(&proc_sample(100, vec![proc_row(7, 50, 1.0)])).unwrap();
        assert_eq!(origin(&db, 7, 50), (Some(1), None));
        assert_eq!(count(&db, "cgroups"), 0);
    }

    #[test]
    fn an_events_record_writes_its_events_resume_point_and_errors_together() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let rec = json!({"type": "events", "t": 100.0,
                         "events": [{"t": 90, "kind": "crash", "key": "c1", "boot_id": "b", "summary": "x crashed (SIGSEGV)",
                                     "data": {"pid": 7}}],
                         "state": {"cursor": "c1", "since_us": null},
                         "errors": {"events": "journal went away"}});
        db.write(&rec).unwrap();
        assert_eq!(count(&db, "events"), 1);
        assert_eq!(
            db.events_state().unwrap(),
            HashMap::from([("cursor".into(), "c1".into())])
        );
        let msg: String = db
            .conn
            .query_row("SELECT message FROM errors WHERE module = 'events'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(msg, "journal went away");
        assert_eq!(count(&db, "points"), 0, "an events record is not a sample");
    }

    #[test]
    fn an_alert_still_open_outlives_the_retention_of_events() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let alert = |key: &str, ended: Value| {
            json!({"t": 100, "kind": "alert", "key": key, "boot_id": null, "summary": "/ is almost full",
                   "data": {"ended": ended}})
        };
        let events = [alert("open", Value::Null), alert("closed", 200.into())];
        db.write(&json!({"type": "events", "t": 100.0, "events": events}))
            .unwrap();
        db.write(&json!({"type": "events", "t": 365.0 * 86400.0, "events": []}))
            .unwrap();
        let left = db.events("alert", 0).unwrap();
        assert_eq!(left.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(), ["open"]);
    }

    #[test]
    fn an_older_database_gains_the_new_tables_and_keeps_its_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "CREATE TABLE series (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE);
             INSERT INTO series (path) VALUES ('/cpu/total_pct');",
        )
        .unwrap();
        drop(old);
        let db = open(&dir);
        assert_eq!(count(&db, "series"), 1);
        for table in [
            "programs",
            "units",
            "execs",
            "exec_hourly",
            "conn_1m",
            "conn_hourly",
            "conn_owners",
        ] {
            assert_eq!(count(&db, table), 0, "{table}");
        }
    }

    #[test]
    fn conn_tables_of_a_development_build_are_made_anew() {
        let dir = tempfile::tempdir().unwrap();
        let old = Connection::open(dir.path().join("h.db")).unwrap();
        old.execute_batch(
            "CREATE TABLE remotes (id INTEGER PRIMARY KEY, addr TEXT NOT NULL UNIQUE);
             CREATE TABLE conn_1m (t INTEGER, remote_id INTEGER NOT NULL);
             CREATE TABLE conn_hourly (t INTEGER, remote_id INTEGER NOT NULL);
             INSERT INTO conn_1m VALUES (60, 1);",
        )
        .unwrap();
        drop(old);
        let mut db = open(&dir);
        db.write(&conns(3600, vec![conn(1, 10)])).unwrap();
        assert_eq!(stored(&db, "conn_1m"), [(3600, 1, 10, Some(10))]);
        assert_eq!(stored(&db, "conn_hourly"), [(3600, 1, 10, Some(10))]);
        let gone = "SELECT count(*) FROM sqlite_schema WHERE name = 'remotes'";
        assert_eq!(db.conn.query_row(gone, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }

    #[test]
    fn snapshot_row_does_not_carry_the_process_table() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.write(&proc_sample(100, vec![proc_row(7, 50, 1.0)])).unwrap();
        let data: String = db
            .conn
            .query_row("SELECT data FROM snapshots WHERE module = 'processes'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let v: Value = serde_json::from_str(&data).unwrap();
        assert!(v.get("table").is_none() && v["count"] == 1, "{data}");
        assert_eq!(count(&db, "procs"), 1, "the table still reached the history");
    }

    fn conn(remote: u32, rx: u64) -> Row {
        Row {
            owner: crate::conn_history::Owner {
                uid: Some(1000),
                unit: Some("web.scope".into()),
                program: Some(crate::conn_history::Program {
                    exe: "/opt/web".into(),
                    comm: "web".into(),
                }),
            },
            dir: schema::connections::Direction::Out,
            proto: schema::connections::Proto::Tcp,
            remote: Some(std::net::Ipv4Addr::from(remote).into()),
            port: 443,
            sum: crate::conn_history::Sum {
                count: 1,
                rx,
                rtt_min_us: (rx > 5).then_some(rx),
                ..Default::default()
            },
        }
    }

    fn conns(t: i64, rows: Vec<Row>) -> Value {
        json!({"type": "connections", "t": t, "rows": rows})
    }

    fn stored(db: &Db, table: &str) -> Vec<(i64, i64, i64, Option<i64>)> {
        db.conn
            .prepare(&format!("SELECT t, count, rx, rtt_min_us FROM {table} ORDER BY t"))
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn addresses(db: &Db) -> Vec<Vec<u8>> {
        db.conn
            .prepare("SELECT DISTINCT remote FROM conn_hourly ORDER BY remote")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn conn_minutes_add_up_in_their_hour_and_a_minute_written_twice_is_added_to() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.write(&conns(3600, vec![conn(1, 10)])).unwrap();
        drop(db);
        let mut db = open(&dir);
        db.write(&conns(3600, vec![conn(1, 3)])).unwrap();
        db.write(&conns(7140, vec![conn(1, 8)])).unwrap();
        assert_eq!(stored(&db, "conn_1m"), [(3600, 2, 13, Some(10)), (7140, 1, 8, Some(8))]);
        assert_eq!(stored(&db, "conn_hourly"), [(3600, 3, 21, Some(8))]);
        assert_eq!(addresses(&db), [vec![0, 0, 0, 1]]);
        for table in ["conn_owners", "units", "programs"] {
            assert_eq!(count(&db, table), 1, "{table}");
        }
        let nobody = Row {
            owner: Default::default(),
            remote: None,
            ..conn(1, 1)
        };
        db.write(&conns(7200, vec![nobody])).unwrap();
        let ids: (i64, i64, i64, Vec<u8>) = db
            .conn
            .query_row(
                "SELECT uid, unit_id, program_id, remote FROM conn_hourly JOIN conn_owners ON id = owner_id
                 WHERE t = 7200",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(ids, (-1, 0, 0, Vec::new()), "uid 0 would say root");
    }

    #[test]
    fn conn_history_expires_with_the_recording_off_and_takes_its_names_along() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let day = 86400;
        db.write(&conns(10 * day, vec![conn(1, 1)])).unwrap();
        db.write(&conns(12 * day, vec![conn(2, 1)])).unwrap();
        db.conn
            .execute_batch(
                "INSERT INTO programs (id, exe, comm) VALUES (77, '/bin/run', 'run');
                 INSERT INTO exec_hourly VALUES (0, 0, 77, 0, 0, 1, 0, 0, 0);",
            )
            .unwrap();
        db.write(&sample(13 * day + 60, 1.0)).unwrap();
        assert_eq!(
            (count(&db, "conn_1m"), count(&db, "conn_hourly")),
            (0, 2),
            "minutes for a day"
        );
        db.write(&sample(17 * day + 3600, 1.0)).unwrap();
        assert_eq!(
            (count(&db, "conn_hourly"), addresses(&db)),
            (1, vec![vec![0, 0, 0, 2]]),
            "hours for 7 days"
        );
        db.write(&sample(30 * day, 1.0)).unwrap();
        for table in ["conn_hourly", "conn_owners", "units"] {
            assert_eq!(count(&db, table), 0, "{table}");
        }
        let left: String = db
            .conn
            .query_row("SELECT comm FROM programs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, "run", "still in use by the program history");
    }

    #[test]
    fn conn_history_stays_under_its_limit_however_fast_it_comes() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.keep_connections(Connections {
            max_mb: 4,
            ..Default::default()
        });
        let max = 4 * 1024 * 1024;
        let on_disk = || {
            let len = |f| std::fs::metadata(dir.path().join(f)).unwrap().len();
            (len("h.db"), len("h.db-wal"))
        };
        for minute in 0..300 {
            let rows = (0..2000).map(|n| conn(minute * 2000 + n, 1)).collect();
            db.write(&conns(86400 + i64::from(minute) * 60, rows)).unwrap();
            let size: i64 = db.conn.query_row(CONNECTIONS_STORED, [], |r| r.get(0)).unwrap();
            assert!(size <= max, "{size} bytes after minute {minute}");
        }
        let newest = stored(&db, "conn_1m").last().unwrap().0;
        assert_eq!(newest, 86400 + 299 * 60, "the oldest go first");
        let (file, wal) = on_disk();
        assert!(file < 2 * max as u64, "{file} bytes: pages set free are used again");
        assert!(wal < WAL_LIMIT as u64, "{wal} bytes of write-ahead log");
    }

    #[test]
    fn conn_history_that_cannot_be_pruned_costs_no_sample() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.conn.execute_batch("DROP TABLE conn_hourly").unwrap();
        db.write(&sample(86400, 1.0)).unwrap();
        assert!(db.write(&conns(86400, vec![conn(1, 1)])).is_err());
        db.write(&sample(90000, 1.0)).unwrap();
        assert_eq!(count(&db, "points"), 2);
    }

    #[test]
    fn conn_history_deleted_for_a_range_leaves_nothing_of_it_on_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let day = 86400;
        // an address whose bytes nothing else in the file would hold by chance
        let addr = |n: u8| [203, 0, 113, n];
        let row = |n, rx| conn(u32::from_be_bytes(addr(n)), rx);
        // the first of these hours has lost its minutes to age by the time the others are written
        for (t, remote) in [(0, 1), (day * 2, 2), (day * 2 + 1800, 3), (day * 2 + 3600, 4)] {
            db.write(&conns(t, vec![row(remote, 9), row(200, 1)])).unwrap();
        }
        let mut db = {
            drop(db);
            open(&dir)
        };
        let on_disk = |n: u8| {
            ["h.db", "h.db-wal"].iter().any(|f| {
                let bytes = std::fs::read(dir.path().join(f)).unwrap_or_default();
                bytes.windows(4).any(|w| w == addr(n))
            })
        };
        assert!(on_disk(3));
        db.delete_connections(Some(day * 2 + 1800), Some(day * 2 + 3600))
            .unwrap();
        assert_eq!(addresses(&db), [1, 2, 4, 200].map(addr));
        assert!(!on_disk(3), "nor in free pages or the log");
        let half: Vec<_> = stored(&db, "conn_hourly")
            .into_iter()
            .filter(|r| r.0 == day * 2)
            .collect();
        assert_eq!(half.iter().map(|r| r.2).sum::<i64>(), 10, "the half hour that stays");

        db.delete_connections(None, Some(1)).unwrap();
        assert_eq!(addresses(&db).len(), 3, "an hour whose minutes are gone goes whole");
        db.delete_connections(None, None).unwrap();
        for table in ["conn_1m", "conn_hourly", "conn_owners", "units", "programs"] {
            assert_eq!(count(&db, table), 0, "{table}");
        }
    }
}
