use std::collections::{BinaryHeap, HashSet};
use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ignore::{DirEntry, WalkBuilder, WalkParallel, WalkState};
use schema::open_files::mounts::Table;

use super::diskmap;

#[cfg(test)]
mod tests;

pub const LIMIT: usize = 10_000;
pub(super) const EXAMPLES: usize = 100;
pub(super) const UPDATE: Duration = Duration::from_millis(300);
pub(super) const POLL: Duration = Duration::from_millis(20);
const SYSTEM: [&str; 18] = [
    "autofs",
    "binder",
    "binfmt_misc",
    "bpf",
    "cgroup",
    "cgroup2",
    "configfs",
    "debugfs",
    "devpts",
    "devtmpfs",
    "efivarfs",
    "fusectl",
    "mqueue",
    "nsfs",
    "proc",
    "pstore",
    "securityfs",
    "sysfs",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Folder,
    Link,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Newest,
    Largest,
    Name,
}

/// Which mounts below the start folder are entered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cross {
    None,
    Disks,
    /// Network shares and the kernel's own file systems too.
    All,
}

#[derive(Debug, Clone)]
pub struct Query {
    pub start: PathBuf,
    /// Part of a name, or a glob when it holds `*`, `?` or `[`; case is ignored.
    pub name: String,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub changed_after: Option<SystemTime>,
    pub changed_before: Option<SystemTime>,
    pub owner: Option<u32>,
    pub kind: Option<EntryKind>,
    /// Names that start with a dot, and all that is below such a folder.
    pub hidden: bool,
    pub cross: Cross,
    pub order: Order,
    pub limit: usize,
}

#[derive(Debug, PartialEq)]
pub struct Hit {
    /// The real path, for opening; it need not be UTF-8.
    pub path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
    pub owner: u32,
    /// `None` for sockets, pipes and devices.
    pub kind: Option<EntryKind>,
}

impl Hit {
    pub fn name(&self) -> String {
        shown(self.path.file_name().unwrap_or_default())
    }
}

/// A path or name as safe text: no control characters, what turns the text round or is not UTF-8 replaced.
pub fn shown(text: impl AsRef<OsStr>) -> String {
    let text = text.as_ref().to_string_lossy();
    let kept = text.chars().filter(|c| !c.is_control());
    kept.map(|c| if turns(c) { '\u{fffd}' } else { c }).collect()
}

/// A mark that would reorder the text around it.
pub(super) fn turns(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    OtherDisk,
    Network,
    System,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Skipped {
    pub path: PathBuf,
    pub fstype: String,
    pub why: Why,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub folders: u64,
    pub files: u64,
    pub found: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
    pub looked: Progress,
    pub unreadable: u64,
    pub examples: Vec<PathBuf>,
    pub skipped: Vec<Skipped>,
    /// More were found than are kept.
    pub limited: bool,
    pub cancelled: bool,
    /// Why nothing could be searched.
    pub error: Option<String>,
}

#[derive(Debug)]
pub enum Event {
    /// `results` is the whole kept list in order, absent when it has not changed.
    Update {
        looked: Progress,
        results: Option<Vec<Arc<Hit>>>,
    },
    Done {
        results: Vec<Arc<Hit>>,
        summary: Summary,
    },
}

/// A running search; dropping it stops it.
pub struct Search {
    pub events: Receiver<Event>,
    cancel: Arc<AtomicBool>,
}

impl Search {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Query {
    pub fn new(start: impl Into<PathBuf>) -> Self {
        Self {
            start: start.into(),
            name: String::new(),
            min_size: None,
            max_size: None,
            changed_after: None,
            changed_before: None,
            owner: None,
            kind: None,
            hidden: true,
            cross: Cross::None,
            order: Order::Newest,
            limit: LIMIT,
        }
    }

    /// The `find` line that matches the same files, without the order and the limit.
    pub fn command(&self) -> String {
        self.command_with(&mounts())
    }

    fn command_with(&self, table: &Table) -> String {
        let start = resolved(&self.start);
        let mut words = vec!["find".into(), quoted(start.as_os_str()), "-mindepth 1".into()];
        let skipped = skipped(&start, self.cross, table);
        let mut closed: Vec<_> = skipped
            .iter()
            .map(|s| format!("-path {}", quoted(&literal(s.path.as_os_str()))))
            .collect();
        if !self.hidden {
            closed.push("-name '.*'".into());
        }
        if !closed.is_empty() {
            words.push(format!(r"\( {} \) -prune -o", closed.join(" -o ")));
        }
        if let Some(pattern) = pattern(&self.name) {
            words.push(format!("-iname {}", quoted(&pattern)));
        }
        if let Some(kind) = self.kind {
            let letter = match kind {
                EntryKind::File => 'f',
                EntryKind::Folder => 'd',
                EntryKind::Link => 'l',
            };
            words.push(format!("-type {letter}"));
        }
        if let Some(min) = self.min_size {
            words.push(format!("! -size -{min}c"));
        }
        if let Some(max) = self.max_size {
            words.push(format!("! -size +{max}c"));
        }
        if let Some(after) = self.changed_after {
            // -newermt is "later than", and the bound itself counts
            words.push(format!("-newermt @{}", seconds(nanos(after) - 1)));
        }
        if let Some(before) = self.changed_before {
            words.push(format!("! -newermt @{}", seconds(nanos(before))));
        }
        if let Some(owner) = self.owner {
            words.push(format!("-uid {owner}"));
        }
        words.push("-print".into());
        words.join(" ")
    }

    fn accepts(&self, meta: &Metadata) -> bool {
        let changed = i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec());
        self.min_size.is_none_or(|min| meta.len() >= min)
            && self.max_size.is_none_or(|max| meta.len() <= max)
            && self.changed_after.is_none_or(|t| changed >= nanos(t))
            && self.changed_before.is_none_or(|t| changed <= nanos(t))
            && self.owner.is_none_or(|uid| meta.uid() == uid)
    }
}

/// Part of a name becomes a glob that holds it; a glob stays as typed.
pub(super) fn pattern(name: &str) -> Option<OsString> {
    let text = OsStr::new(name);
    if text.is_empty() {
        None
    } else if name.contains(['*', '?', '[']) {
        Some(text.to_owned())
    } else {
        let mut part = OsString::from("*");
        part.push(literal(text));
        part.push("*");
        Some(part)
    }
}

fn nanos(time: SystemTime) -> i128 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_nanos() as i128,
        Err(before) => -(before.duration().as_nanos() as i128),
    }
}

fn seconds(nanos: i128) -> String {
    let sign = if nanos < 0 { "-" } else { "" };
    let n = nanos.unsigned_abs();
    format!("{sign}{}.{:09}", n / 1_000_000_000, n % 1_000_000_000)
}

/// A pattern that matches `text` and nothing else.
pub(super) fn literal(text: &OsStr) -> OsString {
    let mut out = Vec::new();
    for &b in text.as_bytes() {
        if b"*?[\\".contains(&b) {
            out.push(b'\\');
        }
        out.push(b);
    }
    OsString::from_vec(out)
}

pub(super) fn quoted(word: &OsStr) -> String {
    match word.to_str() {
        Some(word) if !word.chars().any(|c| c.is_control() || turns(c)) => {
            let safe = |c: char| c.is_ascii_alphanumeric() || "-_./:@%+,".contains(c);
            if !word.is_empty() && word.chars().all(safe) {
                word.to_owned()
            } else {
                format!("'{}'", word.replace('\'', r"'\''"))
            }
        }
        // a pasted control character could act on the terminal or turn the text around, so it is spelled out
        _ => {
            let mut out = String::from("$'");
            for &b in word.as_bytes() {
                match b {
                    b'\'' | b'\\' => out.extend(['\\', char::from(b)]),
                    b' '..=b'~' => out.push(char::from(b)),
                    _ => out.push_str(&format!("\\x{b:02x}")),
                }
            }
            out.push('\'');
            out
        }
    }
}

/// `find` matches names by the characters of a UTF-8 locale, which this process has not set.
pub(super) fn matches(pattern: &CString, name: &OsStr) -> bool {
    static UTF8: LazyLock<usize> = LazyLock::new(|| unsafe {
        libc::newlocale(libc::LC_CTYPE_MASK, c"C.UTF-8".as_ptr(), std::ptr::null_mut()) as usize
    });
    let Ok(name) = CString::new(name.as_bytes()) else {
        return false;
    };
    unsafe {
        let before = (*UTF8 != 0).then(|| libc::uselocale(*UTF8 as libc::locale_t));
        let found = libc::fnmatch(pattern.as_ptr(), name.as_ptr(), libc::FNM_CASEFOLD) == 0;
        if let Some(before) = before {
            libc::uselocale(before);
        }
        found
    }
}

pub(super) fn resolved(start: &Path) -> PathBuf {
    // mount points are listed by their real paths, so the start must be one too
    fs::canonicalize(start)
        .or_else(|_| std::path::absolute(start))
        .unwrap_or_else(|_| start.to_path_buf())
}

pub(super) fn mounts() -> Table {
    Table::own().unwrap_or_default()
}

/// The outermost mounts below `start` that are not entered.
pub(super) fn skipped(start: &Path, cross: Cross, table: &Table) -> Vec<Skipped> {
    let mut out: Vec<Skipped> = table
        .all()
        .filter_map(|mount| {
            let path = Path::new(OsStr::from_bytes(&mount.point));
            if path == start || !path.starts_with(start) {
                return None;
            }
            let (top, _) = table.at(0, &mount.point)?;
            let why = if SYSTEM.contains(&top.fstype.as_str()) {
                Why::System
            } else if top.local() || top.fstype == "fuseblk" {
                Why::OtherDisk
            } else {
                Why::Network
            };
            let entered = match cross {
                Cross::None => false,
                Cross::Disks => why == Why::OtherDisk,
                Cross::All => true,
            };
            (!entered).then(|| Skipped {
                path: path.to_path_buf(),
                fstype: top.fstype.clone(),
                why,
            })
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    // a path sorts straight before everything below it
    out.dedup_by(|later, kept| later.path.starts_with(&kept.path));
    out
}

pub(super) fn lower_priority() {
    const WHO_PROCESS: libc::c_int = 1;
    const BEST_EFFORT_LAST: libc::c_int = (2 << 13) | 7;
    // both act on the calling thread, and the threads it starts inherit them
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
        libc::syscall(libc::SYS_ioprio_set, WHO_PROCESS, 0, BEST_EFFORT_LAST);
    }
}

/// Smallest is best, so the top of the heap is the one to drop.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Ranked {
    number: i128,
    name: String,
    path: PathBuf,
}

struct Kept {
    ranked: Ranked,
    hit: Arc<Hit>,
}

impl PartialEq for Kept {
    fn eq(&self, other: &Self) -> bool {
        self.ranked == other.ranked
    }
}

impl Eq for Kept {}

impl PartialOrd for Kept {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Kept {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.ranked.cmp(&other.ranked)
    }
}

#[derive(Default)]
struct Best {
    heap: BinaryHeap<Kept>,
    changed: bool,
}

impl Best {
    fn offer(&mut self, query: &Query, hit: Hit) {
        let ranked = Ranked {
            number: match query.order {
                Order::Newest => -nanos(hit.modified),
                Order::Largest => -i128::from(hit.size),
                Order::Name => 0,
            },
            name: match query.order {
                Order::Name => hit.name().to_lowercase(),
                _ => String::new(),
            },
            path: hit.path.clone(),
        };
        if self.heap.len() >= query.limit {
            if self.heap.peek().is_none_or(|worst| ranked >= worst.ranked) {
                return;
            }
            self.heap.pop();
        }
        self.heap.push(Kept {
            ranked,
            hit: Arc::new(hit),
        });
        self.changed = true;
    }

    fn sorted(&self) -> Vec<Arc<Hit>> {
        let mut kept: Vec<&Kept> = self.heap.iter().collect();
        kept.sort();
        kept.into_iter().map(|k| k.hit.clone()).collect()
    }
}

#[derive(Default)]
struct Shared {
    folders: AtomicU64,
    files: AtomicU64,
    found: AtomicU64,
    failures: Failures,
    best: Mutex<Best>,
}

impl Shared {
    fn looked(&self) -> Progress {
        Progress {
            folders: self.folders.load(Ordering::Relaxed),
            files: self.files.load(Ordering::Relaxed),
            found: self.found.load(Ordering::Relaxed),
        }
    }
}

/// What could not be read, counted, with a few of the paths.
#[derive(Default)]
pub(super) struct Failures {
    count: AtomicU64,
    examples: Mutex<Vec<PathBuf>>,
}

impl Failures {
    pub(super) fn add(&self, path: Option<&Path>) {
        self.count.fetch_add(1, Ordering::Relaxed);
        let mut examples = self.examples.lock().unwrap();
        if examples.len() < EXAMPLES
            && let Some(path) = path
        {
            examples.push(path.to_path_buf());
        }
    }

    pub(super) fn walk(&self, error: &ignore::Error, path: Option<&Path>) {
        // what vanished during the walk is not an error
        if error.io_error().is_some_and(|e| e.kind() == ErrorKind::NotFound) {
            return;
        }
        self.add(path.or_else(|| error_path(error)));
    }

    pub(super) fn into_parts(self) -> (u64, Vec<PathBuf>) {
        (self.count.into_inner(), self.examples.into_inner().unwrap())
    }
}

fn error_path(error: &ignore::Error) -> Option<&Path> {
    match error {
        ignore::Error::WithPath { path, .. } => Some(path),
        ignore::Error::WithDepth { err, .. } => error_path(err),
        _ => None,
    }
}

struct Setup {
    mounts: Table,
    /// Called for each entry, on the thread that found it.
    seen: Box<dyn Fn(&Path) + Send + Sync>,
}

pub fn start(query: Query) -> Search {
    let setup = Setup {
        mounts: mounts(),
        seen: Box::new(|_| {}),
    };
    start_with(query, setup)
}

fn start_with(query: Query, setup: Setup) -> Search {
    // one slot: a slow reader gets fewer updates rather than a growing queue of lists
    let (tx, events) = mpsc::sync_channel(1);
    let cancel = Arc::new(AtomicBool::new(false));
    let (stop, to) = (cancel.clone(), tx.clone());
    let spawned = thread::Builder::new()
        .name("find-files".into())
        .spawn(move || run(query, setup, &stop, &to));
    if let Err(e) = spawned {
        let summary = Summary {
            error: Some(e.to_string()),
            ..Summary::default()
        };
        tx.try_send(Event::Done {
            results: Vec::new(),
            summary,
        })
        .ok();
    }
    Search { events, cancel }
}

/// Every entry below `start`, hidden and ignored ones too, without the mounts left out.
pub(super) fn walker(start: &Path, skipped: &[Skipped], cancel: &Arc<AtomicBool>) -> WalkParallel {
    walker_of(start, true, skipped, cancel)
}

pub(super) fn walker_of(start: &Path, hidden: bool, skipped: &[Skipped], cancel: &Arc<AtomicBool>) -> WalkParallel {
    let closed: HashSet<PathBuf> = skipped.iter().map(|s| s.path.clone()).collect();
    let stop = cancel.clone();
    WalkBuilder::new(start)
        .standard_filters(false)
        .follow_links(false)
        .threads(diskmap::Options::default().threads)
        // refused here, a mount point is never opened or asked about, so a dead server cannot stall the walk
        .filter_entry(move |e| {
            let left_out = !hidden && e.depth() > 0 && e.file_name().as_bytes().starts_with(b".");
            !stop.load(Ordering::Relaxed) && !left_out && !closed.contains(e.path())
        })
        .build_parallel()
}

fn run(mut query: Query, setup: Setup, cancel: &Arc<AtomicBool>, tx: &SyncSender<Event>) {
    lower_priority();
    query.start = resolved(&query.start);
    let shared = Shared::default();
    let skipped = skipped(&query.start, query.cross, &setup.mounts);
    let error = match fs::metadata(&query.start) {
        Ok(meta) if meta.is_dir() => None,
        Ok(_) => Some("Not a folder".to_string()),
        Err(e) => Some(e.to_string()),
    };
    if error.is_none() {
        walk(&query, &setup, &skipped, &shared, cancel, tx);
    }
    let looked = shared.looked();
    let best = shared.best.into_inner().unwrap();
    let (unreadable, examples) = shared.failures.into_parts();
    let summary = Summary {
        looked,
        unreadable,
        examples,
        skipped,
        limited: looked.found > best.heap.len() as u64,
        cancelled: cancel.load(Ordering::Relaxed),
        error,
    };
    tx.send(Event::Done {
        results: best.sorted(),
        summary,
    })
    .ok();
}

fn walk(
    query: &Query,
    setup: &Setup,
    skipped: &[Skipped],
    shared: &Shared,
    cancel: &Arc<AtomicBool>,
    tx: &SyncSender<Event>,
) {
    let pattern = pattern(&query.name).map(|p| CString::new(p.into_vec()).unwrap_or_default());
    let walker = walker_of(&query.start, query.hidden, skipped, cancel);
    let visit = |entry: Result<DirEntry, ignore::Error>| {
        if cancel.load(Ordering::Relaxed) {
            return WalkState::Quit;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                shared.failures.walk(&e, None);
                return WalkState::Continue;
            }
        };
        if entry.depth() == 0 {
            return WalkState::Continue;
        }
        (setup.seen)(entry.path());
        let Some(file_type) = entry.file_type() else {
            return WalkState::Continue;
        };
        let kind = if file_type.is_dir() {
            Some(EntryKind::Folder)
        } else if file_type.is_file() {
            Some(EntryKind::File)
        } else if file_type.is_symlink() {
            Some(EntryKind::Link)
        } else {
            None
        };
        let looked = match kind {
            Some(EntryKind::Folder) => &shared.folders,
            _ => &shared.files,
        };
        looked.fetch_add(1, Ordering::Relaxed);
        // the name and kind cost nothing; only what passes them is asked for its size and times
        if query.kind.is_some_and(|wanted| kind != Some(wanted))
            || pattern.as_ref().is_some_and(|p| !matches(p, entry.file_name()))
        {
            return WalkState::Continue;
        }
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(e) => {
                shared.failures.walk(&e, Some(entry.path()));
                return WalkState::Continue;
            }
        };
        if query.accepts(&meta) {
            shared.found.fetch_add(1, Ordering::Relaxed);
            let hit = Hit {
                size: meta.len(),
                modified: meta.modified().unwrap_or(UNIX_EPOCH),
                owner: meta.uid(),
                kind,
                path: entry.into_path(),
            };
            shared.best.lock().unwrap().offer(query, hit);
        }
        WalkState::Continue
    };
    thread::scope(|s| {
        let walking = s.spawn(|| walker.run(|| Box::new(&visit)));
        let mut sent = Instant::now();
        while !walking.is_finished() {
            thread::sleep(POLL);
            if sent.elapsed() < UPDATE {
                continue;
            }
            sent = Instant::now();
            let results = {
                let mut best = shared.best.lock().unwrap();
                std::mem::take(&mut best.changed).then(|| best.sorted())
            };
            let changed = results.is_some();
            let update = Event::Update {
                looked: shared.looked(),
                results,
            };
            if tx.try_send(update).is_err() && changed {
                shared.best.lock().unwrap().changed = true;
            }
        }
    });
}
