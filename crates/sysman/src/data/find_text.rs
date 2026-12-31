use std::ffi::{CString, OsStr, OsString};
use std::fs;
use std::io::{self, ErrorKind, Read};
use std::ops::Range;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;
use std::time::Instant;

use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkFinish, SinkMatch};
use ignore::{DirEntry, WalkState};
use journal::files::{Packing, unpack};
use journal::redact;
use schema::open_files::mounts::Table;

use super::find_files::{self, Cross, Failures, POLL, Skipped, UPDATE, literal, quoted};

#[cfg(test)]
mod tests;

pub const MAX_FILE_SIZE: u64 = 64 << 20;
pub const PER_FILE: usize = 100;
pub const LIMIT: usize = 5_000;
const UNPACKED: u64 = 256 << 20;
const LINE_MEMORY: usize = 8 << 20;
const PATTERN_MEMORY: usize = 10 << 20;
const SHOWN: usize = 320;
const LEAD: usize = 80;
const MASKED: usize = 4096;
const UNREAD: [&str; 6] = ["bz2", "tbz2", "lz4", "lzma", "br", "Z"];

#[derive(Debug, Clone)]
pub struct Query {
    pub start: PathBuf,
    pub text: String,
    pub regex: bool,
    pub case_sensitive: bool,
    /// Part of a file name, or a glob when it holds `*`, `?` or `[`; case is ignored.
    pub name: String,
    /// Names that start with a dot, and all that is below such a folder.
    pub hidden: bool,
    pub cross: Cross,
    pub max_file_size: u64,
    pub per_file: usize,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    pub text: String,
    /// Byte ranges of `text` that matched.
    pub ranges: Vec<Range<usize>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub number: u64,
    pub shown: Shown,
    /// Present when the line holds what looks like a secret: show this until asked for `shown`.
    pub masked: Option<Shown>,
}

#[derive(Debug, PartialEq)]
pub struct File {
    /// The real path, for opening; it need not be UTF-8.
    pub path: PathBuf,
    pub lines: Vec<Line>,
    /// Matching lines in the file, those not kept in `lines` too.
    pub matches: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub files: u64,
    /// Bytes read, after unpacking.
    pub bytes: u64,
    pub matches: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
    pub looked: Progress,
    pub searched: u64,
    pub matched_files: u64,
    pub unreadable: u64,
    pub examples: Vec<PathBuf>,
    pub binary: u64,
    pub too_large: u64,
    /// Searched only up to a bound: unpacked size, growth while reading, or a line too long to hold.
    pub cut: u64,
    /// Packed in a way that is not read.
    pub packed: u64,
    pub skipped: Vec<Skipped>,
    /// More lines matched than were given.
    pub limited: bool,
    pub cancelled: bool,
    /// Why nothing could be searched.
    pub error: Option<String>,
}

#[derive(Debug)]
pub enum Event {
    Found(File),
    Progress(Progress),
    Done(Summary),
}

/// A running search; dropping it stops it. After `cancel`, read on to `Done`.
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
    pub fn new(start: impl Into<PathBuf>, text: impl Into<String>) -> Self {
        Self {
            start: start.into(),
            text: text.into(),
            regex: false,
            case_sensitive: false,
            name: String::new(),
            hidden: true,
            cross: Cross::None,
            max_file_size: MAX_FILE_SIZE,
            per_file: PER_FILE,
            limit: LIMIT,
        }
    }

    /// The `rg` line that gives the same matches, without the limits on their number.
    pub fn command(&self) -> String {
        self.command_with(&find_files::mounts())
    }

    fn command_with(&self, table: &Table) -> String {
        let start = find_files::resolved(&self.start);
        let skipped = find_files::skipped(&start, self.cross, table);
        let mut words: Vec<String> = [
            "rg",
            "--no-config",
            "--hidden",
            "--no-ignore",
            "--search-zip",
            "--no-mmap",
        ]
        .map(String::from)
        .into();
        words.push("--line-number".into());
        if !self.case_sensitive {
            words.push("--ignore-case".into());
        }
        if !self.regex {
            words.push("--fixed-strings".into());
        }
        words.push(format!("--max-filesize {}", self.max_file_size));
        let name = find_files::pattern(&self.name);
        // rg lets every `--iglob` outrank every `--glob`, so what leaves files out has to be the same kind
        let flag = match &name {
            Some(name) => {
                let mut glob = braces(name);
                if glob.as_bytes().first() == Some(&b'!') {
                    let mut escaped = OsString::from("\\");
                    escaped.push(glob);
                    glob = escaped;
                }
                words.push(format!("--iglob {}", quoted(&glob)));
                "--iglob"
            }
            None => "--glob",
        };
        words.push(format!("{flag} '!*.{{{}}}'", UNREAD.join(",")));
        if !self.hidden {
            words.push(format!("{flag} '!.*'"));
        }
        for skip in &skipped {
            let below = skip.path.strip_prefix(&start).unwrap_or(&skip.path);
            let mut glob = OsString::from("!/");
            glob.push(braces(&literal(below.as_os_str())));
            words.push(format!("{flag} {}", quoted(&glob)));
        }
        words.push(format!("-e {}", quoted(OsStr::new(&self.text))));
        if skipped.is_empty() {
            words.push(quoted(start.as_os_str()));
            words.join(" ")
        } else {
            // a glob that starts with `/` is taken from the folder rg runs in
            words.push(".".into());
            format!("cd {} && {}", quoted(start.as_os_str()), words.join(" "))
        }
    }

    fn matcher(&self) -> Result<RegexMatcher, String> {
        if self.text.is_empty() {
            return Err("Nothing to search for".into());
        }
        RegexMatcherBuilder::new()
            .case_insensitive(!self.case_sensitive)
            .fixed_strings(!self.regex)
            .multi_line(true)
            .line_terminator(Some(b'\n'))
            .size_limit(PATTERN_MEMORY)
            .dfa_size_limit(PATTERN_MEMORY)
            .build(&self.text)
            .map_err(|e| {
                let text = e.to_string();
                if text.contains("size limit") {
                    return "The pattern needs too much memory".into();
                }
                let last = text.lines().last().unwrap_or_default().trim_start_matches("error: ");
                format!("Not a valid pattern: {last}")
            })
    }
}

/// `rg` reads braces as a choice of names, which `find` does not.
fn braces(glob: &OsStr) -> OsString {
    let mut out = Vec::new();
    for &b in glob.as_bytes() {
        if b == b'{' || b == b'}' {
            out.push(b'\\');
        }
        out.push(b);
    }
    OsString::from_vec(out)
}

/// `None` for a form that is not read.
fn packing(name: &OsStr) -> Option<Packing> {
    Some(match Path::new(name).extension().and_then(OsStr::to_str) {
        Some("gz" | "tgz") => Packing::Gzip,
        Some("zst" | "zstd") => Packing::Zstd,
        Some("xz" | "txz") => Packing::Xz,
        Some(other) if UNREAD.contains(&other) => return None,
        _ => Packing::None,
    })
}

fn back_to_char(bytes: &[u8], mut at: usize) -> usize {
    let lowest = at.saturating_sub(3);
    while at > lowest && at < bytes.len() && bytes[at] & 0xc0 == 0x80 {
        at -= 1;
    }
    at
}

fn printable(c: char) -> char {
    match c {
        '\t' => ' ',
        // direction marks would reorder the text around the match
        '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => '\u{fffd}',
        c if c.is_control() => '\u{fffd}',
        c => c,
    }
}

/// The part of a line around its first match, safe to draw.
fn shown(matcher: &RegexMatcher, line: &[u8]) -> Shown {
    let first = matcher.find(line).ok().flatten().map_or(0, |m| m.start());
    let from = back_to_char(line, first.saturating_sub(LEAD));
    let to = back_to_char(line, line.len().min(from + SHOWN));
    let mut found = Vec::new();
    matcher
        .find_iter(line, |m| {
            if m.start() < to && m.end() > from && !m.is_empty() {
                found.push(m);
            }
            m.start() < to
        })
        .ok();
    let mut text = String::new();
    if from > 0 {
        text.push('…');
    }
    let mut ranges: Vec<Option<Range<usize>>> = vec![None; found.len()];
    let mut next = 0;
    let mut at = from;
    let mut put = |c: char, len: usize| {
        let start = text.len();
        text.push(c);
        while found.get(next).is_some_and(|m| m.end() <= at) {
            next += 1;
        }
        for (m, range) in found.iter().zip(&mut ranges).skip(next) {
            if m.start() >= at + len {
                break;
            }
            range.get_or_insert(start..start).end = text.len();
        }
        at += len;
    };
    for chunk in line[from..to].utf8_chunks() {
        for c in chunk.valid().chars() {
            put(printable(c), c.len_utf8());
        }
        if !chunk.invalid().is_empty() {
            put('\u{fffd}', chunk.invalid().len());
        }
    }
    if to < line.len() {
        text.push('…');
    }
    Shown {
        text,
        ranges: ranges.into_iter().flatten().collect(),
    }
}

fn line(matcher: &RegexMatcher, number: u64, bytes: &[u8]) -> Line {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    let around = if bytes.len() <= MASKED {
        bytes
    } else {
        let first = matcher.find(bytes).ok().flatten().map_or(0, |m| m.start());
        let from = back_to_char(bytes, first.saturating_sub(MASKED / 2));
        &bytes[from..back_to_char(bytes, bytes.len().min(from + MASKED))]
    };
    let text = String::from_utf8_lossy(around);
    let hidden = redact::setting(&text);
    Line {
        number,
        shown: shown(matcher, bytes),
        masked: (hidden != text).then(|| shown(matcher, hidden.as_bytes())),
    }
}

struct Setup {
    mounts: Table,
    unpacked: u64,
    /// Called before each read of a file.
    reading: Box<dyn Fn(&Path) + Send + Sync>,
}

struct Shared<'a> {
    query: &'a Query,
    setup: &'a Setup,
    matcher: RegexMatcher,
    cancel: &'a AtomicBool,
    tx: &'a SyncSender<Event>,
    files: AtomicU64,
    bytes: AtomicU64,
    matches: AtomicU64,
    given: AtomicU64,
    searched: AtomicU64,
    matched_files: AtomicU64,
    binary: AtomicU64,
    too_large: AtomicU64,
    cut: AtomicU64,
    packed: AtomicU64,
    failures: Failures,
}

impl Shared<'_> {
    fn looked(&self) -> Progress {
        Progress {
            files: self.files.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
            matches: self.matches.load(Ordering::Relaxed),
        }
    }
}

/// Stops at a bound and at cancel, which the searcher itself would not look for inside a file.
struct Bounded<'a> {
    inner: Box<dyn Read>,
    left: u64,
    path: &'a Path,
    shared: &'a Shared<'a>,
    cut: &'a mut bool,
    failed: &'a mut bool,
}

impl Read for Bounded<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (self.shared.setup.reading)(self.path);
        if self.shared.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("cancelled"));
        }
        let want = buf.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let read = if want == 0 {
            self.inner.read(&mut [0]).map(|more| {
                *self.cut = more > 0;
                0
            })
        } else {
            self.inner.read(&mut buf[..want])
        };
        match &read {
            Ok(n) => {
                self.left -= *n as u64;
                self.shared.bytes.fetch_add(*n as u64, Ordering::Relaxed);
            }
            Err(e) => *self.failed = e.kind() != ErrorKind::Interrupted,
        }
        read
    }
}

struct Lines<'a> {
    shared: &'a Shared<'a>,
    lines: Vec<Line>,
    matches: u64,
    binary: bool,
}

impl Sink for Lines<'_> {
    type Error = io::Error;

    fn matched(&mut self, _: &Searcher, found: &SinkMatch<'_>) -> io::Result<bool> {
        let shared = self.shared;
        self.matches += 1;
        shared.matches.fetch_add(1, Ordering::Relaxed);
        let room = self.lines.len() < shared.query.per_file
            && shared
                .given
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    (n < shared.query.limit as u64).then_some(n + 1)
                })
                .is_ok();
        if room {
            let number = found.line_number().unwrap_or_default();
            self.lines.push(line(&shared.matcher, number, found.bytes()));
        }
        Ok(!shared.cancel.load(Ordering::Relaxed))
    }

    fn finish(&mut self, _: &Searcher, end: &SinkFinish) -> io::Result<()> {
        self.binary = end.binary_byte_offset().is_some();
        Ok(())
    }
}

fn search_file(shared: &Shared, entry: DirEntry) {
    let meta = match entry.metadata() {
        Ok(meta) => meta,
        Err(e) => return shared.failures.walk(&e, Some(entry.path())),
    };
    shared.files.fetch_add(1, Ordering::Relaxed);
    if meta.len() > shared.query.max_file_size {
        shared.too_large.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let Some(packing) = packing(entry.file_name()) else {
        shared.packed.fetch_add(1, Ordering::Relaxed);
        return;
    };
    let path = entry.into_path();
    let failed_to_read = |e: io::Error| {
        if e.kind() != ErrorKind::NotFound {
            shared.failures.add(Some(&path));
        }
    };
    let inner = match unpack(&path, packing) {
        Ok(inner) => inner,
        Err(e) => return failed_to_read(e),
    };
    let (mut cut, mut failed) = (false, false);
    let reader = Bounded {
        inner,
        left: match packing {
            Packing::None => shared.query.max_file_size,
            _ => shared.setup.unpacked,
        },
        path: &path,
        shared,
        cut: &mut cut,
        failed: &mut failed,
    };
    let mut sink = Lines {
        shared,
        lines: Vec::new(),
        matches: 0,
        binary: false,
    };
    // one per file: a buffer grown by an earlier long line would move where binary data is noticed
    let result = SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(0))
        .heap_limit(Some(LINE_MEMORY))
        .build()
        .search_reader(&shared.matcher, reader, &mut sink);
    let Lines {
        lines, matches, binary, ..
    } = sink;
    match result {
        Ok(()) if binary => {
            shared.binary.fetch_add(1, Ordering::Relaxed);
        }
        Ok(()) => {
            shared.searched.fetch_add(1, Ordering::Relaxed);
            shared.cut.fetch_add(u64::from(cut), Ordering::Relaxed);
        }
        Err(_) if shared.cancel.load(Ordering::Relaxed) => {}
        Err(e) if failed => failed_to_read(e),
        // nothing failed to read, so the searcher stopped at its bound on the memory one line may take
        Err(_) => {
            shared.cut.fetch_add(1, Ordering::Relaxed);
        }
    }
    if matches > 0 {
        shared.matched_files.fetch_add(1, Ordering::Relaxed);
    }
    if !lines.is_empty() && shared.tx.send(Event::Found(File { path, lines, matches })).is_err() {
        shared.cancel.store(true, Ordering::Relaxed);
    }
}

pub fn start(query: Query) -> Result<Search, String> {
    let setup = Setup {
        mounts: find_files::mounts(),
        unpacked: UNPACKED,
        reading: Box::new(|_| {}),
    };
    start_with(query, setup)
}

fn start_with(query: Query, setup: Setup) -> Result<Search, String> {
    let matcher = query.matcher()?;
    // room enough that a reader who looks now and then does not hold up the search
    let (tx, events) = mpsc::sync_channel(128);
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    thread::Builder::new()
        .name("find-text".into())
        .spawn(move || run(query, &setup, matcher, &stop, &tx))
        .map_err(|e| e.to_string())?;
    Ok(Search { events, cancel })
}

fn run(mut query: Query, setup: &Setup, matcher: RegexMatcher, cancel: &Arc<AtomicBool>, tx: &SyncSender<Event>) {
    find_files::lower_priority();
    query.start = find_files::resolved(&query.start);
    let skipped = find_files::skipped(&query.start, query.cross, &setup.mounts);
    let error = match fs::metadata(&query.start) {
        Ok(meta) if meta.is_dir() => None,
        Ok(_) => Some("Not a folder".to_string()),
        Err(e) => Some(e.to_string()),
    };
    let shared = Shared {
        query: &query,
        setup,
        matcher,
        cancel,
        tx,
        files: AtomicU64::new(0),
        bytes: AtomicU64::new(0),
        matches: AtomicU64::new(0),
        given: AtomicU64::new(0),
        searched: AtomicU64::new(0),
        matched_files: AtomicU64::new(0),
        binary: AtomicU64::new(0),
        too_large: AtomicU64::new(0),
        cut: AtomicU64::new(0),
        packed: AtomicU64::new(0),
        failures: Failures::default(),
    };
    if error.is_none() {
        walk(&shared, &skipped, cancel);
    }
    let looked = shared.looked();
    let (unreadable, examples) = shared.failures.into_parts();
    tx.send(Event::Done(Summary {
        looked,
        searched: shared.searched.into_inner(),
        matched_files: shared.matched_files.into_inner(),
        unreadable,
        examples,
        binary: shared.binary.into_inner(),
        too_large: shared.too_large.into_inner(),
        cut: shared.cut.into_inner(),
        packed: shared.packed.into_inner(),
        skipped,
        limited: looked.matches > shared.given.into_inner(),
        cancelled: cancel.load(Ordering::Relaxed),
        error,
    }))
    .ok();
}

fn walk(shared: &Shared, skipped: &[Skipped], cancel: &Arc<AtomicBool>) {
    let pattern = find_files::pattern(&shared.query.name).map(|p| CString::new(p.into_vec()).unwrap_or_default());
    let walker = find_files::walker_of(&shared.query.start, shared.query.hidden, skipped, cancel);
    let visitor = || {
        let pattern = &pattern;
        Box::new(move |entry: Result<DirEntry, ignore::Error>| {
            if shared.cancel.load(Ordering::Relaxed) {
                return WalkState::Quit;
            }
            match entry {
                Err(e) => shared.failures.walk(&e, None),
                // only plain files are opened: a pipe, socket or device could block or act
                Ok(entry) => {
                    if entry.depth() > 0
                        && entry.file_type().is_some_and(|t| t.is_file())
                        && pattern
                            .as_ref()
                            .is_none_or(|p| find_files::matches(p, entry.file_name()))
                    {
                        search_file(shared, entry);
                    }
                }
            }
            WalkState::Continue
        }) as Box<dyn FnMut(Result<DirEntry, ignore::Error>) -> WalkState + Send + '_>
    };
    thread::scope(|s| {
        let walking = s.spawn(|| walker.run(visitor));
        let mut sent = Instant::now();
        while !walking.is_finished() {
            thread::sleep(POLL);
            if sent.elapsed() >= UPDATE {
                sent = Instant::now();
                shared.tx.try_send(Event::Progress(shared.looked())).ok();
            }
        }
    });
}
