use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::syncfs;
use serde::{Deserialize, Serialize};

use super::catalogue::NODE;
use super::{Installed, Problem, disk};
use crate::folder;

const NOTE: &str = "sysman.json";
const NOTE_BYTES: usize = 1 << 16;
const USE: &str = ".use";
const LOCK: &str = ".lock";
/// Longer than somebody takes who only asks whether it is taken.
const LOCK_TAKES: Duration = Duration::from_millis(500);
const BUILD: &str = ".build";
const GONE: &str = ".gone";
/// What is being replaced, until the new one is in its place.
const OLD: &str = ".old";

/// How to start what lies in one folder, kept there. Paths in it are below that folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Note {
    Program(String),
    Script {
        entry: String,
        node: Node,
        /// With the assistant's own program, so it needs none of the user's.
        whole: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Node {
    /// Its version, in sysman's folder.
    Own(String),
    /// The folder of the computer's own.
    Computer(PathBuf),
}

/// What sysman put in one folder, complete and proven to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Placed {
    pub version: String,
    pub folder: PathBuf,
    pub note: Note,
}

/// What to start, whoever put it there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::agent) struct Runs {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub whole: bool,
    /// Locked for as long as it runs. `None` for what the user installed.
    pub in_use: Option<PathBuf>,
    pub version: Option<String>,
}

impl Runs {
    pub fn of_user(program: PathBuf) -> Self {
        Self {
            program,
            args: vec![],
            whole: true,
            in_use: None,
            version: None,
        }
    }

    pub fn files(&self) -> impl Iterator<Item = &Path> {
        let script = self.args.first().map(Path::new);
        [self.program.as_path()].into_iter().chain(script)
    }
}

impl Placed {
    fn read(folder: PathBuf) -> Option<Self> {
        let version = folder.file_name()?.to_str()?.to_owned();
        let dots = version.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        if !dots || !folder.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return None;
        }
        let note = folder::bytes_of(&folder.join(NOTE), "note", &version, NOTE_BYTES).ok()?;
        Some(Self {
            version,
            note: serde_json::from_slice(&note).ok()?,
            folder,
        })
    }

    pub fn runs(&self, root: &Path) -> Runs {
        let below = |name: &str| self.folder.join(name);
        let (program, args, whole) = match &self.note {
            Note::Program(name) => (below(name), vec![], true),
            Note::Script { entry, node, whole } => (
                node.folder(root).join("node"),
                vec![below(entry).to_string_lossy().into_owned()],
                *whole,
            ),
        };
        Runs {
            program,
            args,
            whole,
            in_use: Some(below(USE)),
            version: Some(self.version.clone()),
        }
    }

    pub fn installed(&self) -> Installed {
        Installed {
            version: self.version.clone(),
            folder: self.folder.clone(),
            connector_only: matches!(self.note, Note::Script { whole: false, .. }),
        }
    }

    pub fn own_node(&self) -> Option<&str> {
        match &self.note {
            Note::Script {
                node: Node::Own(version),
                ..
            } => Some(version),
            _ => None,
        }
    }
}

impl Node {
    pub fn folder(&self, root: &Path) -> PathBuf {
        match self {
            Self::Own(version) => root.join(NODE).join(version).join("bin"),
            Self::Computer(folder) => folder.clone(),
        }
    }
}

pub(super) fn numbers(version: &str) -> Vec<u32> {
    version.split('.').map(|n| n.parse().unwrap_or(0)).collect()
}

/// The newest first.
pub(super) fn all(root: &Path, id: &str) -> Vec<Placed> {
    let entries = fs::read_dir(root.join(id)).into_iter().flatten().flatten();
    let mut all: Vec<_> = entries.filter_map(|e| Placed::read(e.path())).collect();
    all.sort_by_key(|p| std::cmp::Reverse(numbers(&p.version)));
    all
}

pub(super) fn complete(new: &Path, note: &Note) -> io::Result<()> {
    fs::write(new.join(USE), "")?;
    fs::write(new.join(NOTE), serde_json::to_vec(note)?)
}

/// Before it is started. While the file is open, nobody takes the folder away.
pub(in crate::agent) fn hold(in_use: &Path) -> Result<File, String> {
    let changed = || "It is being changed right now. Try again in a moment.".to_owned();
    let file = folder::open(in_use, OpenOptions::new().read(true)).map_err(|_| changed())?;
    file.try_lock_shared().map_err(|_| changed())?;
    // Between opening and locking, another one can have come into its place.
    let same = |a: &fs::Metadata, b: &fs::Metadata| (a.dev(), a.ino()) == (b.dev(), b.ino());
    match (file.metadata(), in_use.symlink_metadata()) {
        (Ok(held), Ok(there)) if same(&held, &there) => Ok(file),
        _ => Err(changed()),
    }
}

/// `None` while a conversation uses it.
pub(super) fn unused(folder: &Path) -> Option<Option<File>> {
    match folder::open(&folder.join(USE), OpenOptions::new().read(true)) {
        Ok(file) => file.try_lock().is_ok().then_some(Some(file)),
        Err(_) => Some(None),
    }
}

/// Only one of all programs of this user changes anything here, and for that it holds this.
pub(super) struct Store {
    pub root: PathBuf,
    _lock: File,
}

fn private(folder: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(folder)
}

fn there(folder: &Path) -> bool {
    folder.symlink_metadata().is_ok()
}

fn names(folder: &Path) -> Vec<PathBuf> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect()
}

/// Whether it is locked, without changing anything.
pub(super) fn is_locked(root: &Path) -> bool {
    folder::open(&root.join(LOCK), OpenOptions::new().read(true))
        .is_ok_and(|lock| matches!(lock.try_lock_shared(), Err(TryLockError::WouldBlock)))
}

pub(super) fn has_rest(root: &Path) -> bool {
    [BUILD, GONE, OLD].iter().any(|name| there(&root.join(name)))
}

impl Store {
    pub fn open(root: &Path) -> Result<Self, Problem> {
        private(root)
            .and_then(|()| fs::set_permissions(root, fs::Permissions::from_mode(0o700)))
            .map_err(disk)?;
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(false);
        let lock = folder::open(&root.join(LOCK), &mut options).map_err(disk)?;
        let start = Instant::now();
        while let Err(e) = lock.try_lock() {
            match e {
                TryLockError::WouldBlock if start.elapsed() < LOCK_TAKES => thread::sleep(Duration::from_millis(20)),
                TryLockError::WouldBlock => return Err(Problem::Busy),
                TryLockError::Error(e) => return Err(disk(e)),
            }
        }
        Ok(Self {
            root: root.to_owned(),
            _lock: lock,
        })
    }

    /// Puts right whatever an earlier one left behind when it was cut off.
    pub fn sweep(&self) {
        let old = self.root.join(OLD);
        for left in names(&old).iter().flat_map(|id| names(id)) {
            if let Ok(place) = left.strip_prefix(&old).map(|name| self.root.join(name))
                && !there(&place)
            {
                fs::rename(&left, &place).ok();
            }
        }
        for name in [BUILD, GONE, OLD] {
            fs::remove_dir_all(self.root.join(name)).ok();
        }
        self.tidy();
    }

    /// Earlier versions that nothing uses any more, and Node when nothing needs it.
    pub fn tidy(&self) {
        let ids = names(&self.root);
        let ids = ids.iter().filter_map(|id| id.file_name()?.to_str());
        let ids: Vec<_> = ids.filter(|id| !id.starts_with('.') && *id != NODE).collect();
        for id in &ids {
            for old in all(&self.root, id).iter().skip(1) {
                if let Some(_alone) = unused(&old.folder) {
                    self.discard(&old.folder).ok();
                }
            }
            fs::remove_dir(self.root.join(id)).ok();
        }
        let left: Vec<_> = ids.iter().flat_map(|id| all(&self.root, id)).collect();
        for node in names(&self.root.join(NODE)) {
            let version = node.file_name().and_then(|n| n.to_str());
            if !left.iter().any(|placed| placed.own_node() == version) {
                self.discard(&node).ok();
            }
        }
        fs::remove_dir(self.root.join(NODE)).ok();
    }

    /// An empty folder on the same disk, in which everything is made before it gets its place.
    pub fn build(&self) -> Result<PathBuf, Problem> {
        let build = self.root.join(BUILD);
        private(&build).map_err(disk)?;
        Ok(build)
    }

    pub fn clear(&self) {
        fs::remove_dir_all(self.root.join(BUILD)).ok();
    }

    /// Out of its place in one step, so that half of it is never taken for the whole.
    pub fn discard(&self, folder: &Path) -> io::Result<()> {
        let gone = self.root.join(GONE);
        private(&gone)?;
        let count = names(&gone).len();
        fs::rename(folder, gone.join(count.to_string()))?;
        fs::remove_dir_all(&gone)
    }

    /// Into its place in one step. What was there before stays until then, and comes back if this fails.
    pub fn put(&self, new: &Path, id: &str, version: &str, busy: Problem) -> Result<(), Problem> {
        let place = self.root.join(id).join(version);
        private(&self.root.join(id)).map_err(disk)?;
        self.flush().map_err(disk)?;
        if !there(&place) {
            fs::rename(new, &place).map_err(disk)?;
            self.flush().ok();
            return Ok(());
        }
        let Some(_alone) = unused(&place) else {
            return Err(busy);
        };
        let old = self.root.join(OLD).join(id);
        private(&old).map_err(disk)?;
        let old = old.join(version);
        fs::rename(&place, &old).map_err(disk)?;
        if let Err(e) = fs::rename(new, &place) {
            fs::rename(&old, &place).ok();
            return Err(disk(e));
        }
        self.flush().ok();
        fs::remove_dir_all(self.root.join(OLD)).ok();
        Ok(())
    }

    /// The names must not reach the disk before what is in the files, or a power cut leaves empty ones.
    fn flush(&self) -> io::Result<()> {
        Ok(syncfs(File::open(&self.root)?)?)
    }
}
