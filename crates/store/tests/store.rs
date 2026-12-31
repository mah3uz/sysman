use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};
use schema::db::{ADDED_COLUMNS, AFTER_ADDED, PLAIN, SCHEMA};
use sysman_store::{
    Cell, Erase, Ids, KINDS, Kind, Reader, Readings, add_quarters, append, convert_step, minute, oldest_span,
    oldest_time, pack_step, prune, set_aside, strike_packed, strike_recent,
};

const START: i64 = 1_800_000_000 / 86400 * 86400;

struct Dice(u64);

impl Dice {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

fn table(kind: Kind) -> (&'static str, &'static str, &'static str) {
    const ROLLUP: &str = "count, max, min, avg";
    match kind {
        Kind::Points => ("points", "series_id", "value"),
        Kind::Minute => ("rollup_1m", "series_id", ROLLUP),
        Kind::Quarter => ("rollup_15m", "series_id", ROLLUP),
        Kind::ProcPoints => (
            "proc_points",
            "proc_id",
            "cpu_pct, rss_bytes, threads, fds, read_bps, write_bps",
        ),
        _ => (
            "proc_rollup_1m",
            "proc_id",
            "count, cpu_max, cpu_avg, rss_max, rss_avg, threads_max, fds_max, read_bps_avg, write_bps_avg",
        ),
    }
}

/// Few enough that an hour takes several steps.
const ROWS: usize = 1500;

fn old_database(path: &Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.execute_batch(PLAIN).unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    for (table, column, kind) in ADDED_COLUMNS {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"))
            .unwrap();
    }
    conn.execute_batch(AFTER_ADDED).unwrap();
    conn
}

fn cells(rows: &Readings, i: usize) -> Vec<Cell> {
    let (_, _, columns) = table(rows.kind());
    let ints = [
        "count",
        "rss_bytes",
        "threads",
        "fds",
        "rss_max",
        "threads_max",
        "fds_max",
    ];
    columns
        .split(", ")
        .enumerate()
        .map(|(c, name)| match ints.contains(&name) {
            true => rows.int(i, c).into(),
            false => rows.real(i, c).into(),
        })
        .collect()
}

fn write_plain(conn: &Connection, rows: &Readings) {
    let (table, key, columns) = table(rows.kind());
    for (i, (id, t)) in rows.keys().iter().enumerate() {
        let value = |c: Cell| match c {
            Cell::Null => rusqlite::types::Value::Null,
            Cell::Int(v) => v.into(),
            Cell::Real(v) => v.into(),
        };
        let mut all: Vec<rusqlite::types::Value> = vec![(*id).into(), (*t).into()];
        all.extend(cells(rows, i).into_iter().map(value));
        let marks = vec!["?"; all.len()].join(", ");
        let sql = match rows.kind() {
            Kind::Minute | Kind::Quarter => format!(
                "INSERT INTO {table} ({key}, t, {columns}) VALUES ({marks}) ON CONFLICT ({key}, t) DO UPDATE SET
                   min = min(min, excluded.min), max = max(max, excluded.max),
                   avg = (avg * count + excluded.avg * excluded.count) / (count + excluded.count),
                   count = count + excluded.count"
            ),
            _ => format!("INSERT OR REPLACE INTO {table} ({key}, t, {columns}) VALUES ({marks})"),
        };
        conn.prepare_cached(&sql)
            .unwrap()
            .execute(rusqlite::params_from_iter(all))
            .unwrap();
    }
}

fn plain(conn: &Connection, kind: Kind) -> Readings {
    let (table, key, columns) = table(kind);
    let mut out = Readings::new(kind);
    let mut stmt = conn
        .prepare(&format!("SELECT {key}, t, {columns} FROM {table} ORDER BY {key}, t"))
        .unwrap();
    let width = columns.split(", ").count();
    let mut rows = stmt.query([]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let cells: Vec<Cell> = (0..width).map(|i| r.get(i + 2).unwrap()).collect();
        out.push(r.get(0).unwrap(), r.get(1).unwrap(), &cells);
    }
    out
}

fn stored(conn: &Connection, kind: Kind, ids: Ids, from: i64, to: i64) -> Readings {
    let tx = conn.unchecked_transaction().unwrap();
    let read = Reader::default().read(&tx, kind, ids, from, to).unwrap();
    let mut keys: Vec<usize> = (0..read.len()).collect();
    keys.sort_by_key(|&i| read.keys()[i]);
    let mut out = Readings::new(kind);
    for i in keys {
        out.push(read.keys()[i].0, read.keys()[i].1, &cells(&read, i));
    }
    out
}

const ALWAYS: (i64, i64) = (0, START * 2);

fn assert_same(reference: &Connection, conn: &Connection, when: &str) {
    for kind in KINDS {
        let (want, have) = (plain(reference, kind), stored(conn, kind, Ids::All, ALWAYS.0, ALWAYS.1));
        assert_eq!(want.len(), have.len(), "{kind:?} {when}: every reading once");
        assert!(alike(&want, &have), "{kind:?} {when}: other numbers than were recorded");
    }
}

/// An average put together from the same parts in another order may differ in its last bits; nothing else may.
fn alike(a: &Readings, b: &Readings) -> bool {
    if !matches!(a.kind(), Kind::Minute | Kind::Quarter) {
        return a == b;
    }
    let near = |a: Option<f64>, b: Option<f64>| (a.unwrap() - b.unwrap()).abs() <= 1e-12 * a.unwrap().abs();
    a.keys() == b.keys()
        && (0..a.len()).all(|i| {
            cells(a, i)[..minute::AVG] == cells(b, i)[..minute::AVG]
                && near(a.real(i, minute::AVG), b.real(i, minute::AVG))
        })
}

fn a_minute(dice: &mut Dice, at: i64) -> Vec<Readings> {
    let mut all: Vec<Readings> = KINDS.iter().map(|k| Readings::new(*k)).collect();
    for id in (1..=80).filter(|id| id % 7 != 0) {
        for t in (at..at + 60).step_by(20) {
            if dice.below(20) == 0 {
                continue;
            }
            let t = if dice.below(40) == 0 { t - 1 } else { t };
            all[0].push(id, t, &[(dice.below(1000) as f64 / 10.0).into()]);
        }
        let (n, max) = (1 + dice.below(12) as i64, dice.below(1000) as f64 / 10.0);
        let row: [Cell; 4] = [n.into(), max.into(), (max / 2.0).into(), (max / 1.7).into()];
        all[1].push(id, at, &row);
        all[2].push(id, at - at.rem_euclid(900), &row);
    }
    for id in (1..=900).step_by(9) {
        let fds = (dice.below(3) > 0).then_some(dice.below(99) as i64);
        let (cpu, rss) = (dice.below(4000) as f64 / 100.0, 4096 * dice.below(5000) as i64);
        let rate = fds.map(|n| n as f64 * 512.0);
        all[3].push(
            id,
            at,
            &[
                cpu.into(),
                rss.into(),
                4i64.into(),
                fds.into(),
                rate.into(),
                rate.into(),
            ],
        );
        all[4].push(
            id,
            at,
            &[
                6i64.into(),
                cpu.into(),
                (cpu / 3.0).into(),
                rss.into(),
                (rss as f64 / 3.0).into(),
                4i64.into(),
                fds.into(),
                rate.into(),
                rate.into(),
            ],
        );
    }
    all
}

fn write_packed(conn: &mut Connection, rows: Vec<Readings>) {
    let tx = conn.transaction().unwrap();
    for rows in rows {
        // quarters are worked out from their minutes
        if rows.kind() != Kind::Quarter {
            append(&tx, rows).unwrap();
        }
    }
    tx.commit().unwrap();
}

fn name_ids(conn: &Connection, last_t: i64) {
    conn.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 80)
         INSERT INTO series SELECT i, '/s/' || i FROM n;",
    )
    .unwrap();
    for id in (1..=900).step_by(9) {
        conn.execute(
            "INSERT INTO procs (id, pid, start_time, comm, first_t, last_t) VALUES (?1, ?1, 1, 'p', ?2, ?3)",
            params![id, START, last_t],
        )
        .unwrap();
    }
}

fn new_database(path: &Path) -> Connection {
    let mut conn = Connection::open(path).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    let tx = conn.transaction().unwrap();
    tx.execute_batch(SCHEMA).unwrap();
    set_aside(&tx).unwrap();
    tx.commit().unwrap();
    conn
}

#[test]
fn packed_unpacked_and_half_packed_history_reads_as_the_single_rows_did() {
    let dir = tempfile::tempdir().unwrap();
    let reference = old_database(&dir.path().join("old.db"));
    let mut conn = new_database(&dir.path().join("new.db"));
    let mut dice = Dice(42);
    let mut at = START + 7 * 60;
    for round in 0..400 {
        let rows = a_minute(&mut dice, at);
        rows.iter().for_each(|r| write_plain(&reference, r));
        write_packed(&mut conn, rows);
        for _ in 0..dice.below(3) {
            pack_step(&mut conn, at, ROWS).unwrap();
        }
        if round % 40 == 39 {
            assert_same(&reference, &conn, &format!("in round {round}"));
        }
        at += match dice.below(60) {
            0 => -7200,
            1 => 5 * 3600,
            2 => 0,
            _ => 60,
        };
    }
    while pack_step(&mut conn, at + 86400, ROWS).unwrap() {}
    let left: i64 = conn.query_row("SELECT count(*) FROM recent", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
    assert_same(&reference, &conn, "all packed");

    for _ in 0..200 {
        let kind = KINDS[dice.below(5) as usize];
        let id = 1 + dice.below(90) as i64;
        let from = START + dice.below(40_000) as i64;
        let to = from + dice.below(40_000) as i64;
        let ids = [id, id + 9, id + 33];
        for ids in [Ids::One(id), Ids::Set(&ids), Ids::All] {
            let mut want = Readings::new(kind);
            let all = plain(&reference, kind);
            for (i, (id, t)) in all.keys().iter().enumerate() {
                let listed = match ids {
                    Ids::One(one) => one == *id,
                    Ids::Set(ids) => ids.contains(id),
                    Ids::All => true,
                };
                if listed && *t >= from && *t < to {
                    want.push(*id, *t, &cells(&all, i));
                }
            }
            assert!(
                alike(&want, &stored(&conn, kind, ids, from, to)),
                "{kind:?} {ids:?} from {from} to {to}"
            );
        }
        let tx = conn.unchecked_transaction().unwrap();
        let oldest = Reader::default().oldest(&tx, kind, id).unwrap();
        let (table, key, _) = table(kind);
        let want: Option<i64> = reference
            .query_row(&format!("SELECT min(t) FROM {table} WHERE {key} = ?1"), [id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(oldest, want, "{kind:?} {id}");
    }
}

fn copy_cut(from: &Path, to: &Path, wal: u64) {
    let side = |p: &Path, s: &str| PathBuf::from(format!("{}{s}", p.display()));
    let _ = std::fs::remove_file(side(to, "-shm"));
    std::fs::copy(from, to).unwrap();
    std::fs::copy(side(from, "-wal"), side(to, "-wal")).unwrap();
    let file = std::fs::OpenOptions::new().write(true).open(side(to, "-wal")).unwrap();
    file.set_len(wal).unwrap();
}

/// Every state a kill or a power cut can leave: the log cut after each of its transactions, and within the next.
fn assert_same_wherever_cut(dir: &Path, path: &Path, reference: &Connection, finish: impl Fn(&mut Connection)) {
    const FRAME: usize = 4096 + 24;
    let log = std::fs::read(format!("{}-wal", path.display())).unwrap();
    let mut ends = vec![32];
    for (i, frame) in log[32..].as_chunks::<FRAME>().0.iter().enumerate() {
        // the size of the database, which only a transaction's last page has
        if frame[4..8] != [0; 4] {
            ends.push(32 + (i + 1) * FRAME);
        }
    }
    assert!(
        ends.len() > 15,
        "{} transactions are too few to show anything",
        ends.len()
    );
    let cut = dir.join("cut.db");
    for (i, end) in ends.iter().enumerate() {
        for torn in [0, FRAME / 2] {
            copy_cut(path, &cut, (end + torn).min(log.len()) as u64);
            let mut conn = Connection::open(&cut).unwrap();
            assert_same(reference, &conn, &format!("cut after {i} transactions"));
            if torn > 0 && i % 4 == 0 {
                finish(&mut conn);
                assert_same(reference, &conn, &format!("carried on after {i} transactions"));
            }
        }
    }
}

fn log_from_here(conn: &Connection) {
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
    conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
}

#[test]
fn a_crash_at_any_point_of_packing_leaves_every_reading_once() {
    let dir = tempfile::tempdir().unwrap();
    let reference = old_database(&dir.path().join("old.db"));
    let path = dir.path().join("new.db");
    let mut conn = new_database(&path);
    let mut dice = Dice(5);
    let write = |conn: &mut Connection, dice: &mut Dice, from: i64, minutes: i64| {
        for m in 0..minutes {
            let rows = a_minute(dice, START + (from + m) * 60);
            rows.iter().for_each(|r| write_plain(&reference, r));
            write_packed(conn, rows);
        }
    };
    write(&mut conn, &mut dice, 0, 60);
    while pack_step(&mut conn, START + 2 * 3600, ROWS).unwrap() {}
    write(&mut conn, &mut dice, 50, 40);
    log_from_here(&conn);
    let now = START + 5 * 3600;
    while pack_step(&mut conn, now, ROWS).unwrap() {}
    assert_same_wherever_cut(dir.path(), &path, &reference, |conn| {
        while pack_step(conn, now, ROWS).unwrap() {}
    });
}

fn converting(dir: &Path) -> (Connection, Connection, i64) {
    let reference = old_database(&dir.join("old.db"));
    let conn = old_database(&dir.join("new.db"));
    let mut dice = Dice(9);
    let mut at = START;
    for m in 0..150 {
        let rows = a_minute(&mut dice, at);
        rows.iter().for_each(|r| write_plain(&reference, r));
        rows.iter().for_each(|r| write_plain(&conn, r));
        at += if m == 90 { 30 * 3600 } else { 60 };
    }
    name_ids(&conn, at);
    (reference, conn, at)
}

fn aside(conn: &mut Connection) {
    let tx = conn.transaction().unwrap();
    set_aside(&tx).unwrap();
    tx.commit().unwrap();
}

#[test]
fn an_old_history_reads_the_same_before_during_and_after_its_conversion_wherever_it_is_cut() {
    let dir = tempfile::tempdir().unwrap();
    let (reference, mut conn, _) = converting(dir.path());
    assert_same(&reference, &conn, "not converted, as an older sysmand leaves it");
    log_from_here(&conn);
    aside(&mut conn);
    while convert_step(&mut conn, |_| 0).unwrap() {}
    let left: i64 = conn
        .query_row("SELECT count(*) FROM sqlite_schema WHERE name LIKE 'old_%'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(left, 0, "the single rows are gone once they are packed");
    assert_same_wherever_cut(dir.path(), &dir.path().join("new.db"), &reference, |conn| {
        let aside: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        if aside == 1 {
            while convert_step(conn, |_| 0).unwrap() {}
        }
    });
}

/// The clock was hours ahead at the start and was then set right, or went back later.
#[test]
fn readings_outside_the_times_of_their_process_are_converted_too() {
    let dir = tempfile::tempdir().unwrap();
    let (reference, mut conn, at) = converting(dir.path());
    conn.execute(
        "UPDATE procs SET first_t = ?1, last_t = ?1 WHERE id % 2 = 0",
        [at + 5 * 3600],
    )
    .unwrap();
    conn.execute("UPDATE procs SET last_t = first_t - 86400 WHERE id % 2 = 1", [])
        .unwrap();
    assert_same(&reference, &conn, "before");
    aside(&mut conn);
    while convert_step(&mut conn, |_| 0).unwrap() {
        assert_same(&reference, &conn, "on the way");
    }
    assert_same(&reference, &conn, "after");
}

#[test]
fn readings_that_arrive_while_an_old_history_is_converted_join_it() {
    let dir = tempfile::tempdir().unwrap();
    let (reference, mut conn, at) = converting(dir.path());
    aside(&mut conn);
    let mut dice = Dice(77);
    let mut more = true;
    let mut m = -10;
    while more || m < 100 {
        more = convert_step(&mut conn, |_| 0).unwrap();
        if m < 100 {
            let rows = a_minute(&mut dice, at + m * 60);
            rows.iter().for_each(|r| write_plain(&reference, r));
            write_packed(&mut conn, rows);
            pack_step(&mut conn, at + (m + 90) * 60, ROWS).unwrap();
        }
        m += 1;
        if m % 5 == 0 {
            assert_same(&reference, &conn, &format!("in minute {m}"));
        }
    }
}

#[test]
fn a_full_disk_stops_packing_and_converting_without_harm_and_they_go_on_later() {
    let dir = tempfile::tempdir().unwrap();
    let (reference, mut conn, at) = converting(dir.path());
    aside(&mut conn);
    let mut dice = Dice(8);
    for m in 0..90 {
        let rows = a_minute(&mut dice, at + m * 60);
        rows.iter().for_each(|r| write_plain(&reference, r));
        write_packed(&mut conn, rows);
    }
    let limit = |conn: &Connection, pages: i64| {
        conn.query_row(&format!("PRAGMA max_page_count = {pages}"), [], |_| Ok(()))
            .unwrap();
    };
    let full = |e: anyhow::Error| {
        let code = e.downcast_ref::<rusqlite::Error>().and_then(|e| e.sqlite_error_code());
        assert_eq!(code, Some(rusqlite::ErrorCode::DiskFull), "{e:#}");
    };
    let now = at + 4 * 3600;
    let mut stops = 0;
    loop {
        limit(&conn, 1);
        let (packed, converted) = (pack_step(&mut conn, now, ROWS), convert_step(&mut conn, |_| 0));
        stops += usize::from(packed.is_err()) + usize::from(converted.is_err());
        let more = [&packed, &converted].iter().any(|r| !matches!(r, Ok(false)));
        packed.map_or_else(full, |_| ());
        converted.map_or_else(full, |_| ());
        assert_same(&reference, &conn, &format!("after {stops} stops"));
        if !more {
            break;
        }
        limit(&conn, 1 << 30);
        pack_step(&mut conn, now, ROWS).unwrap();
        convert_step(&mut conn, |_| 0).unwrap();
    }
    assert!(stops > 3, "the disk was never full");
}

#[test]
fn a_late_reading_is_kept_when_retention_empties_another_kind_while_its_hour_is_packed() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = new_database(&dir.path().join("h.db"));
    let write = |conn: &mut Connection, kind: Kind, ids: std::ops::Range<i64>, t: i64| {
        let mut rows = Readings::new(kind);
        for id in ids {
            let row = [
                1.5.into(),
                1i64.into(),
                1i64.into(),
                1i64.into(),
                1.5.into(),
                1.5.into(),
            ];
            rows.push(id, t, if kind == Kind::Points { &row[..1] } else { &row });
        }
        let tx = conn.transaction().unwrap();
        append(&tx, rows).unwrap();
        tx.commit().unwrap();
    };
    write(&mut conn, Kind::Points, 1..200, START);
    write(&mut conn, Kind::ProcPoints, 1..2, START);
    pack_step(&mut conn, START + 86400, 20).unwrap();
    let tx = conn.transaction().unwrap();
    prune(&tx, Kind::ProcPoints, START + 86400).unwrap();
    tx.commit().unwrap();
    // the clock went back
    write(&mut conn, Kind::Points, 1..2, START + 5);
    while pack_step(&mut conn, START + 86400, 20).unwrap() {}
    let rows = stored(&conn, Kind::Points, Ids::One(1), START, START + 60);
    assert_eq!(rows.keys(), [(1, START), (1, START + 5)]);
}

#[test]
fn a_reader_sees_one_moment_while_rows_move_under_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("new.db");
    let mut conn = new_database(&path);
    let mut dice = Dice(4);
    for m in 0..50 {
        write_packed(&mut conn, a_minute(&mut dice, START + m * 60));
    }
    let app = Connection::open(&path).unwrap();
    let refused = Reader::default().read(&app, Kind::Points, Ids::One(1), 0, START * 2);
    assert!(
        refused.is_err(),
        "between two statements rows could be in neither place"
    );
    let tx = app.unchecked_transaction().unwrap();
    let reader = Reader::default();
    let count = |kind| reader.read(&tx, kind, Ids::All, 0, START * 2).unwrap().len();
    let before = KINDS.map(count);
    while pack_step(&mut conn, START + 86400, ROWS).unwrap() {}
    let again = Reader::default();
    let after = KINDS.map(|k| again.read(&tx, k, Ids::All, 0, START * 2).unwrap().len());
    assert_eq!(before, after);
}

#[test]
fn a_damaged_block_leaves_the_rest_readable() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = new_database(&dir.path().join("new.db"));
    let mut dice = Dice(4);
    for m in 0..50 {
        write_packed(&mut conn, a_minute(&mut dice, START + m * 60));
    }
    while pack_step(&mut conn, START + 86400, ROWS).unwrap() {}
    let all = stored(&conn, Kind::Points, Ids::All, 0, START * 2);
    conn.execute(
        "UPDATE packed_points SET data = substr(data, 1, length(data) / 2)
         WHERE key = (SELECT max(key) >> 32 << 32 FROM packed_points)",
        [],
    )
    .unwrap();
    let left = stored(&conn, Kind::Points, Ids::All, 0, START * 2);
    let mut want = Readings::new(Kind::Points);
    for (i, (id, t)) in all.keys().iter().enumerate().filter(|(_, k)| k.0 >= 16 || k.1 < START) {
        want.push(*id, *t, &cells(&all, i));
    }
    assert!(left == want, "only the sixteen series of the damaged block are missing");
}

#[test]
fn a_sysman_from_before_blocks_is_told_to_update_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = new_database(&dir.path().join("new.db"));
    write_packed(&mut conn, a_minute(&mut Dice(4), START));
    let before = stored(&conn, Kind::Points, Ids::All, 0, START * 2);
    conn.execute_batch(PLAIN).unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    for sql in [
        "SELECT max(t) FROM rollup_1m WHERE series_id = 1",
        "SELECT max(t) FROM proc_rollup_1m WHERE proc_id = 1",
        "SELECT t, value FROM points WHERE series_id = 1 AND t >= 0",
        "INSERT OR REPLACE INTO points (series_id, t, value) VALUES (1, 2, 3)",
        "DELETE FROM proc_points WHERE proc_id = 1",
        "SELECT min(t) FROM rollup_15m",
    ] {
        let error = conn.prepare(sql).map(|_| ()).unwrap_err().to_string();
        assert!(error.contains("a newer sysman wrote this history"), "{sql}: {error}");
    }
    assert!(stored(&conn, Kind::Points, Ids::All, 0, START * 2) == before);
}

#[test]
fn a_history_from_a_later_sysman_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = new_database(&dir.path().join("new.db"));
    conn.pragma_update(None, "user_version", 2).unwrap();
    let error = sysman_store::check_version(&conn).unwrap_err().to_string();
    assert!(error.contains("newer sysman"), "{error}");
    let tx = conn.transaction().unwrap();
    assert!(set_aside(&tx).is_err());
}

#[test]
fn a_column_can_still_be_added_with_the_old_names_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let conn = new_database(&dir.path().join("new.db"));
    conn.execute_batch("ALTER TABLE procs ADD COLUMN later INTEGER")
        .unwrap();
}

#[test]
fn retention_drops_whole_blocks_and_nothing_younger() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = new_database(&dir.path().join("new.db"));
    let mut dice = Dice(4);
    for m in 0..150 {
        write_packed(&mut conn, a_minute(&mut dice, START + m * 60));
    }
    while pack_step(&mut conn, START + 86400, ROWS).unwrap() {}
    let before = START + 5400;
    let tx = conn.transaction().unwrap();
    assert_eq!(prune(&tx, Kind::Points, before).unwrap(), START + 3600);
    tx.commit().unwrap();
    let left = stored(&conn, Kind::Points, Ids::All, 0, START * 2);
    let first = left.keys().iter().map(|k| k.1).min().unwrap();
    assert!((START + 3600..START + 3700).contains(&first), "{first}");
}

#[test]
fn the_oldest_span_goes_whole_even_while_its_hour_is_half_packed() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = new_database(&dir.path().join("new.db"));
    let mut dice = Dice(6);
    for m in 0..130 {
        write_packed(&mut conn, a_minute(&mut dice, START + m * 60));
    }
    let whole = KINDS.map(|k| stored(&conn, k, Ids::All, 0, START * 2));
    for _ in 0..3 {
        pack_step(&mut conn, START + 86400, ROWS).unwrap();
    }
    for (kind, whole) in KINDS.into_iter().zip(&whole) {
        let first = whole.keys().iter().map(|k| k.1).min();
        let tx = conn.transaction().unwrap();
        assert_eq!(Reader::default().first(&tx, kind).unwrap(), first, "{kind:?}");
        if kind != Kind::Quarter {
            let known = oldest_time(&tx, kind).unwrap();
            assert!(known <= first, "{kind:?}: a name could go before its last reading");
        }
    }
    let mut dropped = 0;
    loop {
        let more = pack_step(&mut conn, START + 86400, ROWS).unwrap();
        for kind in [Kind::Points, Kind::ProcPoints] {
            if let Some((start, end)) = oldest_span(&conn, kind).unwrap().filter(|s| s.1 <= START + 3600) {
                assert_eq!(end - start, 3600);
                let tx = conn.transaction().unwrap();
                prune(&tx, kind, end).unwrap();
                tx.commit().unwrap();
                dropped += 1;
            }
            let left = stored(&conn, kind, Ids::All, 0, START * 2);
            let keys: std::collections::BTreeSet<_> = left.keys().iter().collect();
            assert_eq!(keys.len(), left.len(), "none twice");
            let of = whole.iter().find(|w| w.kind() == kind).unwrap();
            let young = |rows: &Readings| rows.keys().iter().filter(|k| k.1 >= START + 3600).count();
            assert_eq!(young(&left), young(of), "and nothing younger goes with it");
        }
        if !more {
            break;
        }
    }
    assert!(dropped >= 2, "{dropped}");
    let left = stored(&conn, Kind::Points, Ids::All, 0, START * 2);
    assert!(left.keys().iter().all(|k| k.1 >= START + 3600));
}

#[test]
fn quarters_written_in_parts_beside_minutes_add_up() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = new_database(&dir.path().join("new.db"));
    let part = |kind, t, count: i64, max: f64, min: f64, avg: f64| {
        let mut rows = Readings::new(kind);
        rows.push(1, t, &[count.into(), max.into(), min.into(), avg.into()]);
        rows
    };
    let tx = conn.transaction().unwrap();
    append(&tx, part(Kind::Minute, START + 60, 2, 9.0, 1.0, 5.0)).unwrap();
    add_quarters(&tx, part(Kind::Quarter, START, 1, 4.0, 4.0, 4.0)).unwrap();
    add_quarters(&tx, part(Kind::Quarter, START, 1, 30.0, 30.0, 30.0)).unwrap();
    assert!(add_quarters(&tx, part(Kind::Minute, START, 1, 1.0, 1.0, 1.0)).is_err());
    tx.commit().unwrap();
    for _ in 0..2 {
        let rows = stored(&conn, Kind::Quarter, Ids::All, 0, START * 2);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            cells(&rows, 0),
            [Cell::Int(4), Cell::Real(30.0), Cell::Real(1.0), Cell::Real(11.0)]
        );
        while pack_step(&mut conn, START + 86400, ROWS).unwrap() {}
    }
}

fn erase(conn: &mut Connection, e: &Erase) {
    let mut n = i64::MIN;
    while let Some(next) = e.recent(conn, n, |_, _| Ok(())).unwrap().next {
        n = next;
    }
    for kind in KINDS {
        let mut key = i64::MIN;
        while let Some(next) = e.packed(conn, kind, key, |_, _| Ok(())).unwrap().next {
            key = next;
        }
    }
}

fn erase_plain(conn: &Connection, e: &Erase) {
    for kind in KINDS {
        if let Some((from, to)) = e.times(kind) {
            let sql = format!("DELETE FROM {} WHERE t >= ?1 AND t < ?2", table(kind).0);
            conn.execute(&sql, [from, to]).unwrap();
        }
    }
}

#[test]
fn what_is_erased_does_not_come_back_from_other_kinds_and_the_rest_stays_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let reference = old_database(&dir.path().join("old.db"));
    let mut conn = new_database(&dir.path().join("new.db"));
    let mut dice = Dice(11);
    let mut half_packed = 0;
    for round in 0..18 {
        for minute in 0..50 {
            let at = START + (round * 50 + minute) * 60;
            let rows = a_minute(&mut dice, at);
            rows.iter().for_each(|r| write_plain(&reference, r));
            write_packed(&mut conn, rows);
            if dice.below(3) == 0 {
                pack_step(&mut conn, at, ROWS).unwrap();
            }
        }
        half_packed += conn
            .query_row("SELECT count(*) FROM packing", [], |r| r.get::<_, u32>(0))
            .unwrap();
        // mostly the last hours, whose quarters are not stored yet
        let to = START + (round + 1) * 3000 - dice.below(9000) as i64;
        let e = Erase {
            kinds: KINDS.into_iter().filter(|_| dice.below(2) == 0).collect(),
            from: to - 1 - dice.below(20_000) as i64,
            to,
        };
        erase(&mut conn, &e);
        erase_plain(&reference, &e);
        assert_same(&reference, &conn, &format!("after round {round}, {e:?}"));
    }
    assert!(half_packed > 3, "{half_packed}");
    while pack_step(&mut conn, START * 2, ROWS).unwrap() {}
    assert_same(&reference, &conn, "once all is packed");
}

#[test]
fn a_kill_at_any_point_of_an_erasure_loses_nothing_outside_it_and_it_can_be_done_again() {
    let dir = tempfile::tempdir().unwrap();
    let reference = old_database(&dir.path().join("old.db"));
    let path = dir.path().join("new.db");
    let mut conn = new_database(&path);
    let mut dice = Dice(3);
    for m in 0..200 {
        let rows = a_minute(&mut dice, START + m * 60);
        rows.iter().for_each(|r| write_plain(&reference, r));
        write_packed(&mut conn, rows);
    }
    for _ in 0..12 {
        pack_step(&mut conn, START + 200 * 60, ROWS).unwrap();
    }
    log_from_here(&conn);
    let e = Erase {
        kinds: vec![Kind::Points, Kind::Minute, Kind::ProcPoints],
        from: START + 50 * 60 + 7,
        to: START + 190 * 60 + 9,
    };
    erase(&mut conn, &e);
    erase_plain(&reference, &e);

    let outside = |conn: &Connection, kind: Kind| {
        let (from, to) = e.times(kind).unwrap_or_default();
        let all = stored(conn, kind, Ids::All, ALWAYS.0, ALWAYS.1);
        let mut out = Readings::new(kind);
        for (i, (_, t)) in all.keys().iter().enumerate() {
            if *t < from || *t >= to {
                out.push_row(&all, i);
            }
        }
        out
    };
    let log = std::fs::metadata(format!("{}-wal", path.display())).unwrap().len();
    let cut = dir.path().join("cut.db");
    for part in 0..=20 {
        copy_cut(&path, &cut, log * part / 20);
        let mut conn = Connection::open(&cut).unwrap();
        for kind in KINDS {
            assert!(
                alike(&plain(&reference, kind), &outside(&conn, kind)),
                "{kind:?} at {part} of 20"
            );
        }
        erase(&mut conn, &e);
        assert_same(&reference, &conn, &format!("erased again at {part} of 20"));
    }
}

#[test]
fn an_id_is_unused_only_when_no_block_of_any_age_has_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = new_database(&dir.path().join("new.db"));
    let one = |id: i64, t: i64| {
        let mut rows = Readings::new(Kind::Points);
        rows.push(id, t, &[1.0.into()]);
        rows
    };
    write_packed(&mut conn, vec![one(1, START), one(40, START + 86400)]);
    while pack_step(&mut conn, START * 2, ROWS).unwrap() {}
    write_packed(&mut conn, vec![one(2, START + 90000)]);
    let mut unused = (1..=41).collect();
    strike_recent(&conn, &[Kind::Points], &mut unused).unwrap();
    assert_eq!(unused.len(), 40);
    let mut key = i64::MAX;
    while let Some(next) = strike_packed(&conn, Kind::Points, key, &mut unused).unwrap() {
        key = next;
    }
    let mut left: Vec<i64> = unused.into_iter().collect();
    left.sort();
    assert_eq!(left, (3..=41).filter(|id| *id != 40).collect::<Vec<_>>());
}
