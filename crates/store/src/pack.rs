use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::read::{Packing, readable};
use crate::{Kind, Readings, block_key, codec, group, merge, split_key};

const HOUR: i64 = 3600;
const LATE_S: i64 = 600;
pub const ROWS_A_STEP: usize = 16_000;

pub fn append(tx: &Transaction, rows: Readings) -> Result<()> {
    let rows = merge(rows);
    let kind = rows.kind();
    let hours: BTreeSet<i64> = rows.keys().iter().map(|k| k.1.div_euclid(HOUR)).collect();
    let mut insert = tx.prepare_cached("INSERT INTO recent (kind, first_t, last_t, data) VALUES (?1, ?2, ?3, ?4)")?;
    for hour in hours {
        let mut part = Readings::new(kind);
        for (i, (_, t)) in rows.keys().iter().enumerate() {
            if t.div_euclid(HOUR) == hour {
                part.push_row(&rows, i);
            }
        }
        let times = || part.keys().iter().map(|k| k.1);
        let (first, last) = (times().min(), times().max());
        insert.execute(params![kind.number(), first, last, codec::encode(&part)?])?;
    }
    Ok(())
}

pub fn set_alive(tx: &Transaction, alive: &[(i64, i64)]) -> Result<()> {
    if alive.is_empty() {
        tx.execute("DELETE FROM alive", [])?;
        return Ok(());
    }
    let mut rows = Readings::new(Kind::Alive);
    for (id, t) in alive {
        rows.push(*id, *t, &[]);
    }
    tx.prepare_cached("INSERT OR REPLACE INTO alive (one, data) VALUES (1, ?1)")?
        .execute([codec::encode(&merge(rows))?])?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Age {
    Older,
    Newer,
}

pub(crate) fn put(tx: &Transaction, rows: Readings, age: Age) -> Result<()> {
    put_with(tx, rows, age, codec::encode)
}

fn put_with(tx: &Transaction, rows: Readings, age: Age, encode: impl Fn(&Readings) -> Result<Vec<u8>>) -> Result<()> {
    let rows = merge(rows);
    let kind = rows.kind();
    let table = kind.shape().packed;
    let mut order: Vec<(i64, usize)> = rows
        .keys()
        .iter()
        .enumerate()
        .map(|(i, (id, t))| (block_key(kind.slot(*t), group(*id)), i))
        .collect();
    order.sort_unstable();
    let mut find = tx.prepare_cached(&format!("SELECT data FROM {table} WHERE key = ?1"))?;
    let mut write = tx.prepare_cached(&format!("INSERT OR REPLACE INTO {table} (key, data) VALUES (?1, ?2)"))?;
    for part in order.chunk_by(|a, b| a.0 == b.0) {
        let key = part[0].0;
        let mut new = Readings::new(kind);
        for (_, i) in part {
            new.push_row(&rows, *i);
        }
        let known: Option<Vec<u8>> = find.query_row([key], |r| r.get(0)).optional()?;
        if let Some(mut known) = known.and_then(|data| readable(kind, table, key, &data)) {
            if age == Age::Older {
                std::mem::swap(&mut known, &mut new);
            }
            known.extend(&new);
            new = merge(known);
        }
        let data = encode(&new)?;
        // the rows it was made from are deleted later, and nothing else would notice a fault
        ensure!(
            codec::decode(kind, &data)? == new,
            "a block of {table} does not read back as it was packed"
        );
        write.execute(params![key, data])?;
    }
    Ok(())
}

/// Adds to what the quarters already hold, without the minutes they would otherwise be worked out from.
pub fn add_quarters(tx: &Transaction, rows: Readings) -> Result<()> {
    ensure!(rows.kind() == Kind::Quarter, "not quarters");
    put(tx, rows, Age::Newer)
}

pub(crate) fn quarters(minutes: &Readings) -> Readings {
    let mut out = Readings::new(Kind::Quarter);
    for (i, (_, t)) in minutes.keys().iter().enumerate() {
        out.push_at(minutes, i, t - t.rem_euclid(900));
    }
    out
}

pub fn pack_step(conn: &mut Connection, now: i64, rows_a_step: usize) -> Result<bool> {
    let before = (now - LATE_S).div_euclid(HOUR) * HOUR;
    let due = "SELECT kind FROM packing UNION ALL SELECT kind FROM recent WHERE last_t < ?1 LIMIT 1";
    let number: Option<u8> = conn.prepare_cached(due)?.query_row([before], |r| r.get(0)).optional()?;
    let Some(kind) = number.and_then(|n| crate::KINDS.into_iter().find(|k| k.number() == n)) else {
        return Ok(false);
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let started = tx
        .prepare_cached("SELECT upto_n, before_t, next_group FROM packing WHERE kind = ?1")?
        .query_row([kind.number()], |r| {
            Ok(Packing {
                upto_n: r.get(0)?,
                before_t: r.get(1)?,
                next_group: r.get(2)?,
            })
        })
        .optional()?;
    let batch = match started {
        Some(batch) => batch,
        None => Packing {
            upto_n: tx.query_row("SELECT max(n) FROM recent WHERE kind = ?1", [kind.number()], |r| {
                r.get(0)
            })?,
            before_t: before,
            next_group: i64::MIN,
        },
    };
    let chosen = params![kind.number(), batch.upto_n, batch.before_t];
    let blocks: Vec<(i64, Vec<u8>)> = tx
        .prepare_cached("SELECT n, data FROM recent WHERE kind = ?1 AND n <= ?2 AND last_t < ?3 ORDER BY n")?
        .query_map(chosen, |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut waiting: BTreeMap<i64, usize> = BTreeMap::new();
    for (n, data) in &blocks {
        match codec::ids(kind, data) {
            Ok(ids) => ids
                .into_iter()
                .filter(|(id, _)| group(*id) >= batch.next_group)
                .for_each(|(id, rows)| *waiting.entry(group(id)).or_default() += rows),
            Err(e) => eprintln!("history: block {n} of recent is damaged and left out: {e:#}"),
        }
    }
    // an hour joins the hours its block already has, which are packed again with it
    let enough = rows_a_step / (kind.shape().span / HOUR) as usize;
    let mut groups = BTreeSet::new();
    let mut sum = 0;
    for (group, rows) in &waiting {
        if sum >= enough {
            break;
        }
        groups.insert(*group);
        sum += rows;
    }
    let mut rows = Readings::new(kind);
    // one at a time, as an hour of a busy machine unpacked at once takes tens of megabytes
    for (_, data) in &blocks {
        let Ok(all) = codec::decode(kind, data) else { continue };
        for (i, (id, _)) in all.keys().iter().enumerate() {
            if groups.contains(&group(*id)) {
                rows.push_row(&all, i);
            }
        }
    }
    if kind == Kind::Minute {
        put(&tx, quarters(&rows), Age::Newer)?;
    }
    put(&tx, rows, Age::Newer)?;
    if groups.len() < waiting.len() {
        tx.prepare_cached(
            "INSERT OR REPLACE INTO packing (kind, upto_n, before_t, next_group) VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![
            kind.number(),
            batch.upto_n,
            batch.before_t,
            groups.last().map_or(i64::MIN, |g| g + 1)
        ])?;
    } else {
        tx.execute("DELETE FROM recent WHERE kind = ?1 AND n <= ?2 AND last_t < ?3", chosen)?;
        tx.execute("DELETE FROM packing WHERE kind = ?1", [kind.number()])?;
    }
    tx.commit()?;
    Ok(true)
}

pub fn prune(tx: &Transaction, kind: Kind, before: i64) -> Result<i64> {
    let slot = kind.slot(before);
    tx.prepare_cached(&format!("DELETE FROM {} WHERE key < ?1", kind.shape().packed))?
        .execute([block_key(slot, 0)])?;
    // minutes stay until they are packed, as their quarters are kept for longer
    if kind != Kind::Minute {
        tx.prepare_cached(
            "DELETE FROM recent WHERE kind = ?1 AND last_t < ?2 AND NOT EXISTS (SELECT 1 FROM packing WHERE kind = ?1)",
        )?
        .execute(params![kind.number(), slot * kind.shape().span])?;
    }
    Ok(slot * kind.shape().span)
}

/// The start and end of the oldest span that has a block.
pub fn oldest_span(conn: &Connection, kind: Kind) -> Result<Option<(i64, i64)>> {
    let span = kind.shape().span;
    let key: Option<i64> = conn
        .prepare_cached(&format!("SELECT min(key) FROM {}", kind.shape().packed))?
        .query_row([], |r| r.get(0))?;
    Ok(key.map(|key| (split_key(key).0 * span, (split_key(key).0 + 1) * span)))
}

/// No reading of a packed history is older; the oldest may be younger by less than a block's span.
pub fn oldest_time(conn: &Connection, kind: Kind) -> Result<Option<i64>> {
    let recent: Option<i64> = conn
        .prepare_cached("SELECT min(first_t) FROM recent WHERE kind = ?1")?
        .query_row([kind.number()], |r| r.get(0))?;
    Ok(oldest_span(conn, kind)?.map(|s| s.0).into_iter().chain(recent).min())
}

/// Bytes a kind takes in the database, read from every page of it.
pub fn stored(conn: &Connection, kind: Kind) -> Result<u64> {
    let bytes: i64 = conn
        .prepare_cached(
            "SELECT (SELECT coalesce(sum(pgsize), 0) FROM dbstat WHERE aggregate = TRUE AND name = ?1)
               + (SELECT coalesce(sum(length(data)), 0) FROM recent WHERE kind = ?2)",
        )?
        .query_row(params![kind.shape().packed, kind.number()], |r| r.get(0))?;
    Ok(bytes as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_that_does_not_read_back_is_not_written_over_a_good_one() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::TABLES).unwrap();
        let rows = |t: i64| {
            let mut rows = Readings::new(Kind::Points);
            rows.push(1, t, &[0.5.into()]);
            rows
        };
        let tx = conn.transaction().unwrap();
        put(&tx, rows(10), Age::Newer).unwrap();
        let faulty = |good: &Readings| {
            let mut wrong = Readings::new(Kind::Points);
            for (i, (id, t)) in good.keys().iter().enumerate() {
                let bits = good.bits(i, 0).unwrap() ^ 1;
                wrong.push(*id, *t, &[f64::from_bits(bits).into()]);
            }
            codec::encode(&wrong)
        };
        assert!(
            put_with(&tx, rows(20), Age::Newer, faulty).is_err(),
            "one bit is enough"
        );
        let kept: Vec<u8> = tx
            .query_row("SELECT data FROM packed_points", [], |r| r.get(0))
            .unwrap();
        assert_eq!(codec::decode(Kind::Points, &kept).unwrap(), rows(10));
    }
}
