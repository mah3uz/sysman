use std::collections::{BTreeSet, HashSet};

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::pack::{Age, pack_step, put, quarters};
use crate::{KINDS, Kind, Readings, block_key, codec, group, split_key};

const RECENT_A_STEP: usize = 16;
const BLOCKS_A_STEP: usize = 200;
const QUARTER: i64 = 900;

/// The readings of some kinds from `from` until before `to`, and every average that has a part in that time.
#[derive(Debug, Clone)]
pub struct Erase {
    pub kinds: Vec<Kind>,
    pub from: i64,
    pub to: i64,
}

/// What a step did: rows of the database removed or rewritten, and where the next one goes on, unless it is done.
#[derive(Debug, PartialEq)]
pub struct Step {
    pub rows: u64,
    pub next: Option<i64>,
}

impl Kind {
    fn width(self) -> i64 {
        match self {
            Self::Minute | Self::ProcMinute => 60,
            Self::Quarter => QUARTER,
            _ => 1,
        }
    }
}

impl Erase {
    /// The times whose readings go: whole averages, so it can begin before `from` and end after `to`.
    pub fn times(&self, kind: Kind) -> Option<(i64, i64)> {
        let width = kind.width();
        let ceil = self.to + (-self.to).rem_euclid(width);
        (self.kinds.contains(&kind)).then(|| (self.from - self.from.rem_euclid(width), ceil))
    }

    fn takes(&self, kind: Kind, t: i64) -> bool {
        self.times(kind).is_some_and(|(from, to)| t >= from && t < to)
    }

    /// Whether a row that waits to be packed says nothing of what goes; a minute also stands for its quarter.
    pub fn spares(&self, kind: Kind, t: i64) -> bool {
        !self.takes(kind, t) && !(kind == Kind::Minute && self.takes(Kind::Quarter, t - t.rem_euclid(QUARTER)))
    }

    /// Stores what stays of minutes that are in only one of the two forms they would have been packed in.
    pub fn part(&self, tx: &Transaction, minutes: &Readings) -> Result<()> {
        let (mut alone, mut only_quarter) = (Readings::new(Kind::Minute), Readings::new(Kind::Minute));
        for (i, (_, t)) in minutes.keys().iter().enumerate() {
            let quarter_goes = self.takes(Kind::Quarter, t - t.rem_euclid(QUARTER));
            match (self.takes(Kind::Minute, *t), quarter_goes) {
                (false, true) => alone.push_row(minutes, i),
                (true, false) => only_quarter.push_row(minutes, i),
                _ => {}
            }
        }
        put(tx, alone, Age::Newer)?;
        put(tx, quarters(&only_quarter), Age::Newer)
    }

    /// Goes through some of `recent` after record `n`.
    pub fn recent(
        &self,
        conn: &mut Connection,
        n: i64,
        saved: impl FnOnce(&Transaction, u64) -> Result<()>,
    ) -> Result<Step> {
        // of rows that are half packed there are two copies
        if conn.prepare_cached("SELECT 1 FROM packing")?.exists([])? {
            pack_step(conn, 0, crate::ROWS_A_STEP)?;
            return Ok(Step {
                rows: 0,
                next: Some(i64::MIN),
            });
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let blocks: Vec<(i64, u8)> = tx
            .prepare_cached("SELECT n, kind FROM recent WHERE n > ?1 ORDER BY n LIMIT ?2")?
            .query_map([n, RECENT_A_STEP as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut rows = 0;
        for (n, number) in &blocks {
            let Some(kind) = KINDS.into_iter().find(|k| k.number() == *number) else {
                continue;
            };
            let reach = [Some(kind), (kind == Kind::Minute).then_some(Kind::Quarter)];
            if reach.into_iter().flatten().all(|k| self.times(k).is_none()) {
                continue;
            }
            let data: Vec<u8> = tx
                .prepare_cached("SELECT data FROM recent WHERE n = ?1")?
                .query_row([n], |r| r.get(0))?;
            let mut kept = Readings::new(kind);
            // what cannot be read cannot be told from what is to go, and nothing shows it
            if let Ok(all) = codec::decode(kind, &data) {
                for (i, (_, t)) in all.keys().iter().enumerate() {
                    if self.spares(kind, *t) {
                        kept.push_row(&all, i);
                    }
                }
                if kept.len() == all.len() {
                    continue;
                }
                if kind == Kind::Minute {
                    self.part(&tx, &all)?;
                }
            }
            rows += 1;
            let times = || kept.keys().iter().map(|k| k.1);
            match times().min().zip(times().max()) {
                Some((first, last)) => tx
                    .prepare_cached("UPDATE recent SET first_t = ?2, last_t = ?3, data = ?4 WHERE n = ?1")?
                    .execute(params![n, first, last, encoded(&kept)?])?,
                None => tx.prepare_cached("DELETE FROM recent WHERE n = ?1")?.execute([n])?,
            };
        }
        saved(&tx, rows)?;
        tx.commit()?;
        Ok(Step {
            rows,
            next: blocks.last().map(|b| b.0),
        })
    }

    /// Goes through the blocks of one span of time from `key` on: a span that goes as a whole, or some of one at an edge.
    pub fn packed(
        &self,
        conn: &mut Connection,
        kind: Kind,
        key: i64,
        saved: impl FnOnce(&Transaction, u64) -> Result<()>,
    ) -> Result<Step> {
        let Some((from, to)) = self.times(kind) else {
            return Ok(Step { rows: 0, next: None });
        };
        let (table, span) = (kind.shape().packed, kind.shape().span);
        let end = block_key(kind.slot(to - 1) + 1, 0);
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let next: Option<i64> = tx
            .prepare_cached(&format!("SELECT min(key) FROM {table} WHERE key >= ?1 AND key < ?2"))?
            .query_row([key.max(block_key(kind.slot(from), 0)), end], |r| r.get(0))?;
        let Some(next) = next else {
            return Ok(Step { rows: 0, next: None });
        };
        let slot = split_key(next).0;
        let after = block_key(slot + 1, 0);
        if slot * span >= from && (slot + 1) * span <= to {
            let rows = tx
                .prepare_cached(&format!("DELETE FROM {table} WHERE key >= ?1 AND key < ?2"))?
                .execute([next, after])? as u64;
            saved(&tx, rows)?;
            tx.commit()?;
            return Ok(Step {
                rows,
                next: Some(after),
            });
        }
        let blocks: Vec<(i64, Vec<u8>)> = tx
            .prepare_cached(&format!(
                "SELECT key, data FROM {table} WHERE key >= ?1 AND key < ?2 ORDER BY key LIMIT ?3"
            ))?
            .query_map([next, after, BLOCKS_A_STEP as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut rows = 0;
        for (key, data) in &blocks {
            let mut kept = Readings::new(kind);
            if let Ok(all) = codec::decode(kind, data) {
                for (i, (_, t)) in all.keys().iter().enumerate() {
                    if *t < from || *t >= to {
                        kept.push_row(&all, i);
                    }
                }
                if kept.len() == all.len() {
                    continue;
                }
            }
            rows += 1;
            if kept.is_empty() {
                tx.prepare_cached(&format!("DELETE FROM {table} WHERE key = ?1"))?
                    .execute([key])?;
            } else {
                tx.prepare_cached(&format!("UPDATE {table} SET data = ?2 WHERE key = ?1"))?
                    .execute(params![key, encoded(&kept)?])?;
            }
        }
        saved(&tx, rows)?;
        tx.commit()?;
        Ok(Step {
            rows,
            next: blocks.last().map(|b| b.0 + 1),
        })
    }
}

fn encoded(rows: &Readings) -> Result<Vec<u8>> {
    let data = codec::encode(rows)?;
    ensure!(
        codec::decode(rows.kind(), &data)? == *rows,
        "what stays of a block does not read back as it was"
    );
    Ok(data)
}

/// Takes the ids that still have readings of `kinds` in `recent` out of `unused`.
pub fn strike_recent(conn: &Connection, kinds: &[Kind], unused: &mut HashSet<i64>) -> Result<()> {
    let mut read = conn.prepare_cached("SELECT data FROM recent WHERE kind = ?1")?;
    for kind in kinds {
        let mut blocks = read.query([kind.number()])?;
        while let Some(row) = blocks.next()? {
            strike(*kind, row.get_ref(0)?.as_blob()?, unused);
        }
    }
    Ok(())
}

/// The same for the newest span of blocks before `key`; returns its key, or none once there is nothing left to look for.
pub fn strike_packed(conn: &Connection, kind: Kind, key: i64, unused: &mut HashSet<i64>) -> Result<Option<i64>> {
    let table = kind.shape().packed;
    let newest: Option<i64> = conn
        .prepare_cached(&format!("SELECT max(key) FROM {table} WHERE key < ?1"))?
        .query_row([key], |r| r.get(0))?;
    let Some(newest) = newest.filter(|_| !unused.is_empty()) else {
        return Ok(None);
    };
    let slot = split_key(newest).0;
    let mut read = conn.prepare_cached(&format!("SELECT data FROM {table} WHERE key = ?1"))?;
    let groups: BTreeSet<i64> = unused.iter().map(|id| group(*id)).collect();
    for group in groups {
        let data: Option<Vec<u8>> = read.query_row([block_key(slot, group)], |r| r.get(0)).optional()?;
        if let Some(data) = data {
            strike(kind, &data, unused);
        }
    }
    Ok(Some(block_key(slot, 0)))
}

fn strike(kind: Kind, data: &[u8], unused: &mut HashSet<i64>) {
    for (id, _) in codec::ids(kind, data).unwrap_or_default() {
        unused.remove(&id);
    }
}
