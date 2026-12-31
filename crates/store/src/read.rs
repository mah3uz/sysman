use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Cell, KINDS, Kind, Readings, block_key, codec, group, merge, split_key};

#[derive(Debug, Clone, Copy)]
pub enum Ids<'a> {
    One(i64),
    Set(&'a [i64]),
    All,
}

impl Ids<'_> {
    fn listed(&self) -> &[i64] {
        match self {
            Self::One(id) => std::slice::from_ref(id),
            Self::Set(ids) => ids,
            Self::All => &[],
        }
    }
}

/// A table of single rows from before blocks; its rows from `next` on are not packed yet.
#[derive(Debug, Clone)]
pub(crate) struct Plain {
    pub table: String,
    pub next: i64,
}

impl Plain {
    pub fn from(&self, kind: Kind, id: i64) -> i64 {
        if self.next == i64::MIN {
            return i64::MIN;
        }
        let (slot, next) = split_key(self.next);
        (slot + i64::from(group(id) < next)).saturating_mul(kind.shape().span)
    }
}

/// Rows of `recent` up to `upto_n` that end before `before_t` are being packed; groups below `next_group` are done.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Packing {
    pub upto_n: i64,
    pub before_t: i64,
    pub next_group: i64,
}

#[derive(Debug, Default)]
pub(crate) struct Layout {
    pub plain: HashMap<Kind, Plain>,
    pub packing: HashMap<Kind, Packing>,
    pub packs: bool,
}

pub(crate) fn kept_name(kind: Kind) -> String {
    format!("old_{}", kind.shape().plain)
}

pub(crate) fn layout(conn: &Connection) -> Result<Layout> {
    let tables: Vec<String> = conn
        .prepare_cached("SELECT name FROM sqlite_schema WHERE type = 'table'")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let has = |name: &str| tables.iter().any(|t| t == name);
    let mut out = Layout {
        packs: has("recent"),
        ..Layout::default()
    };
    if !out.packs {
        for kind in KINDS.into_iter().filter(|k| has(k.shape().plain)) {
            let table = kind.shape().plain.to_string();
            out.plain.insert(kind, Plain { table, next: i64::MIN });
        }
        return Ok(out);
    }
    for kind in KINDS {
        let number = kind.number();
        let next = conn
            .prepare_cached("SELECT next_key FROM converting WHERE kind = ?1")?
            .query_row([number], |r| r.get(0))
            .optional()?;
        if let Some(next) = next.filter(|n| *n != i64::MAX) {
            let table = kept_name(kind);
            out.plain.insert(kind, Plain { table, next });
        }
        let packing = conn
            .prepare_cached("SELECT upto_n, before_t, next_group FROM packing WHERE kind = ?1")?
            .query_row([number], |r| {
                Ok(Packing {
                    upto_n: r.get(0)?,
                    before_t: r.get(1)?,
                    next_group: r.get(2)?,
                })
            })
            .optional()?;
        out.packing.extend(packing.map(|p| (kind, p)));
    }
    Ok(out)
}

pub(crate) fn plain_rows(
    conn: &Connection,
    kind: Kind,
    plain: &Plain,
    id: i64,
    from: i64,
    to: i64,
    out: &mut Readings,
) -> Result<()> {
    let from = from.max(plain.from(kind, id));
    if from >= to {
        return Ok(());
    }
    let shape = kind.shape();
    let columns: Vec<&str> = shape.columns.iter().map(|c| c.0).collect();
    let sql = format!(
        "SELECT t, {} FROM {} WHERE {} = ?1 AND t >= ?2 AND t < ?3 ORDER BY t",
        columns.join(", "),
        plain.table,
        shape.key
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let mut rows = stmt.query(params![id, from, to])?;
    let mut cells = vec![Cell::Null; columns.len()];
    while let Some(row) = rows.next()? {
        for (i, cell) in cells.iter_mut().enumerate() {
            *cell = row.get(i + 1)?;
        }
        out.push(id, row.get(0)?, &cells);
    }
    Ok(())
}

/// Ids come from the names and times from the rows: a process's `first_t` and `last_t` are wrong once a clock was set back.
fn names(kind: Kind) -> &'static str {
    match kind {
        Kind::ProcPoints | Kind::ProcMinute => "procs",
        _ => "series",
    }
}

pub(crate) fn plain_ids(
    conn: &Connection,
    kind: Kind,
    plain: &Plain,
    first: i64,
    (from, to): (i64, i64),
    limit: i64,
) -> Result<Vec<i64>> {
    let sql = format!(
        "SELECT id FROM {} AS n WHERE id >= ?1
         AND EXISTS (SELECT 1 FROM {} WHERE {} = n.id AND t >= ?2 AND t < ?3) ORDER BY id LIMIT ?4",
        names(kind),
        plain.table,
        kind.shape().key
    );
    let ids = conn
        .prepare_cached(&sql)?
        .query_map([first, from, to, limit], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// The first time at or after `from`.
pub(crate) fn plain_next(conn: &Connection, kind: Kind, plain: &Plain, from: i64) -> Result<Option<i64>> {
    let sql = format!(
        "SELECT min((SELECT min(t) FROM {} WHERE {} = n.id AND t >= ?1)) FROM {} AS n",
        plain.table,
        kind.shape().key,
        names(kind)
    );
    Ok(conn.prepare_cached(&sql)?.query_row([from], |r| r.get(0))?)
}

fn plain_bounds(conn: &Connection, kind: Kind, plain: &Plain, ids: Ids) -> Result<Option<(i64, i64)>> {
    let (table, key) = (&plain.table, kind.shape().key);
    if matches!(ids, Ids::All) {
        let sql = format!(
            "SELECT min((SELECT min(t) FROM {table} WHERE {key} = n.id)),
               max((SELECT max(t) FROM {table} WHERE {key} = n.id)) FROM {} AS n",
            names(kind)
        );
        let (first, last): (Option<i64>, Option<i64>) = conn
            .prepare_cached(&sql)?
            .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        return Ok(first.zip(last));
    }
    let sql = |end: &str| format!("SELECT {end}(t) FROM {table} WHERE {key} = ?1");
    let (mut first, mut last) = (conn.prepare_cached(&sql("min"))?, conn.prepare_cached(&sql("max"))?);
    let mut bounds: Option<(i64, i64)> = None;
    for id in ids.listed() {
        let first: Option<i64> = first.query_row([id], |r| r.get(0))?;
        let last: Option<i64> = last.query_row([id], |r| r.get(0))?;
        if let Some((a, b)) = first.zip(last) {
            bounds = Some(bounds.map_or((a, b), |(x, y)| (x.min(a), y.max(b))));
        }
    }
    Ok(bounds)
}

/// A block that cannot be read leaves a gap where it was, not a failed chart.
pub(crate) fn readable(kind: Kind, name: &str, key: i64, block: &[u8]) -> Option<Readings> {
    match codec::decode(kind, block) {
        Ok(rows) => Some(rows),
        Err(e) => {
            eprintln!("history: block {key} of {name} is damaged and left out: {e:#}");
            None
        }
    }
}

/// A quarter is worked out from its minutes until they are packed.
fn recent_source(kind: Kind) -> (Kind, i64) {
    match kind {
        Kind::Quarter => (Kind::Minute, 900),
        _ => (kind, 1),
    }
}

const CACHED_ROWS: usize = 1_000_000;

#[derive(Default)]
struct Cache {
    blocks: HashMap<(&'static str, i64), Option<Rc<Readings>>>,
    rows: usize,
}

/// Reads through one transaction, which the caller keeps open: rows move between tables while they are packed.
#[derive(Default)]
pub struct Reader {
    layout: OnceCell<Layout>,
    cache: RefCell<Cache>,
}

impl Reader {
    fn layout(&self, conn: &Connection) -> Result<&Layout> {
        ensure!(!conn.is_autocommit(), "reading history outside a transaction");
        if let Some(known) = self.layout.get() {
            return Ok(known);
        }
        let new = layout(conn)?;
        Ok(self.layout.get_or_init(|| new))
    }

    fn block(&self, conn: &Connection, kind: Kind, table: &'static str, key: i64) -> Result<Option<Rc<Readings>>> {
        if let Some(known) = self.cache.borrow().blocks.get(&(table, key)) {
            return Ok(known.clone());
        }
        let column = if table == "recent" { "n" } else { "key" };
        let data: Option<Vec<u8>> = conn
            .prepare_cached(&format!("SELECT data FROM {table} WHERE {column} = ?1"))?
            .query_row([key], |r| r.get(0))
            .optional()?;
        let rows = data.and_then(|d| readable(kind, table, key, &d)).map(Rc::new);
        let mut cache = self.cache.borrow_mut();
        cache.rows += rows.as_ref().map_or(0, |r| r.len());
        if cache.rows > CACHED_ROWS {
            *cache = Cache::default();
        }
        cache.blocks.insert((table, key), rows.clone());
        Ok(rows)
    }

    fn recent(&self, conn: &Connection, kind: Kind, ids: Ids, from: i64, to: i64) -> Result<Readings> {
        let layout = self.layout(conn)?;
        let mut out = Readings::new(kind);
        if !layout.packs {
            return Ok(out);
        }
        let (source, step) = recent_source(kind);
        let packing = layout.packing.get(&source);
        let blocks: Vec<(i64, i64)> = conn
            .prepare_cached(
                "SELECT n, last_t FROM recent WHERE kind = ?1 AND last_t >= ?2 AND first_t < ?3 ORDER BY n",
            )?
            .query_map(params![source.number(), from, to.saturating_add(step)], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for (n, last) in blocks {
            let Some(rows) = self.block(conn, source, "recent", n)? else {
                continue;
            };
            let done = packing.filter(|p| n <= p.upto_n && last < p.before_t);
            let mut take = |range: std::ops::Range<usize>| {
                for i in range {
                    let (id, t) = rows.keys()[i];
                    let t = t - t.rem_euclid(step);
                    if t >= from && t < to && done.is_none_or(|p| group(id) >= p.next_group) {
                        out.push_at(&rows, i, t);
                    }
                }
            };
            match ids {
                Ids::All => take(0..rows.len()),
                _ => ids.listed().iter().for_each(|&id| take(rows.range_of(id))),
            }
        }
        Ok(out)
    }

    fn packed_slots(&self, conn: &Connection, kind: Kind) -> Result<Option<(i64, i64)>> {
        if !self.layout(conn)?.packs {
            return Ok(None);
        }
        let end = |order: &str| -> Result<Option<i64>> {
            let table = kind.shape().packed;
            Ok(conn
                .prepare_cached(&format!("SELECT key FROM {table} ORDER BY key {order} LIMIT 1"))?
                .query_row([], |r| r.get(0))
                .optional()?)
        };
        Ok(end("ASC")?
            .zip(end("DESC")?)
            .map(|(a, b)| (split_key(a).0, split_key(b).0)))
    }

    fn packed(&self, conn: &Connection, kind: Kind, ids: Ids, slot: i64, out: &mut Readings) -> Result<()> {
        let table = kind.shape().packed;
        if let Ids::All = ids {
            let mut stmt =
                conn.prepare_cached(&format!("SELECT key, data FROM {table} WHERE key >= ?1 AND key < ?2"))?;
            let mut blocks = stmt.query([block_key(slot, 0), block_key(slot + 1, 0)])?;
            while let Some(row) = blocks.next()? {
                if let Some(rows) = readable(kind, table, row.get(0)?, row.get_ref(1)?.as_blob()?) {
                    out.extend(&rows);
                }
            }
            return Ok(());
        }
        for &id in ids.listed() {
            if let Some(rows) = self.block(conn, kind, table, block_key(slot, group(id)))? {
                for i in rows.range_of(id) {
                    out.push_row(&rows, i);
                }
            }
        }
        Ok(())
    }

    /// Hands `each` the rows in `[from, to)` block span by block span, oldest first, each span sorted by (id, time).
    pub fn scan(
        &self,
        conn: &Connection,
        kind: Kind,
        ids: Ids,
        from: i64,
        to: i64,
        mut each: impl FnMut(&Readings),
    ) -> Result<()> {
        let layout = self.layout(conn)?;
        let span = kind.shape().span;
        let mut recent: BTreeMap<i64, Readings> = BTreeMap::new();
        let rows = self.recent(conn, kind, ids, from, to)?;
        for i in 0..rows.len() {
            recent
                .entry(kind.slot(rows.keys()[i].1))
                .or_insert_with(|| Readings::new(kind))
                .push_row(&rows, i);
        }
        drop(rows);
        let packed = self.packed_slots(conn, kind)?;
        let plain = layout.plain.get(&kind);
        let old = match plain {
            Some(plain) => plain_bounds(conn, kind, plain, ids)?.map(|(a, b)| (kind.slot(a), kind.slot(b))),
            None => None,
        };
        let ends = [
            packed,
            old,
            recent.keys().next().copied().zip(recent.keys().last().copied()),
        ];
        let Some(first) = ends.iter().flatten().map(|e| e.0).min() else {
            return Ok(());
        };
        let last = ends.iter().flatten().map(|e| e.1).max().unwrap_or(first);
        if from >= to {
            return Ok(());
        }
        for slot in first.max(kind.slot(from))..=last.min(kind.slot(to - 1)) {
            let mut rows = Readings::new(kind);
            let (a, b) = (from.max(slot * span), to.min((slot + 1) * span));
            if let Some(plain) = plain {
                let all: Vec<i64>;
                let ids = match ids {
                    Ids::All => {
                        all = plain_ids(conn, kind, plain, i64::MIN, (a, b), i64::MAX)?;
                        &all
                    }
                    _ => ids.listed(),
                };
                for &id in ids {
                    plain_rows(conn, kind, plain, id, a, b, &mut rows)?;
                }
            }
            if packed.is_some_and(|(x, y)| slot >= x && slot <= y) {
                self.packed(conn, kind, ids, slot, &mut rows)?;
            }
            if let Some(new) = recent.get(&slot) {
                rows.extend(new);
            }
            rows.retain(a, b);
            if !rows.is_empty() {
                each(&merge(rows));
            }
        }
        Ok(())
    }

    pub fn read(&self, conn: &Connection, kind: Kind, ids: Ids, from: i64, to: i64) -> Result<Readings> {
        let mut out = Readings::new(kind);
        self.scan(conn, kind, ids, from, to, |rows| out.extend(rows))?;
        Ok(out)
    }

    pub fn oldest(&self, conn: &Connection, kind: Kind, id: i64) -> Result<Option<i64>> {
        let layout = self.layout(conn)?;
        let mut oldest = None;
        let mut found = |t: i64| oldest = Some(oldest.map_or(t, |o: i64| o.min(t)));
        if let Some(plain) = layout.plain.get(&kind) {
            let sql = format!(
                "SELECT min(t) FROM {} WHERE {} = ?1 AND t >= ?2",
                plain.table,
                kind.shape().key
            );
            let t: Option<i64> = conn
                .prepare_cached(&sql)?
                .query_row([id, plain.from(kind, id)], |r| r.get(0))?;
            t.map(&mut found);
        }
        let recent = self.recent(conn, kind, Ids::One(id), i64::MIN, i64::MAX)?;
        recent.keys().iter().for_each(|k| found(k.1));
        if let Some((first, last)) = self.packed_slots(conn, kind)? {
            for slot in first..=last {
                if let Some(rows) = self.block(conn, kind, kind.shape().packed, block_key(slot, group(id)))?
                    && let Some(i) = rows.range_of(id).next()
                {
                    found(rows.keys()[i].1);
                    break;
                }
            }
        }
        Ok(oldest)
    }

    pub fn first(&self, conn: &Connection, kind: Kind) -> Result<Option<i64>> {
        let layout = self.layout(conn)?;
        let mut times = Vec::new();
        if let Some(plain) = layout.plain.get(&kind)
            && let Some((first, _)) = plain_bounds(conn, kind, plain, Ids::All)?
        {
            times.push(first);
        }
        if let Some((slot, _)) = self.packed_slots(conn, kind)? {
            // one at a time, as an hour of a busy machine unpacked at once takes tens of megabytes
            let mut blocks =
                conn.prepare_cached(&format!("SELECT key, data FROM {} WHERE key < ?1", kind.shape().packed))?;
            let mut blocks = blocks.query([block_key(slot + 1, 0)])?;
            while let Some(row) = blocks.next()? {
                if let Some(rows) = readable(kind, kind.shape().packed, row.get(0)?, row.get_ref(1)?.as_blob()?) {
                    times.extend(rows.keys().iter().map(|k| k.1).min());
                }
            }
        }
        if layout.packs {
            let (source, step) = recent_source(kind);
            let first: Option<i64> = conn
                .prepare_cached("SELECT min(first_t) FROM recent WHERE kind = ?1")?
                .query_row([source.number()], |r| r.get(0))?;
            times.extend(first.map(|t| t - t.rem_euclid(step)));
        }
        Ok(times.into_iter().min())
    }

    pub fn last(&self, conn: &Connection, kind: Kind) -> Result<Option<i64>> {
        let layout = self.layout(conn)?;
        let mut times = Vec::new();
        if let Some(plain) = layout.plain.get(&kind)
            && let Some((_, last)) = plain_bounds(conn, kind, plain, Ids::All)?
        {
            times.push(last);
        }
        if let Some((_, slot)) = self.packed_slots(conn, kind)? {
            let mut rows = Readings::new(kind);
            self.packed(conn, kind, Ids::All, slot, &mut rows)?;
            times.extend(rows.keys().iter().map(|k| k.1).max());
        }
        if layout.packs {
            let last: Option<i64> =
                conn.query_row("SELECT max(last_t) FROM recent WHERE kind = ?1", [kind.number()], |r| {
                    r.get(0)
                })?;
            times.extend(last);
        }
        Ok(times.into_iter().max())
    }

    /// All of `recent` since the start of the minute in which the newest write begins.
    pub fn last_written(&self, conn: &Connection, kind: Kind) -> Result<Readings> {
        let mut out = Readings::new(kind);
        if !self.layout(conn)?.packs {
            return Ok(out);
        }
        let blocks: Vec<i64> = conn
            .prepare_cached(
                "SELECT n FROM recent WHERE kind = ?1 AND last_t >=
                   (SELECT first_t / 60 * 60 FROM recent WHERE kind = ?1 ORDER BY n DESC LIMIT 1) ORDER BY n",
            )?
            .query_map([kind.number()], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for n in blocks {
            if let Some(rows) = self.block(conn, kind, "recent", n)? {
                out.extend(&rows);
            }
        }
        Ok(merge(out))
    }

    /// The processes in the newest scan, whose `procs.last_t` is only written when they are gone, and its time.
    pub fn alive(&self, conn: &Connection) -> Result<Vec<(i64, i64)>> {
        if !self.layout(conn)?.packs {
            return Ok(Vec::new());
        }
        let data: Option<Vec<u8>> = conn.query_row("SELECT data FROM alive", [], |r| r.get(0)).optional()?;
        let rows = data.and_then(|d| readable(Kind::Alive, "alive", 1, &d));
        Ok(rows.map_or_else(Vec::new, |r| r.keys().to_vec()))
    }
}
