use std::borrow::Cow;
use std::collections::HashMap;
use std::iter::Peekable;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::vec;

use anyhow::Result;
use journal::Entry;
use journal::categories::{Categories, Category, INDEX_FIELDS, categorize, source};
use journal::findings::{Detector, FindingKind};
use journal::packages::{self, Manager, Transaction};
use journal::reader::{Access, Backend, Boot, Change, Fields, Filter, Journal, Seek};

use super::files::{self, FileRead, Files, HELD_MAX, Held};
use super::index::{Batch, Coverage, Index, Origin, Row};
use super::query::{Query, SearchSpec, Streamed};

const PUBLISH_EVERY: Duration = Duration::from_millis(100);
const CHECK_EVERY: u64 = 512;
const FOLLOW_WAIT: Duration = Duration::from_millis(250);
const FILES_WAIT: Duration = Duration::from_millis(500);
// Each round seeks through every journal file.
const SEARCH_FOLLOW_WAIT: Duration = Duration::from_secs(1);
/// The index keeps at most this many rows: the first pass keeps the newest, and following stops on reaching it, so
/// a huge journal or one followed for days cannot grow memory without bound.
pub const ROW_CAP: usize = 2_000_000;
const FIELD_LIMIT: usize = 2048;
const SEARCH_LIMIT: usize = 64 * 1024;
const HASH_BYTES: usize = 1024;
pub(super) const LOCATE_WINDOW: usize = 64;
pub(super) const UNIT_FIELDS: &[&str] = &[
    "_SYSTEMD_UNIT",
    "_SYSTEMD_USER_UNIT",
    "UNIT",
    "USER_UNIT",
    "COREDUMP_UNIT",
    "COREDUMP_USER_UNIT",
];
pub(super) const IDENTITY_FIELDS: &[&str] = &[
    "_TRANSPORT",
    "_SYSTEMD_USER_UNIT",
    "_SYSTEMD_UNIT",
    "SYSLOG_IDENTIFIER",
    "_COMM",
    "_PID",
    "MESSAGE",
];

/// What a scan covers: one span, plus filters the journal applies so less is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub span: Span,
    pub narrow: Narrow,
    pub files: Files,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Span {
    /// `to_us` of `None` runs to the end of the journal.
    Range { from_us: u64, to_us: Option<u64> },
    /// A boot by its `_BOOT_ID`.
    Boot(String),
}

/// The index holds only the entries it lets through and findings are incomplete, so changing it means a new scan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Narrow {
    pub units: Vec<String>,
    pub sources: Vec<String>,
    pub max_priority: Option<u8>,
}

impl Narrow {
    pub fn from_query(q: &Query) -> Narrow {
        Narrow {
            units: q.only.units.clone(),
            sources: q.only.sources.clone(),
            max_priority: q.only.max_priority,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.units.is_empty() && self.sources.is_empty() && self.max_priority.is_none_or(|p| p >= 6)
    }

    fn add_to(&self, mut f: Filter) -> Filter {
        if !self.units.is_empty() {
            let terms = self.units.iter().flat_map(|u| {
                let u = u.strip_suffix(".service").unwrap_or(u);
                UNIT_FIELDS
                    .iter()
                    .flat_map(move |&field| [(field, format!("{u}.service")), (field, u.to_string())])
            });
            f = f.any(terms);
        }
        if !self.sources.is_empty() {
            f = f.any(self.sources.iter().map(|s| ("SYSLOG_IDENTIFIER", s.clone())));
        }
        if let Some(p) = self.max_priority.filter(|p| *p < 6) {
            f = f.any((0..=p).map(|n| ("PRIORITY", n.to_string())));
        }
        f
    }
}

impl Scope {
    /// From `from_us` (microseconds since the epoch) to the end of the journal.
    pub fn since(from_us: u64) -> Scope {
        Scope {
            span: Span::Range { from_us, to_us: None },
            narrow: Narrow::default(),
            files: Files::default(),
        }
    }

    pub fn range(from_us: u64, to_us: u64) -> Scope {
        Scope {
            span: Span::Range {
                from_us,
                to_us: Some(to_us),
            },
            narrow: Narrow::default(),
            files: Files::default(),
        }
    }

    pub fn boot(id: &str) -> Scope {
        Scope {
            span: Span::Boot(id.to_string()),
            narrow: Narrow::default(),
            files: Files::default(),
        }
    }

    /// The running boot, the default scope.
    pub fn this_boot() -> Scope {
        Scope::boot(&current_boot_id())
    }

    pub fn narrowed(mut self, narrow: Narrow) -> Scope {
        self.narrow = narrow;
        self
    }

    pub fn with_files(mut self, files: Files) -> Scope {
        self.files = files;
        self
    }

    pub(super) fn filter(&self) -> Filter {
        let f = match &self.span {
            Span::Boot(id) => Filter::default().any([("_BOOT_ID", id.as_str())]),
            Span::Range { .. } => Filter::default(),
        };
        self.narrow.add_to(f)
    }
}

fn row_cap() -> usize {
    #[cfg(debug_assertions)]
    if let Some(n) = std::env::var("SYSMAN_DEV_LOGS_CAP").ok().and_then(|n| n.parse().ok()) {
        return n;
    }
    ROW_CAP
}

pub fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
}

pub fn current_boot_id() -> String {
    #[cfg(any(test, debug_assertions, feature = "test-support"))]
    if let Some(demo) = super::demo::get() {
        return demo.boot.clone();
    }
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map(|s| s.trim().replace('-', ""))
        .unwrap_or_default()
}

fn package_history(from_us: u64, cancel: &AtomicBool) -> Result<Vec<Transaction>> {
    #[cfg(any(test, debug_assertions, feature = "test-support"))]
    if let Some(demo) = super::demo::get() {
        return Ok(packages::read_history_in(
            &demo.dir,
            from_us,
            &jiff::tz::TimeZone::system(),
        ));
    }
    let nix_store = crate::changes::nix_store(cancel);
    packages::read_history(from_us, |r| super::ask_zypper(r, cancel), &nix_store)
}

/// Hash of the source and the first KiB of the message: what makes two entries "the same message".
pub fn row_hash(source: &str, message: &str) -> u64 {
    let mut end = message.len().min(HASH_BYTES);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in source.bytes().chain([0xff]).chain(message[..end].bytes()) {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

pub fn entry_hash(e: &Entry) -> u64 {
    row_hash(source(e), e.message())
}

fn pid(e: &Entry) -> u32 {
    e.get("_PID").and_then(|p| p.parse().ok()).unwrap_or(0)
}

fn boot_at(t_us: u64, boots: &[Boot]) -> &str {
    let boot = boots.iter().rev().find(|b| b.first_us <= t_us).or(boots.first());
    boot.map_or("", |b| b.id.as_str())
}

/// When the kernel started.
pub fn booted_us() -> u64 {
    let stat = std::fs::read_to_string("/proc/stat").unwrap_or_default();
    let secs = stat
        .lines()
        .find_map(|l| l.strip_prefix("btime ")?.trim().parse::<u64>().ok());
    secs.unwrap_or(0) * 1_000_000
}

pub(super) type Identity = (u64, u64, u32);

pub(super) fn identity(e: &Entry) -> Identity {
    (e.t_us, entry_hash(e), pid(e))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanState {
    Running,
    /// The scope is open-ended and the initial scan is over: new entries are appended as they arrive unless
    /// [`Scan::set_follow`] turned that off. The index is complete up to the last batch published.
    Following,
    /// Following stopped because the index reached [`Scan::row_cap`] rows; what is there stays usable.
    FollowCapped,
    Done,
    Cancelled,
    Failed(String),
}

impl ScanState {
    pub fn is_running(&self) -> bool {
        *self == ScanState::Running
    }

    /// The scan thread is still alive and may append rows.
    pub fn is_following(&self) -> bool {
        *self == ScanState::Following
    }
}

/// Where following stands in the journal by time and identity, so that after the journal files change, a re-seek
/// to the last timestamp skips the entries already read and keeps the rest.
#[derive(Default)]
struct Resume {
    t_us: u64,
    seen: Vec<u64>,
    skip: Option<Vec<u64>>,
}

impl Resume {
    fn note(&mut self, e: &Entry, hash: u64) {
        if e.t_us != self.t_us {
            self.t_us = e.t_us;
            self.seen.clear();
        }
        self.seen.push(hash);
    }

    fn reseek_point(&mut self) -> u64 {
        self.skip = Some(self.seen.clone());
        self.t_us
    }

    /// Whether `e`, read after a re-seek, is not one already noted: entries at the last timestamp are matched
    /// one for one by hash, so identical messages written in the same microsecond each count.
    fn is_new(&mut self, e: &Entry, hash: u64) -> bool {
        let Some(skip) = &mut self.skip else {
            return true;
        };
        if e.t_us > self.t_us {
            self.skip = None;
            return true;
        }
        match skip.iter().position(|h| *h == hash) {
            Some(i) => {
                skip.swap_remove(i);
                false
            }
            None => e.t_us == self.t_us,
        }
    }
}

/// Turns entries into rows, interning strings; its output is published to the shared index in batches.
pub(super) struct Builder {
    names: HashMap<String, u32>,
    origins: HashMap<Origin, u32>,
    boots: HashMap<String, u16>,
    out: Batch,
    published: usize,
    transactions: usize,
    held: usize,
}

impl Default for Builder {
    fn default() -> Self {
        Builder {
            names: HashMap::from([(String::new(), 0)]),
            origins: HashMap::from([(Origin::NONE, 0)]),
            boots: HashMap::new(),
            out: Batch {
                names: vec![Box::default()],
                origins: vec![Origin::NONE],
                ..Batch::default()
            },
            published: 0,
            transactions: 0,
            held: 0,
        }
    }
}

impl Builder {
    fn resume(index: &Index) -> Builder {
        Builder {
            names: index.names().iter().map(|n| n.to_string()).zip(0..).collect(),
            origins: index.origins().iter().copied().zip(0..).collect(),
            boots: index.boot_ids().iter().cloned().zip(0..).collect(),
            out: Batch::default(),
            published: index.dropped() + index.len(),
            transactions: index.transactions().len(),
            held: index.all_held().len(),
        }
    }

    fn intern(&mut self, s: &str) -> u32 {
        if let Some(id) = self.names.get(s) {
            return *id;
        }
        let id = self.names.len() as u32;
        self.names.insert(s.to_string(), id);
        self.out.names.push(s.into());
        id
    }

    fn boot(&mut self, id: &str) -> u16 {
        if let Some(o) = self.boots.get(id) {
            return *o;
        }
        let o = self.boots.len() as u16;
        self.boots.insert(id.to_string(), o);
        self.out.boot_ids.push(id.to_string());
        o
    }

    fn origin(&mut self, e: &Entry) -> u32 {
        let origin = Origin::read(e, |name| self.intern(name));
        if let Some(id) = self.origins.get(&origin) {
            return *id;
        }
        let id = self.origins.len() as u32;
        self.origins.insert(origin, id);
        self.out.origins.push(origin);
        id
    }

    fn next_id(&self) -> usize {
        self.published + self.out.rows.len()
    }

    pub(super) fn add_entry(&mut self, e: &Entry) {
        self.add_hashed(e, entry_hash(e));
    }

    fn add_hashed(&mut self, e: &Entry, hash: u64) {
        let row = Row {
            t_us: e.t_us,
            hash,
            source: self.intern(source(e)),
            extra: self.intern(e.get("SYSLOG_IDENTIFIER").unwrap_or_default()),
            origin: self.origin(e),
            pid: pid(e),
            categories: categorize(e),
            boot: self.boot(e.get("_BOOT_ID").unwrap_or_default()),
            priority: e.priority(),
            package: false,
            file: false,
        };
        self.out.rows.push(row);
    }

    fn add_beside(
        &mut self,
        to_us: u64,
        held: &mut Peekable<vec::IntoIter<Held>>,
        packages: &mut Peekable<vec::IntoIter<Transaction>>,
        boots: &[Boot],
    ) {
        loop {
            let next = held.peek().map_or(u64::MAX, Held::t_us);
            if let Some(t) = packages.next_if(|t| t.start_us <= to_us.min(next)) {
                self.add_package(t, boots);
            } else if let Some(h) = held.next_if(|_| next <= to_us) {
                self.add_held(h, boots);
            } else {
                return;
            }
        }
    }

    fn add_held(&mut self, held: Held, boots: &[Boot]) {
        let e = held.entry();
        let row = Row {
            t_us: e.t_us,
            hash: entry_hash(&e),
            source: self.intern(source(&e)),
            extra: self.held as u32,
            origin: self.origin(&e),
            pid: pid(&e),
            categories: categorize(&e),
            boot: self.boot(boot_at(e.t_us, boots)),
            priority: e.priority(),
            package: false,
            file: true,
        };
        self.held += 1;
        self.out.rows.push(row);
        self.out.held.push(held);
    }

    fn add_package(&mut self, t: Transaction, boots: &[Boot]) {
        let mut categories = Categories::default();
        categories.insert(Category::Packages);
        let manager = match t.manager {
            Manager::Pacman => "pacman",
            Manager::Dpkg => "dpkg",
            Manager::Apt => "apt",
            Manager::Dnf => "dnf",
            Manager::Zypp => "zypper",
            Manager::Nix => "nix",
        };
        let row = Row {
            t_us: t.start_us,
            hash: self.transactions as u64,
            source: self.intern(manager),
            extra: self.transactions as u32,
            origin: 0,
            pid: 0,
            categories,
            boot: self.boot(boot_at(t.start_us, boots)),
            priority: 6,
            package: true,
            file: false,
        };
        self.transactions += 1;
        self.out.rows.push(row);
        self.out.transactions.push(t);
    }

    pub(super) fn take(&mut self) -> Batch {
        self.published += self.out.rows.len();
        std::mem::take(&mut self.out)
    }
}

/// A running or finished scan: the index it fills, its progress and its cancel flag. Read the index at any time;
/// it grows in batches about every 100 ms while [`Scan::state`] is `Running`.
pub struct Scan {
    scope: Scope,
    index: RwLock<Index>,
    entries: AtomicU64,
    at_us: AtomicU64,
    cancel: AtomicBool,
    state: Mutex<ScanState>,
    backend: Mutex<Option<Backend>>,
    follow: AtomicBool,
    hidden: AtomicBool,
    files: Mutex<Vec<FileRead>>,
    started: Instant,
    elapsed_ms: AtomicU64,
    cap: usize,
}

impl Scan {
    /// Starts a scan of `scope` on its own thread.
    pub fn start(scope: Scope) -> Arc<Scan> {
        let scan = Arc::new(Scan {
            scope,
            index: RwLock::default(),
            entries: AtomicU64::new(0),
            at_us: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            state: Mutex::new(ScanState::Running),
            backend: Mutex::new(None),
            follow: AtomicBool::new(true),
            hidden: AtomicBool::new(false),
            files: Mutex::default(),
            started: Instant::now(),
            elapsed_ms: AtomicU64::new(0),
            cap: row_cap(),
        });
        #[cfg(any(test, feature = "test-support"))]
        if fake::take(&scan) {
            return scan;
        }
        let worker = scan.clone();
        let spawned = thread::Builder::new().name("logs-scan".into()).spawn(move || {
            let result = worker.run();
            if worker.elapsed_ms.load(Ordering::Relaxed) == 0 {
                worker
                    .elapsed_ms
                    .store(worker.started.elapsed().as_millis() as u64, Ordering::Relaxed);
            }
            let state = match result {
                Err(e) => ScanState::Failed(format!("{e:#}")),
                Ok(_) if worker.cancelled() => ScanState::Cancelled,
                Ok(end) => end,
            };
            *worker.state.lock().unwrap() = state;
        });
        if let Err(e) = spawned {
            *scan.state.lock().unwrap() = ScanState::Failed(e.to_string());
        }
        scan
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// The index so far. Hold the guard only while computing, not across frames: the scan thread waits on it to
    /// publish.
    pub fn index(&self) -> RwLockReadGuard<'_, Index> {
        self.index.read().unwrap()
    }

    pub fn state(&self) -> ScanState {
        self.state.lock().unwrap().clone()
    }

    /// Journal entries read so far (package rows not counted), which may be ahead of the published rows by up to
    /// one batch.
    pub fn entries_read(&self) -> u64 {
        self.entries.load(Ordering::Relaxed)
    }

    /// Timestamp of the entry read last; 0 before the first.
    pub fn position_us(&self) -> u64 {
        self.at_us.load(Ordering::Relaxed)
    }

    /// Wall time the scan took once it ended, or reached the present and began following; 0 while running.
    pub fn elapsed(&self) -> Duration {
        Duration::from_millis(self.elapsed_ms.load(Ordering::Relaxed))
    }

    /// The reader in use once the scan has opened it.
    pub fn backend(&self) -> Option<Backend> {
        *self.backend.lock().unwrap()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Whether new journal entries are appended once the scan reaches the present; on by default. Turning it off
    /// pauses appending within about 250 ms; turning it on again reads what arrived meanwhile. It has no effect
    /// on a scope that ends in the past.
    pub fn set_follow(&self, on: bool) {
        self.follow.store(on, Ordering::Relaxed);
    }

    pub fn set_hidden(&self, hidden: bool) {
        self.hidden.store(hidden, Ordering::Relaxed);
    }

    pub fn files(&self) -> Vec<FileRead> {
        self.files.lock().unwrap().clone()
    }

    /// The most rows the index keeps; [`ROW_CAP`] unless `SYSMAN_DEV_LOGS_CAP` lowers it.
    pub fn row_cap(&self) -> usize {
        self.cap
    }

    pub fn follow(&self) -> bool {
        self.follow.load(Ordering::Relaxed)
    }

    fn follows(&self, current: &str) -> bool {
        match &self.scope.span {
            Span::Range { to_us, .. } => to_us.is_none(),
            Span::Boot(id) => id == current,
        }
    }

    fn follow_loop(
        &self,
        mut j: Option<Journal>,
        mut readers: Vec<files::Reader>,
        boots: &[Boot],
        mut b: Builder,
        mut resume: Resume,
        mut n: u64,
    ) -> Result<ScanState> {
        let mut last = Instant::now();
        let mut looked = Instant::now();
        loop {
            if self.cancelled() {
                return Ok(ScanState::Cancelled);
            }
            if !self.follow() {
                thread::sleep(FOLLOW_WAIT);
                continue;
            }
            match &mut j {
                Some(j) => {
                    if j.wait(FOLLOW_WAIT)? == Change::FilesChanged {
                        j.seek(Seek::Realtime(resume.reseek_point()))?;
                    }
                }
                None => thread::sleep(FOLLOW_WAIT),
            }
            if !readers.is_empty() && looked.elapsed() >= FILES_WAIT && !self.hidden.load(Ordering::Relaxed) {
                for held in files::newer(&mut readers, &mut self.files.lock().unwrap()) {
                    self.at_us.fetch_max(held.t_us(), Ordering::Relaxed);
                    b.add_held(held, boots);
                }
                looked = Instant::now();
            }
            while let Some(j) = &mut j
                && let Some(e) = j.next(Fields::Only(INDEX_FIELDS))?
            {
                let hash = entry_hash(&e);
                if resume.is_new(&e, hash) {
                    resume.note(&e, hash);
                    b.add_hashed(&e, hash);
                    n += 1;
                }
                if n.is_multiple_of(CHECK_EVERY) && last.elapsed() >= PUBLISH_EVERY {
                    self.entries.store(n, Ordering::Relaxed);
                    self.at_us.store(e.t_us, Ordering::Relaxed);
                    self.publish(&mut b);
                    last = Instant::now();
                }
                if self.cancelled() || !self.follow() {
                    break;
                }
            }
            self.entries.store(n, Ordering::Relaxed);
            self.at_us.fetch_max(resume.t_us, Ordering::Relaxed);
            self.publish(&mut b);
            last = Instant::now();
            let index = self.index();
            if index.len() >= self.cap || index.held_bytes() >= HELD_MAX {
                return Ok(ScanState::FollowCapped);
            }
        }
    }

    fn publish(&self, b: &mut Builder) {
        let batch = b.take();
        let mut index = self.index.write().unwrap();
        if index.append(batch) {
            index.forget_unused();
            *b = Builder::resume(&index);
        }
    }

    fn open(&self, filter: &Filter, field_limit: usize) -> Result<Journal> {
        let mut j = super::open_journal()?;
        j.set_filter(filter)?;
        j.set_data_threshold(field_limit)?;
        Ok(j)
    }

    fn start_point(&self) -> Seek {
        match &self.scope.span {
            Span::Range { from_us, .. } if *from_us > 0 => Seek::Realtime(*from_us),
            _ => Seek::Head,
        }
    }

    fn upper_bound(&self) -> Option<u64> {
        match self.scope.span {
            Span::Range { to_us, .. } => to_us,
            Span::Boot(_) => None,
        }
    }

    fn run(&self) -> Result<ScanState> {
        let journal = self.scope.files.journal;
        let mut j = match self.open(&self.scope.filter(), FIELD_LIMIT) {
            Err(e) if journal => return Err(e),
            j => j.ok(),
        };
        // A journalctl too old to list boots costs the boot timeline, not the whole scan.
        let boots = j.as_mut().and_then(|j| j.boots().ok()).unwrap_or_default();
        j.take_if(|_| !journal);
        *self.backend.lock().unwrap() = j.as_ref().map(Journal::backend);
        let current = current_boot_id();
        let own_only = super::access() == Access::OwnOnly;
        let (pkg_from, pkg_to, mut coverage) = self.bounds(&boots, &current);
        coverage.own_only = own_only;
        {
            let mut index = self.index.write().unwrap();
            index.begin(boots.clone(), current.clone(), coverage);
            index.set_cap(Some(self.cap));
        }
        let (held, readers, reads) = files::read(&self.scope.files, (pkg_from, pkg_to), || self.cancelled());
        *self.files.lock().unwrap() = reads;
        let mut held = held.into_iter().peekable();
        let mut packages = if self.scope.narrow.is_empty() && journal {
            let mut t = package_history(pkg_from, &self.cancel).unwrap_or_default();
            t.retain(|t| t.start_us >= pkg_from && t.start_us <= pkg_to);
            t
        } else {
            vec![]
        }
        .into_iter()
        .peekable();

        if let Some(j) = &mut j {
            j.seek(self.start_point())?;
        }
        let to = self.upper_bound();
        let mut b = Builder::default();
        let mut detector = Detector::new();
        let mut resume = Resume::default();
        let mut last = Instant::now();
        let mut n = 0u64;
        while let Some(j) = &mut j
            && let Some(e) = j.next(Fields::Only(INDEX_FIELDS))?
        {
            if self.cancelled() || to.is_some_and(|t| e.t_us > t) {
                break;
            }
            b.add_beside(e.t_us, &mut held, &mut packages, &boots);
            detector.push(b.next_id(), &e);
            let hash = entry_hash(&e);
            resume.note(&e, hash);
            b.add_hashed(&e, hash);
            n += 1;
            if n.is_multiple_of(CHECK_EVERY) {
                self.entries.store(n, Ordering::Relaxed);
                self.at_us.store(e.t_us, Ordering::Relaxed);
                if last.elapsed() >= PUBLISH_EVERY {
                    self.publish(&mut b);
                    last = Instant::now();
                }
            }
        }
        self.entries.store(n, Ordering::Relaxed);
        if self.cancelled() {
            return Ok(ScanState::Cancelled);
        }
        b.add_beside(u64::MAX, &mut held, &mut packages, &boots);
        self.publish(&mut b);
        let dropped = {
            let mut index = self.index.write().unwrap();
            index.set_cap(None);
            if index.dropped() > 0 {
                index.forget_unused();
                b = Builder::resume(&index);
            }
            index.dropped()
        };
        let mut findings = detector.finish(Some(&current));
        if dropped > 0 {
            findings.retain_mut(|f| {
                f.entries.retain(|&i| i >= dropped);
                f.entries.iter_mut().for_each(|i| *i -= dropped);
                !f.entries.is_empty()
            });
        }
        if own_only {
            findings.retain(|f| f.kind != FindingKind::BootWithoutShutdown);
        }
        if let Some(to) = to {
            findings.retain(|f| {
                f.kind != FindingKind::BootWithoutShutdown
                    || boots.iter().find(|b| b.id == f.boot_id).is_none_or(|b| b.last_us <= to)
            });
        }
        self.index.write().unwrap().set_findings(findings);
        if to.is_none() && self.follows(&current) {
            self.elapsed_ms
                .store(self.started.elapsed().as_millis() as u64, Ordering::Relaxed);
            *self.state.lock().unwrap() = ScanState::Following;
            return self.follow_loop(j, readers, &boots, b, resume, n);
        }
        Ok(ScanState::Done)
    }

    fn bounds(&self, boots: &[Boot], current: &str) -> (u64, u64, Coverage) {
        let unfiltered = self.scope.narrow.is_empty() && self.scope.files.journal;
        let (from_us, to_us) = match &self.scope.span {
            Span::Range { from_us, to_us } => (*from_us, to_us.unwrap_or(u64::MAX)),
            Span::Boot(id) => match boots.iter().find(|b| b.id == *id) {
                Some(b) if b.id == current => (b.first_us, u64::MAX),
                Some(b) => (b.first_us, b.last_us),
                None if id == current => (booted_us(), u64::MAX),
                None => (0, 0),
            },
        };
        (
            from_us,
            to_us,
            Coverage {
                from_us,
                to_us,
                unfiltered,
                own_only: false,
            },
        )
    }
}

pub(super) enum Locate {
    Found(usize),
    Missing,
    NeedMore,
}

// Rows older than the entry are free to pass: the journal may have deleted any number of theirs since the scan.
pub(super) fn locate(rows: &[Row], from: usize, window: usize, entry: Identity) -> Locate {
    let mut seen = 0;
    for (i, r) in rows.iter().enumerate().skip(from) {
        if !r.in_journal() {
            continue;
        }
        if (r.t_us, r.hash, r.pid) == entry {
            return Locate::Found(i);
        }
        seen += usize::from(r.t_us >= entry.0);
        if seen >= window {
            return Locate::Missing;
        }
    }
    Locate::NeedMore
}

pub struct Search {
    hits: RwLock<Vec<u32>>,
    rows_done: AtomicU64,
    cancel: AtomicBool,
    state: Mutex<ScanState>,
}

impl Search {
    /// Starts streaming for `spec` over `scan`'s scope.
    pub fn start(scan: Arc<Scan>, spec: SearchSpec) -> Arc<Search> {
        let search = Arc::new(Search {
            hits: RwLock::default(),
            rows_done: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            state: Mutex::new(ScanState::Running),
        });
        let worker = search.clone();
        #[cfg(any(test, feature = "test-support"))]
        let ready = fake::is_ready(&scan);
        let spawned = thread::Builder::new().name("logs-search".into()).spawn(move || {
            let result = worker.run(&scan, &spec);
            let state = match result {
                Err(e) => ScanState::Failed(format!("{e:#}")),
                Ok(end) => end,
            };
            *worker.state.lock().unwrap() = state;
        });
        #[cfg(any(test, feature = "test-support"))]
        if let Ok(worker) = spawned.as_ref()
            && ready
        {
            fake::wait_for(&search, worker);
        }
        if let Err(e) = spawned {
            *search.state.lock().unwrap() = ScanState::Failed(e.to_string());
        }
        search
    }

    /// Matching row ids so far, ascending; pass to the index queries as `hits`.
    pub fn hits(&self) -> RwLockReadGuard<'_, Vec<u32>> {
        self.hits.read().unwrap()
    }

    /// Index rows the search has got through.
    pub fn rows_done(&self) -> u64 {
        self.rows_done.load(Ordering::Relaxed)
    }

    pub fn state(&self) -> ScanState {
        self.state.lock().unwrap().clone()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn run(&self, scan: &Scan, spec: &SearchSpec) -> Result<ScanState> {
        let filter = spec.add_to(scan.scope.filter());
        let mut j = match scan.scope.files.journal {
            true => Some(scan.open(&filter, SEARCH_LIMIT)?),
            false => None,
        };
        let fields = spec.reads();
        let window = spec.window();
        let mut c = Cursor {
            base: scan.index().dropped(),
            ..Cursor::default()
        };
        let first = scan.index().rows().first().filter(|_| c.base > 0).map(|r| r.t_us);
        if let Some(j) = &mut j {
            j.seek(first.map_or_else(|| scan.start_point(), Seek::Realtime))?;
        }
        let to = scan.upper_bound();
        let mut last = Instant::now();
        let mut n = 0u64;
        while let Some(j) = &mut j
            && let Some(e) = j.next(Fields::Only(&fields))?
        {
            if self.cancelled() || to.is_some_and(|t| e.t_us > t) {
                break;
            }
            let entry = identity(&e);
            c.from = c.at;
            loop {
                // asked before the index is read: a scan that has ended by then has published every row
                let finished = !scan.state().is_running();
                {
                    let index = scan.index();
                    self.keep_up(&index, &mut c);
                    // dropped already, which without a window only a walk over every row would show
                    let gone = c.base > 0 && index.rows().first().is_some_and(|r| e.t_us < r.t_us);
                    if gone && window == usize::MAX {
                        break;
                    }
                    match locate(index.rows(), c.from, window, entry) {
                        Locate::Found(i) => {
                            c.at = i + 1;
                            if spec.matches(&e) {
                                c.pending.push(i as u32);
                            }
                            break;
                        }
                        Locate::Missing => break,
                        Locate::NeedMore if finished || self.cancelled() => break,
                        Locate::NeedMore if window == usize::MAX => c.from = index.len(),
                        Locate::NeedMore => {}
                    }
                }
                self.flush(&mut c.pending, c.at);
                thread::sleep(Duration::from_millis(20));
            }
            n += 1;
            if n.is_multiple_of(CHECK_EVERY) && last.elapsed() >= PUBLISH_EVERY {
                self.flush(&mut c.pending, c.at);
                last = Instant::now();
            }
            if !scan.state().is_running() && c.at >= scan.index().len() {
                break;
            }
        }
        while scan.state().is_running() && !self.cancelled() {
            thread::sleep(Duration::from_millis(20));
        }
        if self.cancelled() {
            return Ok(ScanState::Cancelled);
        }
        let in_files_to = {
            let index = scan.index();
            self.keep_up(&index, &mut c);
            let packages = (0..).zip(index.rows()).filter(|(_, r)| r.package);
            c.pending.extend(
                packages
                    .filter(|(_, r)| index.transaction(r).is_some_and(|t| spec.matches_package(t)))
                    .map(|(i, _)| i),
            );
            c.pending.extend(spec.in_files(&index, 0..index.len()));
            index.len()
        };
        self.flush(&mut c.pending, c.at);
        self.hits.write().unwrap().sort_unstable();
        if !scan.state().is_following() {
            self.rows_done.store(scan.index().len() as u64, Ordering::Relaxed);
            return Ok(ScanState::Done);
        }
        self.follow(scan, spec, j, &fields, c.at, in_files_to)
    }

    fn follow(
        &self,
        scan: &Scan,
        spec: &SearchSpec,
        mut j: Option<Journal>,
        fields: &[&str],
        mut done: usize,
        mut in_files_to: usize,
    ) -> Result<ScanState> {
        loop {
            // asked before the index is read, so rows published before following ended are not left out
            let live = scan.state().is_following();
            let target = scan.index().len();
            if target > done {
                let mut in_files = spec.in_files(&scan.index(), in_files_to..target);
                in_files_to = target;
                if !in_files.is_empty() {
                    self.hits.write().unwrap().append(&mut in_files);
                }
                match &mut j {
                    Some(j) => self.catch_up(scan, spec, j, fields, done..target)?,
                    None => self.rows_done.store(target as u64, Ordering::Relaxed),
                }
                done = target;
            }
            if self.cancelled() {
                return Ok(ScanState::Cancelled);
            }
            if !live {
                return Ok(ScanState::Done);
            }
            *self.state.lock().unwrap() = ScanState::Following;
            thread::sleep(SEARCH_FOLLOW_WAIT);
        }
    }

    fn catch_up(
        &self,
        scan: &Scan,
        spec: &SearchSpec,
        j: &mut Journal,
        fields: &[&str],
        new: Range<usize>,
    ) -> Result<()> {
        let (t_us, mut at) = {
            let index = scan.index();
            let rows = index.rows();
            let Some(first) = new.clone().find(|&i| rows[i].in_journal()) else {
                return Ok(());
            };
            let t_us = rows[first].t_us;
            (
                t_us,
                first - rows[..first].iter().rev().take_while(|r| r.t_us == t_us).count(),
            )
        };
        // journalctl starts anew at every seek; libsystemd has to be told to look for new files
        if j.backend() == Backend::Libsystemd {
            j.wait(Duration::ZERO)?;
        }
        j.seek(Seek::Realtime(t_us))?;
        let mut pending = vec![];
        while at < new.end
            && !self.cancelled()
            && let Some(e) = j.next(Fields::Only(fields))?
        {
            let index = scan.index();
            if let Locate::Found(i) = locate(&index.rows()[..new.end], at, spec.window(), identity(&e)) {
                at = i + 1;
                if i >= new.start && spec.matches(&e) {
                    pending.push(i as u32);
                }
            }
        }
        if !pending.is_empty() {
            let mut hits = self.hits.write().unwrap();
            hits.append(&mut pending);
            // package rows further on are in there already
            hits.sort_unstable();
        }
        self.rows_done.store(new.end as u64, Ordering::Relaxed);
        Ok(())
    }

    fn keep_up(&self, index: &Index, c: &mut Cursor) {
        let shift = index.dropped() - c.base;
        if shift == 0 {
            return;
        }
        c.at = c.at.saturating_sub(shift);
        c.from = c.from.saturating_sub(shift);
        for hits in [&mut c.pending, &mut *self.hits.write().unwrap()] {
            hits.retain(|&i| i as usize >= shift);
            hits.iter_mut().for_each(|i| *i -= shift as u32);
        }
        c.base = index.dropped();
    }

    fn flush(&self, pending: &mut Vec<u32>, done: usize) {
        self.hits.write().unwrap().append(pending);
        self.rows_done.store(done as u64, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Cursor {
    base: usize,
    at: usize,
    from: usize,
    pending: Vec<u32>,
}

impl SearchSpec {
    fn add_to(&self, mut f: Filter) -> Filter {
        let mut names: Vec<&str> = self.only.fields.iter().map(|(n, _)| n.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        for name in names {
            f = f.any(self.only.fields.iter().filter(|(n, _)| n == name).cloned());
        }
        f
    }

    fn reads(&self) -> Vec<&str> {
        let mut fields: Vec<&str> = IDENTITY_FIELDS.to_vec();
        fields.extend(self.not.fields.iter().map(|(n, _)| n.as_str()));
        fields.sort_unstable();
        fields.dedup();
        fields
    }

    // The journal leaves out entries without the wanted fields, so the next one's row can be anywhere.
    fn window(&self) -> usize {
        if self.only.fields.is_empty() {
            LOCATE_WINDOW
        } else {
            usize::MAX
        }
    }

    /// `only.fields` is not checked: the journal's filter did.
    pub fn matches(&self, e: &Entry) -> bool {
        let message = as_shown(e.message());
        self.only.all_in(&message)
            && !self.not.any_in(&message)
            && !self.not.fields.iter().any(|(f, v)| e.get(f) == Some(v))
    }

    fn in_files(&self, index: &Index, rows: Range<usize>) -> Vec<u32> {
        let held = |i: &usize| index.held(&index.rows()[*i]).is_some_and(|h| self.matches_held(h));
        rows.filter(held).map(|i| i as u32).collect()
    }

    fn matches_held(&self, h: &Held) -> bool {
        let same = |name: &str, value: &str| h.get(name) == Some(value);
        // values of one field are alternatives, as in the journal's filter
        let has = |name: &str| self.only.fields.iter().any(|(n, v)| n == name && same(n, v));
        let message = as_shown(h.message());
        self.only.all_in(&message)
            && !self.not.any_in(&message)
            && self.only.fields.iter().all(|(n, _)| has(n))
            && !self.not.fields.iter().any(|(n, v)| same(n, v))
    }

    fn matches_package(&self, t: &Transaction) -> bool {
        let names: Vec<&str> = t.changes.iter().map(|c| c.name.as_str()).collect();
        let names = names.join(" ");
        self.only.fields.is_empty() && self.only.all_in(&names) && !self.not.any_in(&names)
    }
}

/// The text the list shows, so that what is read there is found.
fn as_shown(message: &str) -> Cow<'_, str> {
    match message.contains('\u{1b}') {
        true => super::plain(message).into(),
        false => message.into(),
    }
}

impl Streamed {
    fn all_in(&self, message: &str) -> bool {
        self.terms.iter().all(|t| contains(message, t)) && self.patterns.iter().all(|p| p.matches(message))
    }

    fn any_in(&self, message: &str) -> bool {
        self.terms.iter().any(|t| contains(message, t)) || self.patterns.iter().any(|p| p.matches(message))
    }
}

fn contains(message: &str, term: &str) -> bool {
    if term.is_ascii() {
        contains_ascii_nocase(message, term)
    } else {
        message.to_lowercase().contains(term)
    }
}

fn contains_ascii_nocase(haystack: &str, lower_needle: &str) -> bool {
    let (h, n) = (haystack.as_bytes(), lower_needle.as_bytes());
    n.is_empty() || (h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n)))
}

#[cfg(any(test, feature = "test-support"))]
pub mod fake {
    use std::cell::RefCell;
    use std::sync::Weak;

    pub use super::super::index::tests::entry;
    use super::*;

    #[derive(Default)]
    struct Fake {
        entries: Vec<Entry>,
        held: bool,
        scans: Vec<Weak<Scan>>,
    }

    thread_local! {
        static FAKE: RefCell<Option<Fake>> = const { RefCell::new(None) };
    }

    pub fn install(entries: Vec<Entry>) {
        FAKE.set(Some(Fake {
            entries,
            ..Default::default()
        }));
    }

    pub fn installed() -> bool {
        FAKE.with_borrow(Option::is_some)
    }

    pub fn hold(held: bool) {
        with(|f| f.held = held);
    }

    pub fn scans() -> Vec<Weak<Scan>> {
        with(|f| f.scans.clone())
    }

    fn with<R>(f: impl FnOnce(&mut Fake) -> R) -> R {
        FAKE.with_borrow_mut(|fake| f(fake.as_mut().expect("installed")))
    }

    pub(super) fn take(scan: &Arc<Scan>) -> bool {
        if !installed() {
            return false;
        }
        if !with(|f| {
            f.scans.push(Arc::downgrade(scan));
            f.held
        }) {
            finish(scan);
        }
        true
    }

    /// Whether a search over it can end: made up, and read to its end from files alone.
    pub(super) fn is_ready(scan: &Scan) -> bool {
        installed() && !scan.scope.files.journal && !scan.state().is_running()
    }

    /// The clock of a test does not wait for other threads, so the answer is there before it goes on.
    pub(super) fn wait_for(search: &Search, worker: &thread::JoinHandle<()>) {
        while search.state().is_running() && !worker.is_finished() {
            thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn add(scan: &Scan, entries: &[Entry]) {
        let mut b = Builder::resume(&scan.index());
        entries.iter().for_each(|e| b.add_entry(e));
        scan.publish(&mut b);
    }

    pub fn finish(scan: &Scan) {
        let from = match scan.scope.span {
            Span::Range { from_us, .. } => from_us,
            Span::Boot(_) => 0,
        };
        let entries = with(|f| f.entries.clone());
        let mut b = Builder::default();
        let mut detector = Detector::new();
        let to = scan.upper_bound().unwrap_or(u64::MAX);
        let (held, _, reads) = files::read(&scan.scope.files, (from, to), || false);
        *scan.files.lock().unwrap() = reads;
        let (mut held, mut packages) = (held.into_iter().peekable(), vec![].into_iter().peekable());
        let journal = scan.scope.files.journal;
        for e in entries.iter().filter(|e| journal && (from..=to).contains(&e.t_us)) {
            b.add_beside(e.t_us, &mut held, &mut packages, &[]);
            detector.push(b.next_id(), e);
            b.add_entry(e);
        }
        b.add_beside(u64::MAX, &mut held, &mut packages, &[]);
        if matches!(scan.scope.span, Span::Range { .. }) {
            let (.., coverage) = scan.bounds(&[], "");
            scan.index.write().unwrap().begin(vec![], String::new(), coverage);
        }
        scan.publish(&mut b);
        scan.index.write().unwrap().set_findings(detector.finish(None));
        let follows = scan.follows(&current_boot_id());
        *scan.state.lock().unwrap() = if follows { ScanState::Following } else { ScanState::Done };
    }
}

#[cfg(test)]
mod tests {
    use super::super::index::tests::{entry, kernel};
    use super::*;

    fn spec(text: &str) -> SearchSpec {
        let q = Query::parse(text, 0, &jiff::tz::TimeZone::UTC);
        assert_eq!(q.problems, []);
        q.search().unwrap()
    }

    #[test]
    fn free_text_matches_every_term_ignoring_case() {
        let e = kernel(1, 6, "Disk Error on /dev/sda");
        assert!(spec("disk error").matches(&e));
        assert!(!spec("disk warning").matches(&e));
        assert!(
            spec("\u{e9}t\u{e9}").matches(&kernel(1, 6, "\u{c9}T\u{c9} started")),
            "non-ASCII too"
        );
    }

    #[test]
    fn any_excluded_term_pattern_or_field_hides_an_entry_and_a_missing_one_does_not() {
        let e = entry(1, 6, "x", "Disk Error 42", &[("_UID", "1000")]);
        for (text, shown) in [
            ("-disk", false),
            ("-disk -tape", false),
            ("-tape", true),
            ("error -disk", false),
            ("error -tape", true),
            ("-/error/", true),
            ("-/error/i", false),
            (r"/Error \d+$/ -tape", true),
            ("-_UID=1000", false),
            ("-_UID=100", true),
            ("-_GID=1000", true),
        ] {
            assert_eq!(spec(text).matches(&e), shown, "{text}");
        }
        assert!(
            spec("-disk -_UID=1000").matches(&kernel(1, 6, "m")),
            "the kernel has no uid"
        );
        assert!(spec("-disk").matches(&Entry::default()));
    }

    #[test]
    fn fields_an_entry_must_have_go_to_the_journal_and_excluded_ones_are_read() {
        let s = spec("_UID=0 _UID=1000 _TRANSPORT=kernel -_GID=5 -MESSAGE=x");
        let f = s.add_to(Scope::boot("abc").filter());
        assert_eq!(f.0.len(), 3, "the boot, and one group for each field");
        assert_eq!(f.0[1], [("_TRANSPORT".to_string(), "kernel".to_string())]);
        assert_eq!(f.0[2].len(), 2, "one field's values are alternatives");
        assert!(s.reads().contains(&"_GID"));
        assert_eq!(s.reads().iter().filter(|f| **f == "MESSAGE").count(), 1);
    }

    #[test]
    fn a_package_is_searched_by_its_names_and_has_no_fields() {
        let log = "[2026-10-15T10:00:00+0000] [ALPM] transaction started\n\
                   [2026-10-15T10:00:01+0000] [ALPM] upgraded firefox (1-1 -> 2-1)\n\
                   [2026-10-15T10:00:02+0000] [ALPM] transaction completed\n";
        let t = &packages::parse_pacman(log)[0];
        assert!(spec("FireFox").matches_package(t) && !spec("mesa").matches_package(t));
        assert!(!spec("-firefox").matches_package(t) && spec("-mesa").matches_package(t));
        assert!(!spec("_UID=0").matches_package(t) && spec("-_UID=0").matches_package(t));
    }

    fn rows_of(entries: &[Entry]) -> Vec<Row> {
        let mut b = Builder::default();
        entries.iter().for_each(|e| b.add_entry(e));
        b.take().rows
    }

    #[test]
    fn entries_read_from_a_log_file_are_indexed_beside_the_journals() {
        use journal::files::{FileLog, Options, Places, sources};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shop.log");
        std::fs::write(&path, "2026-12-30T10:00:00Z [812] ERROR disk full\n").unwrap();
        let at = |p: &str| dir.path().join(p);
        let found = sources(&Options {
            places: Places {
                root: at("root"),
                home: at("home"),
                config: at("home/c"),
                cache: at("home/a"),
                data: at("home/d"),
                state: at("home/s"),
                runtime: at("run"),
            },
            added: vec![path],
            limit: Duration::from_secs(20),
        });
        let page = FileLog::open(&found.sources[0]).unwrap().older(10).unwrap();
        let mut b = Builder::default();
        b.add_entry(&entry(1_798_624_799_000_000, 6, "sshd", "x", &[]));
        for e in &page.entries {
            b.add_entry(e);
        }
        let mut index = Index::default();
        index.append(b.take());
        let r = *index.row(1).unwrap();
        assert_eq!((r.t_us, r.priority, r.pid), (1_798_624_800_000_000, 3, 812));
        assert_eq!((index.name(r.source), index.identifier(&r)), ("shop", "shop"));
        assert!(
            spec("disk SYSLOG_IDENTIFIER=shop").matches(&page.entries[0]),
            "the search works on it too"
        );
    }

    #[test]
    fn the_search_finds_each_of_several_entries_sharing_a_timestamp() {
        let entries = [
            entry(5, 6, "a", "x", &[]),
            entry(5, 6, "a", "y", &[]),
            entry(5, 6, "a", "x", &[]),
        ];
        let rows = rows_of(&entries);
        let mut at = 0;
        let mut found = vec![];
        for e in &entries {
            let Locate::Found(i) = locate(&rows, at, LOCATE_WINDOW, identity(e)) else {
                panic!()
            };
            found.push(i);
            at = i + 1;
        }
        assert_eq!(found, [0, 1, 2], "the second x is its own row, not the first again");
    }

    #[test]
    fn entries_are_found_after_the_journal_deleted_the_oldest_ones() {
        let all: Vec<Entry> = (0..500).map(|t| entry(t, 6, "a", "x", &[])).collect();
        let rows = rows_of(&all);
        let first_left = identity(&all[300]);
        assert!(
            matches!(locate(&rows, 0, LOCATE_WINDOW, first_left), Locate::Found(300)),
            "a small journal rotates its start away while the page is open"
        );
        let never_indexed = identity(&entry(100, 6, "a", "new", &[]));
        assert!(matches!(
            locate(&rows, 0, LOCATE_WINDOW, never_indexed),
            Locate::Missing
        ));
    }

    #[test]
    fn a_journal_far_larger_than_the_cap_does_not_grow_the_index() {
        const CAP: usize = 400;
        let mut scan = following(&[]);
        scan.cap = CAP;
        scan.index.write().unwrap().set_cap(Some(CAP));
        let (mut b, mut names, mut bytes) = (Builder::resume(&scan.index()), 0, 0);
        for t in 0..40_000 {
            let run = format!("{:032x}", t + 1);
            let unit = format!("job-{t}.service");
            let from = [("_SYSTEMD_UNIT", unit.as_str()), ("_SYSTEMD_INVOCATION_ID", &run)];
            b.add_entry(&entry(t, 6, "job", "m", &from));
            if t % 50 == 49 {
                scan.publish(&mut b);
                names = names.max(b.names.len());
                bytes = bytes.max(scan.index().memory_bytes());
            }
        }
        assert!(names <= 3 * CAP, "{names} names held for {CAP} rows");
        assert!(bytes < 200_000, "{bytes} bytes after 100 times the cap");
        let index = scan.index();
        let last = index.rows().last().unwrap();
        assert_eq!(index.name(index.origin(last).unit), "job-39999.service");
        assert_eq!(
            index.dropped() + index.len(),
            40_000,
            "row ids still count from the first entry read"
        );
    }

    #[test]
    fn an_entry_missing_from_the_index_is_skipped_without_losing_the_cursor() {
        let rows = rows_of(&[entry(1, 6, "a", "x", &[]), entry(3, 6, "a", "z", &[])]);
        let ghost = entry(2, 6, "a", "new", &[]);
        assert!(matches!(
            locate(&rows, 1, LOCATE_WINDOW, identity(&ghost)),
            Locate::NeedMore
        ));
        let z = entry(3, 6, "a", "z", &[]);
        assert!(matches!(
            locate(&rows, 1, LOCATE_WINDOW, identity(&z)),
            Locate::Found(1)
        ));
    }

    #[test]
    fn the_hash_depends_on_source_and_message_only() {
        assert_eq!(row_hash("a", "m"), row_hash("a", "m"));
        assert_ne!(row_hash("a", "m"), row_hash("b", "m"));
        assert_ne!(
            row_hash("ab", "m"),
            row_hash("a", "bm"),
            "the boundary is part of the hash"
        );
        let long = "x".repeat(HASH_BYTES + 500);
        assert_eq!(
            row_hash("a", &long),
            row_hash("a", &long[..HASH_BYTES + 10]),
            "only a prefix is read"
        );
    }

    #[test]
    fn the_scope_filter_translates_tokens_for_the_journal() {
        let q = Query::parse("unit:ssh.service prio:warning source:foo", 0, &jiff::tz::TimeZone::UTC);
        let f = Scope::boot("abc").narrowed(Narrow::from_query(&q)).filter();
        assert_eq!(f.0.len(), 4, "boot, unit, source, priority");
        assert!(f.0[1].contains(&("_SYSTEMD_UNIT".to_string(), "ssh.service".to_string())));
        assert!(f.0[1].contains(&("UNIT".to_string(), "ssh".to_string())));
        assert_eq!(f.0[3].len(), 5, "priorities 0 to 4");
        assert!(Narrow::from_query(&Query::default()).is_empty());
        let info = Narrow {
            max_priority: Some(6),
            ..Default::default()
        };
        assert!(info.is_empty(), "info and above is everything");
    }

    #[test]
    fn a_new_scope_cancels_the_old_scan() {
        let mut logs = super::super::Logs::default();
        let first = logs.scan(Scope::since(now_us() - 60_000_000));
        let second = logs.scan(Scope::since(now_us() - 120_000_000));
        assert!(first.cancelled(), "starting a scan flags the previous one");
        assert!(!second.cancelled());
        let deadline = Instant::now() + Duration::from_secs(20);
        while first.state().is_running() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!first.state().is_running(), "and it stops: {:?}", first.state());
        logs.cancel();
        assert!(second.cancelled());
    }

    fn replay(resume: &mut Resume, entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .filter(|e| resume.is_new(e, entry_hash(e)))
            .map(|e| e.message().to_string())
            .collect()
    }

    #[test]
    fn a_reseek_after_rotation_keeps_only_entries_not_yet_read() {
        let read = [
            entry(1, 6, "a", "old", &[]),
            entry(5, 6, "a", "x", &[]),
            entry(5, 6, "a", "x", &[]),
        ];
        let mut resume = Resume::default();
        read.iter().for_each(|e| resume.note(e, entry_hash(e)));
        assert_eq!(resume.reseek_point(), 5);
        let after_seek = [
            read[1].clone(),
            read[2].clone(),
            entry(5, 6, "a", "y", &[]),
            entry(5, 6, "a", "x", &[]),
            entry(7, 6, "a", "z", &[]),
        ];
        assert_eq!(
            replay(&mut resume, &after_seek),
            ["y", "x", "z"],
            "two x were read; a third x and everything newer are not duplicates"
        );
        assert_eq!(
            replay(&mut resume, &[entry(5, 6, "a", "x", &[])]),
            ["x"],
            "skipping ends after newer entries"
        );
    }

    #[test]
    fn without_a_reseek_nothing_is_skipped() {
        let mut resume = Resume::default();
        let e = entry(5, 6, "a", "x", &[]);
        resume.note(&e, entry_hash(&e));
        assert_eq!(replay(&mut resume, &[e.clone(), e]), ["x", "x"]);
    }

    fn following(entries: &[Entry]) -> Scan {
        let mut b = Builder::default();
        entries.iter().for_each(|e| b.add_entry(e));
        let scan = Scan {
            scope: Scope::since(0),
            index: RwLock::default(),
            entries: AtomicU64::new(0),
            at_us: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            state: Mutex::new(ScanState::Following),
            backend: Mutex::new(None),
            follow: AtomicBool::new(true),
            hidden: AtomicBool::new(false),
            files: Mutex::default(),
            started: Instant::now(),
            elapsed_ms: AtomicU64::new(0),
            cap: ROW_CAP,
        };
        scan.publish(&mut b);
        scan
    }

    #[test]
    fn a_capped_index_forgets_the_names_of_dropped_rows_and_goes_on_growing() {
        let by = |t: u64, unit: &str, uid: &str| {
            entry(
                t,
                6,
                &format!("ident-{unit}"),
                "m",
                &[("_SYSTEMD_UNIT", unit), ("_UID", uid), ("_EXE", "/usr/bin/x")],
            )
        };
        let mut b = Builder::default();
        let mut index = Index::default();
        for (t, unit) in [(1, "gone.service"), (2, "gone-too.service"), (3, "kept.service")] {
            b.add_entry(&by(t, unit, "7"));
        }
        b.add_entry(&kernel(4, 6, "k"));
        index.append(b.take());
        index.set_cap(Some(2));
        index.set_cap(None);
        let full = index.names().len();
        index.forget_unused();
        assert!(index.names().len() < full && !index.names().iter().any(|n| n.contains("gone")));

        let mut b = Builder::resume(&index);
        b.add_entry(&by(5, "kept.service", "7"));
        b.add_entry(&by(6, "new.service", "8"));
        b.add_entry(&by(7, "gone.service", "7"));
        index.append(b.take());
        let shown: Vec<_> = index
            .rows()
            .iter()
            .map(|r| {
                let o = index.origin(r);
                (
                    index.name(r.source),
                    index.identifier(r),
                    index.name(o.unit),
                    o.uid(),
                    index.name(o.exe),
                )
            })
            .collect();
        let of = |name, ident, unit, uid| (name, ident, unit, Some(uid), "/usr/bin/x");
        assert_eq!(
            shown,
            [
                of("kept", "ident-kept.service", "kept.service", 7),
                ("kernel", "kernel", "", None, ""),
                of("kept", "ident-kept.service", "kept.service", 7),
                of("new", "ident-new.service", "new.service", 8),
                of("gone", "ident-gone.service", "gone.service", 7),
            ]
        );
        assert_eq!(
            index.rows()[0].origin,
            index.rows()[2].origin,
            "the same origin is still one"
        );
    }

    // only debug builds can write a journal file
    #[cfg(debug_assertions)]
    #[test]
    fn rows_added_while_following_are_searched_each_as_itself() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.journal");
        // the third and fourth are the same message in the same microsecond, from two processes
        let lines = [
            (10, "old error", "1"),
            (20, "error", "1"),
            (30, "error", "1"),
            (30, "error", "2"),
            (40, "fine", "2"),
            (50, "an Error", "2"),
        ];
        let mut export = String::new();
        let mut entries = vec![];
        for (i, (t, msg, tag)) in lines.into_iter().enumerate() {
            let t = 1_700_000_000_000_000 + t;
            let boot = "a".repeat(32);
            export += &format!(
                "__REALTIME_TIMESTAMP={t}\n__MONOTONIC_TIMESTAMP={}\n_BOOT_ID={boot}\nSYSLOG_IDENTIFIER=a\n\
                 MESSAGE={msg}\n_PID={tag}\n\n",
                1000 + i
            );
            entries.push(entry(t, 6, "a", msg, &[("_PID", tag)]));
        }
        if let Err(e) = super::super::demo::write_journal(&path, export.as_bytes()) {
            eprintln!("not tested: {e:#}");
            return;
        }
        let scan = following(&entries);
        for (text, want) in [
            ("error", vec![3, 5]),
            ("-error", vec![4]),
            ("_PID=2 error", vec![3, 5]),
            ("_PID=1", vec![]),
            ("-_PID=2", vec![]),
        ] {
            let spec = spec(text);
            let mut j = Journal::open_files(std::slice::from_ref(&path)).unwrap();
            j.set_filter(&spec.add_to(scan.scope.filter())).unwrap();
            let search = Search {
                hits: RwLock::default(),
                rows_done: AtomicU64::new(0),
                cancel: AtomicBool::new(false),
                state: Mutex::new(ScanState::Running),
            };
            search.catch_up(&scan, &spec, &mut j, &spec.reads(), 3..6).unwrap();
            assert_eq!(*search.hits(), want, "{text}");
            assert_eq!(search.rows_done(), 6);
        }
    }

    fn write(msg: &str) {
        let mut child = std::process::Command::new("systemd-cat")
            .args(["-t", "sysman-follow-test"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        writeln!(child.stdin.take().unwrap(), "{msg}").unwrap();
        child.wait().unwrap();
    }

    fn settle(scan: &Scan, want: usize) -> usize {
        let deadline = Instant::now() + Duration::from_secs(15);
        while scan.index().len() != want && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        thread::sleep(Duration::from_millis(600));
        scan.index().len()
    }

    #[test]
    #[ignore = "writes to the user journal with systemd-cat and follows it live"]
    fn following_appends_new_entries_and_pausing_loses_and_repeats_none() {
        let scope = Scope::since(now_us() - 60_000_000).narrowed(Narrow {
            sources: vec!["sysman-follow-test".into()],
            ..Default::default()
        });
        let scan = Scan::start(scope);
        let deadline = Instant::now() + Duration::from_secs(20);
        while !scan.state().is_following() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(scan.state(), ScanState::Following);
        let base = scan.index().len();

        (0..3).for_each(|i| write(&format!("live {i}")));
        assert_eq!(
            settle(&scan, base + 3),
            base + 3,
            "entries written after the scan arrive"
        );

        scan.set_follow(false);
        thread::sleep(Duration::from_millis(600));
        (0..2).for_each(|i| write(&format!("paused {i}")));
        assert_eq!(settle(&scan, base + 3), base + 3, "nothing is appended while off");

        scan.set_follow(true);
        assert_eq!(settle(&scan, base + 5), base + 5, "turning it on catches up exactly");
        write("again");
        assert_eq!(settle(&scan, base + 6), base + 6);

        scan.cancel();
        let deadline = Instant::now() + Duration::from_secs(5);
        while scan.state() != ScanState::Cancelled && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(scan.state(), ScanState::Cancelled);
    }
}
