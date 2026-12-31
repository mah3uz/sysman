use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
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
mod cargo;
pub mod clear;
mod developer;
mod handling;
mod hold;
#[cfg(any(test, debug_assertions, feature = "test-support"))]
#[cfg_attr(any(test, feature = "test-support"), allow(dead_code))]
pub mod made_up;
mod measure;
mod own;
mod system;
mod tools;
mod trash;

pub use handling::{Handling, Way};
pub use hold::Thrown;

#[cfg(test)]
mod tests;

const TOOL_LIMIT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    ComesBack,
    LosesPast,
    LookFirst,
}

/// How sure sysman is of an item. What it did not judge is never removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Level {
    #[default]
    Never,
    /// A rule names it.
    Known,
    /// Only the person can know whether it is still needed; `Item::warning` says why.
    YourDecision,
}

/// How an item goes. A `Command` is only text to copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Removal {
    Command {
        line: String,
        root: bool,
    },
    /// The user's own files: `paths` may be moved to the Trash.
    Trash,
    /// The Trash can't take them, so they can only be removed for good.
    Delete {
        why: String,
    },
    Empty,
    /// A tool that sysman may run itself, with these words after its name.
    Tool {
        program: &'static str,
        words: Vec<OsString>,
    },
    InProgram(String),
    /// There is nothing to run; the text says what happens instead.
    ByItself {
        when: String,
        text: String,
    },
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
            Doubt::SharedData => "This disk can share data between copies and snapshots, so less may come free.",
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
    pub source: OsString,
    pub space: Option<Space>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    pub total: u64,
    /// What the user can still write, so less than what is unused where some is kept for the system.
    pub free: u64,
}

impl Space {
    fn of(path: &Path) -> Option<Self> {
        let s = rustix::fs::statvfs(path).ok()?;
        (s.f_blocks > 0).then(|| Self {
            total: s.f_blocks * s.f_frsize,
            free: s.f_bavail * s.f_frsize,
        })
    }
}

impl Disk {
    /// Several mounts can show the same disk.
    pub fn same(&self, other: &Disk) -> bool {
        self.mount == other.mount
            || (self.source == other.source
                && self.fstype == other.fstype
                && self.source.as_encoded_bytes().starts_with(b"/"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Thumbnails,
    Cache,
    Unknown,
    Developer,
    Libraries,
    Build,
    Trash,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Stable for the same thing from one run to the next.
    pub id: String,
    pub name: String,
    pub what: String,
    pub loses: String,
    pub group: Group,
    pub level: Level,
    /// What a person has to know before deciding; only with `Level::YourDecision`.
    pub warning: Option<String>,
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
    pub program: Option<String>,
    /// That program, or the tool that clears it, as it is called when it runs; only where it is known which.
    pub runs: Option<String>,
    pub refused: Option<String>,
    pub project: Option<PathBuf>,
    place: Option<Place>,
    seen: Vec<hold::Seen>,
}

impl Item {
    pub(crate) fn of(self, program: &str) -> Self {
        let runs = Some(program.to_owned());
        Self { runs, ..self }
    }

    pub(crate) fn new(id: impl Into<String>, name: impl Into<String>, group: Group) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            what: String::new(),
            loses: String::new(),
            group,
            level: Level::Never,
            warning: None,
            bytes: None,
            unknown: None,
            doubts: Vec::new(),
            oldest: None,
            newest: None,
            disk: None,
            paths: Vec::new(),
            runs: None,
            removal: Removal::Trash,
            running: false,
            program: None,
            refused: None,
            project: None,
            place: None,
            seen: Vec::new(),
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

    /// Leaves it to the person; what is not sure never counts among what comes back by itself.
    fn decide(&mut self, warning: &str) {
        self.level = Level::YourDecision;
        self.group = Group::LookFirst;
        self.warning = Some(match self.warning.take() {
            Some(before) => format!("{before} {warning}"),
            None => warning.into(),
        });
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
    /// The part of `look_first` that sysman is not sure of.
    pub your_decision: u64,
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
        if item.level == Level::YourDecision {
            out.your_decision += item.bytes.unwrap_or(0);
        }
    }
    out
}

/// Below this, all together, there is nothing to bother a person with.
pub const WORTH: u64 = 100_000_000;

/// An item whose size is not known could be large, so with one there may be something.
pub fn nothing_worth(items: &[Item]) -> bool {
    items.iter().all(|i| i.bytes.is_some()) && totals(items).all() < WORTH
}

pub fn disks(items: &[Item]) -> Vec<&Disk> {
    let mut out: Vec<&Disk> = Vec::new();
    for disk in items.iter().filter_map(|i| i.disk.as_ref()) {
        if !out.iter().any(|d| d.same(disk)) {
            out.push(disk);
        }
    }
    out
}

#[derive(Debug, PartialEq)]
pub struct Project<'a> {
    pub name: String,
    pub folder: &'a Path,
    pub items: Vec<&'a Item>,
    pub bytes: u64,
}

pub fn projects(items: &[Item]) -> Vec<Project<'_>> {
    let mut out: Vec<Project> = Vec::new();
    for item in items {
        let Some(folder) = item.project.as_deref() else {
            continue;
        };
        let bytes = item.bytes.unwrap_or(0);
        if let Some(project) = out.iter_mut().find(|p| p.folder == folder) {
            project.items.push(item);
            project.bytes += bytes;
        } else {
            out.push(Project {
                name: find_files::shown(folder.file_name().unwrap_or_default()),
                folder,
                items: vec![item],
                bytes,
            });
        }
    }
    out.sort_by_key(|p| std::cmp::Reverse(p.bytes));
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// The path is the whole item, so ticking one is ticking the other.
    Whole,
    /// The item has other folders too, which would go with it.
    OneOf,
    Inside,
}

pub fn item_at<'a>(items: &'a [Item], path: &Path) -> Option<(&'a Item, Part)> {
    let all = items.iter().flat_map(|item| item.paths.iter().map(move |p| (item, p)));
    // one item can lie inside another, and the nearest is the one that is meant
    let (item, found) = all
        .filter(|(_, p)| path.starts_with(p))
        .max_by_key(|(_, p)| p.components().count())?;
    let part = match item.paths.len() {
        _ if found != path => Part::Inside,
        1 => Part::Whole,
        _ => Part::OneOf,
    };
    Some((item, part))
}

#[derive(Debug)]
pub enum Event {
    /// The disk of the home folder, which is there even when nothing is found.
    Home(Disk),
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
            // sysman opens these folders itself, to look at them
            let own = entry.file_name().to_str() == Some(std::process::id().to_string().as_str());
            let fds = fs::read_dir(dir.join("fd")).into_iter().flatten().flatten();
            let fds = fds.filter(|_| !own).map(|fd| fd.path());
            let held = fds.chain([dir.join("cwd"), dir.join("exe")]);
            out.open
                .extend(held.filter_map(|p| fs::read_link(p).ok()).filter(|p| p.is_absolute()));
        }
        out.open.sort();
        out.open.dedup();
        out
    }

    /// By the first word, as some programs write what they do behind their name.
    fn runs(&self, program: &str) -> bool {
        self.names.contains(program) || self.names.iter().any(|n| n.split(' ').next() == Some(program))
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
    fn here(cancel: Arc<AtomicBool>) -> Self {
        Self {
            root: PathBuf::from("/"),
            vars: std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v)))
                .collect(),
            uid: unsafe { libc::getuid() },
            mounts: find_files::mounts(),
            programs: Programs::read(Path::new("/proc")),
            now: hold::file_clock(),
            limit: TOOL_LIMIT,
            run: Box::new(changes::run_within),
            cancel,
        }
    }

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
        self.program(program).is_some()
    }

    fn program(&self, name: &str) -> Option<PathBuf> {
        std::env::split_paths(self.vars.get("PATH")?)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(name))
            .find(|file| file.is_file())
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
        // an empty one counts as not set by the XDG base directory specification
        let set = self
            .vars
            .get(var)
            .filter(|v| !(v.is_empty() && var.starts_with("XDG_")));
        let (path, name) = match set {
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
            return Err(format!(
                "{name} takes in the whole home folder, so nothing was looked at"
            ));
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

    fn disk(&self, path: &Path) -> Option<Disk> {
        let mount = self.mount(path)?;
        Some(Disk {
            mount: bytes_path(&mount.point).to_path_buf(),
            fstype: mount.fstype.clone(),
            source: bytes_path(&mount.source).into(),
            space: Space::of(path),
        })
    }

    fn is_mount(&self, path: &Path) -> bool {
        self.mounts
            .all()
            .any(|m| !m.point.is_empty() && bytes_path(&m.point) == path)
    }

    fn attached(&self, path: &Path) -> bool {
        let points = self.mounts.all().filter(|m| !m.point.is_empty());
        points
            .map(|m| bytes_path(&m.point))
            .any(|point| point.starts_with(path))
    }

    /// Why this is nothing to remove, whatever the person says.
    fn never(&self, path: &Path) -> Option<String> {
        let home = match self.home() {
            Ok(home) => home,
            Err(why) => return Some(why),
        };
        let real = |path: PathBuf| fs::canonicalize(&path).unwrap_or(path);
        let trash = trash::data(self).ok().map(|data| real(data.join("Trash")));
        if home.starts_with(path) || path.parent().is_none() {
            Some("Your home folder is inside it.".into())
        } else if trash.is_some_and(|t| t.starts_with(path) || path.starts_with(t)) {
            Some("It is where the Trash is.".into())
        } else if self.cache().ok().flatten().is_some_and(|c| c.starts_with(path)) {
            Some("It is the folder where programs keep all their caches.".into())
        } else if self.attached(path) {
            Some("Another disk is attached there.".into())
        } else if fs::symlink_metadata(path).is_ok_and(|m| m.uid() != self.uid) {
            Some("It belongs to another user.".into())
        } else {
            None
        }
    }

    /// Says so when programs keep settings or work in there, or it is a part of such a folder.
    fn saved_work(&self, path: &Path) -> Option<String> {
        let kept = [
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_STATE_HOME", ".local/state"),
        ];
        let kept = kept.iter().filter_map(|(var, below)| self.folder(var, below).ok()?);
        let kept: Vec<PathBuf> = kept.collect();
        let cargo = self.folder("CARGO_HOME", ".cargo").ok().flatten();
        if kept.iter().chain(&cargo).any(|k| k.starts_with(path)) {
            return Some("Your settings and saved work of all your programs are in it.".into());
        }
        let name = find_files::shown(path.file_name().unwrap_or_default());
        kept.iter()
            .any(|k| path.starts_with(k))
            .then(|| format!("Your settings and saved work of {name} are in it."))
    }

    /// A real folder, not a link to one and not another disk.
    fn plain_folder(&self, path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) && !self.is_mount(path)
    }
}

const SMALL: u64 = 1 << 20;

/// Never waits: `None` for a pipe, a device or anything else that is no plain file.
fn plain_file(path: &Path) -> io::Result<Option<File>> {
    // looked at first, as only opening a device can already act on it
    if !fs::metadata(path)?.is_file() {
        return Ok(None);
    }
    let file = File::options().read(true).custom_flags(libc::O_NONBLOCK).open(path)?;
    Ok(file.metadata()?.is_file().then_some(file))
}

/// A settings file of a sensible size; `None` for anything else.
fn small_file(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let Some(file) = plain_file(path)? else {
        return Ok(None);
    };
    let mut out = Vec::new();
    if file.metadata()?.len() > SMALL {
        return Ok(None);
    }
    file.take(SMALL + 1).read_to_end(&mut out)?;
    Ok((out.len() as u64 <= SMALL).then_some(out))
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
        if let Some(disk) = item.paths.first().and_then(|p| self.env.disk(p)) {
            let shares = ["btrfs", "xfs", "bcachefs", "zfs"].contains(&disk.fstype.as_str());
            if shares && item.bytes.is_some() {
                item.doubts.push(Doubt::SharedData);
            }
            item.disk = Some(disk);
        }
        if item.removal == Removal::Empty {
            item.level = Level::Known;
        } else if item.place.is_some() {
            self.judge(&mut item);
        }
        let _ = self.events.send(Event::Item(Box::new(item)));
    }

    fn judge(&self, item: &mut Item) {
        if item.seen.is_empty() {
            let seen = item
                .paths
                .iter()
                .filter_map(|p| hold::Seen::of(p, self.env.now, BTreeSet::new()));
            item.seen = seen.collect();
        }
        if item.level == Level::Never {
            item.level = Level::Known;
        }
        if let Some(why) = item.paths.iter().find_map(|p| self.env.never(p)) {
            item.level = Level::Never;
            item.refused = Some(why);
            return;
        }
        let saved: Vec<_> = item.paths.iter().map(|p| self.env.saved_work(p)).collect();
        for (saved, seen) in saved.iter().zip(&mut item.seen) {
            seen.told.extend(saved.clone());
        }
        for saved in saved.into_iter().flatten().collect::<BTreeSet<_>>() {
            item.decide(&saved);
        }
        if item.removal == Removal::Trash && item.refused.is_none() {
            let taken = item
                .paths
                .iter()
                .zip(&item.seen)
                .map(|(p, seen)| trash::takes(self.env, p, &seen.id));
            let taken: Vec<_> = taken.collect();
            // one that only takes a part is found out when that part's turn comes
            if let Some(Err(why)) = taken.first()
                && taken.iter().all(Result::is_err)
            {
                item.removal = Removal::Delete { why: why.clone() };
            }
        }
    }
}

/// Looks in the background; items arrive as each rule gets to them.
pub fn start() -> Run {
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    start_with(&RULES, cancel, move || Env::here(stop))
}

fn start_with(rules: &'static [Rule], cancel: Arc<AtomicBool>, env: impl FnOnce() -> Env + Send + 'static) -> Run {
    let (tx, events) = mpsc::channel();
    let spawned = thread::Builder::new().name("free-space".into()).spawn(move || {
        find_files::lower_priority();
        let env = env();
        if let Some(disk) = env.home().ok().and_then(|home| env.disk(&home)) {
            let _ = tx.send(Event::Home(disk));
        }
        // a thread each, so one that is slow or fails holds up no other
        thread::scope(|s| {
            let running: Vec<_> = rules
                .iter()
                .map(|rule| {
                    let out = Out {
                        env: &env,
                        events: tx.clone(),
                    };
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
