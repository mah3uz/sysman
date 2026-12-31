use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use schema::history::Deletion;
use schema::processes::Process;
use store::{Ids, Kind, proc, proc_minute};

use crate::history::History;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grain {
    /// One reading of every process, `every` seconds after the one before.
    Scan {
        every: i64,
    },
    Minute,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    /// When the reading was taken, or where its minute begins.
    pub t: i64,
    pub grain: Grain,
    pub rows: Vec<Process>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap {
    BeforeRecording(i64),
    Deleted,
    TooOld(u32),
    /// The size limit took what was older than this.
    KeptFrom(i64),
    Asleep,
    Off,
    NoCollector,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct At {
    pub asked: i64,
    pub found: Result<Snapshot, Gap>,
    /// The recorded moments on either side, over any gap.
    pub before: Option<i64>,
    pub after: Option<i64>,
    pub compared: Option<Snapshot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Since {
    Before,
    Hour,
}

/// A scan stands for a little more than the time to the next one.
const SLACK_S: i64 = 5;
/// The longest step taken for the collector's own, and not for a gap.
const LONGEST_STEP_S: i64 = 120;
/// Far enough for the comparison with an hour before.
const FIRST_REACH_S: i64 = 2 * 3600;
const SERIES: [&str; 2] = ["/system/load/0", "/cpu/total_pct"];

pub fn read(path: &Path, t: i64, since: Option<Since>, keep_days: u32, now: i64) -> Result<At> {
    let history = History::complete_to(path, t)?;
    let timeline = Timeline::around(&history, t)?;
    let found = timeline.find(t);
    let (before, after) = match found {
        Ok(i) => (i.checked_sub(1), i + 1),
        Err(i) => (i.checked_sub(1), i),
    };
    let snapshot = match found {
        Ok(i) => Ok(timeline.snapshot(&history, i)?),
        Err(_) => Err(timeline.why_not(&history, t, keep_days, now)?),
    };
    let compared = match (since, &snapshot) {
        (Some(Since::Before), Ok(_)) => before,
        (Some(Since::Hour), Ok(s)) => timeline.find(s.t - 3600).ok(),
        _ => None,
    };
    Ok(At {
        asked: t,
        found: snapshot,
        before: before.map(|i| timeline.0[i].0),
        after: timeline.0.get(after).map(|m| m.0),
        compared: compared.map(|i| timeline.snapshot(&history, i)).transpose()?,
    })
}

/// Every recorded moment, oldest first; `true` for one only a minute's average is left of.
struct Timeline(Vec<(i64, bool)>);

impl Timeline {
    /// The moments near `t`, over a span that widens until it has one on each side or reaches the end of the history.
    fn around(history: &History, t: i64) -> Result<Self> {
        let ids = witnesses(history)?;
        let seen = history.seen()?;
        let mut newest = history
            .conn()
            .prepare(&format!("SELECT last_t FROM {seen} WHERE id = ?1"))?;
        let mut last = i64::MIN;
        for id in &ids {
            last = last.max(newest.query_row([id], |r| r.get(0))?);
        }
        let mut first = i64::MAX;
        for kind in [Kind::ProcPoints, Kind::ProcMinute] {
            // a history from before packed readings cannot say, so all of it is read
            let oldest = store::oldest_time(history.conn(), kind).unwrap_or(Some(0));
            first = first.min(oldest.unwrap_or(i64::MAX));
        }
        let mut reach = FIRST_REACH_S;
        loop {
            let (from, to) = (t.saturating_sub(reach), t.saturating_add(reach));
            let timeline = Self::between(history, &ids, from - from.rem_euclid(60), to - to.rem_euclid(60) + 60)?;
            let (before, after) = match timeline.find(t) {
                Ok(i) => (i > 0, i + 1 < timeline.0.len()),
                Err(i) => (i > 0, i < timeline.0.len()),
            };
            if (before || from <= first) && (after || to >= last) {
                return Ok(timeline);
            }
            reach = reach.saturating_mul(8);
        }
    }

    /// Read from a few processes that are in every scan, as reading all of them would take seconds.
    fn between(history: &History, ids: &[i64], from: i64, to: i64) -> Result<Self> {
        let (mut scans, mut minutes) = (BTreeSet::new(), BTreeSet::new());
        for (kind, into) in [(Kind::ProcPoints, &mut scans), (Kind::ProcMinute, &mut minutes)] {
            history.proc_readings(kind, Ids::Set(ids), from, to, |rows| {
                into.extend(rows.keys().iter().map(|k| k.1));
            })?;
        }
        let mut all: BTreeMap<i64, bool> = minutes
            .into_iter()
            .filter(|&m| scans.range(m..m + 60).next().is_none())
            .map(|m| (m, true))
            .collect();
        all.extend(scans.into_iter().map(|t| (t, false)));
        Ok(Self(all.into_iter().collect()))
    }

    /// The usual step between the scans up to the one at `i`.
    fn every(&self, i: usize) -> i64 {
        let from = i.saturating_sub(10);
        let mut steps: Vec<i64> = self.0[from..(i + 3).min(self.0.len())]
            .windows(2)
            .filter(|w| !w[0].1 && !w[1].1)
            .map(|w| w[1].0 - w[0].0)
            .filter(|&s| s <= LONGEST_STEP_S)
            .collect();
        steps.sort_unstable();
        steps.get(steps.len() / 2).copied().unwrap_or(10).max(1)
    }

    /// The moment that shows `t`, or where `t` would be among them.
    fn find(&self, t: i64) -> Result<usize, usize> {
        let i = self.0.partition_point(|m| m.0 <= t);
        if let Some(j) = i.checked_sub(1) {
            let (at, minute) = self.0[j];
            let covers = if minute { 60 } else { self.every(j) + SLACK_S };
            if t - at < covers {
                return Ok(j);
            }
        }
        match self.0.get(i) {
            Some(next) if next.0 - t <= SLACK_S * 2 => Ok(i),
            _ => Err(i),
        }
    }

    fn snapshot(&self, history: &History, i: usize) -> Result<Snapshot> {
        let (t, minute) = self.0[i];
        let (kind, to, grain) = match minute {
            true => (Kind::ProcMinute, t + 60, Grain::Minute),
            false => (Kind::ProcPoints, t + 1, Grain::Scan { every: self.every(i) }),
        };
        let mut readings = Vec::new();
        history.proc_readings(kind, Ids::All, t, to, |rows| {
            for (i, (id, _)) in rows.keys().iter().enumerate() {
                let [cpu, rss, threads, fds, read, write] = match minute {
                    true => [
                        proc_minute::CPU_AVG,
                        proc_minute::RSS_AVG,
                        proc_minute::THREADS_MAX,
                        proc_minute::FDS_MAX,
                        proc_minute::READ_AVG,
                        proc_minute::WRITE_AVG,
                    ],
                    false => [proc::CPU, proc::RSS, proc::THREADS, proc::FDS, proc::READ, proc::WRITE],
                };
                let whole = |c| rows.real(i, c).map(|v: f64| v.max(0.) as u64);
                let p = Process {
                    cpu_pct: rows.real(i, cpu).unwrap_or_default(),
                    rss_bytes: whole(rss).unwrap_or_default(),
                    threads: whole(threads).unwrap_or_default(),
                    fds: whole(fds),
                    read_bps: whole(read),
                    write_bps: whole(write),
                    ..Process::default()
                };
                readings.push((*id, p));
            }
        })?;
        let ppid = if history.origin_columns()? { "ppid" } else { "NULL" };
        let mut who = history.conn().prepare(&format!(
            "SELECT pid, start_time, comm, cmdline, user, {ppid} FROM procs WHERE id = ?1"
        ))?;
        let mut rows = Vec::with_capacity(readings.len());
        for (id, mut p) in readings {
            let found = who
                .query_row(params![id], |r| {
                    p.pid = r.get(0)?;
                    p.start_time = r.get::<_, i64>(1)?.max(0) as u64;
                    p.comm = r.get(2)?;
                    p.cmdline = r.get::<_, Option<String>>(3)?.unwrap_or_default();
                    p.user = r.get(4)?;
                    p.ppid = r.get::<_, Option<u32>>(5)?.unwrap_or_default();
                    Ok(())
                })
                .optional()?;
            if found.is_some() {
                rows.push(p);
            }
        }
        Ok(Snapshot { t, grain, rows })
    }

    fn why_not(&self, history: &History, t: i64, keep_days: u32, now: i64) -> Result<Gap> {
        let conn = history.conn();
        let has = |table: &str| -> Result<bool> {
            let sql = "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1";
            Ok(conn.query_row(sql, [table], |_| Ok(())).optional()?.is_some())
        };
        if has("events_state")? {
            let sql = "SELECT value FROM events_state WHERE name = 'history/deletion'";
            let saved: Option<String> = conn.query_row(sql, [], |r| r.get(0)).optional()?;
            let job = saved
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                .and_then(|mut s| serde_json::from_value::<Deletion>(s["job"].take()).ok());
            let gone = job.and_then(|j| j.applied.get("processes").copied());
            if gone.is_some_and(|(from, to)| from.is_none_or(|from| t >= from) && t < to) {
                return Ok(Gap::Deleted);
            }
        }
        let began: Option<i64> = match has("meta")? {
            true => conn.query_row("SELECT min(t) FROM meta", [], |r| r.get(0))?,
            false => None,
        };
        let first = self.0.first().map(|m| m.0);
        if let Some(began) = began.filter(|&b| t < b && first.is_none_or(|f| t < f)) {
            return Ok(Gap::BeforeRecording(began));
        }
        if t < now - i64::from(keep_days) * 86400 {
            return Ok(Gap::TooOld(keep_days));
        }
        if has("events")? {
            let sql = "SELECT kind FROM events WHERE kind IN ('boot', 'boot_end', 'suspend', 'resume') AND t <= ?1
                       ORDER BY t DESC LIMIT 1";
            let last: Option<String> = conn.query_row(sql, [t], |r| r.get(0)).optional()?;
            match last.as_deref() {
                Some("suspend") => return Ok(Gap::Asleep),
                Some("boot_end") => return Ok(Gap::Off),
                _ => {}
            }
        }
        for path in SERIES {
            if !history.series(path, t - 60, t + 60, 1)?.is_empty() {
                return Ok(Gap::Unknown);
            }
        }
        Ok(match first {
            Some(first) if t < first => Gap::KeptFrom(first),
            _ => Gap::NoCollector,
        })
    }
}

/// PID 1 of each boot, or the longest-running processes where it cannot be seen.
fn witnesses(history: &History) -> Result<Vec<i64>> {
    let conn = history.conn();
    let ids = |sql: &str| -> Result<Vec<i64>> {
        let mut stmt = conn.prepare(sql)?;
        let ids = stmt.query_map([], |r| r.get(0))?;
        Ok(ids.collect::<rusqlite::Result<_>>()?)
    };
    let first = ids("SELECT id FROM procs WHERE pid = 1")?;
    if !first.is_empty() {
        return Ok(first);
    }
    let seen = history.seen()?;
    ids(&format!("SELECT id FROM {seen} ORDER BY last_t - first_t DESC LIMIT 8"))
}

/// A process instance, as the screen keys it.
pub type Instance = (u32, u64);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Change {
    /// Started since the moment compared with.
    New,
    By(f64),
}

/// How `value` moved since `then`. One that was running then but is not in it has no entry.
pub fn changes(now: &[Process], then: &Snapshot, value: impl Fn(&Process) -> f64) -> HashMap<Instance, Change> {
    let was: HashMap<Instance, f64> = then.rows.iter().map(|p| ((p.pid, p.start_time), value(p))).collect();
    now.iter()
        .filter_map(|p| {
            let key = (p.pid, p.start_time);
            match was.get(&key) {
                Some(before) => Some((key, Change::By(value(p) - before))),
                None => (p.start_time as i64 >= then.t).then_some((key, Change::New)),
            }
        })
        .collect()
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    use std::path::PathBuf;

    use rusqlite::Connection;
    use store::Readings;

    use super::*;

    /// In the past, so that no read asks a running collector to write.
    pub const T: i64 = 1_700_000_000;
    pub(crate) const NOW: i64 = T + 3600;

    /// (id, pid, start, comm)
    pub(crate) type Who = (i64, u32, i64, &'static str);

    /// A made-up history: each process with the scans it was in and the minutes it has an average for.
    pub fn history(who: &[(Who, Vec<i64>, Vec<i64>)], extra: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let mut conn = Connection::open(&path).unwrap();
        conn.execute_batch(schema::db::SCHEMA).unwrap();
        let tx = conn.transaction().unwrap();
        store::set_aside(&tx).unwrap();
        let mut points = Readings::new(Kind::ProcPoints);
        let mut minutes = Readings::new(Kind::ProcMinute);
        for ((id, pid, start, comm), scans, averaged) in who {
            let (first, last) = (
                scans.iter().chain(averaged).min().copied().unwrap_or(*start),
                scans.iter().chain(averaged).max().copied().unwrap_or(*start),
            );
            tx.execute(
                "INSERT INTO procs (id, pid, start_time, comm, cmdline, user, first_t, last_t)
                 VALUES (?1, ?2, ?3, ?4, '/opt/made-up/' || ?4, 'alex', ?5, ?6)",
                params![id, pid, start, comm, first, last],
            )
            .unwrap();
            for &t in scans {
                let row = [
                    (*id as f64).into(),
                    (*id * 1000).into(),
                    2i64.into(),
                    3i64.into(),
                    0.0.into(),
                    0.0.into(),
                ];
                points.push(*id, t, &row);
            }
            for &m in averaged {
                let row = [
                    6i64.into(),
                    50.0.into(),
                    7.0.into(),
                    9000i64.into(),
                    8000.0.into(),
                    4i64.into(),
                    5i64.into(),
                    0.0.into(),
                    0.0.into(),
                ];
                minutes.push(*id, m, &row);
            }
        }
        store::append(&tx, points).unwrap();
        store::append(&tx, minutes).unwrap();
        tx.execute_batch(extra).unwrap();
        tx.commit().unwrap();
        (dir, path)
    }

    pub fn scans(from: i64, to: i64) -> Vec<i64> {
        (from..=to).step_by(10).collect()
    }

    fn at(path: &Path, t: i64) -> At {
        read(path, t, None, 7, NOW).unwrap()
    }

    fn names(at: &At) -> Vec<&str> {
        let mut names: Vec<&str> = at
            .found
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .map(|p| p.comm.as_str())
            .collect();
        names.sort_unstable();
        names
    }

    fn ended_and_running() -> (tempfile::TempDir, PathBuf) {
        history(
            &[
                ((1, 1, T - 500, "init"), scans(T, T + 100), vec![]),
                ((2, 40, T - 100, "backup"), scans(T, T + 30), vec![]),
            ],
            "",
        )
    }

    #[test]
    fn a_process_that_has_ended_is_in_the_table_at_its_time_and_not_after() {
        // the reason to look back at all: what ran then is gone now
        let (_dir, path) = ended_and_running();
        let then = at(&path, T + 27);
        assert_eq!(names(&then), ["backup", "init"]);
        let found = then.found.unwrap();
        assert_eq!((found.t, found.grain), (T + 20, Grain::Scan { every: 10 }));
        let backup = found.rows.iter().find(|p| p.comm == "backup").unwrap();
        assert_eq!((backup.pid, backup.cpu_pct, backup.rss_bytes), (40, 2.0, 2000));
        assert_eq!(backup.user.as_deref(), Some("alex"));
        assert_eq!(names(&at(&path, T + 60)), ["init"], "it has ended by then");
    }

    #[test]
    fn a_reused_pid_is_the_program_that_had_it_then() {
        // the wrong name for a pid would send someone after an innocent program
        let (_dir, path) = history(
            &[
                ((1, 1, T - 500, "init"), scans(T, T + 100), vec![]),
                ((2, 40, T - 100, "backup"), scans(T, T + 30), vec![]),
                ((3, 40, T + 45, "editor"), scans(T + 50, T + 100), vec![]),
            ],
            "",
        );
        let pid_40 = |t| {
            let found = at(&path, t).found.unwrap();
            let p = found.rows.iter().find(|p| p.pid == 40).unwrap();
            (p.comm.clone(), p.start_time as i64)
        };
        assert_eq!(pid_40(T + 30), ("backup".into(), T - 100));
        assert_eq!(pid_40(T + 50), ("editor".into(), T + 45));
    }

    #[test]
    fn minute_averages_are_shown_once_the_readings_are_gone() {
        // readings are kept two days and averages seven, and the bar must not call one the other
        let (_dir, path) = history(
            &[((1, 1, T - 9000, "init"), scans(T, T + 100), vec![T - 7200, T - 7140])],
            "",
        );
        let found = at(&path, T - 7135).found.unwrap();
        assert_eq!((found.t, found.grain), (T - 7140, Grain::Minute));
        let p = &found.rows[0];
        assert_eq!((p.cpu_pct, p.rss_bytes, p.threads, p.fds), (7.0, 8000, 4, Some(5)));
    }

    #[test]
    fn stepping_goes_over_a_gap_to_the_next_recorded_moment() {
        let (_dir, path) = history(
            &[(
                (1, 1, T - 500, "init"),
                [scans(T, T + 30), scans(T + 900, T + 930)].concat(),
                vec![],
            )],
            "",
        );
        let last = at(&path, T + 30);
        assert_eq!((last.before, last.after), (Some(T + 20), Some(T + 900)));
        let inside = at(&path, T + 400);
        assert_eq!(inside.found, Err(Gap::NoCollector));
        assert_eq!((inside.before, inside.after), (Some(T + 30), Some(T + 900)));
        let first = at(&path, T);
        assert_eq!((first.before, first.after), (None, Some(T + 10)));
    }

    #[test]
    fn a_gap_says_as_much_as_is_known_of_it() {
        // an empty table would read as "nothing ran", which is never true
        let gap = |extra: &str, t: i64| {
            let (_dir, path) = history(&[((1, 1, T - 500, "init"), scans(T, T + 30), vec![])], extra);
            at(&path, t).found.unwrap_err()
        };
        let event = |kind: &str| {
            format!(
                "INSERT INTO events VALUES ({}, '{kind}', 'k', NULL, '', '{{}}')",
                T + 40
            )
        };
        assert_eq!(gap(&event("suspend"), T + 500), Gap::Asleep);
        assert_eq!(gap(&event("boot_end"), T + 500), Gap::Off);
        assert_eq!(gap(&event("resume"), T + 500), Gap::NoCollector);
        let (_dir, path) = history(
            &[((1, 1, T - 500, "init"), scans(T, T + 30), vec![])],
            "INSERT INTO series VALUES (1, '/system/load/0')",
        );
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        let mut load = Readings::new(Kind::Minute);
        let one = [1.0.into(), 1.0.into(), 1.0.into(), 1i64.into()];
        load.push(1, (T + 500) / 60 * 60, &one);
        store::append(&tx, load).unwrap();
        tx.commit().unwrap();
        assert_eq!(at(&path, T + 500).found, Err(Gap::Unknown), "the collector ran");
        assert_eq!(gap("", T - 8 * 86400), Gap::TooOld(7));
        assert_eq!(gap("", T - 3600), Gap::KeptFrom(T));
        assert_eq!(
            gap(&format!("INSERT INTO meta VALUES ({}, '{{}}')", T - 100), T - 3600),
            Gap::BeforeRecording(T - 100)
        );
        let deleted = format!(
            r#"INSERT INTO events_state VALUES ('history/deletion', '{{"bytes_before":0,"job":{{"id":1,
             "state":"done","kinds":["processes"],"from":{0},"to":{1},"applied":{{"processes":[{0},{1}]}},"asked":0,
             "rows":0,"log_lines":0,"freed_bytes":0,"pause_ms":0,"error":null}}}}')"#,
            T + 100,
            T + 800
        );
        assert_eq!(gap(&deleted, T + 500), Gap::Deleted);
        assert_eq!(gap(&deleted, T + 900), Gap::NoCollector, "after what was deleted");
    }

    #[test]
    fn a_time_before_everything_in_an_older_history_is_answered() {
        // the search for a moment before it once widened for ever
        let (_dir, path) = history(
            &[((1, 1, T - 500, "init"), scans(T, T + 30), vec![])],
            "DROP TABLE recent",
        );
        assert!(at(&path, T - 3600).found.is_err());
    }

    #[test]
    fn a_process_that_started_since_is_new_and_not_a_huge_rise() {
        let (_dir, path) = history(
            &[
                ((1, 1, T - 500, "init"), scans(T, T + 100), vec![]),
                ((9, 50, T + 5, "build"), scans(T + 10, T + 100), vec![]),
                ((3, 60, T - 500, "late"), scans(T + 10, T + 100), vec![]),
            ],
            "",
        );
        let then = read(&path, T + 10, Some(Since::Before), 7, NOW).unwrap();
        let now = then.found.unwrap().rows;
        let compared = then.compared.unwrap();
        assert_eq!(compared.t, T);
        let moved = changes(&now, &compared, |p| p.cpu_pct);
        assert_eq!(moved.get(&(50, (T + 5) as u64)), Some(&Change::New));
        assert_eq!(moved.get(&(1, (T - 500) as u64)), Some(&Change::By(0.)));
        assert_eq!(
            moved.get(&(60, (T - 500) as u64)),
            None,
            "it was running, so it is not new, and there is nothing to compare"
        );
    }

    #[test]
    fn a_history_without_pid_1_still_has_its_moments() {
        // a collector that may not see other users' processes records none of the system's
        let (_dir, path) = history(&[((2, 40, T - 100, "editor"), scans(T, T + 30), vec![])], "");
        assert_eq!(names(&at(&path, T + 30)), ["editor"]);
    }
}
