use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::CString;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::known::{KNOWN, Known, PROJECTS};
use super::name::{split, strip_date};
use super::{Format, Packing, glob};

const FOLDER_CAP: usize = 5_000;
const WALK_CAP: usize = 200_000;
const PARTS_CAP: usize = 200;
const DEEP: usize = 4;
const ADDED_DEEP: usize = 3;
const LINKS: usize = 40;
const SAMPLE: usize = 4096;
const CONFIG_CAP: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Added,
    Known,
    Open(u32),
    Rotation,
    Unit(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Denied,
    Missing,
    NotAFile,
    /// On a network or FUSE mount, which can hang whoever reads it.
    Remote,
    Binary,
    Database,
}

impl Why {
    pub fn text(self) -> &'static str {
        match self {
            Why::Denied => "not readable by this user",
            Why::Missing => "not there",
            Why::NotAFile => "not a regular file",
            Why::Remote => "on a network or FUSE mount",
            Why::Binary => "not text",
            Why::Database => "part of a database",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub path: PathBuf,
    pub size: u64,
    pub modified_us: u64,
    pub packing: Packing,
    pub guard: Guard,
}

/// What has to be true of a file once it is open, as its path can lead elsewhere a moment after it was looked at.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Guard {
    #[default]
    None,
    /// It is the one its path names, not one that a link leads to.
    Itself,
    /// And it goes by no other name.
    ItselfAlone,
    Closed,
}

impl Part {
    pub(super) fn open(&self) -> io::Result<File> {
        let refused = || io::Error::other("not a log that sysman knows");
        if self.guard == Guard::Closed {
            return Err(refused());
        }
        let file = open_to_read(&self.path)?;
        if self.guard == Guard::None {
            return Ok(file);
        }
        let real = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
        let links = file.metadata()?.nlink();
        if real != self.path || self.guard == Guard::ItselfAlone && links > 1 {
            return Err(refused());
        }
        Ok(file)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub path: PathBuf,
    pub program: String,
    pub found: Vec<Found>,
    pub size: u64,
    pub modified_us: u64,
    /// Why it can't be read; `None` when it can.
    pub closed: Option<Why>,
    pub format: Option<Format>,
    pub parts: Vec<Part>,
}

impl Source {
    pub fn total(&self) -> u64 {
        self.parts.iter().map(|p| p.size).sum()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Listing {
    pub sources: Vec<Source>,
    pub closed: Vec<PathBuf>,
    /// The time or the number of files allowed ran out, so there may be more.
    pub cut_short: bool,
}

#[derive(Debug, Clone)]
pub struct Places {
    pub root: PathBuf,
    pub home: PathBuf,
    pub config: PathBuf,
    pub cache: PathBuf,
    pub data: PathBuf,
    pub state: PathBuf,
    pub runtime: PathBuf,
}

impl Places {
    pub fn here() -> Places {
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
        let home = var("HOME").unwrap_or_else(|| "/nonexistent".into());
        Places {
            root: "/".into(),
            config: var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")),
            cache: var("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache")),
            data: var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share")),
            state: var("XDG_STATE_HOME").unwrap_or_else(|| home.join(".local/state")),
            runtime: var("XDG_RUNTIME_DIR")
                .unwrap_or_else(|| format!("/run/user/{}", unsafe { libc::getuid() }).into()),
            home,
        }
    }

    fn at(&self, path: &str) -> PathBuf {
        let (first, rest) = path.split_once('/').unwrap_or((path, ""));
        let base = match first {
            "~" => &self.home,
            "$CONFIG" => &self.config,
            "$CACHE" => &self.cache,
            "$DATA" => &self.data,
            "$STATE" => &self.state,
            "$RUNTIME" => &self.runtime,
            _ => return self.root.join(path.trim_start_matches('/')),
        };
        base.join(rest)
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub places: Places,
    pub added: Vec<PathBuf>,
    pub limit: Duration,
}

impl Options {
    pub fn here(added: Vec<PathBuf>) -> Options {
        Options {
            places: Places::here(),
            added,
            limit: Duration::from_secs(3),
        }
    }
}

pub fn one(path: &Path, options: &Options) -> Option<Source> {
    let mut s = Search::new(options);
    s.added(path);
    s.known(KNOWN);
    let found = s.finish().sources;
    found.into_iter().find(|s| s.found.contains(&Found::Added))
}

/// Why a file is not given to who may read logs only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    NoLog,
    /// It was not found among the logs before the time ran out.
    NotAllSeen,
    /// It goes by a second name, which could be that of a file that is no log.
    TwoNames,
}

/// Each of `paths` as `one` gives it, if it is itself a log: below `/var/log`, in the listing, or added by the user.
pub fn only_logs(paths: &[PathBuf], options: &Options) -> Result<Vec<Source>, (PathBuf, Refused)> {
    let var_log = options.places.root.join("var/log");
    let mut walk = Walk::new(options);
    let real_var_log = walk.resolve(&var_log, LINKS).unwrap_or_else(|_| var_log.clone());
    let mut listed: Option<(HashSet<PathBuf>, bool)> = None;
    let mut out = Vec::new();
    for path in paths {
        let no_log = || (path.clone(), Refused::NoLog);
        let real = match walk.resolve(path, LINKS) {
            Ok(real) => real,
            Err(_) => {
                let is_below = path.starts_with(&var_log) && path.components().all(|c| c != Component::ParentDir);
                if !is_below && !options.added.contains(path) {
                    return Err(no_log());
                }
                let gone = one(path, options).filter(|s| s.closed.is_some());
                out.push(gone.ok_or_else(no_log)?);
                continue;
            }
        };
        may_be_read(&real, &real_var_log, || {
            let (logs, cut) = listed.get_or_insert_with(|| {
                let mut s = everywhere(options);
                s.siblings();
                (std::mem::take(&mut s.own), s.walk.cut)
            });
            (logs.contains(&real), *cut)
        })
        .map_err(|why| (path.clone(), why))?;
        let mut source = one(&real, options).ok_or_else(no_log)?;
        for part in &mut source.parts {
            part.guard = if part.path.starts_with(&real_var_log) {
                Guard::Itself
            } else if listed.as_ref().is_some_and(|(logs, _)| logs.contains(&part.path)) {
                Guard::ItselfAlone
            } else {
                Guard::Closed
            };
        }
        out.push(source);
    }
    Ok(out)
}

/// The rule for a file that is there; `listed` says whether it is a log by its own path, and whether the look was cut.
fn may_be_read(real: &Path, real_var_log: &Path, listed: impl FnOnce() -> (bool, bool)) -> Result<(), Refused> {
    let below = real.starts_with(real_var_log);
    if !below {
        let (is_log, cut) = listed();
        if !is_log {
            return Err(if cut { Refused::NotAllSeen } else { Refused::NoLog });
        }
    }
    let meta = fs::symlink_metadata(real).map_err(|_| Refused::NoLog)?;
    if !meta.is_file() {
        return Err(Refused::NoLog);
    }
    if meta.nlink() > 1 && !below {
        return Err(Refused::TwoNames);
    }
    Ok(())
}

pub fn sources(options: &Options) -> Listing {
    everywhere(options).finish()
}

/// `sources` without those that `only_logs` would refuse.
pub fn allowed_sources(options: &Options) -> Listing {
    let mut s = everywhere(options);
    s.siblings();
    let (own, cut) = (s.own.clone(), s.walk.cut);
    let var_log = options.places.root.join("var/log");
    let mut walk = Walk::new(options);
    let real_var_log = walk.resolve(&var_log, LINKS).unwrap_or(var_log);
    let mut listing = s.finish();
    listing
        .sources
        .retain(|source| match walk.resolve(&source.path, LINKS) {
            Ok(real) => may_be_read(&real, &real_var_log, || (own.contains(&real), cut)).is_ok(),
            Err(_) => source.closed.is_some(),
        });
    listing
}

fn everywhere(options: &Options) -> Search<'_> {
    let mut s = Search::new(options);
    for path in &options.added {
        s.added(path);
    }
    s.known(KNOWN);
    s.open_files();
    s.rotation();
    s.units();
    s.known(PROJECTS);
    s
}

struct Folder {
    names: Vec<String>,
}

struct Walk {
    until: Instant,
    left: usize,
    cut: bool,
    closed: BTreeSet<PathBuf>,
    mounts: Vec<(PathBuf, bool)>,
    folders: HashMap<PathBuf, Rc<Folder>>,
    resolved: HashMap<PathBuf, Result<PathBuf, Why>>,
}

impl Walk {
    fn new(options: &Options) -> Walk {
        let table = options.places.root.join("proc/self/mountinfo");
        Walk {
            until: Instant::now() + options.limit,
            left: WALK_CAP,
            cut: false,
            closed: BTreeSet::new(),
            mounts: mounts(&fs::read_to_string(table).unwrap_or_default()),
            folders: HashMap::new(),
            resolved: HashMap::new(),
        }
    }

    fn over(&mut self) -> bool {
        if self.left == 0 || Instant::now() >= self.until {
            self.cut = true;
        }
        self.cut
    }

    fn remote(&self, path: &Path) -> bool {
        let mount = self.mounts.iter().find(|(at, _)| path.starts_with(at));
        mount.is_some_and(|(at, remote)| *remote && at != Path::new("/"))
    }

    // One step at a time, because even a look at a path on a dead network mount can hang.
    fn resolve(&mut self, path: &Path, links: usize) -> Result<PathBuf, Why> {
        if let Some(known) = self.resolved.get(path) {
            return known.clone();
        }
        let Some(parent) = path.parent() else {
            return Ok(path.to_path_buf());
        };
        let parent = self.resolve(parent, links)?;
        let found = match path.components().next_back() {
            Some(Component::Normal(name)) => self.step(parent.join(name), &parent, links),
            Some(Component::ParentDir) => Ok(parent.parent().unwrap_or(&parent).to_path_buf()),
            _ => Ok(parent),
        };
        self.resolved.insert(path.to_path_buf(), found.clone());
        found
    }

    fn step(&mut self, path: PathBuf, parent: &Path, links: usize) -> Result<PathBuf, Why> {
        if self.remote(&path) {
            return Err(Why::Remote);
        }
        let meta = fs::symlink_metadata(&path).map_err(|e| self.why(&e, parent))?;
        if !meta.is_symlink() {
            return Ok(path);
        }
        if links == 0 {
            return Err(Why::Missing);
        }
        let to = fs::read_link(&path).map_err(|e| self.why(&e, parent))?;
        self.resolve(&parent.join(to), links - 1)
    }

    fn why(&mut self, e: &io::Error, folder: &Path) -> Why {
        if e.kind() != ErrorKind::PermissionDenied {
            return Why::Missing;
        }
        self.closed.insert(folder.to_path_buf());
        Why::Denied
    }

    fn list(&mut self, folder: &Path) -> Rc<Folder> {
        if let Some(known) = self.folders.get(folder) {
            return known.clone();
        }
        let mut names = Vec::new();
        if !self.over()
            && let Ok(real) = self.resolve(folder, LINKS)
        {
            match fs::read_dir(&real) {
                Ok(entries) => {
                    for e in entries.flatten() {
                        if names.len() == FOLDER_CAP || self.left == 0 {
                            self.cut = true;
                            break;
                        }
                        self.left -= 1;
                        names.extend(e.file_name().into_string().ok());
                    }
                }
                Err(e) => {
                    self.why(&e, &real);
                }
            }
        }
        names.sort();
        let folder_names = Rc::new(Folder { names });
        self.folders.insert(folder.to_path_buf(), folder_names.clone());
        folder_names
    }

    /// The paths a pattern stands for, each with what its first `*` stood for.
    fn expand(&mut self, pattern: &Path) -> Vec<(PathBuf, String)> {
        let parts: Vec<String> = pattern
            .components()
            .filter_map(|c| match c {
                Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        let mut out = Vec::new();
        self.descend(PathBuf::from("/"), &parts, None, 0, &mut out);
        out
    }

    fn descend(
        &mut self,
        at: PathBuf,
        parts: &[String],
        star: Option<&str>,
        deep: usize,
        out: &mut Vec<(PathBuf, String)>,
    ) {
        let Some((part, rest)) = parts.split_first() else {
            out.push((at, star.unwrap_or_default().to_string()));
            return;
        };
        if self.over() {
            return;
        }
        if part == "**" {
            self.descend(at.clone(), rest, star, deep, out);
            if deep < DEEP {
                for name in &self.list(&at).names {
                    if !name.starts_with('.') && !name.contains(".log") {
                        self.descend(at.join(name), parts, star, deep + 1, out);
                    }
                }
            }
        } else if glob::is_pattern(part) {
            for name in &self.list(&at).names {
                if glob::matches(part, name) {
                    self.descend(at.join(name), rest, star.or(Some(name)), deep, out);
                }
            }
        } else {
            self.descend(at.join(part), rest, star, deep, out);
        }
    }

    fn in_database(&mut self, file: &Path) -> bool {
        let Some(folder) = file.parent() else { return false };
        self.list(folder)
            .names
            .iter()
            .any(|n| n == "CURRENT" || n.starts_with("MANIFEST-"))
    }
}

fn mounts(table: &str) -> Vec<(PathBuf, bool)> {
    let mut all: Vec<(PathBuf, bool)> = table
        .lines()
        .filter_map(|l| {
            let (left, right) = l.split_once(" - ")?;
            let at = left.split(' ').nth(4)?.replace("\\040", " ");
            Some((at.into(), is_remote(right.split(' ').next()?)))
        })
        .collect();
    all.reverse();
    all.sort_by_key(|(at, _)| std::cmp::Reverse(at.as_os_str().len()));
    all
}

fn is_remote(kind: &str) -> bool {
    const REMOTE: &[&str] = &[
        "nfs",
        "nfs4",
        "cifs",
        "smb3",
        "smbfs",
        "9p",
        "ceph",
        "afs",
        "autofs",
        "ncpfs",
        "lustre",
        "coda",
        "glusterfs",
        "davfs",
    ];
    REMOTE.contains(&kind) || kind.starts_with("fuse")
}

struct Log {
    key: String,
    program: Option<String>,
    found: Vec<Found>,
    format: Option<Format>,
    closed: Option<Why>,
    one: bool,
    old_folder: Option<PathBuf>,
    parts: Vec<(Order, Part)>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Order {
    older: bool,
    date: std::cmp::Reverse<String>,
    number: u32,
    modified: std::cmp::Reverse<u64>,
}

struct Hit<'a> {
    own: bool,
    path: &'a Path,
    found: Found,
    program: Option<String>,
    format: Option<Format>,
    one: Option<&'a str>,
}

struct Search<'a> {
    walk: Walk,
    places: &'a Places,
    logs: Vec<Log>,
    by_key: HashMap<String, usize>,
    by_path: HashMap<PathBuf, usize>,
    /// The files that are logs by their own path or name, not only by that of a link to them.
    own: HashSet<PathBuf>,
}

impl<'a> Search<'a> {
    fn new(options: &'a Options) -> Search<'a> {
        Search {
            walk: Walk::new(options),
            places: &options.places,
            logs: Vec::new(),
            by_key: HashMap::new(),
            by_path: HashMap::new(),
            own: HashSet::new(),
        }
    }

    fn added(&mut self, path: &Path) {
        let path = match path.to_str() {
            Some(p) if p.starts_with("~/") => self.places.at(p),
            _ => path.to_path_buf(),
        };
        let real = self.walk.resolve(&path, LINKS);
        let is_folder = real.as_ref().is_ok_and(|p| p.is_dir());
        if !is_folder {
            let closed = match self.real(&path) {
                Ok(real) => {
                    let own = is_log_name(&real) || self.is_direct(&path, &real);
                    return self.hit(&real, Found::Added, own);
                }
                Err(why) => why,
            };
            self.logs.push(Log {
                key: String::new(),
                program: None,
                found: vec![Found::Added],
                format: None,
                closed: Some(closed),
                one: true,
                old_folder: None,
                parts: vec![(
                    Order::of("", "", 0),
                    Part {
                        packing: split(&path.to_string_lossy()).packing,
                        path,
                        size: 0,
                        modified_us: 0,
                        guard: Guard::None,
                    },
                )],
            });
            return;
        }
        let top = real.unwrap_or_default();
        let mut folders = vec![(path, 0)];
        while let Some((folder, deep)) = folders.pop() {
            if self.walk.over() {
                return;
            }
            for name in &self.walk.list(&folder).names {
                let at = folder.join(name);
                let Ok(real) = self.walk.resolve(&at, LINKS) else {
                    continue;
                };
                if fs::symlink_metadata(&real).is_ok_and(|m| m.is_dir()) {
                    if deep < ADDED_DEEP && !name.starts_with('.') && !is_build_cache(&at) {
                        folders.push((at, deep + 1));
                    }
                } else if is_added_log(&at) && self.fit(&real).is_ok() {
                    let own = is_added_log(&real) && real.starts_with(&top);
                    self.hit(&real, Found::Added, own);
                }
            }
        }
    }

    fn known(&mut self, table: &[Known]) {
        for k in table {
            for (path, star) in self.walk.expand(&self.places.at(k.path)) {
                let Ok(real) = self.real(&path) else {
                    continue;
                };
                let own = is_log_name(&real) || self.is_direct(&path, &real);
                self.insert(Hit {
                    own,
                    path: &real,
                    found: Found::Known,
                    program: Some(if k.program.is_empty() {
                        match star.strip_suffix(".log") {
                            Some(_) => split(&star).base.trim_end_matches(".log").to_string(),
                            None => star,
                        }
                    } else {
                        k.program.to_string()
                    }),
                    format: k.format,
                    one: k.one.then_some(k.path),
                });
            }
        }
    }

    fn hit(&mut self, path: &Path, found: Found, own: bool) {
        self.insert(Hit {
            own,
            path,
            found,
            program: None,
            format: None,
            one: None,
        });
    }

    /// Whether no link leads from `path` to `real`, but for one that moves a whole home folder or the like.
    fn is_direct(&mut self, path: &Path, real: &Path) -> bool {
        let p = self.places;
        [&p.root, &p.home, &p.config, &p.cache, &p.data, &p.state, &p.runtime]
            .into_iter()
            .any(|place| {
                let rest = path.strip_prefix(place).ok();
                let place = self.walk.resolve(place, LINKS).ok();
                rest.zip(place).is_some_and(|(rest, place)| place.join(rest) == real)
            })
    }

    fn real(&mut self, path: &Path) -> Result<PathBuf, Why> {
        let real = self.walk.resolve(path, LINKS)?;
        self.fit(&real)?;
        Ok(real)
    }

    fn fit(&mut self, real: &Path) -> Result<(), Why> {
        const NEVER: &[&str] = &["wtmp", "btmp", "lastlog", "faillog", "tallylog"];
        const NEVER_ENDS: &[&str] = &[".journal", ".journal~", ".db", ".sqlite", ".qslog", ".jfr", ".hprof"];
        let meta = fs::symlink_metadata(real).map_err(|_| Why::Missing)?;
        if !meta.is_file() {
            return Err(Why::NotAFile);
        }
        let base = real
            .file_name()
            .map(|n| split(&n.to_string_lossy()).base)
            .unwrap_or_default();
        if NEVER.contains(&base.as_str()) || NEVER_ENDS.iter().any(|e| base.ends_with(e)) {
            return Err(Why::Binary);
        }
        if self.walk.in_database(real) {
            return Err(Why::Database);
        }
        Ok(())
    }

    fn insert(&mut self, h: Hit) {
        let Some((folder, name)) = h.path.parent().zip(h.path.file_name()) else {
            return;
        };
        if h.own {
            self.own.insert(h.path.to_path_buf());
        }
        let name = name.to_string_lossy();
        let s = split(&name);
        let beside = s.beside.filter(|(b, _)| self.walk.list(folder).names.contains(b));
        let base = beside.as_ref().map_or(&s.base, |(b, _)| b);
        let (runs, folder_date) = undated(folder);
        let key = h
            .one
            .map_or_else(|| format!("{}/{base}", runs.display()), str::to_string);
        // a file found at its usual place may be found again in another way, which gives it another key
        let at = match self.by_path.get(h.path).or_else(|| self.by_key.get(&key)) {
            Some(at) => *at,
            None => {
                self.by_key.insert(key.clone(), self.logs.len());
                self.logs.push(Log {
                    key,
                    program: None,
                    found: Vec::new(),
                    format: None,
                    closed: None,
                    one: h.one.is_some(),
                    old_folder: None,
                    parts: Vec::new(),
                });
                self.logs.len() - 1
            }
        };
        let log = &mut self.logs[at];
        if !log.found.contains(&h.found) {
            log.found.push(h.found);
        }
        if log.program.is_none() {
            log.program = h.program;
        }
        log.format = log.format.or(h.format);
        if !log.parts.iter().any(|(_, p)| p.path == h.path)
            && let Ok(meta) = fs::symlink_metadata(h.path)
        {
            let modified_us = modified_us(&meta);
            let order = if log.one {
                Order::of("", "", modified_us)
            } else {
                let number = beside.map_or(s.number, |(_, n)| n);
                Order {
                    number,
                    older: number > 0 || s.packing != Packing::None || !s.date.is_empty(),
                    ..Order::of(&folder_date, &s.date, modified_us)
                }
            };
            let part = Part {
                path: h.path.to_path_buf(),
                size: meta.len(),
                modified_us,
                packing: s.packing,
                guard: Guard::None,
            };
            log.parts.push((order, part));
            self.by_path.insert(h.path.to_path_buf(), at);
        }
    }

    fn open_files(&mut self) {
        let proc = self.places.root.join("proc");
        let Ok(all) = fs::read_dir(&proc) else { return };
        let mut seen = HashSet::new();
        for entry in all.flatten() {
            if self.walk.over() {
                return;
            }
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            let folder = entry.path();
            let Ok(fds) = fs::read_dir(folder.join("fd")) else {
                continue;
            };
            for fd in fds.flatten() {
                if self.walk.over() {
                    return;
                }
                let link = fd.path();
                let Ok(target) = fs::read_link(&link) else { continue };
                if !is_on_disk(&target) || seen.contains(&target) {
                    continue;
                }
                let number = fd.file_name();
                let info = fs::read_to_string(folder.join("fdinfo").join(&number)).unwrap_or_default();
                let Some(flags) = write_flags(&info) else { continue };
                seen.insert(target.clone());
                let output = matches!(number.to_str(), Some("1" | "2"));
                if self.is_written_log(&target, &link, flags, output)
                    && let Ok(real) = self.walk.resolve(&target, LINKS)
                {
                    let name = process_name(&folder);
                    self.insert(Hit {
                        own: is_log_name(&real),
                        path: &real,
                        found: Found::Open(pid),
                        program: name,
                        format: None,
                        one: None,
                    });
                }
            }
        }
    }

    fn is_written_log(&mut self, target: &Path, link: &Path, flags: i32, output: bool) -> bool {
        let named = is_log_name(target);
        let appends = flags & libc::O_APPEND != 0;
        if (!named && !(appends && flags & libc::O_ACCMODE == libc::O_WRONLY)) || is_build_cache(target) {
            return false;
        }
        let Ok(real) = self.real(target) else { return false };
        let same = |a: Metadata, b: Metadata| (a.dev(), a.ino()) == (b.dev(), b.ino());
        // the process may live in a container, where the same path is another file
        if !fs::metadata(link).is_ok_and(|a| fs::metadata(&real).is_ok_and(|b| same(a, b))) {
            return false;
        }
        named || self.reads_as_log(&real, output)
    }

    fn reads_as_log(&self, path: &Path, output: bool) -> bool {
        let Ok(text) = sample(path) else { return false };
        !text.is_empty() && !is_binary(&text) && (output || starts_with_times(&text))
    }

    fn rotation(&mut self) {
        let mut configs: Vec<PathBuf> = ["etc/logrotate.conf", "usr/etc/logrotate.conf"]
            .iter()
            .map(|p| self.places.root.join(p))
            .collect();
        for folder in ["etc/logrotate.d", "usr/etc/logrotate.d"] {
            configs.push(self.places.root.join(folder));
        }
        let mut seen = HashSet::new();
        while let Some(config) = configs.pop() {
            if self.walk.over() {
                return;
            }
            if !seen.insert(config.clone()) {
                continue;
            }
            if config.is_dir() {
                const LEFT_OVER: &[&str] = &[
                    "~",
                    ".rpmsave",
                    ".rpmnew",
                    ".rpmorig",
                    ".dpkg-old",
                    ".dpkg-dist",
                    ".pacnew",
                ];
                let names = self.walk.list(&config);
                let names = names.names.iter().filter(|n| !LEFT_OVER.iter().any(|e| n.ends_with(e)));
                configs.extend(names.map(|n| config.join(n)));
                continue;
            }
            let Some(text) = read_config(&config) else { continue };
            let program = config.file_name().map(|n| n.to_string_lossy().into_owned());
            let program = program.filter(|n| n != "logrotate.conf");
            let rules = rotation_rules(&text);
            configs.extend(rules.include.iter().map(|i| self.places.at(i)));
            for (pattern, old_folder) in rules.logs {
                for (path, _) in self.walk.expand(&self.places.at(&pattern)) {
                    let Ok(real) = self.real(&path) else {
                        continue;
                    };
                    let own = is_log_name(&real) || self.is_direct(&path, &real);
                    self.insert(Hit {
                        own,
                        path: &real,
                        found: Found::Rotation,
                        program: program.clone(),
                        format: None,
                        one: None,
                    });
                    if let Some(old) = &old_folder
                        && let Some(log) = self
                            .logs
                            .iter_mut()
                            .find(|l| l.parts.iter().any(|(_, p)| p.path == real))
                    {
                        let beside = real.parent().unwrap_or(Path::new("/"));
                        log.old_folder = Some(match old.starts_with('/') {
                            true => self.places.at(old),
                            false => beside.join(old),
                        });
                    }
                }
            }
        }
    }

    fn units(&mut self) {
        let p = self.places;
        let system = [
            "etc/systemd/system",
            "run/systemd/system",
            "usr/lib/systemd/system",
            "lib/systemd/system",
        ];
        let user = ["etc/systemd/user", "usr/lib/systemd/user"];
        let mut folders: Vec<(PathBuf, bool)> = vec![(p.config.join("systemd/user"), true)];
        folders.push((p.data.join("systemd/user"), true));
        folders.extend(system.iter().map(|f| (p.root.join(f), false)));
        folders.extend(user.iter().map(|f| (p.root.join(f), true)));
        let mut seen = HashSet::new();
        for (folder, of_user) in folders {
            let Ok(real) = self.walk.resolve(&folder, LINKS) else {
                continue;
            };
            if !seen.insert(real) {
                continue;
            }
            for name in &self.walk.list(&folder).names {
                if self.walk.over() {
                    return;
                }
                let at = folder.join(name);
                if let Some(unit) = name.strip_suffix(".d").filter(|n| n.ends_with(".service")) {
                    for part in &self.walk.list(&at).names {
                        if part.ends_with(".conf") {
                            self.unit(&at.join(part), unit, of_user);
                        }
                    }
                } else if name.ends_with(".service") {
                    self.unit(&at, name, of_user);
                }
            }
        }
    }

    fn unit(&mut self, file: &Path, unit: &str, of_user: bool) {
        let Ok(real) = self.walk.resolve(file, LINKS) else {
            return;
        };
        let Some(text) = read_config(&real) else { return };
        let name = unit.trim_end_matches(".service");
        let program = name.split('@').next().unwrap_or(name).to_string();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            let patterns: Vec<PathBuf> = match key.trim() {
                "StandardOutput" | "StandardError" => ["file:", "append:", "truncate:"]
                    .iter()
                    .filter_map(|kind| value.strip_prefix(kind))
                    .filter_map(|path| self.unit_path(path, name, of_user))
                    .collect(),
                "LogsDirectory" => value
                    .split_whitespace()
                    .filter_map(|f| self.unit_path(&format!("%L/{}/*", f.split(':').next()?), name, of_user))
                    .collect(),
                _ => continue,
            };
            let whole = key.trim() != "LogsDirectory";
            let paths: Vec<_> = patterns.iter().flat_map(|p| self.walk.expand(p)).collect();
            for (path, _) in paths {
                let Ok(real) = self.real(&path) else {
                    continue;
                };
                if whole || is_log_name(&path) {
                    self.insert(Hit {
                        own: is_log_name(&real),
                        path: &real,
                        found: Found::Unit(unit.to_string()),
                        program: Some(program.clone()),
                        format: None,
                        one: None,
                    });
                }
            }
        }
    }

    fn unit_path(&self, text: &str, name: &str, of_user: bool) -> Option<PathBuf> {
        let mut out = String::new();
        let mut chars = text.chars();
        let show = |p: &Path| p.to_string_lossy().into_owned();
        let system = |p: &str| show(&self.places.at(p));
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            out += &match chars.next()? {
                '%' => "%".into(),
                'h' if of_user => show(&self.places.home),
                'h' => system("/root"),
                'L' if of_user => show(&self.places.state.join("log")),
                'L' => system("/var/log"),
                'S' if of_user => show(&self.places.state),
                'S' => system("/var/lib"),
                'C' if of_user => show(&self.places.cache),
                'C' => system("/var/cache"),
                't' if of_user => show(&self.places.runtime),
                't' => system("/run"),
                'n' => format!("{name}.service"),
                'N' => name.to_string(),
                'p' => name.split('@').next()?.to_string(),
                _ => "*".into(),
            };
        }
        let path = PathBuf::from(&out);
        match text.starts_with('%') {
            true => path.is_absolute().then_some(path),
            false => out.starts_with('/').then(|| self.places.at(&out)),
        }
    }

    fn siblings(&mut self) {
        let mut at = 0;
        while at < self.logs.len() {
            self.add_siblings(at);
            at += 1;
        }
    }

    fn finish(mut self) -> Listing {
        self.siblings();
        let mut sources = Vec::new();
        for mut log in std::mem::take(&mut self.logs) {
            log.parts.sort_by(|a, b| a.0.cmp(&b.0));
            log.parts.truncate(PARTS_CAP);
            let parts: Vec<Part> = log.parts.into_iter().map(|(_, p)| p).collect();
            let Some(first) = parts.first().cloned() else { continue };
            let is_added = log.found.contains(&Found::Added);
            let is_open = log.found.iter().any(|f| matches!(f, Found::Open(_)));
            if !is_added && !is_open && parts.iter().all(|p| p.size == 0) {
                continue;
            }
            let closed = log.closed.or_else(|| self.check(&parts, log.format.is_some()));
            if closed == Some(Why::Binary) && !is_added {
                continue;
            }
            sources.push(Source {
                program: log.program.unwrap_or_else(|| name_from(&first.path)),
                path: first.path,
                found: log.found,
                size: first.size,
                modified_us: first.modified_us,
                closed,
                format: log.format,
                parts,
            });
        }
        sources.sort_by_key(|s| std::cmp::Reverse(s.modified_us));
        Listing {
            sources,
            closed: self.walk.closed.into_iter().collect(),
            cut_short: self.walk.cut,
        }
    }

    fn add_siblings(&mut self, at: usize) {
        let log = &self.logs[at];
        if log.one {
            return;
        }
        let mut folders: Vec<PathBuf> = log.old_folder.iter().cloned().collect();
        folders.extend(
            log.parts
                .iter()
                .filter_map(|(_, p)| p.path.parent())
                .map(Path::to_path_buf),
        );
        folders.sort();
        folders.dedup();
        let (key, old) = (log.key.clone(), log.old_folder.clone());
        let Some(base) = key.rsplit('/').next().map(str::to_string) else {
            return;
        };
        let stem = base.rsplit_once('.').map_or(base.as_str(), |(stem, _)| stem);
        for folder in folders {
            for name in self.walk.list(&folder).names.iter().filter(|n| n.starts_with(stem)) {
                let s = split(name);
                if s.base != base && s.beside.as_ref().is_none_or(|(b, _)| *b != base) {
                    continue;
                }
                let path = folder.join(name);
                let Ok(real) = self.real(&path) else {
                    continue;
                };
                let found = self.logs[at].found[0].clone();
                let own = real == path && self.logs[at].parts.iter().any(|(_, p)| self.own.contains(&p.path));
                self.insert(Hit {
                    own,
                    path: &real,
                    found,
                    program: None,
                    format: None,
                    one: (old.as_ref() == Some(&folder)).then_some(&key),
                });
            }
        }
    }

    fn check(&self, parts: &[Part], sure: bool) -> Option<Why> {
        if !readable(&parts[0].path) {
            return Some(Why::Denied);
        }
        if sure {
            return None;
        }
        let part = parts.iter().find(|p| p.size > 0 && p.packing == Packing::None)?;
        match sample(&part.path) {
            Ok(text) => is_binary(&text).then_some(Why::Binary),
            Err(e) if e.kind() == ErrorKind::PermissionDenied => Some(Why::Denied),
            Err(_) => Some(Why::Missing),
        }
    }
}

impl Order {
    fn of(folder: &str, file: &str, modified_us: u64) -> Order {
        Order {
            older: false,
            date: std::cmp::Reverse(format!("{folder}{file}")),
            number: 0,
            modified: std::cmp::Reverse(modified_us),
        }
    }
}

pub fn open_to_read(path: &Path) -> io::Result<File> {
    // reading must not make the disk write an access time, and a FIFO put in the file's place must not block
    let open = |flags| {
        OpenOptions::new()
            .read(true)
            .custom_flags(flags | libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(path)
    };
    let file = match open(libc::O_NOATIME) {
        Err(e) if e.raw_os_error() == Some(libc::EPERM) => open(0)?,
        other => other?,
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(ErrorKind::InvalidInput, Why::NotAFile.text()));
    }
    Ok(file)
}

pub fn modified_us(meta: &Metadata) -> u64 {
    u64::try_from(meta.mtime() * 1_000_000 + meta.mtime_nsec() / 1000).unwrap_or(0)
}

fn readable(path: &Path) -> bool {
    CString::new(path.as_os_str().as_bytes()).is_ok_and(|p| unsafe { libc::access(p.as_ptr(), libc::R_OK) } == 0)
}

fn sample(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = open_to_read(path)?;
    let mut out = Vec::new();
    (&mut file).take(SAMPLE as u64).read_to_end(&mut out)?;
    let len = file.metadata()?.len();
    // a log cut off by a power loss can start with NULs, so its end is looked at too
    if len > SAMPLE as u64 && is_binary(&out) {
        file.seek(SeekFrom::Start(len - SAMPLE as u64))?;
        out.clear();
        file.take(SAMPLE as u64).read_to_end(&mut out)?;
    }
    Ok(out)
}

fn is_binary(bytes: &[u8]) -> bool {
    let control = |b: &u8| (*b < 0x20 && !b"\t\n\r\x08\x0c\x1b".contains(b)) || *b == 0x7f;
    let odd = bytes.iter().filter(|b| control(b)).count();
    let broken: usize = bytes.utf8_chunks().map(|c| c.invalid().len()).sum();
    odd * 10 > bytes.len() || broken * 4 > bytes.len()
}

fn starts_with_times(text: &[u8]) -> bool {
    let text = String::from_utf8_lossy(text);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).take(20).collect();
    let timed = lines.iter().filter(|l| {
        let head: String = l.chars().take(40).collect();
        head.matches(':').count() >= 2 && head.chars().filter(char::is_ascii_digit).count() >= 6
    });
    timed.count() * 2 >= lines.len().max(1)
}

fn is_log_name(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let base = split(&name).base;
    let in_logs = path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|p| p == "log" || p == "logs");
    [".log", "_log", "-log", ".err"].iter().any(|e| base.ends_with(e))
        || base.starts_with("log.")
        || base == "nohup.out"
        || base == "catalina.out"
        || (in_logs && [".txt", ".out"].iter().any(|e| base.ends_with(e)))
        || path.starts_with("/var/log")
}

/// In a folder the user added.
fn is_added_log(path: &Path) -> bool {
    is_log_name(path) || path.extension().is_some_and(|e| e == "txt" || e == "json")
}

fn is_build_cache(path: &Path) -> bool {
    const FOLDERS: &[&str] = &[
        "node_modules",
        ".git",
        ".cargo",
        ".gradle",
        ".m2",
        "__pycache__",
        "_cacache",
        "sccache",
        "ccache",
        "go-build",
        "bazel",
        ".tox",
        "CMakeFiles",
        ".next",
        ".turbo",
    ];
    let parts: Vec<_> = path.components().map(|c| c.as_os_str()).collect();
    parts.iter().any(|p| FOLDERS.iter().any(|f| p == f))
        || parts
            .windows(2)
            .any(|w| w[0] == "target" && (w[1] == "debug" || w[1] == "release"))
}

fn is_on_disk(target: &Path) -> bool {
    let bytes = target.as_os_str().as_bytes();
    bytes.starts_with(b"/")
        && !bytes.ends_with(b" (deleted)")
        && !["/dev", "/proc", "/sys"].iter().any(|p| target.starts_with(p))
        && !bytes.starts_with(b"/memfd:")
}

fn write_flags(info: &str) -> Option<i32> {
    let flags = info.lines().find_map(|l| l.strip_prefix("flags:"))?;
    let flags = i32::from_str_radix(flags.trim(), 8).ok()?;
    (flags & libc::O_ACCMODE != libc::O_RDONLY).then_some(flags)
}

fn process_name(folder: &Path) -> Option<String> {
    let comm = fs::read_to_string(folder.join("comm")).ok()?.trim_end().to_string();
    let exe = fs::read_link(folder.join("exe")).ok();
    let exe = exe.as_deref().and_then(Path::file_name).and_then(|n| n.to_str());
    // the kernel cuts `comm` at 15 bytes
    Some(match exe {
        Some(exe) if comm.len() == 15 && exe.starts_with(&comm) => exe.to_string(),
        _ => comm,
    })
}

fn read_config(path: &Path) -> Option<String> {
    let mut text = String::new();
    open_to_read(path)
        .ok()?
        .take(CONFIG_CAP)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

#[derive(Default)]
struct Rules {
    include: Vec<String>,
    logs: Vec<(String, Option<String>)>,
}

fn rotation_rules(text: &str) -> Rules {
    let mut out = Rules::default();
    let mut pending: Vec<String> = Vec::new();
    let (mut inside, mut script) = (false, false);
    let mut old = None;
    for line in text.lines() {
        let mut line = line.trim();
        let word = line.split_whitespace().next().unwrap_or("");
        if script {
            script = word != "endscript";
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if !inside {
            if let Some(path) = line.strip_prefix("include ") {
                out.include.push(path.trim().to_string());
                continue;
            }
            let (paths, opens) = match line.split_once('{') {
                Some((before, after)) => {
                    inside = true;
                    line = after.trim();
                    (before, true)
                }
                None => (line, false),
            };
            let paths = quoted_words(paths);
            if paths.iter().all(|p| p.starts_with(['/', '~'])) {
                pending.extend(paths);
            }
            if !opens {
                continue;
            }
        }
        let word = line.split_whitespace().next().unwrap_or("");
        match word {
            "postrotate" | "prerotate" | "firstaction" | "lastaction" | "preremove" => script = true,
            "olddir" => old = line.split_whitespace().nth(1).map(str::to_string),
            _ => {}
        }
        if line.ends_with('}') {
            inside = false;
            let old = old.take();
            out.logs.extend(pending.drain(..).map(|p| (p, old.clone())));
        }
    }
    out
}

fn quoted_words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line.trim();
    while !rest.is_empty() {
        let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''));
        let body = if quote.is_some() { &rest[1..] } else { rest };
        let end = body
            .find(|c: char| quote.map_or(c.is_whitespace(), |q| c == q))
            .unwrap_or(body.len());
        out.push(body[..end].to_string());
        rest = body[end..].trim_start_matches(['"', '\'']).trim_start();
    }
    out
}

fn undated(folder: &Path) -> (PathBuf, String) {
    let mut out = PathBuf::new();
    let mut date = String::new();
    for c in folder.components() {
        let name = c.as_os_str();
        match name.to_str().and_then(strip_date) {
            Some((rest, digits)) => {
                date += &digits;
                out.push(format!("{rest}*"));
            }
            _ => out.push(name),
        }
    }
    (out, date)
}

fn name_from(path: &Path) -> String {
    const VAGUE: &[&str] = &["access", "error", "main", "output", "log", "nohup", "debug", "server"];
    let base = path
        .file_name()
        .map(|n| split(&n.to_string_lossy()).base)
        .unwrap_or_default();
    let stem = base.split(['.', '_']).next().unwrap_or_default().to_string();
    if stem.is_empty() || VAGUE.contains(&stem.as_str()) {
        let above = path
            .ancestors()
            .skip(1)
            .filter_map(Path::file_name)
            .map(|n| n.to_string_lossy());
        if let Some(name) = above.into_iter().find(|n| n != "log" && n != "logs") {
            return name.into_owned();
        }
    }
    stem
}

#[cfg(test)]
mod tests;
