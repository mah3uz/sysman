use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::pack::{Age, put};
use crate::read::{Ids, Plain, kept_name, plain_bounds, plain_ids, plain_rows};
use crate::{GROUP, KINDS, Kind, Readings, VERSION, block_key, check_version, group, split_key};

/// Smallest first, so that what each table gives back is there for the next.
const ORDER: [Kind; 5] = [
    Kind::Quarter,
    Kind::ProcMinute,
    Kind::Points,
    Kind::ProcPoints,
    Kind::Minute,
];
const GROUPS_A_STEP: usize = 4;
const CLEARED_A_STEP: i64 = 20_000;
const LOOKS_A_STEP: usize = 64;

pub fn set_aside(tx: &Transaction) -> Result<()> {
    check_version(tx)?;
    let mut table = tx.prepare("SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1")?;
    let mut old = Vec::new();
    for kind in KINDS {
        if table.exists([kind.shape().plain])? {
            old.push(kind);
        }
    }
    drop(table);
    // before the views, as SQLite renames nothing while a view names a table that is not there
    for kind in &old {
        tx.execute_batch(&format!(
            "ALTER TABLE {} RENAME TO {}",
            kind.shape().plain,
            kept_name(*kind)
        ))?;
    }
    // a search looks inside names, and each new process cost a page here
    tx.execute_batch("DROP INDEX IF EXISTS procs_comm")?;
    tx.execute_batch(crate::TABLES)?;
    for kind in old {
        tx.execute(
            "INSERT INTO converting (kind, next_key) VALUES (?1, ?2)",
            params![kind.number(), i64::MIN],
        )?;
    }
    for kind in KINDS {
        // what a sysman from before blocks shows when it reads or writes one of its tables
        tx.execute_batch(&format!(
            "CREATE VIEW IF NOT EXISTS {} AS
             SELECT * FROM \"a newer sysman wrote this history; update sysman to use it\"",
            kind.shape().plain
        ))?;
    }
    tx.pragma_update(None, "user_version", VERSION)?;
    Ok(())
}

pub fn converting(conn: &Connection) -> Result<bool> {
    Ok(conn.prepare_cached("SELECT 1 FROM converting")?.exists([])?)
}

pub fn convert_step(conn: &mut Connection, keep: impl Fn(Kind) -> i64) -> Result<bool> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for kind in ORDER {
        let next: Option<i64> = tx
            .prepare_cached("SELECT next_key FROM converting WHERE kind = ?1")?
            .query_row([kind.number()], |r| r.get(0))
            .optional()?;
        let Some(next) = next else { continue };
        if next == i64::MAX {
            clear_some(&tx, kind)?;
        } else {
            let next = pack_some(&tx, kind, next, keep(kind))?;
            tx.prepare_cached("UPDATE converting SET next_key = ?2 WHERE kind = ?1")?
                .execute(params![kind.number(), next])?;
        }
        tx.commit()?;
        return Ok(true);
    }
    Ok(false)
}

fn pack_some(tx: &Transaction, kind: Kind, next: i64, keep: i64) -> Result<i64> {
    let table = kept_name(kind);
    let plain = Plain { table, next };
    let Some((first, last)) = plain_bounds(tx, kind, &plain, Ids::All)? else {
        return Ok(i64::MAX);
    };
    let oldest = block_key(kind.slot(first.max(keep)), 0);
    let (mut slot, mut from) = split_key(next.max(oldest));
    let span = kind.shape().span;
    for _ in 0..LOOKS_A_STEP {
        if slot > kind.slot(last) {
            return Ok(i64::MAX);
        }
        let (a, b) = (slot * span, (slot + 1) * span);
        // one group more than is used, so that those used are whole
        let limit = (GROUPS_A_STEP as i64 + 1) * GROUP;
        let ids = plain_ids(tx, kind, from * GROUP, a, b, limit)?;
        let mut groups: Vec<i64> = ids.iter().map(|id| group(*id)).collect();
        groups.dedup();
        groups.truncate(GROUPS_A_STEP);
        let Some(done) = groups.last() else {
            (slot, from) = (slot + 1, 0);
            continue;
        };
        let mut rows = Readings::new(kind);
        for id in ids.iter().filter(|id| group(**id) <= *done) {
            plain_rows(tx, kind, &plain, *id, a, b, &mut rows)?;
        }
        from = done + 1;
        if !rows.is_empty() {
            put(tx, rows, Age::Older)?;
            break;
        }
    }
    Ok(block_key(slot, from))
}

fn clear_some(tx: &Transaction, kind: Kind) -> Result<()> {
    let (table, key) = (kept_name(kind), kind.shape().key);
    let end: Option<(i64, i64)> = tx
        .prepare_cached(&format!(
            "SELECT {key}, t FROM {table} ORDER BY {key}, t LIMIT 1 OFFSET ?1"
        ))?
        .query_row([CLEARED_A_STEP], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    if let Some((id, t)) = end {
        tx.prepare_cached(&format!("DELETE FROM {table} WHERE ({key}, t) < (?1, ?2)"))?
            .execute([id, t])?;
    } else {
        tx.execute_batch(&format!("DROP TABLE {table}"))?;
        tx.execute("DELETE FROM converting WHERE kind = ?1", [kind.number()])?;
    }
    Ok(())
}
