use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, params};

use super::change;
use crate::data::changes::{Change, PackageChange, Range, Source, When};

const MAX_ROWS: usize = 20_000;

pub(super) const HISTORIES: [(&str, &str); 2] = [
    (
        "usr/lib/sysimage/libdnf5/transaction_history.sqlite",
        "SELECT t.id, t.dt_begin, coalesce(t.dt_end, t.dt_begin), a.name, n.name, r.epoch, r.version, r.release, h.name
         FROM trans t JOIN trans_item i ON i.trans_id = t.id JOIN trans_item_action a ON a.id = i.action_id
         JOIN trans_item_state s ON s.id = i.state_id JOIN rpm r ON r.item_id = i.item_id
         JOIN pkg_name n ON n.id = r.name_id JOIN arch h ON h.id = r.arch_id
         WHERE s.name = 'Ok' AND t.dt_begin <= ?2 AND coalesce(t.dt_end, t.dt_begin) >= ?1
         ORDER BY t.id DESC, i.id LIMIT ?3",
    ),
    (
        "var/lib/dnf/history.sqlite",
        "SELECT t.id, t.dt_begin, coalesce(t.dt_end, t.dt_begin),
         CASE i.action WHEN 1 THEN 'Install' WHEN 2 THEN 'Downgrade' WHEN 4 THEN 'Install' WHEN 6 THEN 'Upgrade'
         WHEN 8 THEN 'Remove' WHEN 9 THEN 'Reinstall' WHEN 11 THEN 'Reason Change' ELSE 'Replaced' END,
         r.name, r.epoch, r.version, r.release, r.arch
         FROM trans t JOIN trans_item i ON i.trans_id = t.id JOIN rpm r ON r.item_id = i.item_id
         WHERE i.state = 1 AND t.dt_begin <= ?2 AND coalesce(t.dt_end, t.dt_begin) >= ?1
         ORDER BY t.id DESC, i.id LIMIT ?3",
    ),
];

pub(super) struct Found {
    pub changes: Vec<Change>,
    pub first_us: Option<u64>,
    pub cut: bool,
}

struct Row {
    transaction: i64,
    when: When,
    action: String,
    name: String,
    version: String,
    arch: String,
}

pub(super) fn read(path: &Path, sql: &str, range: Range) -> Result<Option<Found>, String> {
    match fs::metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(_) => {}
    }
    let found = query(path, "mode=ro", sql, range).or_else(|e| {
        let log = fs::metadata(format!("{}-wal", path.display()));
        // without its log a database can be read as it stands; beside one, the newest changes would be missing
        if log.is_ok_and(|m| m.len() > 0) {
            return Err(e);
        }
        query(path, "immutable=1", sql, range)
    });
    found.map(Some).map_err(|e| e.to_string())
}

fn query(path: &Path, how: &str, sql: &str, range: Range) -> rusqlite::Result<Found> {
    let escaped = path
        .to_string_lossy()
        .replace('%', "%25")
        .replace('?', "%3f")
        .replace('#', "%23");
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(format!("file:{escaped}?{how}"), flags)?;
    conn.busy_timeout(Duration::from_secs(1))?;
    let us = |s: i64| u64::try_from(s).unwrap_or(0).saturating_mul(1_000_000);
    let first: Option<i64> = conn.query_row("SELECT min(dt_begin) FROM trans", [], |r| r.get(0))?;
    let mut statement = conn.prepare(sql)?;
    let limits = params![
        (range.from / 1_000_000) as i64,
        (range.to / 1_000_000) as i64,
        MAX_ROWS as i64
    ];
    let rows: Vec<Row> = statement
        .query_map(limits, |r| {
            let (epoch, version, release): (i64, String, String) = (r.get(5)?, r.get(6)?, r.get(7)?);
            let epoch = if epoch > 0 { format!("{epoch}:") } else { String::new() };
            Ok(Row {
                transaction: r.get(0)?,
                when: When::between(us(r.get(1)?), us(r.get(2)?)),
                action: r.get(3)?,
                name: r.get(4)?,
                version: format!("{epoch}{version}-{release}"),
                arch: r.get(8)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(Found {
        cut: rows.len() == MAX_ROWS,
        changes: pair(&rows),
        first_us: first.map(us),
    })
}

fn pair(rows: &[Row]) -> Vec<Change> {
    let mut replaced: HashMap<(i64, &str, &str), &Row> = rows
        .iter()
        .filter(|r| r.action == "Replaced")
        .map(|r| ((r.transaction, r.name.as_str(), r.arch.as_str()), r))
        .collect();
    let mut out = Vec::new();
    for r in rows {
        let what = match r.action.as_str() {
            "Install" => PackageChange::Installed,
            "Upgrade" => PackageChange::Upgraded,
            "Downgrade" => PackageChange::Downgraded,
            "Reinstall" => PackageChange::Reinstalled,
            "Remove" => PackageChange::Removed,
            _ => continue,
        };
        let new = change(r.when, what, &r.name, Source::DnfHistory);
        out.push(if what == PackageChange::Removed {
            new.versions(Some(&r.version), None)
        } else {
            let old = replaced.remove(&(r.transaction, r.name.as_str(), r.arch.as_str()));
            new.versions(old.map(|o| o.version.as_str()), Some(&r.version))
        });
    }
    for r in replaced.into_values() {
        let renamed_arch = |c: &&mut Change| c.when == r.when && c.name == r.name && c.before.is_none();
        match out.iter_mut().find(renamed_arch) {
            Some(new) => new.before = Some(r.version.clone()),
            None => {
                let gone = change(r.when, PackageChange::Removed, &r.name, Source::DnfHistory);
                out.push(gone.versions(Some(&r.version), None));
            }
        }
    }
    out
}
