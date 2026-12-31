//! What on this computer takes space and may go. It only looks.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, SystemTime};

use schema::open_files::mounts::{Mount, Table};

use super::systemd::Ran;
use super::{changes, find_files};

mod caches;
mod developer;
mod measure;
mod system;
mod tools;
mod trash;

#[cfg(test)]
mod tests;

const TOOL_LIMIT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    ComesBack,
    LosesPast,
    LookFirst,
}

/// How an item goes. Nothing here runs it: a command is only text to copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Removal {
    Command { line: String, root: bool },
    /// The user's own files: `paths` may be moved to the Trash.
    Trash,
    InProgram(String),
    /// There is nothing to run; the text says what happens instead.
    ByItself(String),
}

/// Why less, or more, than `bytes` may come free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doubt {
    SharedNames,
    SharedData,
    Open,
    Unread,
    Estimate,
}

impl Doubt {
    pub fn text(self) -> &'static str {
        match self {
            Doubt::SharedNames => "Some files are also used from somewhere else.",
            Doubt::SharedData => {
                "This disk can share data between copies and snapshots, so less may come free."
            }
            Doubt::Open => "A running program has some of these files open.",
            Doubt::Unread => "Some of it could not be read, so there may be more.",
            Doubt::Estimate => "The size is worked out from a list, so it is rough.",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disk {
    pub mount: PathBuf,
    pub fstype: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Stable for the same thing from one run to the next.
    pub id: String,
    pub name: String,
    pub what: String,
    pub loses: String,
    pub group: Group,
    /// Up to this much comes free; `None` when it could not be told.
    pub bytes: Option<u64>,
    /// Why there is no size.
    pub unknown: Option<String>,
    pub doubts: Vec<Doubt>,
    pub oldest: Option<SystemTime>,
    pub newest: Option<SystemTime>,
    pub disk: Option<Disk>,
    pub paths: Vec<PathBuf>,
    pub removal: Removal,
    /// The program that uses it is running now.
    pub running: bool,
}

impl Item {
    fn new(id: impl Into<String>, name: impl Into<String>, group: Group) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            what: String::new(),
            loses: String::new(),
            group,
            bytes: None,
            unknown: None,
            doubts: Vec::new(),
            oldest: None,
            newest: None,
            disk: None,
            paths: Vec::new(),
            removal: Removal::Trash,
            running: false,
        }
    }

    fn says(mut self, what: impl Into<String>, loses: impl Into<String>) -> Self {
        self.what = what.into();
        self.loses = loses.into();
        self
    }

    fn by(mut self, removal: Removal) -> Self {
        self.removal = removal;
        self
    }

    fn cant_tell(mut self, why: impl Into<String>) -> Self {
        self.bytes = None;
        self.unknown = Some(why.into());
        self
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub comes_back: u64,
    pub loses_past: u64,
    pub look_first: u64,
}

impl Totals {
    pub fn all(self) -> u64 {
        self.comes_back + self.loses_past + self.look_first
    }
}

/// The rules never offer the same files in two items, so a sum counts nothing twice.
pub fn totals<'a>(items: impl IntoIterator<Item = &'a Item>) -> Totals {
    let mut out = Totals::default();
    for item in items {
        let sum = match item.group {
            Group::ComesBack => &mut out.comes_back,
            Group::LosesPast => &mut out.loses_past,
            Group::LookFirst => &mut out.look_first,
        };
        *sum += item.bytes.unwrap_or(0);
    }
    out
}

#[derive(Debug)]
pub enum Event {
    Item(Box<Item>),
    Done,
}

/// A running look; dropping it stops it.
pub struct Run {
    pub events: Receiver<Event>,
    cancel: Arc<AtomicBool>,
}

impl Run {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.cancel();
    }
}

type Runner = dyn Fn(Duration, &AtomicBool, &str, &[&str]) -> io::Result<Ran> + Send + Sync;
type Rule = fn(&Env, &Out);

const RULES: [Rule; 13] = [
    trash::look,
    caches::thumbnails,
    system::packages,
    caches::apps,
    system::journal,
    system::core_dumps,
    developer::caches,
    developer::build_folders,
    tools::flatpak,
    tools::snap,
    tools::containers,
    system::snapshots,
    system::kernels,
];

/// What the running programs are and hold open.
#[derive(Default)]
struct Programs {
    names: HashSet<String>,
    open: Vec<PathBuf>,
}

impl Programs {
    fn read(proc: &Path) -> Self {
        let mut out = Self::default();
        let Ok(entries) = fs::read_dir(proc) else {
            return out;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !entry.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            if let Ok(comm) = fs::read_to_string(dir.join("comm")) {
                out.names.insert(comm.trim().to_lowercase());
            }
            if let Some(name) = fs::read_link(dir.join("exe")).ok().as_deref().and_then(Path::file_name) {
                out.names.insert(name.to_string_lossy().to_lowercase());
            }
            let fds = fs::read_dir(dir.join("fd")).into_iter().flatten().flatten();
            let held = fds.map(|fd| fd.path()).chain([dir.join("cwd")]);
            out.open.extend(held.filter_map(|p| fs::read_link(p).ok()).filter(|p| p.is_absolute()));
        }
        out.open.sort();
        out.open.dedup();
        out
    }

    fn holds(&self, folder: &Path) -> bool {
        let at = self.open.partition_point(|p| p.as_path() < folder);
        self.open.get(at).is_some_and(|p| p.starts_with(folder))
    }
}

struct Env {
    /// The top of the system's own folders.
    root: PathBuf,
    vars: HashMap<String, OsString>,
    uid: u32,
    mounts: Table,
    programs: Programs,
    now: SystemTime,
    limit: Duration,
    run: Box<Runner>,
    cancel: Arc<AtomicBool>,
}

impl Env {
    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn run(&self, program: &str, args: &[&str]) -> io::Result<Ran> {
        (self.run)(self.limit, &self.cancel, program, args)
    }

    /// What a tool wrote, or why that is not known.
    fn ask(&self, program: &str, args: &[&str]) -> Result<String, String> {
        match self.run(program, args) {
            Ok(ran) if ran.ok => Ok(ran.stdout),
            Ok(_) => Err(format!("{program} could not answer")),
            Err(e) if e.kind() == ErrorKind::TimedOut => Err(format!("{program} took too long")),
            Err(_) => Err(format!("{program} could not be run")),
        }
    }

    fn has(&self, program: &str) -> bool {
        let path = self.vars.get("PATH");
        path.into_iter()
            .flat_map(std::env::split_paths)
            .any(|dir| dir.is_absolute() && dir.join(program).is_file())
    }

    fn home(&self) -> Result<PathBuf, String> {
        let value = self.vars.get("HOME").ok_or("HOME is not set")?;
        self.own(Path::new(value), "HOME")
    }

    fn own(&self, path: &Path, name: &str) -> Result<PathBuf, String> {
        let odd = |why: &str| format!("{name} {why}, so nothing was looked at");
        if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
            return Err(odd("is not a full path"));
        }
        let real = fs::canonicalize(path).map_err(|_| odd("names no folder"))?;
        let meta = fs::metadata(&real).map_err(|_| odd("names no folder"))?;
        if !meta.is_dir() || meta.uid() != self.uid {
            return Err(odd("names no folder of yours"));
        }
        if real.parent().is_none() {
            return Err(odd("is the whole computer"));
        }
        Ok(real)
    }

    /// The folder `var` names, else `below` the home folder. `Ok(None)` when there is none.
    fn folder(&self, var: &str, below: &str) -> Result<Option<PathBuf>, String> {
        let home = self.home()?;
        let (path, name) = match self.vars.get(var) {
            Some(value) => (PathBuf::from(value), var),
            None => {
                let path = home.join(below);
                if fs::symlink_metadata(&path).is_err() {
                    return Ok(None);
                }
                (path, "The folder")
            }
        };
        let real = self.own(&path, name)?;
        if home.starts_with(&real) {
            return Err(format!("{name} takes in the whole home folder, so nothing was looked at"));
        }
        Ok(Some(real))
    }

    fn cache(&self) -> Result<Option<PathBuf>, String> {
        self.folder("XDG_CACHE_HOME", ".cache")
    }

    fn mount(&self, path: &Path) -> Option<&Mount> {
        self.mounts
            .all()
            .filter(|m| !m.point.is_empty() && path.starts_with(bytes_path(&m.point)))
            .max_by_key(|m| (m.point.len(), m.id))
    }

    fn is_mount(&self, path: &Path) -> bool {
        self.mounts.all().any(|m| !m.point.is_empty() && bytes_path(&m.point) == path)
    }

    /// A real folder, not a link to one and not another disk.
    fn plain_folder(&self, path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) && !self.is_mount(path)
    }
}

fn bytes_path(bytes: &[u8]) -> &Path {
    Path::new(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes))
}

struct Out<'a> {
    env: &'a Env,
    events: Sender<Event>,
}

impl Out<'_> {
    fn send(&self, mut item: Item) {
        if self.env.stopped() {
            return;
        }
        if let Some(mount) = item.paths.first().and_then(|p| self.env.mount(p)) {
            item.disk = Some(Disk {
                mount: bytes_path(&mount.point).to_path_buf(),
                fstype: mount.fstype.clone(),
            });
            let shares = ["btrfs", "xfs", "bcachefs", "zfs"].contains(&mount.fstype.as_str());
            if shares && item.bytes.is_some() {
                item.doubts.push(Doubt::SharedData);
            }
        }
        let _ = self.events.send(Event::Item(Box::new(item)));
    }
}

/// Looks in the background; items arrive as each rule gets to them.
pub fn start() -> Run {
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    start_with(&RULES, cancel, move || Env {
        root: PathBuf::from("/"),
        vars: std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v)))
            .collect(),
        uid: unsafe { libc::getuid() },
        mounts: find_files::mounts(),
        programs: Programs::read(Path::new("/proc")),
        now: SystemTime::now(),
        limit: TOOL_LIMIT,
        run: Box::new(|limit, cancel, program, args| changes::run_within(limit, cancel, program, args)),
        cancel: stop,
    })
}

fn start_with(
    rules: &'static [Rule],
    cancel: Arc<AtomicBool>,
    env: impl FnOnce() -> Env + Send + 'static,
) -> Run {
    let (tx, events) = mpsc::channel();
    let spawned = thread::Builder::new().name("free-space".into()).spawn(move || {
        find_files::lower_priority();
        let env = env();
        // a thread each, so one that is slow or fails holds up no other
        thread::scope(|s| {
            let running: Vec<_> = rules
                .iter()
                .map(|rule| {
                    let out = Out { env: &env, events: tx.clone() };
                    s.spawn(move || rule(out.env, &out))
                })
                .collect();
            for rule in running {
                let _ = rule.join();
            }
        });
        let _ = tx.send(Event::Done);
    });
    // without a thread the sender is gone, which the reader sees as the end
    drop(spawned);
    Run { events, cancel }
}
