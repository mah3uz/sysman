use std::io;
use std::time::SystemTime;

use jiff::tz::TimeZone;

use super::find::{Part, Source, modified_us};
use super::parse::read_any;
use super::read::{Follow, Reader, Restart};
use super::records::{Record, Records};
use super::stamp::{Stamp, complete};
use super::{Format, Packing};
use crate::categories::INDEX_FIELDS;
use crate::entry::Entry;

pub const FILE: &str = "SYSMAN_FILE";
pub const FILE_AT: &str = "SYSMAN_FILE_AT";
pub const CLOCK: &str = "SYSMAN_CLOCK";
pub const CUT: &str = "SYSMAN_CUT";

const SAMPLE_LINES: usize = 200;
const LEAST_LINES: usize = 200;

#[derive(Debug, Default)]
pub struct Page {
    pub entries: Vec<Entry>,
    pub start: bool,
}

#[derive(Debug, Default)]
pub struct Newer {
    pub entries: Vec<Entry>,
    pub restarted: Option<Restart>,
    pub more: bool,
}

struct Reading {
    part: Part,
    /// Dropped at the start of the file, so a deleted one is not kept on the disk.
    reader: Option<Reader>,
    records: Records,
    incomplete: bool,
}

pub struct FileLog {
    source: Source,
    tz: TimeZone,
    newest: Reading,
    older: Option<Reading>,
    opened: usize,
    follow: Option<Follow>,
}

impl Reading {
    fn open(part: &Part, source: &Source, live: bool, tz: &TimeZone) -> io::Result<Reading> {
        let mut reader = Reader::open(part, live)?;
        let written = std::fs::metadata(&part.path).map_or(part.modified_us, |m| modified_us(&m));
        let mut records = Records::new(source.format, written, tz.clone());
        records.learn(&reader.first(SAMPLE_LINES)?);
        Ok(Reading {
            part: part.clone(),
            incomplete: reader.is_incomplete(),
            reader: Some(reader),
            records,
        })
    }

    fn back(&mut self, max: usize) -> io::Result<(Vec<Record>, bool)> {
        loop {
            let Some(reader) = &mut self.reader else {
                return Ok((Vec::new(), true));
            };
            let chunk = reader.back(max.max(LEAST_LINES))?;
            let none_read = chunk.lines.is_empty();
            let records = self.records.back(chunk.lines, chunk.start);
            if chunk.start {
                self.reader = None;
            }
            if chunk.start || none_read || !records.is_empty() {
                return Ok((records, chunk.start));
            }
        }
    }
}

impl FileLog {
    pub fn open(source: &Source) -> io::Result<FileLog> {
        FileLog::open_in(source, TimeZone::system())
    }

    pub fn open_in(source: &Source, tz: TimeZone) -> io::Result<FileLog> {
        let part = source.parts.first().ok_or(io::ErrorKind::NotFound)?;
        let newest = Reading::open(part, source, true, &tz)?;
        let follow = match (&newest.reader, part.packing) {
            (Some(r), Packing::None) => Some(r.follow()?),
            _ => None,
        };
        Ok(FileLog {
            source: source.clone(),
            tz,
            newest,
            older: None,
            opened: 1,
            follow,
        })
    }

    /// No entries without `start` means the call reached its limit of bytes; ask again.
    pub fn older(&mut self, max: usize) -> io::Result<Page> {
        let reading = self.older.as_mut().unwrap_or(&mut self.newest);
        let (records, start) = reading.back(max)?;
        let part = &reading.part;
        Ok(Page {
            entries: records
                .into_iter()
                .map(|r| entry(r, part, &self.source.program))
                .collect(),
            start,
        })
    }

    /// The part being read back.
    pub fn part(&self) -> &Part {
        &self.source.parts[self.opened - 1]
    }

    pub fn next_part(&self) -> Option<&Part> {
        self.source.parts.get(self.opened)
    }

    /// Passes over what was written after `us`: whole parts without opening them, and most of a large plain one.
    pub fn skip_after(&mut self, us: u64) -> io::Result<()> {
        let parts = &self.source.parts;
        // the last of them was written to after `us`, but begun before it
        self.opened += parts[self.opened..].iter().take_while(|p| p.modified_us > us).count();
        let part = &parts[self.opened - 1];
        let mut reading = Reading::open(part, &self.source, false, &self.tz)?;
        let format = reading.records.format().unwrap_or(Format::Plain);
        let is_later = |line: &str| match read_any(format, line, &self.tz)?.stamp? {
            Stamp::NoDate(_) | Stamp::Uptime(_) => None,
            stamp => Some(complete(stamp, part.modified_us, &self.tz)? > us),
        };
        if let Some(reader) = &mut reading.reader {
            reader.pass_over(is_later)?;
        }
        self.older = Some(reading);
        Ok(())
    }

    pub fn open_older(&mut self) -> io::Result<bool> {
        let Some(part) = self.source.parts.get(self.opened) else {
            return Ok(false);
        };
        self.opened += 1;
        self.older = Some(Reading::open(part, &self.source, false, &self.tz)?);
        Ok(true)
    }

    pub fn is_incomplete(&self) -> bool {
        self.older.as_ref().unwrap_or(&self.newest).incomplete
    }

    /// Gives an entry once the next one, or a call without news, shows that it is whole; so call it steadily.
    pub fn newer(&mut self) -> io::Result<Newer> {
        let Some(follow) = &mut self.follow else {
            return Ok(Newer::default());
        };
        let news = follow.poll()?;
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_micros() as u64);
        if news.restarted == Some(Restart::Truncated) {
            self.newest.reader = None;
        }
        let mut lines = news.lines;
        let mut records = Vec::new();
        if news.restarted.is_some() {
            let fresh = lines.split_off(news.from_old);
            if !lines.is_empty() {
                records.extend(self.newest.records.forward(lines, now));
            }
            records.extend(self.newest.records.restart());
            lines = fresh;
        }
        records.extend(self.newest.records.forward(lines, now));
        let part = &self.newest.part;
        Ok(Newer {
            entries: records
                .into_iter()
                .map(|r| entry(r, part, &self.source.program))
                .collect(),
            restarted: news.restarted,
            more: news.more,
        })
    }
}

fn entry(r: Record, part: &Part, program: &str) -> Entry {
    let mut e = Entry {
        t_us: r.t_us,
        ..Entry::default()
    };
    let mut set = |k: &str, v: String| {
        e.fields.entry(k.to_string()).or_insert(v);
    };
    set("MESSAGE", r.message);
    set("SYSLOG_IDENTIFIER", r.program.unwrap_or_else(|| program.to_string()));
    set(FILE, part.path.to_string_lossy().into_owned());
    set(FILE_AT, r.at.to_string());
    set(CLOCK, r.clock.key().to_string());
    if let Some(level) = r.level {
        set("PRIORITY", level.to_string());
    }
    if let Some(pid) = r.pid {
        set("_PID", pid.to_string());
    }
    if r.cut {
        set(CUT, "1".to_string());
    }
    for (name, value) in r.fields {
        set(&safe_name(&name), value);
    }
    e
}

/// A file's own field must not pass for one that the journal vouches for, as `_SYSTEMD_UNIT` or `MESSAGE_ID`.
fn safe_name(name: &str) -> String {
    const JOURNAL: &[&str] = &[
        "_",
        "SYSLOG_",
        "COREDUMP_",
        "OBJECT_",
        "SYSMAN_",
        "MESSAGE",
        "JOB_",
        "INVOCATION_",
    ];
    let reserved = name.is_empty() || INDEX_FIELDS.contains(&name) || JOURNAL.iter().any(|p| name.starts_with(p));
    match reserved {
        true => format!("LOG_{name}"),
        false => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File, OpenOptions, rename};
    use std::io::Write;
    use std::path::Path;

    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;

    fn part(path: &Path, packing: Packing) -> Part {
        Part {
            path: path.to_path_buf(),
            size: 0,
            modified_us: 1_798_632_000_000_000,
            packing,
        }
    }

    fn source(parts: Vec<Part>) -> Source {
        Source {
            path: parts[0].path.clone(),
            program: "shop".into(),
            found: vec![],
            size: 0,
            modified_us: 0,
            closed: None,
            format: None,
            parts,
        }
    }

    fn messages(e: &[Entry]) -> Vec<&str> {
        e.iter().map(Entry::message).collect()
    }

    fn add(path: &Path, text: &str) {
        let mut f = OpenOptions::new().append(true).create(true).open(path).unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn an_entry_from_a_file_has_the_journals_shape_and_says_where_it_is_from() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shop.log");
        fs::write(
            &path,
            "{\"time\":\"2026-12-30T10:00:00Z\",\"level\":\"error\",\"pid\":8,\"msg\":\"boom\",\"user\":\"bob\",\"_SYSTEMD_UNIT\":\"sshd.service\",\"message_id\":\"fc2e22bc6ee647b6b90729ab34a250b1\",\"unit\":\"x\"}\n",
        )
        .unwrap();
        let mut log = FileLog::open_in(&source(vec![part(&path, Packing::None)]), TimeZone::UTC).unwrap();
        let page = log.older(10).unwrap();
        assert!(page.start);
        let e = &page.entries[0];
        assert_eq!((e.t_us, e.priority(), e.message()), (1_798_624_800_000_000, 3, "boom"));
        let got = |k| e.get(k).unwrap_or_default();
        assert_eq!(
            (got("_PID"), got("USER"), got("SYSLOG_IDENTIFIER")),
            ("8", "bob", "shop")
        );
        assert_eq!(
            (got(FILE), got(FILE_AT), got(CLOCK)),
            (path.to_str().unwrap(), "0", "stated")
        );
        assert_eq!(crate::categories::source(e), "shop");
        assert!(
            ["_SYSTEMD_UNIT", "MESSAGE_ID", "UNIT"]
                .iter()
                .all(|k| e.get(k).is_none()),
            "a file must not be able to fake a unit's failure or a crash"
        );
    }

    #[test]
    fn older_parts_are_opened_only_when_asked() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, c) = (dir.path().join("a"), dir.path().join("a.1"), dir.path().join("a.2.gz"));
        fs::write(&a, "2026-12-30 10:00:03 INFO four\n2026-12-30 10:00:04 INFO five\n").unwrap();
        fs::write(&b, "2026-12-30 10:00:02 INFO three\n").unwrap();
        let mut gz = GzEncoder::new(File::create(&c).unwrap(), Compression::fast());
        gz.write_all(b"2026-12-30 10:00:00 INFO one\n2026-12-30 10:00:01 INFO two\n")
            .unwrap();
        gz.finish().unwrap();
        let parts = vec![
            part(&a, Packing::None),
            part(&b, Packing::None),
            part(&c, Packing::Gzip),
        ];
        let mut log = FileLog::open_in(&source(parts), TimeZone::UTC).unwrap();
        let first = log.older(10).unwrap();
        assert_eq!((messages(&first.entries), first.start), (vec!["four", "five"], true));
        assert_eq!(log.older(10).unwrap().entries, []);
        assert_eq!(log.next_part().unwrap().path, b);
        assert!(log.open_older().unwrap());
        assert_eq!(messages(&log.older(10).unwrap().entries), ["three"]);
        assert!(log.open_older().unwrap());
        assert_eq!(messages(&log.older(10).unwrap().entries), ["one", "two"]);
        assert!(!log.open_older().unwrap() && log.next_part().is_none());
        add(&a, "2026-12-30 10:00:05 INFO six\n");
        log.newer().unwrap();
        assert_eq!(
            messages(&log.newer().unwrap().entries),
            ["six"],
            "reading old parts does not stop the new"
        );
    }

    #[test]
    fn parts_from_after_the_time_asked_for_are_not_unpacked() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| {
            fs::write(dir.path().join(name), text).unwrap();
            dir.path().join(name)
        };
        let at = |path: &Path, packing, modified_us| Part {
            modified_us,
            ..part(path, packing)
        };
        let parts = vec![
            at(&file("a", "2026-12-30 10:00:09 INFO new\n"), Packing::None, 90),
            at(&file("a.1.gz", "this would fail to unpack"), Packing::Gzip, 80),
            at(&file("a.2", "2026-12-30 10:00:01 INFO asked for\n"), Packing::None, 70),
            at(&file("a.3", "2026-12-30 10:00:00 INFO older\n"), Packing::None, 40),
        ];
        let mut log = FileLog::open_in(&source(parts), TimeZone::UTC).unwrap();
        log.skip_after(50).unwrap();
        assert_eq!(messages(&log.older(10).unwrap().entries), ["asked for"]);
        assert_eq!(log.next_part().unwrap().modified_us, 40);
        assert!(log.open_older().unwrap(), "nothing more was passed over");
        assert_eq!(messages(&log.older(10).unwrap().entries), ["older"]);
    }

    #[test]
    fn an_hour_long_ago_in_a_large_file_is_reached_without_reading_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.log");
        let at = |i: i64| jiff::Timestamp::from_second(1_798_624_800 + i).unwrap();
        let line = |i: i64| format!("{} INFO {i} {}\n", at(i), "x".repeat(200));
        let text: String = (0..60_000).map(line).collect();
        fs::write(&path, &text).unwrap();
        let mut log = FileLog::open_in(&source(vec![part(&path, Packing::None)]), TimeZone::UTC).unwrap();
        log.skip_after((1_798_624_800 + 500) * 1_000_000).unwrap();
        let mut read = Vec::new();
        loop {
            let page = log.older(2_000).unwrap();
            read.splice(0..0, page.entries);
            if page.start {
                break;
            }
        }
        assert!(read.len() < 12_000, "{} of 60000 were read", read.len());
        let wanted = messages(&read[..501]);
        assert!(
            wanted[0].starts_with("0 x") && wanted[500].starts_with("500 x"),
            "and none is missing"
        );
        add(&path, &line(60_000));
        log.newer().unwrap();
        assert_eq!(log.newer().unwrap().entries.len(), 1, "it is still followed");
    }

    #[test]
    fn nothing_is_lost_or_mixed_up_when_the_log_is_rotated_while_followed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.log");
        fs::write(&path, "2026-12-30 10:00:00 INFO one\n").unwrap();
        let mut log = FileLog::open_in(&source(vec![part(&path, Packing::None)]), TimeZone::UTC).unwrap();
        log.older(10).unwrap();
        add(&path, "2026-12-30 10:00:01 ERROR two\n  at x\n");
        rename(&path, dir.path().join("a.log.1")).unwrap();
        add(&path, "banner\n{\"ts\":1798624802,\"msg\":\"three\"}\n");
        let mut got = Vec::new();
        let mut restarted = None;
        for _ in 0..4 {
            let n = log.newer().unwrap();
            restarted = restarted.or(n.restarted);
            got.extend(n.entries);
        }
        assert_eq!(messages(&got), ["two\n  at x", "banner", "three"]);
        assert_eq!(restarted, Some(Restart::Replaced));

        fs::write(&path, "2026-12-30 10:00:03 INFO 4\n").unwrap();
        let n = log.newer().unwrap();
        assert_eq!(n.restarted, Some(Restart::Truncated));
        assert_eq!(messages(&log.newer().unwrap().entries), ["4"]);
    }
}
