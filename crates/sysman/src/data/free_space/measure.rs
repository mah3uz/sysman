use std::collections::{HashMap, HashSet};
use std::fs::{self, Metadata};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use ignore::{DirEntry, WalkState};

use super::super::find_files::{self, Cross, Skipped, Why};
use super::{Doubt, Env, Item};

/// Files that are a program's memory of its user, never a cache.
pub(super) const PROFILE: [&str; 5] = ["cookies.sqlite", "logins.json", "key4.db", "Cookies", "Login Data"];

#[derive(Default)]
pub(super) struct Size {
    bytes: u64,
    pub files: u64,
    oldest: Option<SystemTime>,
    newest: Option<SystemTime>,
    unread: bool,
    open: bool,
    pub profile: bool,
    /// Inodes with several names.
    linked: HashMap<(u64, u64), Linked>,
}

#[derive(Default)]
struct Linked {
    names: u64,
    seen: u64,
    bytes: u64,
}

impl Size {
    pub(super) fn add(&mut self, meta: &Metadata) {
        let bytes = meta.blocks() * 512;
        if meta.is_dir() {
            self.bytes += bytes;
            return;
        }
        self.files += 1;
        if let Ok(changed) = meta.modified() {
            self.oldest = Some(self.oldest.map_or(changed, |t| t.min(changed)));
            self.newest = Some(self.newest.map_or(changed, |t| t.max(changed)));
        }
        if meta.nlink() == 1 {
            self.bytes += bytes;
            return;
        }
        let linked = self.linked.entry((meta.dev(), meta.ino())).or_default();
        linked.names = meta.nlink();
        linked.bytes = bytes;
        linked.seen += 1;
    }

    /// What comes free: a file with a name left elsewhere keeps its space.
    pub(super) fn bytes(&self) -> u64 {
        let whole = self.linked.values().filter(|l| l.seen >= l.names);
        self.bytes + whole.map(|l| l.bytes).sum::<u64>()
    }

    pub(super) fn ages(&self) -> (Option<SystemTime>, Option<SystemTime>) {
        (self.oldest, self.newest)
    }

    pub(super) fn fill(&self, item: &mut Item) {
        item.bytes = Some(self.bytes());
        item.oldest = self.oldest;
        item.newest = self.newest;
        let doubts = [
            (self.linked.values().any(|l| l.seen < l.names), Doubt::SharedNames),
            (self.open, Doubt::Open),
            (self.unread, Doubt::Unread),
        ];
        item.doubts.extend(doubts.into_iter().filter(|d| d.0).map(|d| d.1));
    }

    pub(super) fn merge(&mut self, other: Size) {
        self.bytes += other.bytes;
        self.files += other.files;
        self.oldest = [self.oldest, other.oldest].into_iter().flatten().min();
        self.newest = self.newest.max(other.newest);
        self.unread |= other.unread;
        self.open |= other.open;
        self.profile |= other.profile;
        for (inode, theirs) in other.linked {
            let ours = self.linked.entry(inode).or_default();
            ours.names = theirs.names;
            ours.bytes = theirs.bytes;
            ours.seen += theirs.seen;
        }
    }
}

/// Everything inside `folder`, without `except`, other mounts and what links point to.
pub(super) fn folder(env: &Env, folder: &Path, except: &[PathBuf]) -> Size {
    let mut size = Size::default();
    if !fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir()) {
        return size;
    }
    let mut closed = find_files::skipped(folder, Cross::None, &env.mounts);
    closed.extend(except.iter().map(|path| Skipped {
        path: path.clone(),
        fstype: String::new(),
        why: Why::System,
    }));
    size.open = env.programs.holds(folder);
    let found = Mutex::new(size);
    let visit = |entry: Result<DirEntry, ignore::Error>| {
        if env.stopped() {
            return WalkState::Quit;
        }
        let meta = entry.and_then(|e| Ok((e.metadata()?, e)));
        match meta {
            Ok((meta, entry)) if entry.depth() > 0 => {
                let mut size = found.lock().unwrap();
                size.profile |= entry.file_name().to_str().is_some_and(|n| PROFILE.contains(&n));
                size.add(&meta);
            }
            Ok(_) => {}
            // what vanished meanwhile takes no space
            Err(e) if e.io_error().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {}
            Err(_) => found.lock().unwrap().unread = true,
        }
        WalkState::Continue
    };
    find_files::walker(folder, &closed, &env.cancel).run(|| Box::new(&visit));
    found.into_inner().unwrap()
}

/// The files below `dir` that `wanted` names; `Err` when `dir` itself cannot be listed.
pub(super) fn files(
    env: &Env,
    dir: &Path,
    deep: bool,
    wanted: &dyn Fn(&str, &Metadata) -> bool,
) -> std::io::Result<(Size, Vec<PathBuf>)> {
    let (mut size, mut paths) = (Size::default(), Vec::new());
    let mut folders = vec![fs::read_dir(dir)?];
    let mut seen = HashSet::new();
    while let Some(listing) = folders.pop() {
        for entry in listing {
            if env.stopped() {
                return Ok((size, paths));
            }
            let Ok(entry) = entry else {
                size.unread = true;
                continue;
            };
            let Ok(meta) = entry.metadata() else { continue };
            let path = entry.path();
            if meta.is_dir() {
                if deep && !env.is_mount(&path) && seen.insert(path.clone()) {
                    match fs::read_dir(&path) {
                        Ok(inner) => folders.push(inner),
                        Err(_) => size.unread = true,
                    }
                }
            } else if meta.is_file() && wanted(&entry.file_name().to_string_lossy(), &meta) {
                size.add(&meta);
                paths.push(path);
            }
        }
    }
    paths.sort();
    Ok((size, paths))
}
