use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use schema::processes::Process;
use store::{Ids, Kind, Reader, Readings, minute, proc, proc_minute};

use crate::live::socket_path;
use crate::net;

const RAW_MAX_S: i64 = 6 * 3600;
const MINUTE_MAX_S: i64 = 7 * 86400;

/// One plotted step. A bucket with no data is absent, never zero, so a chart can leave the gap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bucket {
    pub t: i64,
    pub min: f64,
    pub avg: f64,
    pub max: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Raw,
    Minute,
    Quarter,
}

impl Tier {
    pub fn for_span(span_s: i64) -> Self {
        if span_s <= RAW_MAX_S {
            Self::Raw
        } else if span_s <= MINUTE_MAX_S {
            Self::Minute
        } else {
            Self::Quarter
        }
    }

    fn resolution_s(self) -> i64 {
        match self {
            Self::Raw => 1,
            Self::Minute => 60,
            Self::Quarter => 900,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProcField {
    Cpu,
    Rss,
    Threads,
    Fds,
    Read,
    Write,
}

impl ProcField {
    fn raw(self) -> usize {
        match self {
            Self::Cpu => proc::CPU,
            Self::Rss => proc::RSS,
            Self::Threads => proc::THREADS,
            Self::Fds => proc::FDS,
            Self::Read => proc::READ,
            Self::Write => proc::WRITE,
        }
    }

    fn minute(self) -> [usize; 3] {
        match self {
            Self::Cpu => [proc_minute::CPU_AVG, proc_minute::CPU_AVG, proc_minute::CPU_MAX],
            Self::Rss => [proc_minute::RSS_AVG, proc_minute::RSS_AVG, proc_minute::RSS_MAX],
            Self::Threads => [proc_minute::THREADS_MAX; 3],
            Self::Fds => [proc_minute::FDS_MAX; 3],
            Self::Read => [proc_minute::READ_AVG; 3],
            Self::Write => [proc_minute::WRITE_AVG; 3],
        }
    }

    /// Minutes keep these as whole numbers, and so do averages of minutes.
    fn whole(self) -> bool {
        matches!(self, Self::Threads | Self::Fds)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Proc {
    pub id: i64,
    pub pid: i64,
    pub start_time: i64,
    pub comm: String,
    pub cmdline: Option<String>,
    pub user: Option<String>,
    pub first_t: i64,
    pub last_t: i64,
}

/// One stored process reading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProcPoint {
    pub t: i64,
    pub cpu_pct: Option<f64>,
    pub rss_bytes: Option<i64>,
}

fn proc_row(r: &rusqlite::Row) -> rusqlite::Result<Proc> {
    Ok(Proc {
        id: r.get(0)?,
        pid: r.get(1)?,
        start_time: r.get(2)?,
        comm: r.get(3)?,
        cmdline: r.get(4)?,
        user: r.get(5)?,
        first_t: r.get(6)?,
        last_t: r.get(7)?,
    })
}

/// Read-only view of `history.db` as it was at the first query; for one load, as it holds up the write-ahead log's reuse.
pub struct History {
    conn: Connection,
    reader: Reader,
    oldest: RefCell<HashMap<(Kind, i64), Option<i64>>>,
    has_seen: OnceCell<()>,
    /// Whether `procs` has `ppid` and `cgroup_id`; a database from an older daemon lacks them. Checked once.
    has_origin: Cell<Option<bool>>,
}

/// Longest recorded ancestor chain, the process included.
const MAX_LINEAGE: usize = 16;

/// Where a recorded process came from: its cgroup path and the recorded ancestors, the process first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub cgroup: String,
    pub chain: Vec<(u32, String)>,
}

pub fn db_path() -> PathBuf {
    if cfg!(any(test, feature = "test-support")) {
        return PathBuf::from("/dev/null/history.db");
    }
    let base = match std::env::var_os("XDG_DATA_HOME") {
        Some(dir) if Path::new(&dir).is_absolute() => PathBuf::from(dir),
        _ => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"),
    };
    base.join("sysman/history.db")
}

/// Bucket width in seconds: about `buckets` steps over the span, whole multiples of the tier's resolution.
fn width(tier: Tier, from: i64, to: i64, buckets: u32) -> i64 {
    let res = tier.resolution_s();
    let n = i64::from(buckets.max(1));
    let raw = ((to - from).max(1) + n - 1) / n;
    (raw + res - 1) / res * res
}

/// The step `series` will use for this span, so callers can bucket live points on the same grid.
pub fn bucket_width(from: i64, to: i64, buckets: u32) -> i64 {
    width(Tier::for_span(to - from), from, to, buckets)
}

/// The daemon writes its samples once a minute; twice that leaves room for a slow disk.
const HELD_S: i64 = 120;
/// Processes are read this often, so asking sooner brings no more of them.
const ASK_EVERY: Duration = Duration::from_secs(10);
const ASK_TIMEOUT: Duration = Duration::from_secs(5);

/// When the daemon was last asked to write what it holds.
static ASKED: Mutex<Option<Instant>> = Mutex::new(None);

/// Any answer will do: an older daemon does not know the command, and holds nothing.
fn flush(socket: &Path) -> std::io::Result<()> {
    crate::socket::ask(socket, r#"{"cmd":"flush"}"#, ASK_TIMEOUT).map(|_| ())
}

/// The lock is held while asking, so a screen that loads meanwhile waits for the same answer.
fn ask(asked: &Mutex<Option<Instant>>, socket: Option<&Path>, again: Option<Duration>) {
    let mut asked = asked.lock().unwrap_or_else(PoisonError::into_inner);
    let due = asked.is_none_or(|at| again.is_some_and(|again| at.elapsed() >= again));
    if due && socket.is_some_and(|s| flush(s).is_ok()) {
        *asked = Some(Instant::now());
    }
}

impl History {
    /// For a screen with live rings: they hold all since the app started, so the daemon is asked only once.
    pub fn joined(path: &Path) -> Result<Self> {
        ask(&ASKED, socket_path().as_deref(), None);
        Self::open(path)
    }

    /// With every reading up to `to`, for what the live rings do not hold.
    pub fn complete_to(path: &Path, to: i64) -> Result<Self> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        if to > now - HELD_S {
            ask(&ASKED, socket_path().as_deref(), Some(ASK_EVERY));
        }
        Self::open(path)
    }

    pub fn open(path: &Path) -> Result<Self> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags)?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        store::check_version(&conn)?;
        // rows move from table to table as they are packed, so all queries must see the same moment
        conn.execute_batch("BEGIN")?;
        Ok(Self {
            conn,
            reader: Reader::default(),
            oldest: RefCell::default(),
            has_seen: OnceCell::new(),
            has_origin: Cell::default(),
        })
    }

    /// For queries one screen owns.
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn connections_stored(&self) -> Result<i64> {
        Ok(self.conn.query_row(schema::db::CONNECTIONS_STORED, [], |r| r.get(0))?)
    }

    /// Buckets over `[from, to)` for a series named by JSON pointer; empty when the series is unknown.
    pub fn series(&self, path: &str, from: i64, to: i64, buckets: u32) -> Result<Vec<Bucket>> {
        let Some(id) = self.series_id(path)? else {
            return Ok(Vec::new());
        };
        let tier = self.series_tier(id, from, to)?;
        self.stepped(id, tier, (from, to, width(tier, from, to, buckets)))
    }

    /// What a rate per second adds up to over `[from, to)`, after the time of its first reading there.
    pub fn amount(&self, path: &str, from: i64, to: i64) -> Result<Option<(i64, f64)>> {
        let Some(id) = self.series_id(path)? else {
            return Ok(None);
        };
        let tier = self.series_tier(id, from, to)?;
        // wider steps would stretch a short busy time over hours when the computer was off
        let step = tier.resolution_s().max(60);
        let rates = self.stepped(id, tier, (from, to, step))?;
        Ok(rates
            .first()
            .map(|first| (first.t, net::amount(&rates, step, to as f64))))
    }

    fn series_id(&self, path: &str) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row("SELECT id FROM series WHERE path = ?1", [path], |r| r.get(0))
            .optional()?)
    }

    fn stepped(&self, id: i64, tier: Tier, span: (i64, i64, i64)) -> Result<Vec<Bucket>> {
        self.bucketed(series_kind(tier), id, span, |rows, i| match tier {
            Tier::Raw => ([rows.real(i, 0); 3], 1.),
            _ => (
                [minute::MIN, minute::AVG, minute::MAX].map(|c| rows.real(i, c)),
                rows.real(i, minute::COUNT).unwrap_or_default(),
            ),
        })
    }

    pub fn first_recorded(&self) -> Result<Option<i64>> {
        let meta: Option<i64> = self.conn.query_row("SELECT min(t) FROM meta", [], |r| r.get(0))?;
        let quarter = self.reader.first(&self.conn, Kind::Quarter)?;
        Ok(meta.into_iter().chain(quarter).min())
    }

    pub fn proc_minutes(&self, from: i64, to: i64, each: impl FnMut(&Readings)) -> Result<()> {
        self.reader.scan(&self.conn, Kind::ProcMinute, Ids::All, from, to, each)
    }

    pub fn proc_readings(&self, kind: Kind, ids: Ids, from: i64, to: i64, each: impl FnMut(&Readings)) -> Result<()> {
        self.reader.scan(&self.conn, kind, ids, from, to, each)
    }

    /// Every series path that starts with `prefix`.
    pub fn paths(&self, prefix: &str) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT path FROM series WHERE substr(path, 1, length(?1)) = ?1")?;
        let rows = stmt.query_map([prefix], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The newest stored JSON snapshot of a slow module (`netinfo`, `storage`, `power`), with its time.
    pub fn snapshot(&self, module: &str) -> Result<Option<(i64, String)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT t, data FROM snapshots WHERE module = ?1 ORDER BY t DESC LIMIT 1",
                [module],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// Per-process history: `proc_points` up to 6 h, `proc_rollup_1m` beyond or once the raw points are pruned.
    pub fn proc_series(&self, proc_id: i64, field: ProcField, from: i64, to: i64, buckets: u32) -> Result<Vec<Bucket>> {
        let tier = self.proc_tier(&[proc_id], from, to)?;
        let w = width(tier, from, to, buckets);
        let mut out = self.bucketed(proc_kind(tier), proc_id, (from, to, w), |rows, i| match tier {
            Tier::Raw => ([rows.real(i, field.raw()); 3], 1.),
            _ => (
                field.minute().map(|c| rows.real(i, c)),
                rows.real(i, proc_minute::COUNT).unwrap_or_default(),
            ),
        })?;
        if tier != Tier::Raw && field.whole() {
            out.iter_mut().for_each(|b| b.avg = b.avg.trunc());
        }
        Ok(out)
    }

    /// The recorded process instance `(pid, start_time)`, if the daemon has stored it yet.
    pub fn proc_id(&self, pid: u32, start_time: u64) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM procs WHERE pid = ?1 AND start_time = ?2",
                params![pid, start_time as i64],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The cgroup and recorded parent chain of the instance `proc_id`. `None` when the daemon that recorded it
    /// predates the columns or never read its cgroup. The chain stops at PID 1, at a parent that was not recorded,
    /// or at `MAX_LINEAGE`; a parent is the instance with that pid that had started by the child's start.
    pub fn origin(&self, proc_id: i64) -> Result<Option<Origin>> {
        if !self.origin_columns()? {
            return Ok(None);
        }
        let row = self
            .conn
            .query_row(
                "SELECT p.pid, p.comm, p.ppid, p.start_time, c.path FROM procs p
                 LEFT JOIN cgroups c ON c.id = p.cgroup_id WHERE p.id = ?1",
                [proc_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((pid, comm, mut ppid, start, Some(cgroup))) = row else {
            return Ok(None);
        };
        self.seen()?;
        let mut chain = vec![(pid as u32, comm)];
        let mut parent = self.conn.prepare_cached(
            "SELECT pid, comm, ppid, start_time FROM procs WHERE pid = ?1 AND start_time <= ?2
             ORDER BY (last_t >= ?2 OR id IN (SELECT id FROM temp.running WHERE t >= ?2)) DESC, start_time DESC LIMIT 1",
        )?;
        let mut child_start = start;
        while chain.len() < MAX_LINEAGE && chain.last().is_some_and(|(p, _)| *p != 1) {
            let Some(pp) = ppid.filter(|p| *p > 0 && !chain.iter().any(|(c, _)| i64::from(*c) == *p)) else {
                break;
            };
            let found = parent
                .query_row(params![pp, child_start], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                })
                .optional()?;
            let Some((pid, comm, next_ppid, next_start)) = found else {
                break;
            };
            chain.push((pid as u32, comm));
            ppid = next_ppid;
            child_start = next_start;
        }
        Ok(Some(Origin { cgroup, chain }))
    }

    pub(crate) fn origin_columns(&self) -> Result<bool> {
        if let Some(known) = self.has_origin.get() {
            return Ok(known);
        }
        let mut stmt = self.conn.prepare("SELECT name FROM pragma_table_info('procs')")?;
        let names: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let known = ["ppid", "cgroup_id"].iter().all(|c| names.iter().any(|n| n == c));
        self.has_origin.set(Some(known));
        Ok(known)
    }

    /// `procs` with the time each was last seen, which the daemon writes there only once a process is gone.
    pub(crate) fn seen(&self) -> Result<&'static str> {
        if self.has_seen.get().is_none() {
            self.conn.execute_batch(
                "CREATE TEMP TABLE running (id INTEGER PRIMARY KEY, t INTEGER NOT NULL);
                 CREATE TEMP VIEW seen AS
                 SELECT p.id, p.pid, p.start_time, p.comm, p.cmdline, p.user, p.first_t,
                   max(p.last_t, coalesce(a.t, p.last_t)) AS last_t
                 FROM main.procs p LEFT JOIN temp.running a ON a.id = p.id;",
            )?;
            let mut insert = self.conn.prepare("INSERT INTO temp.running VALUES (?1, ?2)")?;
            for (id, t) in self.reader.alive(&self.conn)? {
                insert.execute([id, t])?;
            }
            let _ = self.has_seen.set(());
        }
        Ok("temp.seen")
    }

    /// Processes whose command name contains `name`, ignoring case, most recently seen first.
    pub fn find_procs(&self, name: &str) -> Result<Vec<Proc>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id, pid, start_time, comm, cmdline, user, first_t, last_t FROM {}
             WHERE instr(lower(comm), lower(?1)) > 0 ORDER BY last_t DESC LIMIT 500",
            self.seen()?
        ))?;
        let rows = stmt.query_map([name], proc_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The instances with exactly one of these command names that were still seen at or after `from`.
    pub fn procs_named(&self, names: &[String], from: i64) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id FROM {} WHERE comm = ?1 AND last_t >= ?2",
            self.seen()?
        ))?;
        let mut ids = Vec::new();
        for name in names {
            let rows = stmt.query_map(params![name, from], |r| r.get(0))?;
            ids.extend(rows.collect::<rusqlite::Result<Vec<i64>>>()?);
        }
        Ok(ids)
    }

    /// Every process instance recorded at some point in `[from, to)`.
    pub fn procs_between(&self, from: i64, to: i64) -> Result<Vec<Proc>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id, pid, start_time, comm, cmdline, user, first_t, last_t FROM {}
             WHERE id IN (SELECT id FROM procs WHERE last_t >= ?1 UNION ALL SELECT id FROM temp.running)
             AND last_t >= ?1 AND first_t < ?2",
            self.seen()?
        ))?;
        let rows = stmt.query_map([from, to], proc_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Recorded processes whose name contains `query`, or whose pid is `query`, most recently seen first.
    pub fn search_procs(&self, query: &str, limit: u32) -> Result<Vec<Proc>> {
        let pid = query.trim().parse::<i64>().unwrap_or(-1);
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT id, pid, start_time, comm, cmdline, user, first_t, last_t FROM {}
             WHERE pid = ?2 OR (?2 < 0 AND instr(lower(comm), lower(?1)) > 0) ORDER BY last_t DESC LIMIT ?3",
            self.seen()?
        ))?;
        let rows = stmt.query_map(params![query.trim(), pid, limit], proc_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Each process's newest `proc_points` row in `(t - within, t]`, busiest first.
    pub fn procs_at(&self, t: i64, within: i64, limit: u32) -> Result<Vec<(Proc, ProcPoint)>> {
        let rows = (self.reader).read(&self.conn, Kind::ProcPoints, Ids::All, t - within + 1, t + 1)?;
        let mut newest: HashMap<i64, usize> = HashMap::new();
        for (i, (id, t)) in rows.keys().iter().enumerate() {
            let known = newest.entry(*id).or_insert(i);
            if rows.keys()[*known].1 < *t {
                *known = i;
            }
        }
        let mut newest: Vec<usize> = newest.into_values().collect();
        let cpu = |i: usize| rows.real(i, proc::CPU).unwrap_or(f64::NEG_INFINITY);
        newest.sort_by(|a, b| cpu(*b).total_cmp(&cpu(*a)).then(rows.keys()[*a].cmp(&rows.keys()[*b])));
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT id, pid, start_time, comm, cmdline, user, first_t, last_t FROM {} WHERE id = ?1",
            self.seen()?
        ))?;
        let mut out = Vec::new();
        for i in newest {
            if out.len() == limit as usize {
                break;
            }
            let (id, t) = rows.keys()[i];
            let point = ProcPoint {
                t,
                cpu_pct: rows.real(i, proc::CPU),
                rss_bytes: rows.int(i, proc::RSS),
            };
            out.extend(stmt.query_row([id], proc_row).optional()?.map(|p| (p, point)));
        }
        Ok(out)
    }

    /// What `procs_at` would give for the scan `table` read at `t`, which history may not hold yet.
    pub fn procs_in(&self, table: &[Process], t: i64, limit: usize) -> Result<Vec<(Proc, ProcPoint)>> {
        let mut rows: Vec<&Process> = table.iter().collect();
        rows.sort_by(|a, b| b.cpu_pct.total_cmp(&a.cpu_pct));
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT id, pid, start_time, comm, cmdline, user, first_t, last_t FROM {}
             WHERE pid = ?1 AND start_time = ?2",
            self.seen()?
        ))?;
        let mut out = Vec::new();
        for r in rows.into_iter().take(limit) {
            let proc = stmt
                .query_row(params![r.pid, r.start_time as i64], proc_row)
                .optional()?;
            let point = ProcPoint {
                t,
                cpu_pct: Some(r.cpu_pct),
                rss_bytes: Some(r.rss_bytes as i64),
            };
            out.extend(proc.map(|p| (p, point)));
        }
        Ok(out)
    }

    /// The total of `field` over the instances `ids`, summed at each instant before bucketing, so
    /// a restart counts once and the band shows the swing of the total, not of one member.
    pub fn procs_sum(&self, ids: &[i64], field: ProcField, from: i64, to: i64, buckets: u32) -> Result<Vec<Bucket>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let tier = self.proc_tier(ids, from, to)?;
        let w = width(tier, from, to, buckets);
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        // A minute's total is the sample-weighted sum over the minute's scans; an instance that ran for
        // part of it adds only that part.
        let mut totals: BTreeMap<i64, (f64, f64)> = BTreeMap::new();
        self.reader
            .scan(&self.conn, proc_kind(tier), Ids::Set(&ids), from, to, |rows| {
                for (i, (_, t)) in rows.keys().iter().enumerate() {
                    let (v, n) = match tier {
                        Tier::Raw => (rows.real(i, field.raw()), 1.),
                        _ => (
                            rows.real(i, field.minute()[1]),
                            rows.real(i, proc_minute::COUNT).unwrap_or_default(),
                        ),
                    };
                    if let Some(v) = v {
                        let total = totals.entry(*t).or_default();
                        *total = (total.0 + v * n, total.1.max(n));
                    }
                }
            })?;
        let mut out = Buckets::default();
        for (t, (sum, n)) in totals {
            let mut total = sum / n;
            if tier != Tier::Raw && field.whole() {
                total = total.trunc();
            }
            out.add(t / w * w, [Some(total); 3], 1.);
        }
        Ok(out.done())
    }

    /// Stored readings of a series in `[from, to)`, from the tier `series` reads.
    pub fn sample_count(&self, path: &str, from: i64, to: i64) -> Result<i64> {
        let id: Option<i64> = self
            .conn
            .query_row("SELECT id FROM series WHERE path = ?1", [path], |r| r.get(0))
            .optional()?;
        let Some(id) = id else {
            return Ok(0);
        };
        let tier = self.series_tier(id, from, to)?;
        self.count(series_kind(tier), id, from, to)
    }

    /// Stored readings of one process in `[from, to)`, from the tier `proc_series` reads.
    pub fn proc_sample_count(&self, proc_id: i64, from: i64, to: i64) -> Result<i64> {
        let tier = self.proc_tier(&[proc_id], from, to)?;
        self.count(proc_kind(tier), proc_id, from, to)
    }

    fn count(&self, kind: Kind, id: i64, from: i64, to: i64) -> Result<i64> {
        let mut n = 0;
        self.reader.scan(&self.conn, kind, Ids::One(id), from, to, |rows| {
            n += match kind {
                Kind::Points | Kind::ProcPoints => rows.len() as i64,
                Kind::ProcMinute => (0..rows.len()).filter_map(|i| rows.int(i, proc_minute::COUNT)).sum(),
                _ => (0..rows.len()).filter_map(|i| rows.int(i, minute::COUNT)).sum(),
            };
        })?;
        Ok(n)
    }

    /// The span's tier, or a coarser one when `from` predates the finer tier's data and the coarser reaches further.
    fn series_tier(&self, id: i64, from: i64, to: i64) -> Result<Tier> {
        let mut tier = Tier::for_span(to - from);
        if tier == Tier::Raw && self.coarser_reaches(Kind::Points, Kind::Minute, id, from)? {
            tier = Tier::Minute;
        }
        if tier == Tier::Minute && self.coarser_reaches(Kind::Minute, Kind::Quarter, id, from)? {
            tier = Tier::Quarter;
        }
        Ok(tier)
    }

    /// Processes have no quarter-hour tier; any member whose raw points are pruned moves them all to minutes.
    fn proc_tier(&self, ids: &[i64], from: i64, to: i64) -> Result<Tier> {
        if Tier::for_span(to - from) != Tier::Raw {
            return Ok(Tier::Minute);
        }
        for &id in ids {
            if self.coarser_reaches(Kind::ProcPoints, Kind::ProcMinute, id, from)? {
                return Ok(Tier::Minute);
            }
        }
        Ok(Tier::Raw)
    }

    fn coarser_reaches(&self, fine: Kind, coarse: Kind, id: i64, from: i64) -> Result<bool> {
        let fine = self.oldest(fine, id)?;
        if fine.is_some_and(|fine| from >= fine) {
            return Ok(false);
        }
        // a rollup carries the start of its bucket, which is before the first point even when nothing was pruned
        let bucket = match coarse {
            Kind::Quarter => Tier::Quarter,
            _ => Tier::Minute,
        }
        .resolution_s();
        Ok(self
            .oldest(coarse, id)?
            .is_some_and(|coarse| fine.is_none_or(|fine| coarse + bucket <= fine)))
    }

    fn oldest(&self, kind: Kind, id: i64) -> Result<Option<i64>> {
        if let Some(&t) = self.oldest.borrow().get(&(kind, id)) {
            return Ok(t);
        }
        let t = self.reader.oldest(&self.conn, kind, id)?;
        self.oldest.borrow_mut().insert((kind, id), t);
        Ok(t)
    }

    fn bucketed(
        &self,
        kind: Kind,
        id: i64,
        (from, to, width): (i64, i64, i64),
        row: impl Fn(&Readings, usize) -> ([Option<f64>; 3], f64),
    ) -> Result<Vec<Bucket>> {
        let mut out = Buckets::default();
        self.reader.scan(&self.conn, kind, Ids::One(id), from, to, |rows| {
            for (i, (_, t)) in rows.keys().iter().enumerate() {
                let (values, n) = row(rows, i);
                out.add(t / width * width, values, n);
            }
        })?;
        Ok(out.done())
    }
}

fn series_kind(tier: Tier) -> Kind {
    match tier {
        Tier::Raw => Kind::Points,
        Tier::Minute => Kind::Minute,
        Tier::Quarter => Kind::Quarter,
    }
}

fn proc_kind(tier: Tier) -> Kind {
    match tier {
        Tier::Raw => Kind::ProcPoints,
        _ => Kind::ProcMinute,
    }
}

#[derive(Default)]
struct Buckets {
    done: Vec<Bucket>,
    open: Option<(i64, [Option<f64>; 3], f64)>,
}

impl Buckets {
    fn add(&mut self, t: i64, [lo, avg, hi]: [Option<f64>; 3], n: f64) {
        if self.open.is_some_and(|(open, ..)| open != t) {
            self.close();
        }
        let (_, [min, sum, max], count) = self.open.get_or_insert((t, [None; 3], 0.));
        *min = min.map_or(lo, |m| Some(lo.map_or(m, |v| m.min(v))));
        *max = max.map_or(hi, |m| Some(hi.map_or(m, |v| m.max(v))));
        if let Some(v) = avg {
            *sum = Some(sum.unwrap_or_default() + v * n);
            *count += n;
        }
    }

    fn close(&mut self) {
        if let Some((t, [Some(min), Some(sum), Some(max)], n)) = self.open.take() {
            let avg = sum / n;
            self.done.push(Bucket { t, min, avg, max });
        }
    }

    fn done(mut self) -> Vec<Bucket> {
        self.close();
        self.done
    }
}

#[cfg(test)]
mod compare;

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// A daemon that answers every line with `reply`, and how often it was asked to write.
    fn daemon(dir: &tempfile::TempDir, reply: &'static str) -> (PathBuf, Arc<AtomicUsize>) {
        let path = dir.path().join("sysman.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                assert_eq!(line, "{\"cmd\":\"flush\"}\n");
                count.fetch_add(1, Ordering::SeqCst);
                writeln!(&stream, "{reply}").unwrap();
            }
        });
        (path, asked)
    }

    #[test]
    fn the_daemon_is_asked_to_write_once_for_the_rings_and_seldom_for_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let (path, count) = daemon(&dir, r#"{"type":"flush"}"#);
        let count = || count.load(Ordering::SeqCst);
        let asked = Mutex::new(None);
        ask(&asked, None, None);
        ask(&asked, Some(&dir.path().join("nobody.sock")), None);
        assert!(
            asked.lock().unwrap().is_none(),
            "a daemon that starts later is still asked"
        );
        for _ in 0..3 {
            ask(&asked, Some(&path), None);
        }
        assert_eq!(
            count(),
            1,
            "each time costs a page per series, so a chart that reloads must not ask again"
        );
        ask(&asked, Some(&path), Some(ASK_EVERY));
        assert_eq!(count(), 1);
        ask(&asked, Some(&path), Some(Duration::ZERO));
        assert_eq!(count(), 2, "a process's history has nothing newer than the last answer");
    }

    #[test]
    fn an_older_daemon_is_not_asked_again_and_again() {
        let dir = tempfile::tempdir().unwrap();
        let (path, count) = daemon(&dir, r#"{"error":"unknown command \"flush\"; known: meta"}"#);
        let asked = Mutex::new(None);
        for _ in 0..3 {
            ask(&asked, Some(&path), None);
        }
        assert_eq!(count.load(Ordering::SeqCst), 1, "it writes every sample at once");
    }

    const HOUR: i64 = 3600;
    const DAY: i64 = 86400;

    fn db() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open(dir.path().join("history.db")).unwrap();
        conn.execute_batch(schema::db::PLAIN).unwrap();
        conn.execute_batch(schema::db::SCHEMA).unwrap();
        conn.execute("INSERT INTO series (id, path) VALUES (1, '/cpu/total_pct')", [])
            .unwrap();
        (dir, conn)
    }

    fn history(dir: &tempfile::TempDir) -> History {
        History::open(&dir.path().join("history.db")).unwrap()
    }

    #[test]
    fn connections_stored_grows_with_connections_and_not_with_other_history() {
        let (dir, conn) = db();
        let stored = || history(&dir).connections_stored().unwrap();
        let empty = stored();
        conn.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000)
             INSERT INTO points SELECT 1, i, 0.5 FROM n;",
        )
        .unwrap();
        assert_eq!(stored(), empty);
        conn.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000)
             INSERT INTO conn_1m SELECT i, 1, 'out', 'tcp', x'CB007101', 443, 1, 0, 10, 10, 0, NULL FROM n;",
        )
        .unwrap();
        assert!(stored() > empty + 100_000);
    }

    #[test]
    fn tier_follows_the_span_at_each_boundary() {
        assert_eq!(Tier::for_span(6 * HOUR), Tier::Raw);
        assert_eq!(Tier::for_span(6 * HOUR + 1), Tier::Minute);
        assert_eq!(Tier::for_span(7 * DAY), Tier::Minute);
        assert_eq!(Tier::for_span(7 * DAY + 1), Tier::Quarter);
    }

    #[test]
    fn widths_are_whole_rollup_steps() {
        assert_eq!(width(Tier::Raw, 0, 1800, 120), 15);
        assert_eq!(width(Tier::Minute, 0, DAY, 120), 720);
        assert_eq!(width(Tier::Minute, 0, 7 * HOUR, 120), 240, "210 s rounds up to 4 min");
        assert_eq!(width(Tier::Quarter, 0, 30 * DAY, 120), 21600);
    }

    #[test]
    fn raw_points_bucket_with_a_gap_left_empty() {
        let (dir, conn) = db();
        // 0..60 s every 2 s, nothing from 60 to 120, then 120..180 s.
        for t in (0..60).step_by(2).chain((120..180).step_by(2)) {
            conn.execute(
                "INSERT INTO points (series_id, t, value) VALUES (1, ?1, ?2)",
                params![t, 10.0 + f64::from(t % 10)],
            )
            .unwrap();
        }
        let b = history(&dir).series("/cpu/total_pct", 0, 180, 6).unwrap();
        assert_eq!(
            b.iter().map(|b| b.t).collect::<Vec<_>>(),
            [0, 30, 120, 150],
            "60..120 is a gap"
        );
        assert!(b.iter().all(|b| b.min >= 10.0), "a gap must not read as zero");
        assert_eq!((b[0].min, b[0].max), (10.0, 18.0));
        assert!((b[0].avg - 14.0).abs() < 1e-9);
    }

    #[test]
    fn an_amount_counts_only_the_minutes_that_were_recorded() {
        let (dir, conn) = db();
        let insert = |t: i64| {
            conn.execute("INSERT INTO rollup_1m VALUES (1, ?1, 10, 10, 10, 30)", [t])
                .unwrap()
        };
        for t in [0, 60, 12 * HOUR] {
            insert(t);
        }
        let history = history(&dir);
        let amount = |path, from, to| history.amount(path, from, to).unwrap();
        assert_eq!(amount("/cpu/total_pct", 0, DAY), Some((0, 1800.)));
        assert_eq!(amount("/cpu/total_pct", DAY, 2 * DAY), None, "not known is not zero");
        assert_eq!(amount("/net/interfaces/eth0/rx_bps", 0, DAY), None);
    }

    #[test]
    fn rollups_merge_min_max_and_weight_the_average_by_count() {
        let (dir, conn) = db();
        let base = 1000 * 60;
        // Two minutes merge into one 2-minute bucket: (avg 10 over 30 samples) and (avg 40 over 10).
        for (t, min, avg, max, count) in [(base, 5.0, 10.0, 20.0, 30), (base + 60, 1.0, 40.0, 90.0, 10)] {
            conn.execute(
                "INSERT INTO rollup_1m (series_id, t, min, avg, max, count) VALUES (1, ?1, ?2, ?3, ?4, ?5)",
                params![t, min, avg, max, count],
            )
            .unwrap();
        }
        let b = history(&dir)
            .series("/cpu/total_pct", base, base + 2 * DAY, 1440)
            .unwrap();
        assert_eq!(b.len(), 1);
        assert_eq!((b[0].t, b[0].min, b[0].max), (base, 1.0, 90.0));
        assert!((b[0].avg - 17.5).abs() < 1e-9, "count-weighted, not the mean of means");
    }

    #[test]
    fn long_ranges_read_the_quarter_hour_rollup() {
        let (dir, conn) = db();
        conn.execute(
            "INSERT INTO rollup_1m (series_id, t, min, avg, max, count) VALUES (1, 900, 1, 1, 1, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO rollup_15m (series_id, t, min, avg, max, count) VALUES (1, 900, 7, 7, 7, 1)",
            [],
        )
        .unwrap();
        let h = history(&dir);
        assert_eq!(h.series("/cpu/total_pct", 0, 30 * DAY, 120).unwrap()[0].avg, 7.0);
        assert_eq!(h.series("/cpu/total_pct", 0, 7 * DAY, 120).unwrap()[0].avg, 1.0);
        assert!(h.series("/nope", 0, 7 * DAY, 120).unwrap().is_empty());
    }

    #[test]
    fn a_short_window_older_than_the_raw_points_reads_the_rollups() {
        // raw points are kept 48 h, so a 1 h window from three days ago must come from the minute rollup
        let (dir, conn) = db();
        let now = 200 * DAY;
        let old = now - 3 * DAY;
        let ancient = now - 150 * DAY;
        conn.execute_batch(&format!(
            "INSERT INTO points (series_id, t, value) VALUES (1, {raw}, 5), (1, {now}, 6);
             INSERT INTO rollup_1m (series_id, t, min, avg, max, count) VALUES (1, {old}, 1, 2, 3, 30), (1, {now}, 6, 6, 6, 30);
             INSERT INTO rollup_15m (series_id, t, min, avg, max, count) VALUES (1, {ancient}, 9, 9, 9, 450);",
            raw = now - 2 * DAY,
        ))
        .unwrap();
        let h = history(&dir);
        let b = h.series("/cpu/total_pct", old, old + HOUR, 60).unwrap();
        assert_eq!(b.iter().map(|b| (b.t, b.avg)).collect::<Vec<_>>(), [(old, 2.)]);
        assert_eq!(h.sample_count("/cpu/total_pct", old, old + HOUR).unwrap(), 30);
        let recent = h.series("/cpu/total_pct", now - HOUR, now + 1, 60).unwrap();
        assert_eq!(
            recent.last().map(|b| b.avg),
            Some(6.),
            "a window the raw points cover still reads them"
        );
        assert_eq!(
            h.series("/cpu/total_pct", ancient, ancient + HOUR, 60).unwrap()[0].avg,
            9.,
            "past the minute rollup's retention, the quarter-hour one"
        );
    }

    #[test]
    fn a_series_that_began_within_a_minute_is_not_taken_for_a_pruned_one() {
        // read as minutes, a rate counts for a quarter of the time it held in 15 s buckets
        let (dir, conn) = db();
        conn.execute_batch(
            "INSERT INTO points (series_id, t, value) VALUES (1, 2748, 5), (1, 3590, 6);
             INSERT INTO rollup_1m (series_id, t, min, avg, max, count) VALUES (1, 2700, 5, 5, 5, 30);
             INSERT INTO rollup_15m (series_id, t, min, avg, max, count) VALUES (1, 1800, 5, 5, 5, 30);",
        )
        .unwrap();
        let b = history(&dir).series("/cpu/total_pct", 1800, 3600, 120).unwrap();
        assert_eq!(
            b.iter().map(|b| (b.t, b.avg)).collect::<Vec<_>>(),
            [(2745, 5.), (3585, 6.)]
        );
    }

    #[test]
    fn a_process_that_still_runs_is_found_though_its_row_is_from_when_it_started() {
        let (dir, mut conn) = db();
        conn.execute_batch(
            "INSERT INTO procs (id, pid, start_time, comm, first_t, last_t) VALUES
               (1, 7, 50, 'editor', 100, 100), (2, 8, 60, 'editor', 100, 100), (3, 9, 70, 'editors', 100, 100);",
        )
        .unwrap();
        let tx = conn.transaction().unwrap();
        store::set_aside(&tx).unwrap();
        store::set_alive(&tx, &[(1, 90_000), (3, 90_000)]).unwrap();
        tx.commit().unwrap();
        let h = history(&dir);
        assert_eq!(h.procs_named(&["editor".into()], 89_000).unwrap(), [1]);
        let ids = |procs: Vec<Proc>| procs.iter().map(|p| (p.id, p.last_t)).collect::<Vec<_>>();
        assert_eq!(
            ids(h.procs_between(89_000, 91_000).unwrap()),
            [(1, 90_000), (3, 90_000)]
        );
        assert_eq!(
            ids(h.find_procs("editor").unwrap())[2],
            (2, 100),
            "the one that ended comes last"
        );
        assert_eq!(ids(h.search_procs("7", 9).unwrap()), [(1, 90_000)]);
    }

    #[test]
    fn a_series_newer_than_its_window_keeps_the_raw_tier() {
        // the rollups lag the raw points, so a window starting before a new series must not drop to them
        let (dir, conn) = db();
        conn.execute_batch(
            "INSERT INTO points (series_id, t, value) VALUES (1, 3000, 5), (1, 3590, 6);
             INSERT INTO rollup_1m (series_id, t, min, avg, max, count) VALUES (1, 3000, 5, 5, 5, 30);",
        )
        .unwrap();
        let b = history(&dir).series("/cpu/total_pct", 0, 3600, 60).unwrap();
        assert_eq!(b.last().map(|b| (b.t, b.avg)), Some((3540, 6.)));
    }

    #[test]
    fn process_windows_older_than_the_raw_points_read_the_minute_rollup() {
        let (dir, conn) = db();
        conn.execute_batch(
            "INSERT INTO procs VALUES (1, 42, 100, 'spin', NULL, NULL, 0, 900000);
             INSERT INTO proc_points (proc_id, t, cpu_pct) VALUES (1, 800000, 10);
             INSERT INTO proc_rollup_1m (proc_id, t, cpu_avg, cpu_max, count) VALUES (1, 600000, 70, 90, 6);",
        )
        .unwrap();
        let h = history(&dir);
        let old = 600000;
        assert_eq!(
            h.proc_series(1, ProcField::Cpu, old, old + HOUR, 60).unwrap()[0].avg,
            70.
        );
        assert_eq!(h.proc_sample_count(1, old, old + HOUR).unwrap(), 6);
        assert_eq!(
            h.procs_sum(&[1], ProcField::Cpu, old, old + HOUR, 60).unwrap()[0].avg,
            70.
        );
        assert_eq!(
            h.proc_series(1, ProcField::Cpu, 800000, 800000 + HOUR, 60).unwrap()[0].avg,
            10.
        );
    }

    #[test]
    fn snapshot_is_the_newest_of_its_module() {
        let (dir, conn) = db();
        conn.execute_batch(
            "INSERT INTO snapshots VALUES ('netinfo', 60, 'old'), ('netinfo', 120, 'new'), ('power', 180, 'other');",
        )
        .unwrap();
        let h = history(&dir);
        assert_eq!(h.snapshot("netinfo").unwrap(), Some((120, "new".into())));
        assert_eq!(h.snapshot("storage").unwrap(), None);
    }

    #[test]
    fn process_history_and_search() {
        let (dir, conn) = db();
        conn.execute_batch(
            "INSERT INTO procs VALUES (1, 42, 100, 'Firefox', 'firefox --x', 'me', 0, 500);
             INSERT INTO procs VALUES (2, 43, 100, 'bash', NULL, NULL, 0, 900);
             INSERT INTO proc_points (proc_id, t, cpu_pct, rss_bytes) VALUES (1, 0, 10, 100), (1, 10, 30, 300), (1, 20, NULL, 200);
             INSERT INTO proc_rollup_1m (proc_id, t, cpu_avg, cpu_max, fds_max, count) VALUES
               (1, 0, 20, 50, 9, 6), (1, 60, NULL, NULL, 12, 6), (1, 120, 50, 80, 10, 2);",
        )
        .unwrap();
        let h = history(&dir);
        let cpu = h.proc_series(1, ProcField::Cpu, 0, 60, 2).unwrap();
        assert_eq!(
            cpu,
            [Bucket {
                t: 0,
                min: 10.0,
                avg: 20.0,
                max: 30.0
            }]
        );

        let cpu = h.proc_series(1, ProcField::Cpu, 0, DAY, 1).unwrap();
        assert_eq!(cpu.len(), 1);
        assert!(
            (cpu[0].avg - 27.5).abs() < 1e-9,
            "the minute with no CPU reading does not dilute the average"
        );
        assert_eq!((cpu[0].min, cpu[0].max), (20.0, 80.0));
        assert_eq!(h.proc_series(1, ProcField::Fds, 0, DAY, 1).unwrap()[0].max, 12.0);

        assert_eq!(h.proc_id(42, 100).unwrap(), Some(1));
        assert_eq!(h.proc_id(42, 101).unwrap(), None, "a reused pid is another process");
        let found = h.find_procs("FIRE").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].pid, found[0].cmdline.as_deref()), (42, Some("firefox --x")));
        assert_eq!(h.find_procs("").unwrap().first().map(|p| p.id), Some(2), "newest first");
    }

    #[test]
    fn group_totals_sum_instances_at_each_scan_then_bucket() {
        let (dir, conn) = db();
        // Instance 2 restarts as 3 at t=20; 4 is outside the group.
        conn.execute_batch(
            "INSERT INTO procs VALUES (1, 10, 1, 'a', NULL, NULL, 0, 30), (2, 11, 1, 'b', NULL, NULL, 0, 10),
                                      (3, 11, 2, 'b', NULL, NULL, 20, 30), (4, 12, 1, 'c', NULL, NULL, 0, 30);
             INSERT INTO proc_points (proc_id, t, rss_bytes) VALUES
               (1, 0, 100), (1, 10, 100), (1, 20, 100), (1, 30, 100),
               (2, 0, 50), (2, 10, 70), (3, 20, 60), (3, 30, 80), (4, 0, 1000);",
        )
        .unwrap();
        let h = history(&dir);
        let one = h.procs_sum(&[1, 2, 3], ProcField::Rss, 0, 40, 1).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(
            (one[0].min, one[0].max),
            (150., 180.),
            "the totals 150, 170, 160, 180: the restart is not counted twice"
        );
        assert!((one[0].avg - 165.).abs() < 1e-9);
        assert!(h.procs_sum(&[], ProcField::Rss, 0, 40, 1).unwrap().is_empty());
        let seen: Vec<i64> = h.procs_between(15, 40).unwrap().iter().map(|p| p.id).collect();
        assert_eq!(seen, [1, 3, 4], "instance 2 ended before the window");
    }

    #[test]
    fn group_minute_totals_weight_partial_instances_by_their_samples() {
        let (dir, conn) = db();
        // Minute 60: instance 1 ran all six scans at 100, instance 2 only three at 200.
        conn.execute_batch(
            "INSERT INTO proc_rollup_1m (proc_id, t, rss_avg, rss_max, cpu_avg, count) VALUES
               (1, 60, 100, 100, 10, 6), (2, 60, 200, 200, NULL, 3),
               (1, 120, 100, 100, 10, 6), (2, 120, 300, 300, 5, 6);",
        )
        .unwrap();
        let h = history(&dir);
        let b = h.procs_sum(&[1, 2], ProcField::Rss, 0, DAY, 1440).unwrap();
        assert_eq!(
            b.iter().map(|b| (b.t, b.avg)).collect::<Vec<_>>(),
            [(60, 200.), (120, 400.)],
            "half a minute of 200 adds 100, not 200"
        );
        let cpu = h.procs_sum(&[1, 2], ProcField::Cpu, 0, DAY, 1440).unwrap();
        assert_eq!(
            cpu[0].avg, 10.,
            "a minute with no CPU reading does not shrink the divisor"
        );
    }

    #[test]
    fn explorer_queries_find_by_pid_rank_by_cpu_and_count_readings() {
        let (dir, conn) = db();
        conn.execute_batch(
            "INSERT INTO procs VALUES (1, 42, 100, 'firefox', NULL, NULL, 0, 500);
             INSERT INTO procs VALUES (2, 4242, 100, 'bash', NULL, NULL, 0, 900);
             INSERT INTO proc_points (proc_id, t, cpu_pct, rss_bytes) VALUES
               (1, 0, 90, 1), (1, 10, 5, 2), (2, 10, 40, 3), (2, 20, 70, 4);
             INSERT INTO points (series_id, t, value) VALUES (1, 0, 1), (1, 2, 1), (1, 4, 1);",
        )
        .unwrap();
        let h = history(&dir);
        let by_pid: Vec<i64> = h.search_procs("42", 10).unwrap().iter().map(|p| p.id).collect();
        assert_eq!(
            by_pid,
            [1],
            "a number matches that pid exactly, not every pid containing it"
        );
        assert_eq!(h.search_procs("BASH", 10).unwrap()[0].id, 2);

        let at = h.procs_at(15, 30, 10).unwrap();
        assert_eq!(
            at.iter().map(|(p, x)| (p.id, x.t, x.cpu_pct)).collect::<Vec<_>>(),
            [(2, 10, Some(40.)), (1, 10, Some(5.))],
            "each process's newest reading at or before the time, never a later one"
        );
        assert!(
            h.procs_at(100, 30, 10).unwrap().is_empty(),
            "stale readings are not current"
        );

        let row = |pid, cpu_pct, rss_bytes| Process {
            pid,
            start_time: 100,
            cpu_pct,
            rss_bytes,
            ..Default::default()
        };
        let table = [row(7, 99., 9), row(42, 5., 2), row(4242, 40., 3)];
        assert_eq!(
            h.procs_in(&table, 10, 10).unwrap(),
            at,
            "the live scan gives the list its stored rows would, less a process with no history to open"
        );

        assert_eq!(h.sample_count("/cpu/total_pct", 0, 4).unwrap(), 2);
        assert_eq!(h.sample_count("/nope", 0, 4).unwrap(), 0);
        assert_eq!(h.proc_sample_count(2, 0, 60).unwrap(), 2);
    }

    fn db_with_origin() -> (tempfile::TempDir, Connection) {
        let (dir, conn) = db();
        for (table, col, kind) in schema::db::ADDED_COLUMNS {
            conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {col} {kind}"), [])
                .unwrap();
        }
        conn.execute("INSERT INTO cgroups VALUES (1, '/system.slice/a.service')", [])
            .unwrap();
        (dir, conn)
    }

    // id, pid, start, comm, first_t, last_t, ppid, cgroup_id
    fn add_proc(conn: &Connection, row: (i64, i64, i64, &str, i64, i64, i64, Option<i64>)) {
        conn.execute(
            "INSERT INTO procs (id, pid, start_time, comm, first_t, last_t, ppid, cgroup_id) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7],
        )
        .unwrap();
    }

    fn pids(o: &Origin) -> Vec<(u32, &str)> {
        o.chain.iter().map(|(p, c)| (*p, c.as_str())).collect()
    }

    #[test]
    fn the_parent_is_the_instance_that_ran_at_the_childs_start_not_just_the_pid() {
        let (dir, conn) = db_with_origin();
        add_proc(&conn, (1, 100, 1000, "old-shell", 1000, 2000, 1, None));
        add_proc(&conn, (2, 100, 5000, "new-shell", 5000, 6000, 1, None));
        add_proc(&conn, (3, 200, 1500, "child-a", 1500, 1800, 100, Some(1)));
        add_proc(&conn, (4, 200, 5100, "child-b", 5100, 5200, 100, Some(1)));
        let h = history(&dir);
        assert_eq!(pids(&h.origin(3).unwrap().unwrap())[1], (100, "old-shell"));
        assert_eq!(pids(&h.origin(4).unwrap().unwrap())[1], (100, "new-shell"));
    }

    #[test]
    fn the_chain_ends_at_pid_1() {
        let (dir, conn) = db_with_origin();
        add_proc(&conn, (1, 1, 10, "systemd", 10, 9000, 0, None));
        add_proc(&conn, (2, 50, 100, "sh", 100, 200, 1, None));
        add_proc(&conn, (3, 60, 150, "job", 150, 160, 50, Some(1)));
        let o = history(&dir).origin(3).unwrap().unwrap();
        assert_eq!(o.cgroup, "/system.slice/a.service");
        assert_eq!(pids(&o), [(60, "job"), (50, "sh"), (1, "systemd")]);
    }

    #[test]
    fn the_chain_stops_at_a_parent_that_was_never_recorded() {
        let (dir, conn) = db_with_origin();
        add_proc(&conn, (1, 60, 150, "job", 150, 160, 50, Some(1)));
        assert_eq!(pids(&history(&dir).origin(1).unwrap().unwrap()), [(60, "job")]);
    }

    #[test]
    fn the_chain_walk_is_capped() {
        let (dir, conn) = db_with_origin();
        for i in 0..40 {
            add_proc(&conn, (i + 1, 100 + i, 1000 - i, "p", 0, 9999, 101 + i, Some(1)));
        }
        let o = history(&dir).origin(1).unwrap().unwrap();
        assert_eq!(o.chain.len(), MAX_LINEAGE);
    }

    #[test]
    fn a_row_without_a_recorded_cgroup_has_no_origin() {
        let (dir, conn) = db_with_origin();
        add_proc(&conn, (1, 60, 150, "job", 150, 160, 50, None));
        assert_eq!(history(&dir).origin(1).unwrap(), None);
    }

    #[test]
    fn a_database_from_an_older_daemon_reads_as_not_recorded_not_an_error() {
        let (dir, conn) = db();
        conn.execute("INSERT INTO procs VALUES (1, 42, 100, 'old', NULL, NULL, 0, 500)", [])
            .unwrap();
        let h = history(&dir);
        assert_eq!(h.origin(1).unwrap(), None);
        assert_eq!(h.origin(1).unwrap(), None, "the cached answer agrees");
    }
}
