use std::collections::BTreeSet;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::read::{Packing, readable};
use crate::{Kind, Readings, block_key, codec, group, merge};

const HOUR: i64 = 3600;
const LATE_S: i64 = 600;
pub(crate) const GROUPS_A_STEP: usize = 4;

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
        write.execute(params![key, codec::encode(&new)?])?;
    }
    Ok(())
}

fn quarters(minutes: &Readings) -> Readings {
    let mut out = Readings::new(Kind::Quarter);
    for (i, (_, t)) in minutes.keys().iter().enumerate() {
        out.push_at(minutes, i, t - t.rem_euclid(900));
    }
    out
}

pub fn pack_step(conn: &mut Connection, now: i64) -> Result<bool> {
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
            upto_n: tx.query_row("SELECT max(n) FROM recent", [], |r| r.get(0))?,
            before_t: before,
            next_group: i64::MIN,
        },
    };
    let chosen = params![kind.number(), batch.upto_n, batch.before_t];
    let blocks: Vec<(i64, Vec<u8>)> = tx
        .prepare_cached("SELECT n, data FROM recent WHERE kind = ?1 AND n <= ?2 AND last_t < ?3 ORDER BY n")?
        .query_map(chosen, |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    // one at a time, as an hour of a busy machine unpacked at once takes tens of megabytes
    let mut waiting = BTreeSet::new();
    for (n, data) in &blocks {
        if let Some(rows) = readable(kind, "recent", *n, data) {
            waiting.extend(
                rows.keys()
                    .chunk_by(|a, b| a.0 == b.0)
                    .map(|k| group(k[0].0))
                    .filter(|g| *g >= batch.next_group),
            );
        }
    }
    let groups: Vec<i64> = waiting.iter().copied().take(GROUPS_A_STEP).collect();
    let mut rows = Readings::new(kind);
    for (_, data) in &blocks {
        let Ok(all) = codec::decode(kind, data) else { continue };
        for (i, (id, _)) in all.keys().iter().enumerate() {
            if groups.binary_search(&group(*id)).is_ok() {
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
