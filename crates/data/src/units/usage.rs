use anyhow::{Result, bail};
use rusqlite::params;

use super::Id;
use crate::history::{Bucket, History, ProcField, bucket_width, db_path};

const BUCKETS: u32 = 120;

#[derive(Debug, Clone, PartialEq)]
pub struct Usage {
    pub from: i64,
    pub to: i64,
    pub width_s: i64,
    pub cpu: Vec<Bucket>,
    pub memory: Vec<Bucket>,
    pub processes: usize,
}

pub fn usage(id: &Id, from: i64, to: i64) -> Result<Usage> {
    if cfg!(any(test, feature = "test-support")) {
        bail!("not read in tests");
    }
    let uid = unsafe { libc::getuid() };
    usage_in(&History::complete_to(&db_path(), to)?, id, uid, from, to)
}

fn usage_in(history: &History, id: &Id, uid: u32, from: i64, to: i64) -> Result<Usage> {
    let groups: Vec<i64> = {
        let mut stmt = history.conn().prepare("SELECT id, path FROM cgroups")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|(_, path)| holds(path, id, uid))
            .map(|(group, _)| group)
            .collect()
    };
    let mut procs = Vec::new();
    let mut stmt = history.conn().prepare(&format!(
        "SELECT id FROM {} WHERE id IN (SELECT id FROM procs WHERE cgroup_id = ?1) AND last_t >= ?2 AND first_t < ?3",
        history.seen()?
    ))?;
    for group in groups {
        let rows = stmt.query_map(params![group, from, to], |r| r.get::<_, i64>(0))?;
        procs.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
    }
    Ok(Usage {
        from,
        to,
        width_s: bucket_width(from, to, BUCKETS),
        cpu: history.procs_sum(&procs, ProcField::Cpu, from, to, BUCKETS)?,
        memory: history.procs_sum(&procs, ProcField::Rss, from, to, BUCKETS)?,
        processes: procs.len(),
    })
}

/// A user's units sit under `user@<uid>.service`, and may share a name with a system unit.
pub fn holds(path: &str, id: &Id, uid: u32) -> bool {
    let manager = format!("user@{uid}.service");
    let mut parts = path.split('/');
    if id.user {
        parts.any(|p| p == manager) && parts.any(|p| p == id.name)
    } else {
        parts
            .take_while(|p| *p == id.name || !p.starts_with("user@"))
            .any(|p| p == id.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failures {
    pub unit: String,
    /// Unix seconds, oldest first.
    pub at: Vec<i64>,
    pub loops: bool,
}

/// Units that failed or restarted over and over since `from`, the latest first; `None` when nothing records them.
pub fn failures(from: i64, to: i64) -> Result<Option<Vec<Failures>>> {
    if cfg!(any(test, feature = "test-support")) {
        bail!("not read in tests");
    }
    failures_in(&History::open(&db_path())?, from, to)
}

fn failures_in(history: &History, from: i64, to: i64) -> Result<Option<Vec<Failures>>> {
    let recorded: i64 = history.conn().query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'events'",
        [],
        |r| r.get(0),
    )?;
    if recorded == 0 {
        return Ok(None);
    }
    let mut stmt = history.conn().prepare(
        "SELECT t, kind = 'restart_loop', json_extract(data, '$.unit') FROM events
         WHERE kind IN ('unit_failed', 'restart_loop') AND t >= ?1 AND t < ?2 AND json_valid(data) ORDER BY t",
    )?;
    let rows = stmt.query_map(params![from, to], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, bool>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })?;
    let mut out: Vec<Failures> = Vec::new();
    for row in rows {
        let (t, looped, Some(unit)) = row? else {
            continue;
        };
        match out.iter_mut().find(|f| f.unit == unit) {
            Some(f) => {
                f.at.push(t);
                f.loops |= looped;
            }
            None => out.push(Failures {
                unit,
                at: vec![t],
                loops: looped,
            }),
        }
    }
    out.sort_by_key(|f| std::cmp::Reverse(f.at.last().copied()));
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str, user: bool) -> Id {
        Id {
            name: name.into(),
            user,
        }
    }

    #[test]
    fn a_user_unit_never_takes_the_figures_of_a_system_unit_of_its_name() {
        let system = "/system.slice/ssh-agent.service";
        let user = "/user.slice/user-1000.slice/user@1000.service/app.slice/ssh-agent.service";
        let other = "/user.slice/user-1001.slice/user@1001.service/app.slice/ssh-agent.service";
        let held = |unit: &Id| [system, user, other].map(|p| holds(p, unit, 1000));
        assert_eq!(held(&id("ssh-agent.service", false)), [true, false, false]);
        assert_eq!(held(&id("ssh-agent.service", true)), [false, true, false]);
    }

    #[test]
    fn a_unit_counts_the_groups_inside_it() {
        let inside = "/system.slice/docker.service/payload/x";
        assert!(holds(inside, &id("docker.service", false), 1000));
        assert!(!holds(
            "/system.slice/docker.service.d",
            &id("docker.service", false),
            1000
        ));
        let session = "/user.slice/user-1000.slice/user@1000.service/init.scope";
        assert!(holds(session, &id("user@1000.service", false), 1000));
    }

    fn database(sql: &str) -> (tempfile::TempDir, History) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        rusqlite::Connection::open(&path).unwrap().execute_batch(sql).unwrap();
        let history = History::open(&path).unwrap();
        (dir, history)
    }

    #[test]
    fn a_service_whose_process_started_long_before_the_range_and_still_runs_has_figures() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let mut conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(schema::db::SCHEMA).unwrap();
        conn.execute_batch(
            "ALTER TABLE procs ADD COLUMN cgroup_id INTEGER;
             INSERT INTO cgroups (id, path) VALUES (1, '/system.slice/a.service');
             INSERT INTO procs (id, pid, start_time, comm, first_t, last_t, cgroup_id) VALUES
               (1, 7, 50, 'a', 100, 100, 1), (2, 8, 50, 'a', 100, 100, 1);",
        )
        .unwrap();
        let tx = conn.transaction().unwrap();
        store::set_aside(&tx).unwrap();
        let mut rows = store::Readings::new(store::Kind::ProcPoints);
        rows.push(
            1,
            90_000,
            &[
                2.0.into(),
                4096i64.into(),
                1i64.into(),
                1i64.into(),
                0.0.into(),
                0.0.into(),
            ],
        );
        store::append(&tx, rows).unwrap();
        store::set_alive(&tx, &[(1, 90_000)]).unwrap();
        tx.commit().unwrap();
        let history = History::open(&path).unwrap();
        let usage = usage_in(&history, &id("a.service", false), 1000, 89_000, 91_000).unwrap();
        assert_eq!(usage.processes, 1, "not the one that ended before the range");
        assert_eq!(usage.cpu.iter().map(|b| b.avg).collect::<Vec<_>>(), [2.0]);
    }

    const EVENTS: &str = "CREATE TABLE events (t INTEGER, kind TEXT, summary TEXT, data TEXT);";

    #[test]
    fn failures_are_one_line_per_unit_with_the_latest_first() {
        let rows = r#"INSERT INTO events VALUES
            (10, 'unit_failed', '', '{"unit":"a.service"}'), (20, 'unit_failed', '', '{"unit":"b.service"}'),
            (30, 'restart_loop', '', '{"unit":"a.service"}'), (40, 'crash', '', '{"unit":"c.service"}'),
            (50, 'unit_failed', '', 'cut off'), (99, 'unit_failed', '', '{"unit":"late.service"}');"#;
        let (_dir, history) = database(&format!("{EVENTS}{rows}"));
        let found = failures_in(&history, 0, 60).unwrap().unwrap();
        let seen: Vec<_> = found.iter().map(|f| (f.unit.as_str(), f.at.clone(), f.loops)).collect();
        assert_eq!(
            seen,
            [("a.service", vec![10, 30], true), ("b.service", vec![20], false)]
        );
    }

    #[test]
    fn a_collector_too_old_to_record_failures_is_not_a_day_without_any() {
        let (_dir, history) = database("CREATE TABLE points (t INTEGER);");
        assert_eq!(failures_in(&history, 0, 60).unwrap(), None);
    }
}
