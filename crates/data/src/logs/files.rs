use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use journal::Entry;
use journal::files::{self, FileLog, Listing, Options, Refused, Source, Why};
use serde::{Deserialize, Serialize};

use super::journalctl::quoted;
use super::query::JOURNAL;

const ENTRIES: usize = 50_000;
const BYTES: usize = 16 << 20;
const TIME: Duration = Duration::from_secs(4);
const PAGE: usize = 2_000;
pub const REACH_MAX: usize = 8;
pub(super) const HELD_MAX: usize = 2 * REACH_MAX * BYTES;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Files {
    pub paths: Vec<PathBuf>,
    pub journal: bool,
    pub reach: usize,
    /// What `paths` are, where that was looked up before because not every file may be read.
    pub sources: Option<Vec<Source>>,
}

impl Files {
    /// What the `file:` conditions of a query ask for.
    pub fn asked(values: &[String], reach: usize) -> Files {
        let mut paths = vec![];
        for value in values.iter().filter(|v| *v != JOURNAL) {
            let home = value.strip_prefix("~/").zip(std::env::var_os("HOME"));
            let path = home.map_or_else(|| value.into(), |(rest, home)| Path::new(&home).join(rest));
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        Files {
            journal: paths.is_empty() || values.iter().any(|v| v == JOURNAL),
            paths,
            reach,
            sources: None,
        }
    }

    /// The same, or the first path that is not itself a log and why it is refused.
    pub fn only_logs(mut self, options: &Options) -> Result<Files, (PathBuf, Refused)> {
        self.sources = Some(files::only_logs(&self.paths, options)?);
        Ok(self)
    }
}

impl Default for Files {
    fn default() -> Self {
        Files {
            paths: vec![],
            journal: true,
            reach: 1,
            sources: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRead {
    pub path: PathBuf,
    pub source: Option<Source>,
    pub closed: Option<Why>,
    pub error: Option<String>,
    pub newest_us: Option<u64>,
    pub back_to_us: Option<u64>,
}

/// Kept in memory, as the file can be emptied or removed while its lines are on screen.
#[derive(Debug)]
pub struct Held {
    t_us: u64,
    message: Box<str>,
    fields: Box<str>,
}

impl Held {
    pub(super) fn of(mut e: Entry) -> Held {
        let message = e.fields.remove("MESSAGE").unwrap_or_default();
        let mut fields = String::new();
        for (name, value) in &e.fields {
            for part in [name, value] {
                fields.extend(part.chars().filter(|c| *c != '\0'));
                fields.push('\0');
            }
        }
        Held {
            t_us: e.t_us,
            message: message.into(),
            fields: fields.into(),
        }
    }

    pub fn t_us(&self) -> u64 {
        self.t_us
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn get(&self, field: &str) -> Option<&str> {
        match field {
            "MESSAGE" => Some(&self.message),
            _ => self.fields().find(|(name, _)| *name == field).map(|(_, value)| value),
        }
    }

    pub fn entry(&self) -> Entry {
        let fields = self.fields().chain([("MESSAGE", self.message())]);
        Entry {
            t_us: self.t_us,
            fields: fields.map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        }
    }

    pub(super) fn bytes(&self) -> usize {
        std::mem::size_of::<Held>() + self.message.len() + self.fields.len()
    }

    fn fields(&self) -> impl Iterator<Item = (&str, &str)> {
        let mut parts = self.fields.split('\0');
        std::iter::from_fn(move || parts.next().zip(parts.next()))
    }
}

/// Files and folders the user put in the list of log files.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogFilesPref {
    pub added: Vec<PathBuf>,
}

impl LogFilesPref {
    pub const KEY: &str = "logs.files";
}

static LISTING: Mutex<Option<Arc<Listing>>> = Mutex::new(None);

pub fn options(added: Vec<PathBuf>) -> Options {
    #[allow(unused_mut)]
    let mut options = Options::here(added);
    #[cfg(debug_assertions)]
    if let Some(root) = std::env::var_os("SYSMAN_DEV_LOGS_ROOT").map(PathBuf::from) {
        let home = root.join("home/alex");
        options.places = files::Places {
            config: home.join(".config"),
            cache: home.join(".cache"),
            data: home.join(".local/share"),
            state: home.join(".local/state"),
            runtime: root.join("run/user/1000"),
            home,
            root,
        };
    }
    options
}

/// Walks folders and every process's open files: only for a background task, when the list is asked for.
pub fn find(added: Vec<PathBuf>) -> Arc<Listing> {
    let found = Arc::new(files::sources(&options(added)));
    *LISTING.lock().unwrap_or_else(PoisonError::into_inner) = Some(found.clone());
    found
}

pub fn listed() -> Option<Arc<Listing>> {
    LISTING.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// A command that shows a file only an administrator may read.
pub fn as_administrator(path: &Path) -> String {
    format!("sudo tail -n 200 {}", quoted(&path.to_string_lossy()))
}

fn source(path: &Path) -> Option<Source> {
    let known = listed().and_then(|l| l.sources.iter().find(|s| s.path == path).cloned());
    // only a look at it could hang
    if known.as_ref().is_some_and(|s| s.closed == Some(Why::Remote)) {
        return known;
    }
    // a rotation since then renamed its parts
    let current = known.filter(|s| {
        let newest = s.parts.first();
        let meta = std::fs::metadata(path).ok();
        newest.zip(meta).is_some_and(|(p, m)| m.len() >= p.size)
    });
    let mut found = current.or_else(|| files::one(path, &options(vec![])))?;
    if found.closed.is_none() && path.is_dir() {
        found.closed = Some(Why::NotAFile);
    }
    Some(found)
}

pub(super) struct Reader {
    log: FileLog,
    at: usize,
}

struct Room {
    from: u64,
    to: u64,
    entries: usize,
    bytes: usize,
    until: Instant,
}

pub(super) fn read(
    asked: &Files,
    (from, to): (u64, u64),
    stop: impl Fn() -> bool,
) -> (Vec<Held>, Vec<Reader>, Vec<FileRead>) {
    let sources: Vec<Option<Source>> = match &asked.sources {
        Some(sources) => sources.iter().cloned().map(Some).collect(),
        None => asked.paths.iter().map(|p| source(p)).collect(),
    };
    let readable = |s: &&Option<Source>| s.as_ref().is_some_and(|s| s.closed.is_none());
    let n = sources.iter().filter(readable).count().max(1);
    let started = Instant::now();
    let (mut lists, mut readers, mut reads) = (vec![], vec![], vec![]);
    for (at, (path, source)) in asked.paths.iter().zip(sources).enumerate() {
        let room = Room {
            from,
            to,
            entries: ENTRIES * asked.reach / n,
            bytes: BYTES * asked.reach / n,
            until: started + TIME * asked.reach as u32 * (readers.len() as u32 + 1) / n as u32,
        };
        let mut read = FileRead {
            path: path.clone(),
            source: None,
            closed: None,
            error: None,
            newest_us: None,
            back_to_us: None,
        };
        let Some(source) = source else {
            read.closed = Some(Why::Missing);
            reads.push(read);
            continue;
        };
        read.closed = source.closed;
        read.source = Some(source.clone());
        if source.closed.is_none() {
            match FileLog::open(&source) {
                Ok(mut log) => {
                    lists.push(back(&mut log, &room, &mut read, &stop));
                    readers.push(Reader { log, at });
                }
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => read.closed = Some(Why::Denied),
                Err(e) => read.error = Some(e.to_string()),
            }
        }
        reads.push(read);
    }
    (merged(lists), readers, reads)
}

fn back(log: &mut FileLog, room: &Room, read: &mut FileRead, stop: &impl Fn() -> bool) -> VecDeque<Held> {
    let mut out = VecDeque::new();
    let mut bytes = 0;
    if let Err(e) = back_into(log, room, read, stop, &mut out, &mut bytes) {
        let part = log.part().path.file_name().unwrap_or_default().to_string_lossy();
        read.error = Some(format!("{part}: {e}"));
    }
    out
}

fn back_into(
    log: &mut FileLog,
    room: &Room,
    read: &mut FileRead,
    stop: &impl Fn() -> bool,
    out: &mut VecDeque<Held>,
    bytes: &mut usize,
) -> io::Result<()> {
    let mut first = true;
    loop {
        let page = log.older(PAGE)?;
        read.newest_us = read.newest_us.or(page.entries.last().map(|e| e.t_us));
        let oldest = page.entries.first().map(|e| e.t_us);
        for e in page.entries.into_iter().rev() {
            if (room.from..=room.to).contains(&e.t_us) {
                let held = Held::of(e);
                *bytes += held.bytes();
                out.push_front(held);
            }
        }
        if stop() || oldest.is_some_and(|t| t < room.from) {
            return Ok(());
        }
        if page.start && log.is_incomplete() {
            read.error = Some("a packed part is damaged, so it was not read to its end".into());
        }
        if page.start && log.next_part().is_none_or(|p| p.modified_us < room.from) {
            return Ok(());
        }
        if out.len() >= room.entries || *bytes >= room.bytes || Instant::now() >= room.until {
            read.back_to_us = oldest.or(out.front().map(|h| h.t_us)).or(read.newest_us);
            return Ok(());
        }
        if std::mem::take(&mut first) && oldest.is_some_and(|t| t > room.to) {
            log.skip_after(room.to)?;
        } else if page.start {
            log.open_older()?;
        }
    }
}

/// Files whose clocks jump keep their lines in the order they were written.
fn merged(mut lists: Vec<VecDeque<Held>>) -> Vec<Held> {
    let mut out = Vec::with_capacity(lists.iter().map(VecDeque::len).sum());
    loop {
        let heads = lists.iter().enumerate().filter_map(|(i, l)| Some((l.front()?.t_us, i)));
        let Some((_, next)) = heads.min() else { return out };
        out.extend(lists[next].pop_front());
    }
}

pub(super) fn newer(readers: &mut Vec<Reader>, reads: &mut [FileRead]) -> Vec<Held> {
    let mut lists = vec![];
    readers.retain_mut(|r| match r.log.newer() {
        Ok(news) => {
            lists.push(news.entries.into_iter().map(Held::of).collect());
            true
        }
        Err(e) => {
            reads[r.at].error = Some(e.to_string());
            false
        }
    });
    merged(lists)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::thread::sleep;

    use super::super::scan::{Scan, ScanState, Scope, now_us};
    use super::super::{Query, Search};
    use super::*;

    const ALL: (u64, u64) = (0, u64::MAX);

    struct Dir(tempfile::TempDir);

    impl Dir {
        fn new() -> Dir {
            Dir(tempfile::tempdir().unwrap())
        }

        fn file(&self, name: &str, text: &str) -> PathBuf {
            let path = self.0.path().canonicalize().unwrap().join(name);
            fs::write(&path, text).unwrap();
            path
        }
    }

    fn asked(paths: &[&PathBuf]) -> Files {
        Files {
            paths: paths.iter().map(|p| p.to_path_buf()).collect(),
            journal: false,
            reach: 1,
            sources: None,
        }
    }

    fn messages(held: &[Held]) -> Vec<&str> {
        held.iter().map(Held::message).collect()
    }

    fn add(path: &Path, text: &str) {
        let mut f = fs::OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    fn wait(mut done: impl FnMut() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(20), "it never came");
            sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn several_files_make_one_list_in_order_of_time() {
        let dir = Dir::new();
        let a = dir.file(
            "a.log",
            "2026-12-30T10:00:01Z a1\n2026-12-30T10:00:05Z a2\n2026-12-30T10:00:03Z the clock was set back\n",
        );
        let b = dir.file("b.log", "2026-12-30T10:00:02Z b1\n2026-12-30T10:00:06Z b2\n");
        let (held, readers, _) = read(&asked(&[&a, &b]), ALL, || false);
        assert_eq!(
            messages(&held),
            ["a1", "b1", "a2", "the clock was set back", "b2"],
            "lines of one file are never put in another order than they were written in"
        );
        assert_eq!(readers.len(), 2);
    }

    #[test]
    fn a_file_with_nothing_in_the_range_tells_when_it_was_last_written_to() {
        let dir = Dir::new();
        let a = dir.file("a.log", "2026-12-30T10:00:01Z old\n");
        let later = 1_798_632_000_000_000;
        let (held, _, reads) = read(&asked(&[&a]), (later, u64::MAX), || false);
        assert!(held.is_empty());
        assert_eq!(reads[0].newest_us, Some(1_798_624_801_000_000));
        assert_eq!(reads[0].back_to_us, None, "nothing of the range was left out");
    }

    #[test]
    fn what_does_not_fit_is_the_oldest_and_is_not_passed_over_in_silence() {
        let dir = Dir::new();
        let text: String = (0..6_000)
            .map(|i| {
                format!(
                    "{} line {i}\n",
                    jiff::Timestamp::from_second(1_798_624_800 + i).unwrap()
                )
            })
            .collect();
        let path = dir.file("a.log", &text);
        let mut log = FileLog::open(&source(&path).unwrap()).unwrap();
        let room = Room {
            from: 0,
            to: u64::MAX,
            entries: 100,
            bytes: BYTES,
            until: Instant::now() + TIME,
        };
        let (_, _, mut reads) = read(&asked(&[&path]), ALL, || false);
        assert_eq!(reads[0].back_to_us, None, "all of it fits here");
        let held = back(&mut log, &room, &mut reads[0], &|| false);
        assert!(held.len() < 6_000 && held.back().unwrap().message().ends_with("line 5999"));
        assert_eq!(reads[0].back_to_us, Some(held.front().unwrap().t_us()));
    }

    #[test]
    fn a_file_that_is_gone_is_named_with_the_reason() {
        let dir = Dir::new();
        let gone = dir.0.path().join("gone.log");
        let there = dir.file("a.log", "2026-12-30T10:00:01Z here\n");
        let (held, readers, reads) = read(&asked(&[&gone, &there]), ALL, || false);
        assert_eq!(reads[0].closed, Some(Why::Missing));
        assert_eq!(
            (messages(&held), readers.len()),
            (vec!["here"], 1),
            "and the others are read"
        );
    }

    #[test]
    fn files_are_read_in_place_of_the_journal_unless_it_is_asked_for_too() {
        let asked = |values: &[&str]| {
            let values: Vec<String> = values.iter().map(|v| v.to_string()).collect();
            let files = Files::asked(&values, 1);
            (files.paths.len(), files.journal)
        };
        assert_eq!(asked(&[]), (0, true));
        assert_eq!(asked(&["/a.log", "/b.log", "/a.log"]), (2, false));
        assert_eq!(asked(&["/a.log", "journal"]), (1, true));
        assert_eq!(asked(&["journal"]), (0, true));
    }

    #[test]
    fn a_file_that_is_gone_takes_no_room_from_the_others() {
        let dir = Dir::new();
        let gone = dir.0.path().join("gone.log");
        let at = |i: i64| jiff::Timestamp::from_second(1_798_000_000 + i).unwrap();
        let text: String = (0..30_000).map(|i| format!("{} line {i}\n", at(i))).collect();
        let there = dir.file("a.log", &text);
        let (held, _, _) = read(&asked(&[&gone, &there]), ALL, || false);
        assert_eq!(held.len(), 30_000);
    }

    #[test]
    fn a_held_entry_gives_back_every_field() {
        let mut e = Entry {
            t_us: 7,
            ..Default::default()
        };
        for (k, v) in [
            ("MESSAGE", "a\nb"),
            ("EMPTY", ""),
            ("USER", "bob\0x"),
            ("PRIORITY", "3"),
        ] {
            e.fields.insert(k.into(), v.into());
        }
        let held = Held::of(e.clone());
        e.fields.insert("USER".into(), "bobx".into());
        assert_eq!(held.entry(), e);
        assert_eq!((held.get("EMPTY"), held.get("USE")), (Some(""), None));
    }

    fn searched(scan: &Arc<Scan>, text: &str) -> Vec<String> {
        let spec = Query::parse(text, 0, &jiff::tz::TimeZone::UTC).search().unwrap();
        let search = Search::start(scan.clone(), spec);
        wait(|| !search.state().is_running());
        search.cancel();
        let index = scan.index();
        let line = |i: &u32| index.held(index.row(*i).unwrap()).unwrap().message().to_string();
        search.hits().iter().map(line).collect()
    }

    // A screen under test lets no real time pass, so a search still at work looks like one that found nothing.
    #[test]
    fn a_search_beside_made_up_entries_has_ended_once_it_is_asked_for() {
        crate::logs::fake::install(vec![]);
        let dir = Dir::new();
        let path = dir.file("shop.log", "ERROR disk full\nINFO disk checked\n");
        let scan = Scan::start(Scope::since(now_us() - 3_600_000_000).with_files(asked(&[&path])));
        let spec = Query::parse("full", 0, &jiff::tz::TimeZone::UTC).search().unwrap();
        let search = Search::start(scan, spec);
        assert!(!search.state().is_running());
        assert_eq!(search.hits().len(), 1);
        search.cancel();
    }

    #[test]
    fn a_file_alone_is_scanned_searched_and_followed_through_a_rotation() {
        let dir = Dir::new();
        let path = dir.file("shop.log", "ERROR disk full\nINFO disk checked\n");
        let scan = Scan::start(Scope::since(now_us() - 3_600_000_000).with_files(asked(&[&path])));
        wait(|| scan.state().is_following());
        assert_eq!(scan.index().len(), 2);
        assert_eq!(scan.backend(), None, "the journal was not asked for");
        assert_eq!(searched(&scan, "disk -full"), ["INFO disk checked"]);
        assert_eq!(searched(&scan, "PRIORITY=3"), ["ERROR disk full"]);
        assert_eq!(searched(&scan, "PRIORITY=3 disk _UID=0"), [""; 0]);

        scan.set_hidden(true);
        sleep(Duration::from_millis(600));
        add(&path, "INFO three\n");
        sleep(Duration::from_millis(1200));
        assert_eq!(scan.index().len(), 2, "nothing is read for a screen nobody sees");
        scan.set_hidden(false);
        wait(|| scan.index().len() == 3);
        fs::rename(&path, path.with_extension("log.1")).unwrap();
        dir.file("shop.log", "INFO four\n");
        wait(|| scan.index().len() == 4);
        assert_eq!(searched(&scan, "four"), ["INFO four"]);
        assert_eq!(
            searched(&scan, "full"),
            ["ERROR disk full"],
            "what was read stays, though the file is gone"
        );
        scan.cancel();
        wait(|| scan.state() == ScanState::Cancelled);
    }

    #[test]
    #[ignore = "looks through this machine's log files and writes 300 MB; run with --release and --nocapture"]
    fn measure_finding_the_files_and_opening_a_large_one() {
        let rss = || {
            let status = fs::read_to_string("/proc/self/status").unwrap();
            let line = status.lines().find(|l| l.starts_with("VmRSS")).unwrap();
            line.split_whitespace().nth(1).unwrap().parse::<u64>().unwrap() / 1024
        };
        for _ in 0..3 {
            let t = Instant::now();
            let found = find(vec![]);
            let closed = found.sources.iter().filter(|s| s.closed.is_some()).count();
            println!(
                "found {} logs, {closed} closed, {} folders closed, cut short {} in {:?}",
                found.sources.len(),
                found.closed.len(),
                found.cut_short,
                t.elapsed()
            );
        }
        let dir = Dir::new();
        let line = |i: u64| {
            let at = jiff::Timestamp::from_second(1_798_000_000 + (i / 5) as i64).unwrap();
            format!(
                "{at} INFO worker-{} served request {i} for shop.example.org in {} ms\n",
                i % 7,
                i % 900
            )
        };
        let mut text = String::new();
        for i in 0.. {
            text.push_str(&line(i));
            if text.len() > 300 << 20 {
                break;
            }
        }
        let path = dir.file("big.log", &text);
        drop(text);
        let before = rss();
        for reach in [1, REACH_MAX] {
            let t = Instant::now();
            let scan = Scan::start(Scope::since(0).with_files(Files {
                reach,
                ..asked(&[&path])
            }));
            while scan.index().is_empty() {
                sleep(Duration::from_millis(1));
            }
            println!(
                "reach {reach}: first rows after {:?}, {} rows, {} MB held, memory {before} -> {} MB",
                t.elapsed(),
                scan.index().len(),
                scan.index().held_bytes() >> 20,
                rss()
            );
            scan.cancel();
        }
        let old = 1_798_000_000 * 1_000_000;
        let t = Instant::now();
        let (held, _, reads) = read(&asked(&[&path]), (old, old + 60_000_000), || false);
        println!(
            "its first minute: {} rows, {:?} in {:?}",
            held.len(),
            reads[0].back_to_us,
            t.elapsed()
        );
    }
}
