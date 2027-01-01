mod erase;
mod programs;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use schema::db::{ADDED_COLUMNS, AFTER_ADDED, CONNECTIONS_STORED, SCHEMA};
use schema::history::{self, History, Kept};
use schema::processes::Process;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use schema::series::{escape, flatten};
use store::{Ids, KINDS, Kind, Reader, Readings};

use crate::config::{Connections, Retention};
use crate::conn_history::Row;
use crate::events::{Event, crash_summary};
use crate::execs::Batch;

pub use erase::{Eraser, Forget};
pub use programs::Status as ProgramStatus;

const ENVELOPE: [&str; 5] = ["type", "schema", "t", "time", "errors"];

#[derive(Debug, Clone, Copy)]
struct Acc {
    min: f64,
    max: f64,
    sum: f64,
    count: f64,
}

impl Acc {
    fn new(v: f64, weight: f64) -> Self {
        Self {
            min: v,
            max: v,
            sum: v * weight,
            count: weight,
        }
    }

    fn add(&mut self, v: f64, weight: f64) {
        self.min = self.min.min(v);
        self.max = self.max.max(v);
        self.sum += v * weight;
        self.count += weight;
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
    read_n: f64,
    write_sum: f64,
    write_n: f64,
    count: f64,
}

impl ProcAcc {
    fn new(p: ProcPoint, weight: f64) -> Self {
        let mut a = Self {
            cpu_sum: 0.0,
            cpu_max: p.cpu_pct,
            rss_sum: 0.0,
            rss_max: p.rss_bytes,
            threads_max: p.threads,
            fds_max: None,
            read_sum: 0.0,
            read_n: 0.0,
            write_sum: 0.0,
            write_n: 0.0,
            count: 0.0,
        };
        a.add(p, weight);
        a
    }

    fn add(&mut self, p: ProcPoint, weight: f64) {
        self.cpu_sum += p.cpu_pct * weight;
        self.cpu_max = self.cpu_max.max(p.cpu_pct);
        self.rss_sum += p.rss_bytes as f64 * weight;
        self.rss_max = self.rss_max.max(p.rss_bytes);
        self.threads_max = self.threads_max.max(p.threads);
        self.fds_max = self.fds_max.max(p.fds);
        if let Some(r) = p.read_bps {
            self.read_sum += r * weight;
            self.read_n += weight;
        }
        if let Some(w) = p.write_bps {
            self.write_sum += w * weight;
            self.write_n += weight;
        }
        self.count += weight;
    }
}

/// A module's usual seconds between two readings and the longest, where a battery makes them differ.
type Steps = HashMap<String, (f64, f64)>;

fn steps_of(meta: &Value) -> Steps {
    let modules = meta["modules"].as_object().into_iter().flatten();
    modules
        .filter_map(|(name, m)| {
            let steps = (m["interval_s"].as_f64()?, m["battery_interval_s"].as_f64()?);
            Some((name.clone(), steps))
        })
        .collect()
}

/// How many usual readings one stands for, or busy times, which are read more often, would weigh too much in averages.
fn weight(steps: &Steps, module: &str, since: i64) -> f64 {
    steps.get(module).map_or(1.0, |(usual, longest)| {
        (since as f64 / usual).clamp(1.0, longest / usual)
    })
}

/// Readings not yet in the database.
#[derive(Default)]
struct Held {
    points: Vec<(i64, i64, f64)>,
    proc_points: Vec<(i64, i64, ProcPoint)>,
    seen: BTreeMap<i64, i64>,
    scan: Option<Vec<(i64, i64)>>,
    origins: Vec<(i64, u32, Option<String>)>,
    /// By id, with the time each was first seen.
    new_procs: Vec<(i64, i64, Process)>,
    snapshots: Vec<(String, i64, String)>,
    errors: Vec<(i64, String, String)>,
}

impl Held {
    fn bytes(&self) -> usize {
        size_of_val(&self.points[..])
            + size_of_val(&self.proc_points[..])
            + self.seen.len() * size_of::<(i64, i64)>() * 2
            + self.snapshots.iter().map(|(_, _, data)| data.len()).sum::<usize>()
            + self.errors.iter().map(|(_, _, message)| message.len()).sum::<usize>()
            + size_of_val(&self.new_procs[..])
            + self.new_procs.iter().map(|(_, _, p)| p.cmdline.len()).sum::<usize>()
    }
}

pub struct Db {
    conn: Connection,
    retention: Retention,
    snapshot_modules: HashSet<String>,
    /// Path to (id, last_t); only those of the last hour, as containers and VPNs come and go under new names.
    series: HashMap<String, (i64, i64)>,
    steps: Steps,
    /// Open 1-minute buckets by (series id, bucket start).
    minute: HashMap<(i64, i64), Acc>,
    /// (pid, start time) to (id, last_t); only processes seen within raw retention are kept.
    procs: HashMap<(i64, i64), (i64, i64)>,
    next_proc: i64,
    /// Processes from before this start, whose parent may not be recorded yet.
    without_origin: HashSet<i64>,
    /// The processes of the last scan written; `procs.last_t` waits until one is gone, as it is a page a process.
    alive: Vec<(i64, i64)>,
    /// Open 1-minute process buckets by (proc id, bucket start).
    proc_minute: HashMap<(i64, i64), ProcAcc>,
    held: Held,
    /// The minute of the newest sample.
    current: i64,
    last_prune: i64,
    connections: Connections,
    last_connections_prune: i64,
    connection_rows_since: usize,
    upkeep: Upkeep,
    /// The disk is nearly full, so samples only go to `quarters`.
    reduced: bool,
    /// What `reduced` recording has not written yet, by (series id, quarter start).
    quarters: Open<Acc>,
    /// The time of the newest sample taken in, whether as itself or only in its quarter.
    newest: i64,
    disk: Box<dyn Fn() -> Result<Disk> + Send>,
    room: Disk,
    sizes: Sizes,
    status: Arc<Status>,
    erasure: erase::Erasure,
    programs: programs::Programs,
}

#[derive(Debug, Clone, Copy)]
struct Disk {
    total: u64,
    free: u64,
}

fn disk_of(dir: &Path) -> Result<Disk> {
    let disk = rustix::fs::statvfs(dir)?;
    anyhow::ensure!(
        disk.f_blocks > 0,
        "{} does not say how large its disk is",
        dir.display()
    );
    Ok(Disk {
        total: disk.f_blocks * disk.f_frsize,
        free: disk.f_bavail * disk.f_frsize,
    })
}

/// What `meta` says of the history, kept apart from the database, which a long step can hold.
#[derive(Default)]
pub struct Status(Mutex<(Option<History>, bool)>);

impl Status {
    fn set(&self, new: History) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = (Some(new), true);
    }

    pub fn latest(&self) -> Option<History> {
        let mut now = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        now.1 = false;
        now.0.clone()
    }

    pub fn changed(&self) -> Option<History> {
        let changed = self.0.lock().unwrap_or_else(PoisonError::into_inner).1;
        changed.then(|| self.latest()).flatten()
    }
}

/// `t` is when the bytes were last counted.
#[derive(Default, Serialize, Deserialize)]
struct Sizes {
    t: Option<i64>,
    kinds: BTreeMap<String, Kept>,
}

#[derive(Default)]
struct Upkeep {
    unread_dropped: bool,
    converted: bool,
    read_ahead: ReadAhead,
    trimming: bool,
    measuring: Measuring,
    pack: Trouble,
    programs: Trouble,
    convert: Trouble,
    trim: Trouble,
    give_back: Trouble,
    measure: Trouble,
}

#[derive(Default)]
struct Measuring {
    done_at: Option<i64>,
    next: usize,
    bytes_too: bool,
}

/// How far the database has been read before its `VACUUM`: the last table or index done, and the rows of the next.
#[derive(Default)]
struct ReadAhead {
    done: String,
    rows: i64,
}

#[derive(Default)]
struct Trouble {
    retry: Option<Instant>,
    said: Option<String>,
}

impl Trouble {
    fn attempt(&mut self, what: &str, work: impl FnOnce() -> Result<Option<Duration>>) -> Option<Duration> {
        if self.retry.is_some_and(|at| Instant::now() < at) {
            return None;
        }
        self.retry = None;
        match work() {
            Ok(pause) => pause,
            Err(e) => {
                let said = Some(format!("db: {what}: {e:#}"));
                if said != self.said {
                    eprintln!("{}", said.as_deref().unwrap_or_default());
                    self.said = said;
                }
                self.retry = Some(Instant::now() + RETRY);
                None
            }
        }
    }
}

const WAL_LIMIT: i64 = 64 * 1024 * 1024;
// four times SQLite's own, which writes a seventh less; more saves little and leaves a larger file
const WAL_PAGES: i64 = 4_000;
const HELD_MAX: usize = 8 * 1024 * 1024;
const PACK_EVERY: Duration = Duration::from_secs(1);
const CONVERT_EVERY: Duration = Duration::from_millis(50);
const READ_FOR: Duration = Duration::from_millis(100);
const PROGRAMS_EVERY: Duration = Duration::from_secs(2);
const SOON: Duration = Duration::from_secs(5);
const RETRY: Duration = Duration::from_secs(600);
const LOW_DISK: u64 = 256_000_000;
const FREE_PAGES: u64 = 2048;
const LOW_FREE: u64 = 2 << 30;
const HOUR: i64 = 3600;
const QUARTER: i64 = 900;
const DETAIL_KEPT_S: i64 = 6 * HOUR;
// counting bytes reads the whole database, which a hard disk takes seconds for
const COUNT_EVERY_S: i64 = 6 * HOUR;
const REDUCED: &str = "history/reduced";
pub const QUIET: &str = "quiet";
const COUNTED_TO: &str = "history/counted_to";
const SIZES: &str = "history/sizes";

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
        // only takes hold in a new database; an old one gets it once it is converted
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        // crash evidence lives in the crash log; the database may lose its last commits on power loss
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // a large delete can fill hundreds of MB of WAL, which SQLite otherwise never gives back
        conn.pragma_update(None, "journal_size_limit", WAL_LIMIT)?;
        conn.pragma_update(None, "wal_autocheckpoint", WAL_PAGES)?;
        // a page split leaves copies a later delete could not reach; "fast" wipes them only where the page is written anyway
        conn.pragma_update(None, "secure_delete", "fast")?;
        migrate(&mut conn).context("updating the database schema")?;
        settle_alive(&mut conn)?;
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
        let counted_to: i64 = saved(&conn, COUNTED_TO)?.unwrap_or(i64::MIN);
        let reduced = saved::<bool>(&conn, REDUCED)?.unwrap_or_default();
        let sizes = saved(&conn, SIZES)?.unwrap_or_default();
        let erasure = erase::Erasure::saved(&conn)?;
        let (minute, proc_minute) = reopen_minutes(&conn, counted_to)?;
        let tx = conn.transaction()?;
        let last = Reader::default().last(&tx, Kind::Points)?;
        drop(tx);
        let next_proc = conn.query_row("SELECT coalesce(max(id), 0) + 1 FROM procs", [], |r| r.get(0))?;
        let dir = path.parent().unwrap_or(Path::new(".")).to_owned();
        let disk = Box::new(move || disk_of(&dir));
        let db = Self {
            conn,
            retention,
            snapshot_modules,
            series: HashMap::new(),
            steps: Steps::new(),
            minute,
            without_origin: procs.values().map(|(id, _)| *id).collect(),
            procs,
            next_proc,
            alive: Vec::new(),
            proc_minute,
            held: Held::default(),
            current: i64::MIN,
            last_prune: 0,
            connections: Connections::default(),
            last_connections_prune: 0,
            connection_rows_since: 0,
            upkeep: Upkeep::default(),
            reduced,
            quarters: HashMap::new(),
            newest: last.map_or(counted_to, |t| t.max(counted_to)),
            room: disk().unwrap_or(Disk {
                total: u64::MAX,
                free: u64::MAX,
            }),
            disk,
            sizes,
            status: Arc::default(),
            erasure,
            programs: programs::Programs::default(),
        };
        db.report()?;
        Ok(db)
    }

    pub fn keep_connections(&mut self, limits: Connections) {
        self.connections = limits;
    }

    pub fn newest(&self) -> Option<i64> {
        Some(self.newest).filter(|t| *t != i64::MIN)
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

    /// Not only against a kill: the answer to the user promises it, so a power cut must not take it back.
    pub fn keep_quiet(&self, list: &impl Serialize) -> Result<()> {
        self.conn.pragma_update(None, "synchronous", "FULL")?;
        let kept = save(&self.conn, QUIET, list);
        self.conn.pragma_update(None, "synchronous", "NORMAL")?;
        kept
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
        let newest = self.newest;
        if newest == i64::MIN {
            return Ok(());
        }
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
        self.programs.now = Some(t);
        if record["type"] == "sample" {
            self.hold(t, record)?;
            return self.prune_if_due(t);
        }
        let tx = self.conn.transaction()?;
        match record["type"].as_str() {
            Some("meta") => {
                self.steps = steps_of(record);
                tx.execute(
                    "INSERT OR REPLACE INTO meta (t, data) VALUES (?1, ?2)",
                    params![t, record.to_string()],
                )?;
            }
            Some("events") if record.get("forgot").is_some() => {
                tx.commit()?;
                self.erasure.forgot(&record["forgot"]);
                return Ok(());
            }
            Some("events") => write_events(&tx, t, record, |e| self.erasure.took(e))?,
            Some("connections") if self.reduced || self.erasure.took_minute(t) => {}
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
        prune(&tx, &self.retention, t, &self.alive)?;
        tx.commit()?;
        let raw = t - i64::from(self.retention.raw_hours) * 3600;
        self.procs.retain(|_, (_, last)| *last >= raw);
        self.series.retain(|_, (_, last)| *last >= t - 3600);
        self.series.shrink_to_fit();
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
        let minute = t - t.rem_euclid(60);
        // between two minutes, so that none is recorded in both ways; a failure here must not cost the sample
        let watched = match self.current == minute {
            true => Ok(()),
            false => self.watch_disk(),
        };
        if self.reduced {
            return watched.and(self.hold_quarters(t, &points));
        }
        self.newest = self.newest.max(t);
        let table = match record["processes"].get("table") {
            Some(table) => Vec::<Process>::deserialize(table)?,
            None => Vec::new(),
        };
        self.add_series(t, &points)?;
        self.add_procs(t, &table)?;

        for (path, v) in points {
            let (id, last) = self.series.get_mut(&path).expect("added above");
            let since = t - std::mem::replace(last, t);
            let weight = weight(&self.steps, path.split('/').nth(1).unwrap_or_default(), since);
            let id = *id;
            self.held.points.push((id, t, v));
            add_point(&mut self.minute, id, t, 60, v, weight);
        }
        let mut scan = Vec::with_capacity(table.len());
        for r in table {
            let (id, last) = self.procs.get_mut(&proc_key(&r)).expect("added above");
            let weight = weight(&self.steps, "processes", t - std::mem::replace(last, t));
            let p = ProcPoint {
                cpu_pct: r.cpu_pct,
                rss_bytes: r.rss_bytes as i64,
                threads: r.threads as i64,
                fds: r.fds.map(|f| f as i64),
                read_bps: r.read_bps.map(|v| v as f64),
                write_bps: r.write_bps.map(|v| v as f64),
            };
            self.held.proc_points.push((*id, t, p));
            add_proc_point(&mut self.proc_minute, *id, t, p, weight);
            self.held.seen.insert(*id, t);
            scan.push((*id, t));
            if self.without_origin.remove(id) || r.cgroup.is_some() {
                self.held.origins.push((*id, r.ppid, r.cgroup));
            }
        }
        if record["processes"].get("table").is_some() {
            self.held.scan = Some(scan);
        }
        for (name, value) in fields.iter().filter(|(k, _)| self.snapshot_modules.contains(*k)) {
            self.held.snapshots.push((name.clone(), t, snapshot_json(name, value)));
        }
        for (module, message) in errors_of(record) {
            self.held.errors.push((t, module.into(), message.into()));
        }

        if std::mem::replace(&mut self.current, minute) != minute || self.held.bytes() > HELD_MAX {
            self.flush()?;
        }
        watched
    }

    fn hold_quarters(&mut self, t: i64, points: &[(String, f64)]) -> Result<()> {
        let before = std::mem::replace(&mut self.current, t - t.rem_euclid(60));
        let written = match before.div_euclid(QUARTER) == t.div_euclid(QUARTER) {
            true => Ok(()),
            false => self.write_quarters(true),
        };
        self.add_series(t, points)?;
        for (path, v) in points {
            let (id, last) = self.series.get_mut(path).expect("added above");
            let since = t - std::mem::replace(last, t);
            let weight = weight(&self.steps, path.split('/').nth(1).unwrap_or_default(), since);
            add_point(&mut self.quarters, *id, t, QUARTER, *v, weight);
        }
        self.newest = self.newest.max(t);
        written
    }

    /// Adds what is held to the quarters stored, and notes up to where samples are counted, as no reading says so.
    fn write_quarters(&mut self, reduced: bool) -> Result<()> {
        if self.quarters.is_empty() && reduced {
            return Ok(());
        }
        let written = (|| {
            let tx = self.conn.transaction()?;
            store::add_quarters(&tx, rolled(Kind::Quarter, &self.quarters, i64::MAX))?;
            save(&tx, COUNTED_TO, &self.newest)?;
            save(&tx, REDUCED, &reduced)?;
            Ok(tx.commit()?)
        })();
        let full = self.quarters.len() * size_of::<((i64, i64), Acc)>() > HELD_MAX;
        if written.is_ok() || full {
            self.quarters = HashMap::new();
        }
        if full {
            written.context("readings dropped")
        } else {
            written
        }
    }

    fn watch_disk(&mut self) -> Result<()> {
        if let Ok(room) = (self.disk)() {
            self.room = room;
        }
        let low = LOW_FREE.min(self.room.total / 20);
        let enough = low / 4 * 5;
        if !self.reduced && self.room.free < low {
            // every minute is closed, as from here on only quarters are added to
            let current = std::mem::replace(&mut self.current, i64::MAX);
            let flushed = self.flush();
            self.current = current;
            flushed?;
            let tx = self.conn.transaction()?;
            save(&tx, COUNTED_TO, &self.newest)?;
            save(&tx, REDUCED, &true)?;
            tx.commit()?;
            self.reduced = true;
            eprintln!(
                "db: the disk is nearly full ({} MB free); until {} MB are free, only 15-minute averages, \
                 events and alerts are recorded",
                self.room.free / 1_000_000,
                enough / 1_000_000
            );
        } else if self.reduced && self.room.free >= enough {
            self.write_quarters(false)?;
            self.reduced = false;
            eprintln!(
                "db: {} MB are free again; everything is recorded",
                self.room.free / 1_000_000
            );
        } else {
            return Ok(());
        }
        self.report()
    }

    fn add_series(&mut self, t: i64, points: &[(String, f64)]) -> Result<()> {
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
            let (find, insert) = (
                "SELECT id FROM series WHERE path = ?1",
                "INSERT INTO series (path) VALUES (?1)",
            );
            added.push((path.clone(), (intern(&tx, find, insert, [path])?, t)));
        }
        tx.commit()?;
        self.erasure.uses_series(added.iter().map(|(_, (id, _))| *id));
        self.series.extend(added);
        Ok(())
    }

    /// Gives each new process its id; the row waits for the readings, as it changes a page in each index.
    fn add_procs(&mut self, t: i64, table: &[Process]) -> Result<()> {
        for r in table {
            let key = proc_key(r);
            if self.procs.contains_key(&key) {
                continue;
            }
            // one last seen too long ago to be in the map
            let known = self
                .conn
                .prepare_cached("SELECT id FROM procs WHERE pid = ?1 AND start_time = ?2")?
                .query_row([key.0, key.1], |row| row.get(0))
                .optional()?;
            let id = known.unwrap_or(self.next_proc);
            self.erasure.uses_proc(id);
            if known.is_some() {
                self.without_origin.insert(id);
            } else {
                self.next_proc += 1;
                self.held.new_procs.push((id, t, r.clone()));
            }
            self.procs.insert(key, (id, t));
        }
        Ok(())
    }

    /// Writes what is held in one transaction; what cannot be written is kept for the next try, up to `HELD_MAX`.
    pub fn flush(&mut self) -> Result<()> {
        let hours = self.write_hours();
        self.write_samples().and(hours)
    }

    fn write_samples(&mut self) -> Result<()> {
        if self.reduced {
            return self.write_quarters(true);
        }
        let written = self.write_held();
        let full = self.held.bytes() > HELD_MAX;
        if written.is_ok() || full {
            let mut held = std::mem::take(&mut self.held);
            if written.is_ok() {
                self.alive = held.scan.take().unwrap_or(std::mem::take(&mut self.alive));
            } else {
                // a process that got no row is new again at the next scan, and leaves nothing under the id it had
                let lost: HashSet<i64> = held.new_procs.iter().map(|(id, _, _)| *id).collect();
                self.procs.retain(|_, (id, _)| !lost.contains(id));
                self.proc_minute.retain(|(id, _), _| !lost.contains(id));
            }
            self.minute.retain(|(_, t), _| *t >= self.current);
            self.proc_minute.retain(|(_, t), _| *t >= self.current);
            shrink(&mut self.minute);
            shrink(&mut self.proc_minute);
            if !full {
                self.held.points.reserve(held.points.len());
                self.held.proc_points.reserve(held.proc_points.len());
            }
        }
        if full {
            written.context("readings dropped")
        } else {
            written
        }
    }

    fn write_held(&mut self) -> Result<()> {
        let nothing = self.held.points.is_empty() && self.held.snapshots.is_empty() && self.held.errors.is_empty();
        let ends = |t: i64| t < self.current;
        if nothing && !self.minute.keys().any(|k| ends(k.1)) && !self.proc_minute.keys().any(|k| ends(k.1)) {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        write_points(&tx, &self.held)?;
        insert_procs(&tx, &self.held.new_procs)?;
        write_procs(&tx, &self.held, &self.alive)?;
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

    fn step(&mut self) -> Option<Duration> {
        let started = Instant::now();
        let mut upkeep = std::mem::take(&mut self.upkeep);
        let pause = upkeep
            .pack
            .attempt("packing the last hour", || self.pack_some())
            .or_else(|| {
                upkeep
                    .programs
                    .attempt("keeping the programs that started within their limit", || {
                        self.trim_programs()
                    })
            })
            .or_else(|| {
                let (unread_dropped, converted) = (&mut upkeep.unread_dropped, &mut upkeep.converted);
                let read_ahead = &mut upkeep.read_ahead;
                upkeep
                    .convert
                    .attempt("packing the history from before this version", || {
                        self.convert_some(unread_dropped, converted, read_ahead)
                    })
            })
            .or_else(|| {
                let (trimming, measuring) = (&mut upkeep.trimming, &mut upkeep.measuring);
                upkeep.trim.attempt("keeping the history within its limit", || {
                    self.trim_some(trimming, measuring)
                })
            });
        // before its VACUUM a database has no free pages to give and is about to change its size
        let pause = pause.or_else(|| {
            let (give_back, measure) = (&mut upkeep.give_back, &mut upkeep.measure);
            let measuring = &mut upkeep.measuring;
            upkeep.converted.then_some(())?;
            give_back
                .attempt("giving space back", || self.give_back_some())
                .or_else(|| measure.attempt("measuring the history", || self.measure_some(measuring)))
        });
        self.upkeep = upkeep;
        // one part work to nineteen parts rest, which a slow machine gets as well
        pause.map(|pause| pause.max(started.elapsed() * 19))
    }

    fn pack_some(&mut self) -> Result<Option<Duration>> {
        let more = self.current != i64::MIN && store::pack_step(&mut self.conn, self.current, store::ROWS_A_STEP)?;
        Ok(more.then_some(PACK_EVERY))
    }

    fn convert_some(
        &mut self,
        unread_dropped: &mut bool,
        converted: &mut bool,
        read_ahead: &mut ReadAhead,
    ) -> Result<Option<Duration>> {
        if *converted {
            return Ok(None);
        }
        if !*unread_dropped {
            *unread_dropped = !self.drop_unread_snapshots()?;
        } else if store::converting(&self.conn)? {
            self.room_for(self.step_needs()?)?;
            let (retention, now) = (self.retention.clone(), crate::daemon::unix_now() as i64);
            store::convert_step(&mut self.conn, |kind| kept_from(&retention, kind, now))?;
        } else {
            *converted = self.shrink(read_ahead)?;
        }
        Ok(Some(CONVERT_EVERY))
    }

    /// Blocks go into the database's free pages, of which a nearly full disk may have the only room left.
    fn step_needs(&self) -> Result<u64> {
        let free = self.pages("freelist_count")? * self.pages("page_size")?;
        // the write-ahead log cannot use them
        Ok(LOW_DISK.saturating_sub(free).max(WAL_LIMIT as u64))
    }

    fn room_for(&self, bytes: u64) -> Result<()> {
        let free = (self.disk)()?.free;
        anyhow::ensure!(
            free >= bytes,
            "waiting for {} MB of free disk space; there are {} MB. Nothing is lost, it goes on by itself",
            bytes / 1_000_000,
            free / 1_000_000
        );
        Ok(())
    }

    fn drop_unread_snapshots(&mut self) -> Result<bool> {
        let modules: Vec<String> = self
            .conn
            .prepare("SELECT DISTINCT module FROM snapshots")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let Some(module) = modules.iter().find(|m| !self.snapshot_modules.contains(*m)) else {
            return Ok(false);
        };
        self.conn.execute(
            "DELETE FROM snapshots WHERE module = ?1 AND t <= coalesce(
               (SELECT t FROM snapshots WHERE module = ?1 ORDER BY t LIMIT 1 OFFSET 500), ?2)",
            params![module, i64::MAX],
        )?;
        Ok(true)
    }

    fn pages(&self, pragma: &str) -> Result<u64> {
        Ok(self
            .conn
            .query_row(&format!("PRAGMA {pragma}"), [], |r| r.get::<_, i64>(0))? as u64)
    }

    /// Reads on from where the last step ended, so that the pages wait in memory; false once there is no more.
    fn read_some(&self, at: &mut ReadAhead) -> Result<bool> {
        let next = "SELECT name, type FROM sqlite_schema WHERE rootpage > 0 AND name > ?1 ORDER BY name LIMIT 1";
        let next: Option<(String, String)> = self
            .conn
            .query_row(next, [&at.done], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((name, of)) = next else {
            return Ok(false);
        };
        // dbstat leaves out the last page of a long value, which an index does not have
        let rows = match of.as_str() {
            "table" => format!("SELECT * FROM \"{name}\" NOT INDEXED"),
            _ => format!("SELECT pageno FROM dbstat WHERE name = '{name}'"),
        };
        let started = Instant::now();
        let mut until = None;
        let mut read = self.conn.prepare(&format!("{rows} LIMIT -1 OFFSET ?1"))?;
        let mut read = read.query([at.rows])?;
        while read.next()?.is_some() {
            at.rows += 1;
            // no shorter than it took to get here, or a long table would never end
            let until = until.get_or_insert_with(|| Instant::now() + READ_FOR.max(started.elapsed()));
            if Instant::now() >= *until {
                return Ok(true);
            }
        }
        *at = ReadAhead { done: name, rows: 0 };
        Ok(true)
    }

    /// Rewrites a database from before blocks without its free pages, and so that later ones can go too; true once done.
    fn shrink(&mut self, read_ahead: &mut ReadAhead) -> Result<bool> {
        const INCREMENTAL: u64 = 2;
        if self.pages("auto_vacuum")? == INCREMENTAL {
            return Ok(true);
        }
        let used = (self.pages("page_count")? - self.pages("freelist_count")?) * self.pages("page_size")?;
        // once in a temporary file and once in the write-ahead log
        self.room_for(LOW_DISK + used * 2)?;
        if !self.rewrite(read_ahead)? {
            return Ok(false);
        }
        // an app reading at this moment puts this off until the log is next reused, which is no failure
        let _ = self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        eprintln!("db: history is packed; it takes {} MB", used / 1_000_000);
        Ok(true)
    }

    /// Reads ahead a little, or once all is read copies the database without its free pages; true once that is done.
    fn rewrite(&mut self, read_ahead: &mut ReadAhead) -> Result<bool> {
        // no sample is written during the VACUUM, so it must not wait for a disk; what fails to read fails it too, or slows it
        if let Ok(true) = self.read_some(read_ahead) {
            return Ok(false);
        }
        *read_ahead = ReadAhead::default();
        self.conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        self.conn.execute_batch("VACUUM")?;
        Ok(true)
    }

    fn used(&self) -> Result<u64> {
        Ok((self.pages("page_count")? - self.pages("freelist_count")?) * self.pages("page_size")?)
    }

    fn limit(&self) -> u64 {
        self.retention.limit(self.room.total)
    }

    /// Removes one span or hour once the history is over its limit, then on until it is a little below.
    fn trim_some(&mut self, trimming: &mut bool, measuring: &mut Measuring) -> Result<Option<Duration>> {
        if self.current == i64::MIN || store::converting(&self.conn)? {
            return Ok(None);
        }
        let (used, limit) = (self.used()?, self.limit());
        if used <= limit && !*trimming {
            return Ok(None);
        }
        if used > limit / 100 * 95 && self.drop_oldest()? {
            *trimming = true;
            return Ok(Some(CONVERT_EVERY));
        }
        if std::mem::take(trimming) {
            *measuring = Measuring::default();
            self.sizes.t = None;
        }
        anyhow::ensure!(
            used <= limit,
            "at {} MB with nothing left to remove but the last hours, alerts and crashes",
            limit >> 20
        );
        Ok(None)
    }

    /// The most detailed and oldest first; the newest detail goes only once nothing coarser is left.
    fn drop_oldest(&mut self) -> Result<bool> {
        let ended = self.current - HOUR;
        let detail = [Kind::Points, Kind::ProcPoints];
        Ok(self.drop_programs(self.current - DETAIL_KEPT_S)?
            || self.drop_span(&detail, self.current - DETAIL_KEPT_S)?
            || self.drop_span(&[Kind::ProcMinute, Kind::Minute], ended)?
            || self.drop_connections(ended)?
            || self.drop_hour(ended)?
            || self.drop_routine_events(ended)?
            || self.drop_span(&[Kind::Quarter], ended)?
            || self.drop_span(&detail, ended)?
            || self.drop_programs(ended)?)
    }

    fn drop_span(&mut self, kinds: &[Kind], ended: i64) -> Result<bool> {
        let tx = self.conn.transaction()?;
        let mut end = i64::MAX;
        for kind in kinds {
            end = end.min(store::oldest_span(&tx, *kind)?.map_or(i64::MAX, |span| span.1));
        }
        if end > ended {
            return Ok(false);
        }
        for kind in kinds {
            store::prune(&tx, *kind, end)?;
        }
        if kinds.contains(&Kind::Points) {
            prune_samples(&tx, end)?;
        }
        let mut procs_from = ended;
        for kind in [Kind::ProcPoints, Kind::ProcMinute] {
            procs_from = procs_from.min(store::oldest_time(&tx, kind)?.unwrap_or(i64::MAX));
        }
        let mut alive = self.alive.clone();
        alive.extend(self.held.seen.iter().map(|(id, t)| (*id, *t)));
        prune_procs(&tx, procs_from, self.current, &alive)?;
        tx.commit()?;
        self.procs.retain(|_, (_, last)| *last >= procs_from);
        Ok(true)
    }

    fn drop_connections(&mut self, ended: i64) -> Result<bool> {
        let tx = self.conn.transaction()?;
        let oldest = "SELECT min(t) FROM (SELECT min(t) AS t FROM conn_1m UNION ALL SELECT min(t) FROM conn_hourly)";
        let oldest: Option<i64> = tx.query_row(oldest, [], |r| r.get(0))?;
        let Some(end) = oldest.map(|t| hour(t) + HOUR).filter(|end| *end <= ended) else {
            return Ok(false);
        };
        tx.execute("DELETE FROM conn_1m WHERE t < ?1", [end])?;
        tx.execute("DELETE FROM conn_hourly WHERE t < ?1", [end])?;
        forget_unused(&tx)?;
        tx.commit()?;
        Ok(true)
    }

    fn drop_routine_events(&mut self, ended: i64) -> Result<bool> {
        let gone = self.conn.execute(
            "DELETE FROM events WHERE (t, kind, key) IN (
               SELECT t, kind, key FROM events WHERE t < ?1 AND (kind IN ('boot', 'suspend', 'resume', 'packages')
                 OR kind = 'boot_end' AND json_valid(data) AND json_extract(data, '$.clean') = 1)
               ORDER BY t LIMIT 500)",
            [ended],
        )?;
        Ok(gone > 0)
    }

    /// Each hour the oldest time of each kind, and less often its bytes, one kind a step.
    fn measure_some(&mut self, at: &mut Measuring) -> Result<Option<Duration>> {
        let due = |since: Option<i64>, every: i64| since.is_none_or(|t| (self.current - t).abs() >= every);
        if self.current == i64::MIN || !due(at.done_at, HOUR) {
            return Ok(None);
        }
        if at.next == 0 {
            at.bytes_too = due(self.sizes.t, COUNT_EVERY_S);
        }
        let Some(name) = history::KINDS.get(at.next) else {
            *at = Measuring {
                done_at: Some(self.current),
                ..Measuring::default()
            };
            self.sizes.t = self.sizes.t.or(Some(self.current));
            save(&self.conn, SIZES, &self.sizes)?;
            self.report()?;
            return Ok(None);
        };
        let (kinds, tables): (&[Kind], &[&str]) = match *name {
            "points" => (&[Kind::Points], &["snapshots", "errors"]),
            "minutes" => (&[Kind::Minute], &[]),
            "quarters" => (&[Kind::Quarter], &[]),
            // the programs that started are counted beside these
            "processes" => (&[Kind::ProcPoints, Kind::ProcMinute], &["procs", "cgroups", "alive"]),
            "connections" => (&[], &["conn_hourly", "conn_1m", "conn_owners", "units", "programs"]),
            _ => (&[], &["events"]),
        };
        let tx = self.conn.unchecked_transaction()?;
        let mut oldest = Vec::new();
        for kind in kinds {
            oldest.extend(Reader::default().first(&tx, *kind)?);
        }
        if let (true, Some(table)) = (kinds.is_empty(), tables.first()) {
            let first: Option<i64> = tx.query_row(&format!("SELECT min(t) FROM {table}"), [], |r| r.get(0))?;
            oldest.extend(first);
        }
        let mut bytes = self.sizes.kinds.get(*name).map_or(0, |k| k.bytes);
        if at.bytes_too {
            bytes = 0;
            for kind in kinds {
                bytes += store::stored(&tx, *kind)?;
            }
            for table in tables {
                bytes += table_bytes(&tx, table)?;
            }
        }
        drop(tx);
        if *name == "processes" {
            if at.bytes_too {
                self.count_programs()?;
                bytes += self.programs_bytes();
            }
            if oldest.is_empty() {
                oldest.extend(self.oldest_programs()?.1);
            }
        }
        let oldest = oldest.into_iter().min();
        self.sizes.kinds.insert((*name).into(), Kept { bytes, oldest });
        at.next += 1;
        Ok(Some(CONVERT_EVERY))
    }

    fn report(&self) -> Result<()> {
        self.status.set(History {
            limit_bytes: self.limit(),
            limit_set: self.retention.max_mb.is_some(),
            used_bytes: self.used()?,
            disk_free_bytes: self.room.free,
            reduced: self.reduced,
            converting: store::converting(&self.conn)?,
            kinds: self.sizes.kinds.clone(),
        });
        Ok(())
    }

    /// Some free pages stay, as the next hour's blocks need them, but not beyond the limit.
    fn give_back_some(&mut self) -> Result<Option<Duration>> {
        let (all, free) = (self.pages("page_count")?, self.pages("freelist_count")?);
        let below_limit = self.limit().saturating_sub(self.used()?) / self.pages("page_size")?;
        if free <= FREE_PAGES.max(all / 10).min(below_limit) {
            return Ok(None);
        }
        let mut vacuum = self.conn.prepare("PRAGMA incremental_vacuum(256)")?;
        let mut rows = vacuum.query([])?;
        while rows.next()?.is_some() {}
        Ok(Some(CONVERT_EVERY))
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
}

const CONN_MINUTES_S: i64 = 86400;
const CONN_ROW_BYTES: usize = 256;

fn hour(t: i64) -> i64 {
    t - t.rem_euclid(HOUR)
}

fn saved<T: serde::de::DeserializeOwned>(conn: &Connection, name: &str) -> Result<Option<T>> {
    let value: Option<String> = conn
        .query_row("SELECT value FROM events_state WHERE name = ?1", [name], |r| r.get(0))
        .optional()?;
    Ok(value.and_then(|v| serde_json::from_str(&v).ok()))
}

fn save(conn: &Connection, name: &str, value: &impl Serialize) -> Result<()> {
    conn.prepare_cached("INSERT OR REPLACE INTO events_state (name, value) VALUES (?1, ?2)")?
        .execute(params![name, serde_json::to_string(value)?])?;
    Ok(())
}

/// Bytes of a table with its indexes.
fn table_bytes(conn: &Connection, table: &str) -> Result<u64> {
    let names: Vec<String> = conn
        .prepare_cached("SELECT name FROM sqlite_schema WHERE tbl_name = ?1")?
        .query_map([table], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut size =
        conn.prepare_cached("SELECT coalesce(sum(pgsize), 0) FROM dbstat WHERE aggregate = TRUE AND name = ?1")?;
    let mut bytes = 0;
    for name in names {
        bytes += size.query_row([name], |r| r.get::<_, i64>(0))? as u64;
    }
    Ok(bytes)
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
    // `execs` is not read, as it can be large and has no row whose hour is not in `exec_hourly`
    tx.execute_batch(
        "DELETE FROM conn_owners WHERE id NOT IN (SELECT owner_id FROM conn_hourly);
         DELETE FROM units WHERE id NOT IN (SELECT unit_id FROM conn_owners UNION SELECT unit_id FROM exec_hourly);
         DELETE FROM programs WHERE id NOT IN (SELECT program_id FROM conn_owners
           UNION SELECT program_id FROM exec_hourly UNION SELECT parent_id FROM exec_hourly);",
    )?;
    Ok(())
}

fn proc_key(r: &Process) -> (i64, i64) {
    (i64::from(r.pid), r.start_time as i64)
}

fn write_points(tx: &Transaction, held: &Held) -> Result<()> {
    let mut rows = Readings::new(Kind::Points);
    for (id, t, v) in &held.points {
        rows.push(*id, *t, &[(*v).into()]);
    }
    store::append(tx, rows)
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
fn write_events(tx: &Transaction, t: i64, record: &Value, deleted: impl Fn(&Event) -> bool) -> Result<()> {
    // A fold read again as it grows (a unit failing again, a loop's next restart, a transaction still running)
    // refines its row; a plain re-read writes the same values.
    let mut insert = tx.prepare_cached(
        "INSERT INTO events (t, kind, key, boot_id, summary, data) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (t, kind, key) DO UPDATE SET
           boot_id = excluded.boot_id, summary = excluded.summary, data = excluded.data",
    )?;
    for e in Vec::<Event>::deserialize(&record["events"])? {
        if deleted(&e) {
            continue;
        }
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
    store::check_version(&tx)?;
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
    store::set_aside(&tx)?;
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

fn insert_procs(tx: &Transaction, new: &[(i64, i64, Process)]) -> Result<()> {
    let mut insert = tx.prepare_cached(
        "INSERT INTO procs (id, pid, start_time, comm, cmdline, user, first_t, last_t, ppid, cgroup_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9)",
    )?;
    for (id, t, r) in new {
        let (pid, start) = proc_key(r);
        let cgroup = r.cgroup.as_deref().map(|p| intern_cgroup(tx, p)).transpose()?;
        let cmdline = Some(r.cmdline.as_str()).filter(|c| !c.is_empty());
        insert.execute(params![id, pid, start, r.comm, cmdline, r.user, t, r.ppid, cgroup])?;
    }
    Ok(())
}

fn write_procs(tx: &Transaction, held: &Held, alive: &[(i64, i64)]) -> Result<()> {
    // a row recorded before ppid and cgroup were gets them once, from the first sample after the upgrade that has them
    let mut origin = tx.prepare_cached(
        "UPDATE procs SET ppid = coalesce(ppid, ?2), cgroup_id = coalesce(cgroup_id, ?3)
         WHERE id = ?1 AND (ppid IS NULL AND ?2 IS NOT NULL OR cgroup_id IS NULL AND ?3 IS NOT NULL)",
    )?;
    for (id, ppid, cgroup) in &held.origins {
        let cgroup = cgroup.as_deref().map(|p| intern_cgroup(tx, p)).transpose()?;
        origin.execute(params![id, ppid, cgroup])?;
    }
    if let Some(scan) = &held.scan {
        let still: HashSet<i64> = scan.iter().map(|(id, _)| *id).collect();
        let mut gone: BTreeMap<i64, i64> = alive.iter().copied().collect();
        gone.extend(&held.seen);
        gone.retain(|id, _| !still.contains(id));
        write_last_seen(tx, gone)?;
        store::set_alive(tx, scan)?;
    }
    let mut rows = Readings::new(Kind::ProcPoints);
    for (id, t, p) in &held.proc_points {
        rows.push(
            *id,
            *t,
            &[
                p.cpu_pct.into(),
                p.rss_bytes.into(),
                p.threads.into(),
                p.fds.into(),
                p.read_bps.into(),
                p.write_bps.into(),
            ],
        );
    }
    store::append(tx, rows)
}

fn write_last_seen(tx: &Transaction, seen: impl IntoIterator<Item = (i64, i64)>) -> Result<()> {
    let mut update = tx.prepare_cached("UPDATE procs SET last_t = ?2 WHERE id = ?1")?;
    for (id, t) in seen {
        update.execute([id, t])?;
    }
    Ok(())
}

/// The processes that ran when the last daemon stopped were last seen then.
fn settle_alive(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    let alive = Reader::default().alive(&tx)?;
    write_last_seen(&tx, alive)?;
    store::set_alive(&tx, &[])?;
    tx.commit()?;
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

fn add_proc_point(minute: &mut HashMap<(i64, i64), ProcAcc>, id: i64, t: i64, p: ProcPoint, weight: f64) {
    minute
        .entry((id, t - t.rem_euclid(60)))
        .and_modify(|a| a.add(p, weight))
        .or_insert_with(|| ProcAcc::new(p, weight));
}

/// After a start that found many minutes open, or a moment with many processes.
fn shrink<T>(minute: &mut Open<T>) {
    if minute.capacity() > 4 * minute.len() {
        minute.shrink_to(2 * minute.len());
    }
}

fn add_point(open: &mut Open<Acc>, id: i64, t: i64, span: i64, v: f64, weight: f64) {
    open.entry((id, t - t.rem_euclid(span)))
        .and_modify(|a| a.add(v, weight))
        .or_insert_with(|| Acc::new(v, weight));
}

type Open<A> = HashMap<(i64, i64), A>;

/// Rebuilds the minutes a previous run left open from their raw points, so a
/// restart does not drop them from the rollups. Those up to `counted_to` are in their quarters already.
fn reopen_minutes(conn: &Connection, counted_to: i64) -> Result<(Open<Acc>, Open<ProcAcc>)> {
    let tx = conn.unchecked_transaction()?;
    let (mut minute, mut proc_minute) = (HashMap::new(), HashMap::new());
    unrolled(&tx, Kind::Points, Kind::Minute, |rows, i, id, t| {
        if t > counted_to {
            add_point(&mut minute, id, t, 60, rows.real(i, 0).unwrap_or_default(), 1.0);
        }
    })?;
    unrolled(&tx, Kind::ProcPoints, Kind::ProcMinute, |rows, i, id, t| {
        let p = ProcPoint {
            cpu_pct: rows.real(i, store::proc::CPU).unwrap_or_default(),
            rss_bytes: rows.int(i, store::proc::RSS).unwrap_or_default(),
            threads: rows.int(i, store::proc::THREADS).unwrap_or_default(),
            fds: rows.int(i, store::proc::FDS),
            read_bps: rows.real(i, store::proc::READ),
            write_bps: rows.real(i, store::proc::WRITE),
        };
        if t > counted_to {
            add_proc_point(&mut proc_minute, id, t, p, 1.0);
        }
    })?;
    Ok((minute, proc_minute))
}

fn unrolled(tx: &Transaction, raw: Kind, rolled: Kind, mut each: impl FnMut(&Readings, usize, i64, i64)) -> Result<()> {
    let reader = Reader::default();
    // every write closes the minutes before its own, so only the last minute can hold points no minute has
    let mut rows = reader.last_written(tx, raw)?;
    if rows.is_empty() {
        let Some(last) = reader.last(tx, raw)? else {
            return Ok(());
        };
        rows = reader.read(tx, raw, Ids::All, last - 600, last + 1)?;
    }
    let Some(first) = rows.keys().iter().map(|k| k.1).min() else {
        return Ok(());
    };
    let mut closed: HashMap<i64, i64> = HashMap::new();
    reader.scan(
        tx,
        rolled,
        Ids::All,
        first - first.rem_euclid(60),
        i64::MAX,
        |minutes| {
            for (id, t) in minutes.keys() {
                let last = closed.entry(*id).or_insert(*t);
                *last = (*last).max(*t);
            }
        },
    )?;
    for (i, (id, t)) in rows.keys().iter().enumerate() {
        if closed.get(id).is_none_or(|last| *t >= last + 60) {
            each(&rows, i, *id, *t);
        }
    }
    Ok(())
}

/// Writes every 1-minute process bucket older than `current`.
fn close_proc_minutes(tx: &Transaction, minute: &Open<ProcAcc>, current: i64) -> Result<()> {
    let mut rows = Readings::new(Kind::ProcMinute);
    for ((id, t), a) in minute.iter().filter(|((_, t), _)| *t < current) {
        let n = a.count;
        let read = (a.read_n > 0.0).then(|| a.read_sum / a.read_n);
        let write = (a.write_n > 0.0).then(|| a.write_sum / a.write_n);
        rows.push(
            *id,
            *t,
            &[
                (n.round() as i64).into(),
                a.cpu_max.into(),
                (a.cpu_sum / n).into(),
                a.rss_max.into(),
                (a.rss_sum / n).into(),
                a.threads_max.into(),
                a.fds_max.into(),
                read.into(),
                write.into(),
            ],
        );
    }
    store::append(tx, rows)
}

/// Writes every 1-minute bucket older than `current`; its 15-minute bucket is worked out from it when it is packed.
fn close_minutes(tx: &Transaction, minute: &Open<Acc>, current: i64) -> Result<()> {
    store::append(tx, rolled(Kind::Minute, minute, current))
}

fn rolled(kind: Kind, open: &Open<Acc>, current: i64) -> Readings {
    let mut rows = Readings::new(kind);
    for ((id, t), a) in open.iter().filter(|((_, t), _)| *t < current) {
        let (count, avg) = (a.count.round() as i64, a.sum / a.count);
        rows.push(*id, *t, &[count.into(), a.max.into(), a.min.into(), avg.into()]);
    }
    rows
}

fn kept_from(r: &Retention, kind: Kind, now: i64) -> i64 {
    now - match kind {
        Kind::Points | Kind::ProcPoints => i64::from(r.raw_hours) * 3600,
        Kind::Minute => i64::from(r.rollup_1m_days) * 86400,
        Kind::Quarter => i64::from(r.rollup_15m_days) * 86400,
        _ => i64::from(r.proc_rollup_days) * 86400,
    }
}

fn prune(tx: &Transaction, r: &Retention, now: i64, alive: &[(i64, i64)]) -> Result<()> {
    let raw = now - i64::from(r.raw_hours) * 3600;
    let mut procs_from = i64::MAX;
    for kind in KINDS {
        let from = store::prune(tx, kind, kept_from(r, kind, now))?;
        if matches!(kind, Kind::ProcPoints | Kind::ProcMinute) {
            // a process goes no sooner than its last block, or a later one could get its id and its readings
            procs_from = procs_from.min(from);
        }
    }
    prune_samples(tx, raw)?;
    tx.execute(
        // an alert still open is loaded at the next start, so that it is not announced again
        "DELETE FROM events WHERE t < ?1
         AND NOT (kind = 'alert' AND json_valid(data) AND json_extract(data, '$.ended') IS NULL)",
        params![now - i64::from(r.events_days) * 86400],
    )?;
    prune_procs(tx, procs_from, now, alive)
}

/// What is kept of single samples beside their readings.
fn prune_samples(tx: &Transaction, before: i64) -> Result<()> {
    let modules: Vec<String> = tx
        .prepare("SELECT DISTINCT module FROM snapshots")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for module in modules {
        tx.execute(
            "DELETE FROM snapshots WHERE module = ?1 AND t < ?2",
            params![module, before],
        )?;
    }
    tx.execute("DELETE FROM errors WHERE t < ?1", params![before])?;
    Ok(())
}

fn prune_procs(tx: &Transaction, cutoff: i64, now: i64, alive: &[(i64, i64)]) -> Result<()> {
    let mut touch = tx.prepare_cached("UPDATE procs SET last_t = ?2 WHERE id = ?1 AND last_t < ?3")?;
    let ahead = ((now - cutoff) / 2).clamp(0, 86400);
    for (id, t) in alive {
        // up to a day ahead, so that a long-running process costs a write in days rather than each hour
        touch.execute([*id, *t, cutoff + ahead])?;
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
    status: Arc<Status>,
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

    /// For one that waits for an answer; a long step can hold the database.
    pub fn soon(&self) -> Option<MutexGuard<'_, Db>> {
        let started = Instant::now();
        loop {
            match self.0.try_lock() {
                Ok(db) => return Some(db),
                Err(TryLockError::Poisoned(e)) => return Some(e.into_inner()),
                Err(TryLockError::WouldBlock) if started.elapsed() >= SOON => return None,
                Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    /// Writes all that waits, `last` after it, and what is held.
    pub fn finish(&self, last: Option<Batch>) {
        self.with(|db| {
            let said = |e| eprintln!("db: {e:#}");
            let now = crate::daemon::unix_now() as i64;
            while db.take_programs(now).map_err(said).unwrap_or(true) {}
            if let Some(last) = last {
                let _ = db.write_programs(last, now).map_err(said);
            }
            let _ = db.flush().map_err(said);
        });
    }

    /// Where a delete asks the events thread to forget.
    pub fn forget_events(&self) -> Forget {
        self.with(|db| db.erasure.forget.clone())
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
        let status = db.status.clone();
        let programs = db.records_programs();
        let db = Shared(Arc::new(Mutex::new(db)));
        thread::Builder::new()
            .name("db".into())
            .spawn({
                let db = db.clone();
                move || serve(db, rx, programs)
            })
            .expect("spawning the db thread");
        Self {
            tx,
            db,
            status,
            dropped: 0,
        }
    }

    pub fn status(&self) -> &Status {
        &self.status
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

fn serve(db: Shared, rx: Receiver<Value>, mut programs: bool) {
    let mut last_error = None;
    let mut told = |written: Result<bool>| {
        written.unwrap_or_else(|e| {
            let msg = format!("{e:#}");
            if last_error.as_ref() != Some(&msg) {
                eprintln!("db: {msg}");
                last_error = Some(msg);
            }
            true
        })
    };
    let mut next_step = Some(Instant::now());
    loop {
        // programs only once no sample waits, so that a slow disk costs the one and not the other
        let waiting = rx.try_recv();
        if programs && waiting.is_err() {
            let now = crate::daemon::unix_now() as i64;
            if told(db.with(|db| db.take_programs(now))) {
                next_step = next_step.or(Some(Instant::now()));
                // a burst fills the queue faster than samples come
                continue;
            }
            programs = db.with(|db| db.records_programs());
        }
        let look = programs.then(|| Instant::now() + PROGRAMS_EVERY.max(crate::daemon::tick()));
        let record = match (waiting, next_step.into_iter().chain(look).min()) {
            (Ok(record), _) => Ok(record),
            (Err(_), Some(at)) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
            (Err(_), None) => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match record {
            Ok(record) => {
                told(db.with(|db| db.write(&record)).map(|()| true));
                next_step = next_step.or(Some(Instant::now()));
            }
            Err(RecvTimeoutError::Timeout) if next_step.is_none_or(|at| at > Instant::now()) => {}
            Err(RecvTimeoutError::Timeout) => {
                next_step = db.with(Db::step).map(|pause| Instant::now() + pause);
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    pub(super) fn open(dir: &tempfile::TempDir) -> Db {
        let snapshots = HashSet::from(["processes".to_string()]);
        let mut db = Db::open(&dir.path().join("h.db"), Retention::default(), snapshots).unwrap();
        on_disk(&mut db, 1000 << 30, 500 << 30);
        db
    }

    pub(super) fn on_disk(db: &mut Db, total: u64, free: u64) {
        db.room = Disk { total, free };
        db.disk = Box::new(move || Ok(Disk { total, free }));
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

    pub(super) fn sample(t: i64, temp: f64) -> Value {
        json!({"type": "sample", "schema": 3, "t": t as f64, "time": "x",
               "hwmon": {"k10temp/0000:00:18.3": {"temp": {"Tctl": temp}}}})
    }

    pub(super) fn readings(conn: &Connection, kind: Kind) -> Readings {
        let tx = conn.unchecked_transaction().unwrap();
        Reader::default().read(&tx, kind, Ids::All, 0, i64::MAX).unwrap()
    }

    fn rollup(db: &Db, kind: Kind) -> Vec<(i64, f64, f64, f64, i64)> {
        use store::minute::{AVG, COUNT, MAX, MIN};
        let rows = readings(&db.conn, kind);
        let real = |i, column| rows.real(i, column).unwrap();
        let mut out: Vec<_> = (0..rows.len())
            .map(|i| {
                (
                    rows.keys()[i].1,
                    real(i, MIN),
                    real(i, AVG),
                    real(i, MAX),
                    rows.int(i, COUNT).unwrap(),
                )
            })
            .collect();
        out.sort_by_key(|r| r.0);
        out
    }

    fn times_of(dir: &tempfile::TempDir, kind: Kind) -> Vec<i64> {
        let rows = readings(&Connection::open(dir.path().join("h.db")).unwrap(), kind);
        let mut times: Vec<i64> = rows.keys().iter().map(|k| k.1).collect();
        times.sort();
        times
    }

    #[test]
    fn laptop_metrics_are_independent_history_series() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let mut record = sample(120, 40.0);
        record["cpu"] = json!({"package_c10_pct": 25.0, "deep_idle_pct": 60.0});
        record["power"] = json!({"BAT1": {"power_w": 10.5}});
        record["platform"] = json!({"power_w": 11.0, "source": "battery"});
        record["display"] = json!({"brightness_pct": 35.0});
        db.write(&record).unwrap();
        db.flush().unwrap();
        let points = readings(&db.conn, Kind::Points);
        for (path, expected) in [
            ("/cpu/package_c10_pct", 25.0),
            ("/cpu/deep_idle_pct", 60.0),
            ("/power/BAT1/power_w", 10.5),
            ("/platform/power_w", 11.0),
            ("/display/brightness_pct", 35.0),
        ] {
            let id: i64 = db
                .conn
                .query_row("SELECT id FROM series WHERE path = ?1", [path], |row| row.get(0))
                .unwrap();
            let row = (0..points.len()).find(|&i| points.keys()[i].0 == id).unwrap();
            assert_eq!(points.real(row, 0), Some(expected), "{path}");
        }
    }

    #[test]
    fn minute_rollup_is_written_when_the_minute_closes() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        for (t, v) in [(120, 40.0), (122, 50.0), (178, 60.0)] {
            db.write(&sample(t, v)).unwrap();
        }
        assert!(rollup(&db, Kind::Minute).is_empty(), "the minute is still open");
        db.write(&sample(180, 70.0)).unwrap();
        assert_eq!(rollup(&db, Kind::Minute), [(120, 40.0, 50.0, 60.0, 3)]);
        assert_eq!(rollup(&db, Kind::Quarter), [(0, 40.0, 50.0, 60.0, 3)]);
    }

    #[test]
    fn averages_are_of_the_time_and_not_of_the_samples_where_the_pace_changed() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.write(&json!({"type": "meta", "t": 1, "modules": {
            "hwmon": {"interval_s": 2, "battery_interval_s": 5}, "processes": {"interval_s": 10}}}))
            .unwrap();
        // ten calm minutes on battery, then five busy ones, which are read more often
        let calm = (3600..4200).step_by(5).map(|t| (t, 30.0));
        let busy = (4200..4500).step_by(2).map(|t| (t, 90.0));
        let mut rows = 0;
        for (t, v) in calm.chain(busy) {
            let mut s = sample(t, v);
            if t % 10 == 0 {
                s["processes"] = json!({"table": [proc_row(7, 90, v)]});
                rows += 1;
            }
            db.write(&s).unwrap();
        }
        db.write(&sample(4500, 90.0)).unwrap();
        while db.step().is_some_and(|pause| pause <= PACK_EVERY) {}

        let quarter = rollup(&db, Kind::Quarter);
        let (_, min, avg, max, count) = quarter[0];
        assert_eq!((min, max), (30.0, 90.0));
        assert!((avg - 50.0).abs() < 0.3, "two parts at 30 and one at 90, not {avg}");
        assert!((449..=451).contains(&count), "as many as the usual pace has: {count}");
        let minutes = rollup(&db, Kind::Minute);
        assert_eq!(minutes.len(), 15, "no minute is missing");
        assert_eq!(minutes[5], (3900, 30.0, 30.0, 30.0, 30));
        let points = readings(&db.conn, Kind::Points);
        assert!(points.keys().windows(2).all(|w| w[1].1 - w[0].1 <= 5));
        let procs = readings(&db.conn, Kind::ProcMinute);
        let counted: i64 = (0..procs.len())
            .map(|i| procs.int(i, store::proc_minute::COUNT).unwrap())
            .sum();
        assert_eq!(counted, rows, "a module that keeps its interval counts as before");
    }

    #[test]
    fn a_pause_of_the_collector_weighs_no_more_than_a_slow_step() {
        let steps = steps_of(&json!({"modules": {
            "cpu": {"interval_s": 2, "battery_interval_s": 5}, "fs": {"interval_s": 30}}}));
        assert_eq!(
            [1, 2, 4, 5, 3600].map(|s| weight(&steps, "cpu", s)),
            [1.0, 1.0, 2.0, 2.5, 2.5]
        );
        assert_eq!(weight(&steps, "fs", 3600), 1.0);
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
            times_of(&dir, Kind::Points),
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
            times_of(&dir, Kind::Points),
            [120],
            "each write costs a page per series and process, so samples share one"
        );
        db.write(&sample(180, 1.0)).unwrap();
        assert_eq!(times_of(&dir, Kind::Points), [120, 122, 178, 180]);
        assert_eq!(
            times_of(&dir, Kind::Minute),
            [120],
            "with the minute's rollup, as before"
        );
        db.write(&sample(182, 1.0)).unwrap();
        db.write(&event(183, "suspend")).unwrap();
        assert_eq!(
            times_of(&dir, Kind::Points).last(),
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
        assert_eq!(
            times_of(&dir, Kind::Points).len(),
            4,
            "a kill leaves the open minute out"
        );
        let log = log(&dir, &samples);
        for _ in 0..2 {
            let mut db = open(&dir);
            let sound: String = db.conn.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
            assert_eq!(sound, "ok");
            db.refill(&log).unwrap();
            assert_eq!(
                times_of(&dir, Kind::Points).len(),
                6,
                "and a second start adds nothing twice"
            );
        }
        let mut db = open(&dir);
        for db in [&mut db, &mut never_killed] {
            db.write(&at(118)).unwrap();
            db.write(&at(120)).unwrap();
        }
        for kind in [Kind::Minute, Kind::Quarter] {
            assert_eq!(rollup(&db, kind), rollup(&never_killed, kind), "{kind:?}");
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
        assert_eq!(times_of(&dir, Kind::Points).len(), times_read.len());
        let counted: i64 = rollup(&db, Kind::Minute).iter().map(|r| r.4).sum();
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
        assert_eq!(times_of(&dir, Kind::ProcPoints), [120, 130, 180, 240, 300]);
        assert_eq!(times_of(&dir, Kind::ProcMinute), [120, 180, 240]);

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
        let mut rows = rows;
        rows.push(proc_row(5000, 50, 1.0));
        for i in 150..240 {
            let _ = db.write(&proc_sample(i * 60, rows.clone()));
        }
        db.conn.pragma_update(None, "query_only", false).unwrap();
        db.write(&proc_sample(240 * 60, rows)).unwrap();
        assert_eq!(times_of(&dir, Kind::ProcPoints).last(), Some(&(240 * 60)));
        let known: HashSet<i64> = (db.conn.prepare("SELECT id FROM procs").unwrap())
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        for kind in [Kind::ProcPoints, Kind::ProcMinute] {
            assert!(
                readings(&db.conn, kind).keys().iter().all(|k| known.contains(&k.0)),
                "a process first seen in what was dropped must still get its row, or its readings are nobody's"
            );
        }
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
            readings(&db.conn, Kind::ProcPoints).len(),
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
            readings(&db.conn, Kind::ProcPoints).len() > 5000,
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
            times_of(&dir, Kind::ProcPoints),
            [resumed + 60],
            "retention finds readings by their process, so one without it would stay for ever"
        );
    }

    #[test]
    fn names_that_come_and_go_take_no_memory_for_long_and_keep_their_history() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        for i in 0..200 {
            let mut sample = sample(120 + i * 60, 1.0);
            sample["network"] = json!({format!("veth{i}"): 1.0});
            db.write(&sample).unwrap();
        }
        assert!(db.series.len() < 130, "{} names in memory", db.series.len());
        let mut back = sample(120 + 200 * 60, 1.0);
        back["network"] = json!({"veth0": 2.0});
        db.write(&back).unwrap();
        db.flush().unwrap();
        let rows = readings(&db.conn, Kind::Points);
        let id: i64 = (db.conn)
            .query_row("SELECT id FROM series WHERE path = '/network/veth0'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            rows.keys()
                .iter()
                .filter(|k| k.0 == id)
                .map(|k| k.1)
                .collect::<Vec<_>>(),
            [120, 120 + 200 * 60],
            "a name that returns goes on with its own line"
        );
    }

    pub(super) fn work(db: &mut Db) {
        while db.step().is_some() {}
    }

    fn last_seen(db: &Db) -> Vec<(i64, i64)> {
        let mut stmt = db.conn.prepare("SELECT pid, last_t FROM procs ORDER BY pid").unwrap();
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        rows.map(Result::unwrap).collect()
    }

    /// Two hours of readings as a sysmand from before blocks left them, ending at `end`.
    pub(super) fn single_rows(dir: &tempfile::TempDir, end: i64) -> (Vec<i64>, Vec<i64>) {
        let conn = Connection::open(dir.path().join("h.db")).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch(schema::db::PLAIN).unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn.execute_batch(&format!(
            "BEGIN; INSERT INTO series VALUES (1, '/hwmon/temp');
             INSERT INTO snapshots VALUES ('processes', {end}, '{{}}'), ('cgroups', {end}, '{{}}');"
        ))
        .unwrap();
        let raw: Vec<i64> = (end - 7200..end).collect();
        let minutes: Vec<i64> = (end - 7200..end).step_by(60).collect();
        for t in &raw {
            conn.execute("INSERT INTO points VALUES (1, ?1, random() / 1e9)", [t])
                .unwrap();
        }
        for t in &minutes {
            conn.execute("INSERT INTO rollup_1m VALUES (1, ?1, 1, 2, 3, 12)", [t])
                .unwrap();
        }
        conn.execute_batch("COMMIT").unwrap();
        (raw, minutes)
    }

    #[test]
    fn an_old_history_is_converted_beside_new_readings_and_then_gives_its_space_back() {
        let dir = tempfile::tempdir().unwrap();
        let now = crate::daemon::unix_now() as i64 / 3600 * 3600;
        let (mut raw, mut minutes) = single_rows(&dir, now - 7200);
        let mut db = open(&dir);
        for t in [now - 7200, now - 7140, now - 7080, now] {
            db.write(&sample(t, 1.0)).unwrap();
            raw.push(t);
            minutes.push(t);
        }
        minutes.pop();
        assert_eq!(
            times_of(&dir, Kind::Points),
            raw,
            "all there is shows before any of it is packed"
        );
        work(&mut db);
        assert_eq!(times_of(&dir, Kind::Points), raw);
        assert_eq!(times_of(&dir, Kind::Minute), minutes);
        assert!(!store::converting(&db.conn).unwrap());
        assert!(count(&db, "packed_points") > 0 && count(&db, "packed_rollup_1m") > 0);
        assert_eq!(
            db.pages("auto_vacuum").unwrap(),
            2,
            "space can be given back from now on"
        );
        assert_eq!(db.pages("freelist_count").unwrap(), 0);
        let modules: String = (db.conn)
            .query_row("SELECT group_concat(DISTINCT module) FROM snapshots", [], |r| r.get(0))
            .unwrap();
        assert_eq!(modules, "processes", "only what is still written, and so read, is kept");
        drop(db);
        assert_eq!(times_of(&dir, Kind::Points), raw, "and after a restart");
    }

    #[test]
    fn a_full_disk_holds_up_the_conversion_but_no_reading_and_it_goes_on_later() {
        let dir = tempfile::tempdir().unwrap();
        let now = crate::daemon::unix_now() as i64 / 3600 * 3600;
        let (raw, _) = single_rows(&dir, now - 7200);
        let mut db = open(&dir);
        db.upkeep.unread_dropped = true;
        let pages = db.pages("page_count").unwrap() as i64;
        db.conn.pragma_update(None, "max_page_count", pages).unwrap();
        work(&mut db);
        let said = db.upkeep.convert.said.clone().unwrap_or_default();
        assert!(said.contains("full"), "it says why it stopped: {said}");
        assert!(store::converting(&db.conn).unwrap());
        assert_eq!(
            times_of(&dir, Kind::Points),
            raw,
            "what is not converted is still there and shows"
        );
        db.conn
            .pragma_update(None, "max_page_count", i64::from(u32::MAX) - 1)
            .unwrap();
        assert!(
            db.step().is_none(),
            "not tried again at once, as it would be for each sample"
        );
        db.upkeep.convert.retry = Some(Instant::now());
        work(&mut db);
        assert!(!store::converting(&db.conn).unwrap());
        assert_eq!(times_of(&dir, Kind::Points), raw);
    }

    #[test]
    fn too_little_free_space_is_said_and_nothing_is_started() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(&dir);
        let said = db.room_for(u64::MAX).unwrap_err().to_string();
        assert!(said.contains("free disk space"), "{said}");
        assert!(db.room_for(0).is_ok());
    }

    /// A packed history that still has the free pages of the tables it came from, and more than one step reads.
    fn packed_with_gaps(dir: &tempfile::TempDir) -> Db {
        let now = crate::daemon::unix_now() as i64 / 3600 * 3600;
        single_rows(dir, now - 7200);
        let mut db = open(dir);
        // SQLite counts no page of a long value that it reads from the database file rather than the log
        db.conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        db.conn
            .execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
                 INSERT INTO packed_rollup_15m SELECT i, randomblob(9000) FROM n;
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
                 INSERT INTO procs (id, pid, start_time, comm, cmdline, user, first_t, last_t)
                 SELECT i, i, i, 'c', hex(randomblob(3000)), 'u', i, i FROM n;
                 CREATE TABLE gone (b); INSERT INTO gone VALUES (zeroblob(4000000)); DROP TABLE gone",
            )
            .unwrap();
        while store::converting(&db.conn).unwrap() {
            assert!(db.step().is_some(), "{:?}", db.upkeep.convert.said);
        }
        db
    }

    /// Pages read from the files since the last call.
    fn pages_read(db: &Db) -> u64 {
        use rusqlite::ffi::{SQLITE_DBSTATUS_CACHE_MISS, sqlite3_db_status};
        let (mut now, mut high) = (0, 0);
        // SAFETY: the connection is open, and both numbers outlive the call.
        unsafe { sqlite3_db_status(db.conn.handle(), SQLITE_DBSTATUS_CACHE_MISS, &mut now, &mut high, 1) };
        now as u64
    }

    #[test]
    fn the_vacuum_finds_every_page_it_needs_already_read() {
        // all connections of a process share one page cache, so the other tests would push pages out of it
        if std::env::var_os("ONE_TEST").is_none() {
            let name = "db::tests::the_vacuum_finds_every_page_it_needs_already_read";
            let mut alone = std::process::Command::new(std::env::current_exe().unwrap());
            let alone = alone.args(["--exact", name]).env("ONE_TEST", "1").output().unwrap();
            let said = String::from_utf8_lossy(&alone.stdout);
            assert!(alone.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let db = packed_with_gaps(&dir);
        // room for all of it, so that each page counts once
        db.conn.pragma_update(None, "cache_size", -200_000).unwrap();
        let (all, free) = (db.pages("page_count").unwrap(), db.pages("freelist_count").unwrap());
        assert!(free > 100, "{free} free pages");
        // after the counts, which read the first page
        db.conn.execute_batch("PRAGMA shrink_memory").unwrap();
        pages_read(&db);
        let mut at = ReadAhead::default();
        while db.read_some(&mut at).unwrap() {}
        let (read, used) = (pages_read(&db), all - free);
        assert_eq!(
            read, used,
            "a hard disk takes 10 ms for each page left out, while no sample is written"
        );
    }

    #[test]
    fn new_readings_are_written_while_the_database_is_read_for_its_vacuum() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = packed_with_gaps(&dir);
        let mut steps = 0;
        while !db.upkeep.converted {
            assert!(db.step().is_some(), "{:?}", db.upkeep.convert.said);
            steps += 1;
            db.write(&sample(steps * 60, 1.0)).unwrap();
        }
        assert!(steps > 10, "{steps} steps, each of which lets go of the database");
        assert_eq!(db.pages("auto_vacuum").unwrap(), 2);
        assert!(
            db.shrink(&mut ReadAhead::default()).unwrap(),
            "a later start does not read it all again"
        );
    }

    #[test]
    fn a_database_that_cannot_be_read_ahead_is_still_made_smaller() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = packed_with_gaps(&dir);
        db.conn
            .execute_batch(
                "CREATE TABLE odd (a); INSERT INTO odd VALUES ('no json');
                 ALTER TABLE odd ADD COLUMN b AS (json_extract(a, '$'))",
            )
            .unwrap();
        let mut at = ReadAhead::default();
        while !matches!(db.read_some(&mut at), Err(_) | Ok(false)) {}
        assert!(db.read_some(&mut at).is_err(), "it stopped at the odd table");
        while !db.upkeep.converted {
            assert!(db.step().is_some(), "{:?}", db.upkeep.convert.said);
        }
        assert_eq!(db.pages("freelist_count").unwrap(), 0);
    }

    #[test]
    fn free_pages_in_the_database_let_the_conversion_go_on_when_the_disk_is_nearly_full() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(&dir);
        let leave = |bytes: u64| {
            db.conn
                .execute_batch(&format!(
                    "CREATE TABLE gone (b); INSERT INTO gone VALUES (zeroblob({bytes})); DROP TABLE gone"
                ))
                .unwrap();
            db.step_needs().unwrap()
        };
        assert_eq!(db.step_needs().unwrap(), LOW_DISK, "none are free in a full database");
        let needs = leave(100_000_000);
        assert!(needs <= LOW_DISK - 100_000_000, "{needs}");
        assert_eq!(
            leave(300_000_000),
            WAL_LIMIT as u64,
            "new readings still need room in the log"
        );
    }

    #[test]
    fn when_a_process_was_last_seen_survives_its_end_a_kill_and_retention() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let both = || vec![proc_row(7, 50, 1.0), proc_row(8, 60, 1.0)];
        for t in [120, 180, 240] {
            db.write(&proc_sample(t, both())).unwrap();
        }
        db.write(&proc_sample(300, vec![proc_row(7, 50, 1.0)])).unwrap();
        assert_eq!(
            last_seen(&db)[1],
            (8, 240),
            "one that is gone has its last time in its row"
        );
        let alive = |db: &Db| {
            let tx = db.conn.unchecked_transaction().unwrap();
            Reader::default().alive(&tx).unwrap()
        };
        assert_eq!(alive(&db).iter().map(|a| a.1).collect::<Vec<_>>(), [300]);
        // nothing is written on the way out of a killed daemon
        std::mem::forget(db);
        let mut db = open(&dir);
        assert_eq!(
            last_seen(&db),
            [(7, 300), (8, 240)],
            "the last scan before the kill counts"
        );

        let days = 86400;
        for t in (300..12 * days).step_by(6 * 3600) {
            db.write(&proc_sample(t, vec![proc_row(7, 50, 1.0)])).unwrap();
        }
        assert_eq!(
            last_seen(&db).iter().map(|p| p.0).collect::<Vec<_>>(),
            [7],
            "one that still runs is kept however long ago its row was written"
        );
    }

    #[test]
    fn space_from_what_retention_dropped_goes_back_to_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.conn
            .execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 6000)
                 INSERT INTO meta (t, data) SELECT i, hex(randomblob(2000)) FROM n;
                 DELETE FROM meta",
            )
            .unwrap();
        let before = db.pages("page_count").unwrap();
        work(&mut db);
        let (after, free) = (db.pages("page_count").unwrap(), db.pages("freelist_count").unwrap());
        assert!(after < before / 2, "{before} pages became {after}");
        assert!(free > 0 && free <= FREE_PAGES, "{free} stay for the next hour's blocks");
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
        assert_eq!(rollup(&db, Kind::Quarter), [(0, 10.0, 20.0, 30.0, 3)]);
    }

    #[test]
    fn a_minute_written_many_times_keeps_its_peak_over_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        // each app that opens asks for what is held
        for i in 0..25 {
            db.write(&sample(6000 + i * 2, if i == 0 { 100. } else { 1. })).unwrap();
            db.flush().unwrap();
        }
        drop(db);
        let mut db = open(&dir);
        db.write(&sample(6060, 1.)).unwrap();
        let (_, min, _, max, count) = rollup(&db, Kind::Minute)[0];
        assert_eq!((min, max, count), (1., 100., 25));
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
        assert_eq!(readings(&db.conn, Kind::Points).len(), 1);
        assert_eq!(rollup(&db, Kind::Minute).len(), 2);
    }

    pub(super) fn proc_row(pid: u32, start: u64, cpu: f64) -> Value {
        json!({"pid": pid, "ppid": 1, "comm": "p", "state": "S", "threads": 2, "rss_bytes": 1000, "cpu_pct": cpu,
               "read_bps": 10, "fds": 3, "cmdline": "p --x", "user": "me", "start_time": start})
    }

    pub(super) fn proc_sample(t: i64, rows: Vec<Value>) -> Value {
        json!({"type": "sample", "schema": 3, "t": t as f64, "time": "x",
               "processes": {"count": rows.len(), "top_cpu": [], "table": rows}})
    }

    pub(super) fn count(db: &Db, table: &str) -> i64 {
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
        let rows = readings(&db.conn, Kind::ProcPoints);
        let of = |start: i64| {
            let sql = "SELECT id FROM procs WHERE pid = 7 AND start_time = ?1";
            let id: i64 = db.conn.query_row(sql, [start], |r| r.get(0)).unwrap();
            rows.keys().iter().filter(|k| k.0 == id).count()
        };
        assert_eq!((of(50), of(90)), (2, 1));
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
        assert_eq!(
            readings(&db.conn, Kind::ProcMinute).len(),
            0,
            "the minute is still open"
        );
        db.flush().unwrap();
        drop(db);
        // the minute open at shutdown must be rebuilt from its points, not dropped
        let mut db = open(&dir);
        db.write(&proc_sample(140, vec![proc_row(7, 50, 20.0)])).unwrap();
        db.write(&proc_sample(180, vec![proc_row(7, 50, 0.0)])).unwrap();
        use store::proc_minute::*;
        let rows = readings(&db.conn, Kind::ProcMinute);
        assert_eq!(rows.keys(), [(1, 120)]);
        let real = |column| rows.real(0, column);
        assert_eq!(
            [
                real(CPU_AVG),
                real(CPU_MAX),
                real(RSS_AVG),
                real(READ_AVG),
                real(WRITE_AVG)
            ],
            [Some(20.0), Some(30.0), Some(1000.0), Some(10.0), None]
        );
        assert_eq!((rows.int(0, FDS_MAX), rows.int(0, COUNT)), (Some(3), Some(3)));
        assert_eq!(readings(&db.conn, Kind::ProcPoints).len(), 4);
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
                readings(&db.conn, Kind::ProcPoints).len(),
                readings(&db.conn, Kind::ProcMinute).len(),
                count(&db, "procs")
            ),
            (1, 2, 2)
        );
        // 8 days later: the first process is past every window
        db.write(&proc_sample(180 + 8 * 86400, vec![proc_row(8, 60, 1.0)]))
            .unwrap();
        assert_eq!(
            (
                readings(&db.conn, Kind::ProcPoints).len(),
                readings(&db.conn, Kind::ProcMinute).len(),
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
        db.flush().unwrap();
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
        assert_eq!(
            readings(&db.conn, Kind::Points).len(),
            0,
            "an events record is not a sample"
        );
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

    pub(super) fn conn(remote: u32, rx: u64) -> Row {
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

    pub(super) fn conns(t: i64, rows: Vec<Row>) -> Value {
        json!({"type": "connections", "t": t, "rows": rows})
    }

    pub(super) fn stored(db: &Db, table: &str) -> Vec<(i64, i64, i64, Option<i64>)> {
        db.conn
            .prepare(&format!("SELECT t, count, rx, rtt_min_us FROM {table} ORDER BY t"))
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    pub(super) fn addresses(db: &Db) -> Vec<Vec<u8>> {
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
        assert_eq!(readings(&db.conn, Kind::Points).len(), 2);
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
        erase::tests::erase(&mut db, &["connections"], Some(day * 2 + 1800), Some(day * 2 + 3600));
        assert_eq!(addresses(&db), [1, 2, 4, 200].map(addr));
        assert!(!on_disk(3), "nor in free pages or the log");
        let half: Vec<_> = stored(&db, "conn_hourly")
            .into_iter()
            .filter(|r| r.0 == day * 2)
            .collect();
        assert_eq!(half.iter().map(|r| r.2).sum::<i64>(), 10, "the half hour that stays");

        erase::tests::erase(&mut db, &["connections"], None, Some(1));
        assert_eq!(addresses(&db).len(), 3, "an hour whose minutes are gone goes whole");
        erase::tests::erase(&mut db, &["connections"], None, None);
        for table in ["conn_1m", "conn_hourly", "conn_owners", "units", "programs"] {
            assert_eq!(count(&db, table), 0, "{table}");
        }
    }
    pub(super) const NOON: i64 = 1_760_011_200;

    struct Dice(u64);

    impl Dice {
        fn roll(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 as f64 / 1e3
        }
    }

    /// A minute's sample of 40 series and 20 processes whose numbers do not compress.
    fn busy(t: i64, dice: &mut Dice) -> Value {
        let mut s = proc_sample(t, (0..20).map(|pid| proc_row(pid, 50, dice.roll())).collect());
        let temps: serde_json::Map<String, Value> = (0..40).map(|i| (format!("t{i}"), dice.roll().into())).collect();
        s["hwmon"] = json!({"chip": {"temp": temps}});
        s["errors"] = json!({"gpu": "no answer"});
        s
    }

    pub(super) fn event(t: i64, kind: &str, data: Value) -> Value {
        json!({"type": "events", "t": t, "events": [
            {"t": t, "kind": kind, "key": kind, "boot_id": null, "summary": kind, "data": data}]})
    }

    /// Hours of everything that is recorded, ending at `NOON`, packed as it goes.
    pub(super) fn recorded(db: &mut Db, hours: i64) {
        let mut dice = Dice(7);
        for t in (NOON - hours * HOUR..=NOON).step_by(60) {
            let mut sample = busy(t, &mut dice);
            // one that runs for this hour only
            let short = proc_row(100 + (t / HOUR % 1000) as u32, 60, dice.roll());
            sample["processes"]["table"].as_array_mut().unwrap().push(short);
            db.write(&sample).unwrap();
            if t % HOUR == 0 {
                db.write(&conns(t, (0..20).map(|n| conn(n, 1)).collect())).unwrap();
                for (kind, data) in [
                    ("packages", json!({})),
                    ("boot_end", json!({"clean": true})),
                    ("alert", json!({"ended": t})),
                    ("crash", json!({"last_us": t * 1_000_000})),
                ] {
                    db.write(&event(t, kind, data)).unwrap();
                }
                db.write(&event(t + 1, "boot_end", json!({"clean": false}))).unwrap();
                work(db);
            }
        }
        db.flush().unwrap();
        work(db);
    }

    fn limited(db: &mut Db, mb: u32) {
        db.retention.max_mb = Some(mb);
        db.upkeep.trim = Trouble::default();
    }

    /// What is left of each part, in the order in which they are to go.
    fn left(db: &Db) -> [i64; 6] {
        let one = |sql: &str| db.conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        let blocks = |table: &str, from: i64, to: i64, span: i64| {
            let key = |t: i64| (t / span) << 32;
            one(&format!(
                "SELECT count(*) FROM {table} WHERE key >= {} AND key < {}",
                key(from),
                key(to)
            ))
        };
        let detail = |from, to| blocks("packed_points", from, to, HOUR) + blocks("packed_proc_points", from, to, HOUR);
        let day = NOON / 86400 * 86400;
        [
            detail(0, NOON - DETAIL_KEPT_S),
            blocks("packed_rollup_1m", 0, NOON - HOUR, 6 * HOUR)
                + blocks("packed_proc_rollup_1m", 0, NOON - HOUR, 6 * HOUR),
            one("SELECT count(*) FROM conn_hourly") - 40,
            one("SELECT count(*) FROM events WHERE kind = 'packages' OR data LIKE '%true%'") - 4,
            blocks("packed_rollup_15m", 0, day, 86400),
            detail(NOON - DETAIL_KEPT_S, NOON - HOUR),
        ]
        .map(|n| n.max(0))
    }

    #[test]
    fn the_most_detailed_and_oldest_goes_first_and_alerts_never() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        recorded(&mut db, 60);
        let whole = left(&db);
        assert!(whole.iter().all(|n| *n > 0), "{whole:?}");
        let fast = |db: &Db| {
            db.conn
                .query_row(
                    "SELECT count(*) FROM events WHERE kind IN ('alert', 'crash')
             OR data LIKE '%false%'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap()
        };
        let alerts = fast(&db);
        let points = times_of(&dir, Kind::Points);
        let minutes = rollup(&db, Kind::Minute);

        limited(&mut db, 0);
        let mut before = whole;
        let mut steps = 0;
        while db.drop_oldest().unwrap() {
            let now = left(&db);
            let gone = (0..6).find(|i| now[*i] < before[*i]);
            if let Some(part) = gone {
                assert!(
                    before[..part].iter().all(|n| *n == 0),
                    "part {part} went while something more detailed was left: {before:?}"
                );
            }
            let kept = times_of(&dir, Kind::Points);
            assert!(
                points.ends_with(&kept),
                "always from the oldest end, and each reading once"
            );
            assert!(minutes.ends_with(&rollup(&db, Kind::Minute)));
            for kind in [Kind::ProcPoints, Kind::ProcMinute] {
                let ids: HashSet<i64> = readings(&db.conn, kind).keys().iter().map(|k| k.0).collect();
                let named = |id: &i64| {
                    (db.conn.prepare("SELECT 1 FROM procs WHERE id = ?1").unwrap())
                        .exists([id])
                        .unwrap()
                };
                assert!(ids.iter().all(named), "a reading without its process");
            }
            before = now;
            steps += 1;
            assert!(steps < 500, "it never ends");
        }
        assert_eq!(before, [0; 6]);
        assert_eq!(
            fast(&db),
            alerts,
            "alerts, crashes and power cuts are what people come back for"
        );
        assert!(
            times_of(&dir, Kind::Points).contains(&(NOON - 600)),
            "the last hour stays"
        );
        let orphans: i64 = (db.conn)
            .query_row(
                "SELECT count(*) FROM conn_owners WHERE id NOT IN (SELECT owner_id FROM conn_hourly)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(orphans, 0);
        let procs = count(&db, "procs");
        assert!(
            (20..28).contains(&procs),
            "{procs}: those still running, and those of the last hours"
        );
    }

    #[test]
    fn a_lowered_limit_is_reached_in_small_steps_and_the_file_follows() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        recorded(&mut db, 60);
        let quarters = rollup(&db, Kind::Quarter);
        let before = db.used().unwrap();
        assert!(before > 7 << 19, "{before}");
        drop(db);
        let mut db = open(&dir);
        limited(&mut db, 3);
        work(&mut db);
        assert_eq!(db.used().unwrap(), before, "not before the time is known");
        db.write(&busy(NOON + 60, &mut Dice(3))).unwrap();
        let mut steps = 0;
        while db.used().unwrap() > db.limit() {
            assert!(db.step().is_some());
            steps += 1;
        }
        assert!(
            steps > 2,
            "each lets go of the database, so readings are written in between: {steps}"
        );
        work(&mut db);
        let (used, limit) = (db.used().unwrap(), db.limit());
        assert!(used <= limit / 100 * 95, "or the next hour would start it again");
        assert!(used > limit / 100 * 75, "no more goes than has to: {used}");
        assert!(db.pages("page_count").unwrap() * 4096 <= limit, "free pages count too");
        let now = rollup(&db, Kind::Quarter);
        assert_eq!(
            now[..quarters.len() - 1],
            quarters[..quarters.len() - 1],
            "the coarse level is whole"
        );
        assert!(!db.upkeep.trimming);
    }

    #[test]
    fn a_limit_that_cannot_be_kept_is_said_once_and_does_not_stop_the_recording() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        recorded(&mut db, 30);
        limited(&mut db, 0);
        work(&mut db);
        let said = db.upkeep.trim.said.clone().unwrap();
        assert!(said.contains("nothing left to remove"), "{said}");
        assert!(count(&db, "events") > 60, "alerts and crashes are left");
        let mut dice = Dice(5);
        for minute in 1..20 {
            db.write(&busy(NOON + minute * 60, &mut dice)).unwrap();
            let mut steps = 0;
            while db.step().is_some() {
                steps += 1;
                assert!(steps < 100, "it is tried again only after a while");
            }
        }
        assert!(times_of(&dir, Kind::Points).contains(&(NOON + 1080)));
        db.upkeep.trim.retry = Some(Instant::now());
        work(&mut db);
        assert_eq!(db.upkeep.trim.said, Some(said), "the same words are not printed twice");
    }

    #[test]
    fn a_kill_while_the_history_is_cut_down_leaves_whole_spans() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        recorded(&mut db, 60);
        let (points, quarters) = (times_of(&dir, Kind::Points), rollup(&db, Kind::Quarter));
        let mut dice = Dice(3);
        for restart in 1..=30 {
            limited(&mut db, 3);
            db.write(&busy(NOON + restart * 60, &mut dice)).unwrap();
            db.step();
            std::mem::forget(db);
            db = open(&dir);
            let sound: String = db.conn.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
            assert_eq!(sound, "ok");
            let kept = times_of(&dir, Kind::Points);
            let old: Vec<i64> = kept.iter().copied().filter(|t| *t <= NOON).collect();
            assert!(points.ends_with(&old));
            assert_eq!(
                rollup(&db, Kind::Quarter)[..quarters.len() - 1],
                quarters[..quarters.len() - 1]
            );
        }
        assert!(times_of(&dir, Kind::Points)[0] > points[0], "it goes on where it was");
    }

    #[test]
    fn a_clock_that_is_wrong_removes_nothing_that_was_recorded_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        recorded(&mut db, 60);
        let before = left(&db);
        limited(&mut db, 1);
        // an empty clock battery, until the time comes from the network
        db.write(&busy(86400, &mut Dice(3))).unwrap();
        work(&mut db);
        assert_eq!(left(&db), before);
        limited(&mut db, 3);
        db.write(&busy(NOON + 60, &mut Dice(4))).unwrap();
        work(&mut db);
        assert!(left(&db)[0] < before[0] && db.used().unwrap() <= db.limit());
        assert!(times_of(&dir, Kind::Points).contains(&(NOON - 600)));
    }

    #[test]
    fn an_app_that_is_reading_sees_the_history_of_one_moment_while_it_is_cut() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        recorded(&mut db, 30);
        let app = Connection::open(dir.path().join("h.db")).unwrap();
        let tx = app.unchecked_transaction().unwrap();
        let all = || KINDS.map(|k| Reader::default().read(&tx, k, Ids::All, 0, i64::MAX).unwrap().len());
        let before = all();
        limited(&mut db, 1);
        work(&mut db);
        assert!(left(&db)[0] == 0);
        assert_eq!(all(), before);
    }

    #[test]
    fn nothing_goes_for_size_while_an_old_history_is_converted() {
        let dir = tempfile::tempdir().unwrap();
        let now = crate::daemon::unix_now() as i64 / 3600 * 3600;
        let (mut raw, _) = single_rows(&dir, now - 10 * 3600);
        let mut db = open(&dir);
        limited(&mut db, 0);
        db.write(&sample(now, 1.0)).unwrap();
        raw.push(now);
        while store::converting(&db.conn).unwrap() {
            if count(&db, "packed_points") > 0 && db.upkeep.convert.said.is_none() {
                on_disk(&mut db, 1000 << 30, 0);
                work(&mut db);
                assert!(db.upkeep.convert.said.is_some(), "it waits for space");
                on_disk(&mut db, 1000 << 30, ROOMY);
                db.upkeep.convert.retry = None;
            }
            assert_eq!(
                times_of(&dir, Kind::Points),
                raw,
                "it is about to become many times smaller"
            );
            assert!(db.status.latest().unwrap().converting);
            assert!(db.step().is_some());
        }
        work(&mut db);
        assert_eq!(times_of(&dir, Kind::Points), [now], "then the limit holds");
        assert!(!db.status.latest().unwrap().converting);
    }

    #[test]
    fn meta_says_what_each_kind_takes_and_from_when_without_counting_at_each_sample() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        recorded(&mut db, 30);
        db.sizes.t = None;
        db.write(&busy(NOON + 4000, &mut Dice(3))).unwrap();
        work(&mut db);
        let status = db.status.latest().unwrap();
        let used = db.used().unwrap();
        assert_eq!(status.kinds.keys().count(), history::KINDS.len());
        let sum: u64 = status.kinds.values().map(|k| k.bytes).sum();
        assert!(sum > used / 10 * 8 && sum <= used, "{sum} of {used}");
        let oldest = |kind: &str| status.kinds[kind].oldest;
        for kind in ["points", "minutes", "processes", "events", "connections"] {
            assert_eq!(oldest(kind), Some(NOON - 30 * HOUR), "{kind}");
        }
        assert_eq!(
            (status.limit_bytes, status.limit_set, status.reduced),
            (500 << 20, false, false)
        );

        assert!(db.status.changed().is_none(), "said once");
        db.write(&busy(NOON + 4060, &mut Dice(3))).unwrap();
        work(&mut db);
        assert!(db.status.changed().is_none());
        db.write(&busy(NOON + 8000, &mut Dice(3))).unwrap();
        work(&mut db);
        assert!(db.status.changed().is_some());
        let counted = db.sizes.t;
        assert_eq!(
            counted,
            Some((NOON + 4000) / 60 * 60),
            "bytes are read from the whole file, so not each hour"
        );
        drop(db);
        assert_eq!(
            open(&dir).status.latest().unwrap().kinds,
            status.kinds,
            "nor again at each start"
        );
    }

    fn quarters_alike(a: &Db, b: &Db) {
        let (a, b) = (rollup(a, Kind::Quarter), rollup(b, Kind::Quarter));
        assert_eq!(a.len(), b.len());
        for (a, b) in a.iter().zip(&b) {
            assert_eq!((a.0, a.1, a.3, a.4), (b.0, b.1, b.3, b.4));
            assert!((a.2 - b.2).abs() < 1e-6, "{a:?} {b:?}");
        }
    }

    const ROOMY: u64 = 500 << 30;
    const NEARLY_FULL: u64 = 1 << 30;

    #[test]
    fn quarters_are_whole_over_a_nearly_full_disk_restarts_and_kills() {
        let (whole, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut never_full = open(&whole);
        let mut db = open(&dir);
        let mut samples = Vec::new();
        let mut free = ROOMY;
        for i in 0..1800 {
            let t = NOON + 7 + i * 5;
            let s = sample(t, (i * 7919 % 100) as f64);
            match i {
                // each within a minute and within a quarter
                250 => free = NEARLY_FULL,
                1000 => free = ROOMY,
                1300 => free = NEARLY_FULL,
                _ => {}
            }
            on_disk(&mut db, 1000 << 30, free);
            match i {
                // killed with readings held, in each way of recording and just after a change
                100 | 263 | 360 | 500 | 790 | 1009 | 1015 | 1200 | 1500 => {
                    std::mem::forget(db);
                    let log = logged(&dir, &samples, "");
                    db = open(&dir);
                    on_disk(&mut db, 1000 << 30, free);
                    db.refill(&log).unwrap();
                }
                // stopped, or asked by an app for what is held
                320 | 1100 | 1400 => {
                    db.flush().unwrap();
                    drop(db);
                    db = open(&dir);
                    on_disk(&mut db, 1000 << 30, free);
                }
                400 | 401 | 1600 => db.flush().unwrap(),
                _ => {}
            }
            db.write(&s).unwrap();
            never_full.write(&s).unwrap();
            samples.push(s);
            if i % 90 == 0 {
                work(&mut db);
                work(&mut never_full);
            }
        }
        on_disk(&mut db, 1000 << 30, ROOMY);
        for db in [&mut db, &mut never_full] {
            for minute in 0..2 {
                db.write(&sample(NOON + 7 + 3 * HOUR + minute * 60, 1.0)).unwrap();
            }
        }

        quarters_alike(&db, &never_full);
        let (raw, all) = (times_of(&dir, Kind::Points), times_of(&whole, Kind::Points));
        assert!(
            raw.len() > all.len() / 4 && raw.len() < all.len() / 4 * 3,
            "{} of {}",
            raw.len(),
            all.len()
        );
        assert!(all.starts_with(&raw[..200]), "what was stored before stays");
        work(&mut db);
        work(&mut never_full);
        quarters_alike(&db, &never_full);
    }

    #[test]
    fn a_restart_does_not_count_the_last_full_minute_again_once_its_average_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.retention.rollup_1m_days = 1;
        for t in [NOON, NOON + 20, NOON + 60] {
            db.write(&sample(t, 5.0)).unwrap();
        }
        on_disk(&mut db, 1000 << 30, NEARLY_FULL);
        for hours in 1..47 {
            db.write(&sample(NOON + hours * HOUR, 5.0)).unwrap();
            work(&mut db);
        }
        assert!(times_of(&dir, Kind::Minute).is_empty() && !times_of(&dir, Kind::Points).is_empty());
        drop(db);
        let mut db = open(&dir);
        on_disk(&mut db, 1000 << 30, ROOMY);
        for minutes in 0..3 {
            db.write(&sample(NOON + 47 * HOUR + minutes * 60, 5.0)).unwrap();
        }
        assert_eq!(rollup(&db, Kind::Quarter)[0], (NOON, 5.0, 5.0, 5.0, 3));
    }

    #[test]
    fn a_nearly_full_disk_takes_only_quarters_events_and_alerts() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let mut dice = Dice(9);
        for minute in 0..10 {
            db.write(&busy(NOON + minute * 60, &mut dice)).unwrap();
        }
        db.write(&conns(NOON, vec![conn(1, 1)])).unwrap();
        let tables = ["recent", "snapshots", "errors", "procs", "conn_1m", "conn_hourly"];
        on_disk(&mut db, 1000 << 30, NEARLY_FULL);
        db.write(&busy(NOON + 600, &mut dice)).unwrap();
        assert!(db.status.changed().unwrap().reduced);
        let before = tables.map(|t| count(&db, t));
        let kept = (times_of(&dir, Kind::Points), times_of(&dir, Kind::Minute));
        assert!(
            kept.0.contains(&(NOON + 540)) && kept.1.contains(&(NOON + 540)),
            "what came before is all written"
        );
        let mut new = busy(NOON + 660, &mut dice);
        new["processes"]["table"]
            .as_array_mut()
            .unwrap()
            .push(proc_row(99, 60, 1.0));
        db.write(&new).unwrap();
        db.write(&conns(NOON + 660, vec![conn(2, 1)])).unwrap();
        db.write(&event(NOON + 660, "alert", json!({"ended": null}))).unwrap();
        db.write(&event(NOON + 660, "crash", json!({}))).unwrap();
        for minute in 12..40 {
            db.write(&busy(NOON + minute * 60, &mut dice)).unwrap();
        }
        assert_eq!(tables.map(|t| count(&db, t)), before);
        assert_eq!(count(&db, "events"), 2);
        let quarters = rollup(&db, Kind::Quarter);
        assert!(quarters.iter().any(|q| q.0 == NOON + 900 && q.4 == 15), "{quarters:?}");
        on_disk(&mut db, 1000 << 30, ROOMY);
        for minute in 40..43 {
            db.write(&busy(NOON + minute * 60, &mut dice)).unwrap();
        }
        assert!(!db.status.changed().unwrap().reduced);
        assert!(times_of(&dir, Kind::Points).contains(&(NOON + 2400)));
        assert_eq!(count(&db, "procs"), 20);
    }

    #[test]
    fn a_disk_that_hovers_at_the_mark_does_not_switch_back_and_forth() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        let mut modes = Vec::new();
        let gb = |n: f64| (n * f64::from(1 << 30)) as u64;
        for (minute, free) in [3.0, 2.1, 1.9, 2.1, 1.9, 2.4, 1.9, 2.4, 2.6, 2.1, 2.4]
            .into_iter()
            .enumerate()
        {
            on_disk(&mut db, 1000 << 30, gb(free));
            db.write(&sample(NOON + minute as i64 * 60, 1.0)).unwrap();
            if minute == 5 {
                drop(db);
                db = open(&dir);
            }
            modes.push(db.reduced);
        }
        let (f, t) = (false, true);
        assert_eq!(modes, [f, f, t, t, t, t, t, t, f, f, f]);
        // a small disk is nearly full later, or a card of 16 GB would never record in full
        on_disk(&mut db, 16 << 30, gb(0.9));
        db.write(&sample(NOON + 900, 1.0)).unwrap();
        assert!(!db.reduced);
        on_disk(&mut db, 16 << 30, gb(0.7));
        db.write(&sample(NOON + 960, 1.0)).unwrap();
        assert!(db.reduced);
    }

    #[test]
    fn a_disk_with_no_room_at_all_loses_no_quarter_it_can_hold() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir);
        db.write(&sample(NOON, 1.0)).unwrap();
        on_disk(&mut db, 1000 << 30, 0);
        db.write(&sample(NOON + 60, 2.0)).unwrap();
        assert!(db.reduced);
        db.conn.pragma_update(None, "query_only", true).unwrap();
        assert!(db.write(&sample(NOON + 900, 3.0)).is_err());
        on_disk(&mut db, 1000 << 30, ROOMY);
        assert!(
            db.write(&sample(NOON + 960, 4.0)).is_err() && db.reduced,
            "not until the quarters are safe"
        );
        db.conn.pragma_update(None, "query_only", false).unwrap();
        db.write(&sample(NOON + 1020, 5.0)).unwrap();
        db.write(&sample(NOON + 1080, 6.0)).unwrap();
        let quarters = rollup(&db, Kind::Quarter);
        assert_eq!(quarters, [(NOON, 1.0, 1.5, 2.0, 2), (NOON + 900, 3.0, 4.0, 5.0, 3)]);
    }
}
