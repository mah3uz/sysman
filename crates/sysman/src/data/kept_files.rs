use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use journal::reader::{Fields, Journal, Seek};

/// What the system's journal takes on the disk, and its oldest entry where that can be told.
#[derive(Debug, Clone, PartialEq)]
pub struct JournalUse {
    pub bytes: u64,
    pub oldest: Option<i64>,
}

pub fn journal_use() -> Option<JournalUse> {
    let id = fs::read_to_string("/etc/machine-id").ok()?;
    let found = ["/var/log/journal", "/run/log/journal"]
        .iter()
        .filter_map(|top| files(&Path::new(top).join(id.trim())))
        .reduce(|a, b| JournalUse {
            bytes: a.bytes + b.bytes,
            oldest: a.oldest.into_iter().chain(b.oldest).min(),
        })?;
    let oldest = found.oldest.into_iter().chain(first_entry()).min();
    Some(JournalUse { oldest, ..found })
}

/// The names say when a closed file begins, also to a user who may not read it.
fn files(dir: &Path) -> Option<JournalUse> {
    let mut found = JournalUse { bytes: 0, oldest: None };
    for file in fs::read_dir(dir).ok()?.flatten() {
        let name = file.file_name();
        let name = name.to_string_lossy();
        if let (true, Ok(meta)) = (name.contains(".journal"), file.metadata()) {
            found.bytes += meta.blocks() * 512;
            found.oldest = found.oldest.into_iter().chain(begins(&name)).min();
        }
    }
    Some(found)
}

/// `system@<id>-<number>-<microseconds>.journal`, the last two in hexadecimal.
fn begins(name: &str) -> Option<i64> {
    let (_, rest) = name.strip_suffix(".journal")?.split_once('@')?;
    let mut parts = rest.split('-');
    let us = parts.nth(2)?;
    i64::from_str_radix(us, 16)
        .ok()
        .filter(|us| *us > 0)
        .map(|us| us / 1_000_000)
}

fn first_entry() -> Option<i64> {
    let mut journal = Journal::open().ok()?;
    journal.seek(Seek::Head).ok()?;
    let first = journal.next(Fields::Only(&[])).ok()??;
    Some((first.t_us / 1_000_000) as i64)
}

/// The crash log's files beside the database.
pub fn crash_log_bytes(database: &Path) -> Option<u64> {
    let files = fs::read_dir(database.parent()?.join("log")).ok()?;
    Some(files.flatten().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_file_tells_when_it_begins_though_it_may_not_be_read() {
        // most users may not read the system's own files, and would be told a time that is far too late
        let dir = tempfile::tempdir().unwrap();
        for (name, size) in [
            ("system.journal", 8192),
            ("system@00ab-0000000000000001-0006400000000000.journal", 4096),
            ("user-1000@00ab-0000000000000900-0006410000000000.journal", 4096),
            ("system@0006300000000000-aabbccdd.journal~", 4096),
            ("notes.txt", 4096),
        ] {
            fs::write(dir.path().join(name), vec![1; size]).unwrap();
        }
        let found = files(dir.path()).unwrap();
        assert_eq!(found.oldest, Some(0x0006_4000_0000_0000 / 1_000_000));
        assert!(found.bytes >= 20480, "{}", found.bytes);
        assert_eq!(files(&dir.path().join("none")), None, "no journal is not an empty one");
    }
}
