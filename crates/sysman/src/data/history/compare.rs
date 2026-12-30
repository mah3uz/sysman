use std::path::Path;

use rusqlite::{Connection, params};
use store::{Kind, Readings, append, convert_step, pack_step, set_aside};

use super::*;

const DAY: i64 = 86400;
const NOW: i64 = 1_800_000_000;
const FIELDS: [ProcField; 6] = [
    ProcField::Cpu,
    ProcField::Rss,
    ProcField::Threads,
    ProcField::Fds,
    ProcField::Read,
    ProcField::Write,
];

struct Before(Connection);

type Seen = (i64, i64, i64, Option<f64>, Option<i64>);

impl Before {
    fn oldest(&self, table: &str, key: &str, id: i64) -> Option<i64> {
        let sql = format!("SELECT min(t) FROM {table} WHERE {key} = ?1");
        self.0.query_row(&sql, [id], |r| r.get(0)).unwrap()
    }

    fn coarser(&self, fine: &str, coarse_table: &str, key: &str, id: i64, from: i64) -> bool {
        let Some(coarse) = self.oldest(coarse_table, key, id) else {
            return false;
        };
        let bucket = if coarse_table == "rollup_15m" { 900 } else { 60 };
        self.oldest(fine, key, id)
            .is_none_or(|fine| from < fine && coarse + bucket <= fine)
    }

    fn series_tier(&self, id: i64, from: i64, to: i64) -> Tier {
        let mut tier = Tier::for_span(to - from);
        if tier == Tier::Raw && self.coarser("points", "rollup_1m", "series_id", id, from) {
            tier = Tier::Minute;
        }
        if tier == Tier::Minute && self.coarser("rollup_1m", "rollup_15m", "series_id", id, from) {
            tier = Tier::Quarter;
        }
        tier
    }

    fn proc_tier(&self, ids: &[i64], from: i64, to: i64) -> Tier {
        let coarser = |id: &i64| self.coarser("proc_points", "proc_rollup_1m", "proc_id", *id, from);
        if Tier::for_span(to - from) != Tier::Raw || ids.iter().any(coarser) {
            Tier::Minute
        } else {
            Tier::Raw
        }
    }

    fn buckets(&self, sql: &str, params: impl rusqlite::Params) -> Vec<Bucket> {
        let mut stmt = self.0.prepare(sql).unwrap();
        let rows = stmt.query_map(params, |r| {
            let row: (Option<f64>, Option<f64>, Option<f64>) = (r.get(1)?, r.get(2)?, r.get(3)?);
            Ok((r.get(0)?, row))
        });
        rows.unwrap()
            .filter_map(|r| match r.unwrap() {
                (t, (Some(min), Some(avg), Some(max))) => Some(Bucket { t, min, avg, max }),
                _ => None,
            })
            .collect()
    }

    fn series(&self, id: i64, from: i64, to: i64, buckets: u32) -> (Vec<Bucket>, i64) {
        let tier = self.series_tier(id, from, to);
        let (table, aggregates, count) = match tier {
            Tier::Raw => ("points", "min(value), avg(value), max(value)", "count(*)"),
            Tier::Minute => (
                "rollup_1m",
                "min(min), sum(avg * count) / sum(count), max(max)",
                "coalesce(sum(count), 0)",
            ),
            Tier::Quarter => (
                "rollup_15m",
                "min(min), sum(avg * count) / sum(count), max(max)",
                "coalesce(sum(count), 0)",
            ),
        };
        let within = format!("FROM {table} WHERE series_id = ?1 AND t >= ?2 AND t < ?3");
        let sql = format!("SELECT t / ?4 * ?4 AS b, {aggregates} {within} GROUP BY b ORDER BY b");
        let count = self
            .0
            .query_row(&format!("SELECT {count} {within}"), [id, from, to], |r| r.get(0));
        let w = width(tier, from, to, buckets);
        (self.buckets(&sql, [id, from, to, w]), count.unwrap())
    }

    fn columns(field: ProcField) -> (&'static str, [&'static str; 3]) {
        match field {
            ProcField::Cpu => ("cpu_pct", ["cpu_avg", "cpu_avg", "cpu_max"]),
            ProcField::Rss => ("rss_bytes", ["rss_avg", "rss_avg", "rss_max"]),
            ProcField::Threads => ("threads", ["threads_max"; 3]),
            ProcField::Fds => ("fds", ["fds_max"; 3]),
            ProcField::Read => ("read_bps", ["read_bps_avg"; 3]),
            ProcField::Write => ("write_bps", ["write_bps_avg"; 3]),
        }
    }

    fn proc_series(&self, id: i64, field: ProcField, from: i64, to: i64, buckets: u32) -> Vec<Bucket> {
        let tier = self.proc_tier(&[id], from, to);
        let (raw, [lo, avg, hi]) = Self::columns(field);
        let (table, aggregates) = match tier {
            Tier::Raw => ("proc_points", format!("min({raw}), avg({raw}), max({raw})")),
            _ => (
                "proc_rollup_1m",
                format!("min({lo}), sum({avg} * count) / sum(CASE WHEN {avg} IS NOT NULL THEN count END), max({hi})"),
            ),
        };
        let sql = format!(
            "SELECT t / ?4 * ?4 AS b, {aggregates} FROM {table}
             WHERE proc_id = ?1 AND t >= ?2 AND t < ?3 GROUP BY b ORDER BY b"
        );
        self.buckets(&sql, [id, from, to, width(tier, from, to, buckets)])
    }

    fn procs_sum(&self, ids: &[i64], field: ProcField, from: i64, to: i64, buckets: u32) -> Vec<Bucket> {
        let tier = self.proc_tier(ids, from, to);
        let (raw, [_, avg, _]) = Self::columns(field);
        let ids = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        let (table, total) = match tier {
            Tier::Raw => ("proc_points", format!("sum({raw})")),
            _ => (
                "proc_rollup_1m",
                format!("sum({avg} * count) / max(CASE WHEN {avg} IS NOT NULL THEN count END)"),
            ),
        };
        let sql = format!(
            "SELECT t / ?3 * ?3 AS b, min(s), avg(s), max(s) FROM (
               SELECT t, {total} AS s FROM {table} WHERE proc_id IN ({ids}) AND t >= ?1 AND t < ?2 GROUP BY t)
             WHERE s IS NOT NULL GROUP BY b ORDER BY b"
        );
        self.buckets(&sql, [from, to, width(tier, from, to, buckets)])
    }

    fn procs_at(&self, t: i64, within: i64) -> Vec<Seen> {
        let sql = "SELECT p.id, p.last_t, x.t, x.cpu_pct, x.rss_bytes
             FROM (SELECT proc_id, max(t) AS t FROM proc_points WHERE t <= ?1 AND t > ?1 - ?2 GROUP BY proc_id) AS m
             JOIN proc_points AS x ON x.proc_id = m.proc_id AND x.t = m.t
             JOIN procs AS p ON p.id = m.proc_id
             ORDER BY x.cpu_pct IS NULL, x.cpu_pct DESC, p.id";
        let mut stmt = self.0.prepare(sql).unwrap();
        let rows = stmt.query_map([t, within], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        });
        rows.unwrap().map(Result::unwrap).collect()
    }
}

fn assert_alike(want: &[Bucket], have: &[Bucket], what: &str) {
    let near = |a: f64, b: f64| (a - b).abs() <= 1e-9 * a.abs().max(1.);
    assert_eq!(want.len(), have.len(), "{what}: as many steps as before");
    for (a, b) in want.iter().zip(have) {
        assert!(
            a.t == b.t && near(a.min, b.min) && near(a.avg, b.avg) && near(a.max, b.max),
            "{what}: {a:?} became {b:?}"
        );
    }
}

struct Dice(u64);

impl Dice {
    fn below(&mut self, n: i64) -> i64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as i64
    }
}

fn compare(before: &Before, path: &Path, dice: &mut Dice, when: &str) {
    let mut filled = 0;
    for round in 0..120 {
        let history = History::open(path).unwrap();
        let ago = [0, 3 * 3600, DAY, 3 * DAY, 9 * DAY, 60 * DAY][dice.below(6) as usize];
        let span = [600, 3600, 6 * 3600, DAY, 7 * DAY, 30 * DAY][dice.below(6) as usize];
        let to = NOW - ago + 1 - dice.below(1000);
        let from = to - span;
        let id = 1 + dice.below(21);
        let what = format!("{when}, round {round}: {id} for {span} s, {ago} s ago");

        let (want, count) = before.series(id, from, to, 120);
        let name = format!("/s/{id}");
        assert_alike(&want, &history.series(&name, from, to, 120).unwrap(), &what);
        assert_eq!(history.sample_count(&name, from, to).unwrap(), count, "{what}");
        filled += usize::from(!want.is_empty());

        let field = FIELDS[dice.below(6) as usize];
        let want = before.proc_series(id, field, from, to, 60);
        assert_alike(
            &want,
            &history.proc_series(id, field, from, to, 60).unwrap(),
            &format!("{what}, {field:?}"),
        );
        let ids = [id, id + 1, id + 17, 999];
        assert_alike(
            &before.procs_sum(&ids, field, from, to, 60),
            &history.procs_sum(&ids, field, from, to, 60).unwrap(),
            &format!("{what}, {field:?} of {ids:?}"),
        );

        let have: Vec<_> = history
            .procs_at(to, 30, 1000)
            .unwrap()
            .into_iter()
            .map(|(p, x)| (p.id, p.last_t, x.t, x.cpu_pct, x.rss_bytes))
            .collect();
        assert_eq!(before.procs_at(to, 30), have, "{what}: processes at {to}");
        let seen = |conn: &Connection| -> Vec<i64> {
            let mut stmt = conn
                .prepare("SELECT id FROM procs WHERE last_t >= ?1 AND first_t < ?2 ORDER BY id")
                .unwrap();
            let ids = stmt.query_map([from, to], |r| r.get(0)).unwrap();
            ids.map(Result::unwrap).collect()
        };
        let mut have: Vec<i64> = history.procs_between(from, to).unwrap().iter().map(|p| p.id).collect();
        have.sort();
        assert_eq!(seen(&before.0), have, "{what}: processes between");
    }
    assert!(
        filled > 30,
        "{when}: {filled} charts with anything in them show nothing"
    );
}

fn record(dice: &mut Dice) -> Vec<Readings> {
    let mut points = Readings::new(Kind::Points);
    let mut minutes = Readings::new(Kind::Minute);
    let mut quarters = Readings::new(Kind::Quarter);
    let mut proc_points = Readings::new(Kind::ProcPoints);
    let mut proc_minutes = Readings::new(Kind::ProcMinute);
    let mut value = |top: i64| dice.below(top * 10) as f64 / 10.;
    for id in 1..=20 {
        for t in (NOW - 2 * DAY..NOW).step_by(47).filter(|t| t / 5000 % 5 != 2) {
            points.push(id, t, &[value(900).into()]);
        }
        let rollup = |out: &mut Readings, t: i64, value: &mut dyn FnMut(i64) -> f64| {
            let (n, max) = (1 + value(20) as i64, value(900));
            out.push(id, t, &[n.into(), max.into(), (max / 4.).into(), (max / 3.).into()]);
        };
        for t in (NOW - 10 * DAY..NOW).step_by(420) {
            rollup(&mut minutes, t - t % 60, &mut value);
        }
        for t in (NOW - 90 * DAY..NOW - 10 * DAY).step_by(9000) {
            rollup(&mut quarters, t - t % 900, &mut value);
        }
        let end = if id % 3 == 0 { NOW - id * 7000 } else { NOW };
        for t in (NOW - 2 * DAY..end).step_by(90) {
            let fds = (id % 5 != 0).then(|| value(50) as i64);
            let rate = fds.map(|n| n as f64 * 100.);
            let (cpu, rss) = (value(100), value(1000) as i64 * 4096);
            let row = [
                cpu.into(),
                rss.into(),
                3i64.into(),
                fds.into(),
                rate.into(),
                rate.into(),
            ];
            proc_points.push(id, t, &row);
        }
        for t in (NOW - 6 * DAY..end).step_by(300) {
            let fds = (id % 5 != 0).then(|| value(50) as i64);
            let rate = fds.map(|n| n as f64 * 100.3);
            let (cpu, rss) = (value(100), value(1000) as i64 * 4096);
            proc_minutes.push(
                id,
                t - t % 60,
                &[
                    (1 + value(6) as i64).into(),
                    cpu.into(),
                    (cpu / 3.).into(),
                    rss.into(),
                    (rss as f64 / 3.).into(),
                    (value(9) as i64).into(),
                    fds.into(),
                    rate.into(),
                    rate.into(),
                ],
            );
        }
    }
    vec![points, minutes, quarters, proc_points, proc_minutes]
}

fn number(v: Option<f64>) -> String {
    v.map_or("NULL".into(), |v| format!("{v:?}"))
}

fn write_plain(conn: &Connection, rows: &Readings, wanted: impl Fn(i64) -> bool) {
    let (table, order): (_, &[usize]) = match rows.kind() {
        Kind::Points => ("points", &[0]),
        Kind::Minute => ("rollup_1m", &[2, 3, 1, 0]),
        Kind::Quarter => ("rollup_15m", &[2, 3, 1, 0]),
        Kind::ProcPoints => ("proc_points", &[0, 1, 2, 3, 4, 5]),
        _ => ("proc_rollup_1m", &[2, 1, 4, 3, 5, 6, 7, 8, 0]),
    };
    conn.execute_batch("BEGIN").unwrap();
    for (i, (id, t)) in rows.keys().iter().enumerate().filter(|(_, k)| wanted(k.1)) {
        let cells: Vec<String> = order.iter().map(|c| number(rows.real(i, *c))).collect();
        conn.execute(
            &format!("INSERT INTO {table} VALUES ({id}, {t}, {})", cells.join(", ")),
            [],
        )
        .unwrap();
    }
    conn.execute_batch("COMMIT").unwrap();
}

fn database(path: &Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.execute_batch(schema::db::PLAIN).unwrap();
    conn.execute_batch(schema::db::SCHEMA).unwrap();
    for id in 1..=20 {
        conn.execute("INSERT INTO series VALUES (?1, '/s/' || ?1)", [id])
            .unwrap();
        let end = if id % 3 == 0 { NOW - id * 7000 } else { NOW };
        conn.execute(
            "INSERT INTO procs VALUES (?1, ?1, ?2, 'p' || ?1, NULL, NULL, ?2, ?3)",
            params![id, NOW - 6 * DAY, end],
        )
        .unwrap();
    }
    conn
}

#[test]
fn every_query_answers_as_it_did_on_single_rows_while_a_history_is_converted_and_packed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("new.db");
    let before = Before(database(&dir.path().join("old.db")));
    let mut conn = database(&path);
    let mut dice = Dice(0x2545_f491_4f6c_dd1d);
    let all = record(&mut dice);
    let update = NOW - 3 * 3600;
    for rows in &all {
        write_plain(&before.0, rows, |_| true);
        write_plain(&conn, rows, |_| true);
    }
    compare(&before, &path, &mut dice, "by an older sysmand");

    for table in ["points", "rollup_1m", "rollup_15m", "proc_points", "proc_rollup_1m"] {
        conn.execute(&format!("DELETE FROM {table} WHERE t >= ?1"), [update])
            .unwrap();
    }
    let tx = conn.transaction().unwrap();
    set_aside(&tx).unwrap();
    for at in (update..NOW).step_by(600) {
        for rows in all.iter().filter(|r| r.kind() != Kind::Quarter) {
            let mut part = Readings::new(rows.kind());
            for i in 0..rows.len() {
                if (at..at + 600).contains(&rows.keys()[i].1) {
                    part.push_row(rows, i);
                }
            }
            append(&tx, part).unwrap();
        }
    }
    let alive: Vec<(i64, i64)> = (1..=20).filter(|id| id % 3 != 0).map(|id| (id, NOW)).collect();
    tx.execute("UPDATE procs SET last_t = first_t WHERE id % 3 != 0", [])
        .unwrap();
    store::set_alive(&tx, &alive).unwrap();
    // rows put aside are found by when their process was last seen, which was exact at the update
    tx.execute("UPDATE procs SET last_t = ?1 WHERE id % 3 != 0", [update])
        .unwrap();
    tx.commit().unwrap();
    // the minutes since the update make quarters, which single rows had at once
    before
        .0
        .execute_batch(&format!(
            "INSERT INTO rollup_15m SELECT series_id, t / 900 * 900, min(min), sum(avg * count) / sum(count), max(max),
               sum(count) FROM rollup_1m WHERE t >= {update} GROUP BY 1, 2"
        ))
        .unwrap();

    let mut step = 0;
    loop {
        let more = [pack_step(&mut conn, NOW + 7200, 500), convert_step(&mut conn, |_| 0)];
        if step % 40 == 0 {
            compare(&before, &path, &mut dice, &format!("after {step} steps"));
        }
        step += 1;
        if more.into_iter().all(|m| !m.unwrap()) {
            break;
        }
    }
    let left = "SELECT (SELECT count(*) FROM recent) + (SELECT count(*) FROM converting)";
    assert_eq!(conn.query_row(left, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    compare(&before, &path, &mut dice, "all packed");
}
