//! What starts by itself: every startup item with what it runs, for whom, when it changed and which package owns its
//! file. Reading never changes anything; `disable` is the one action.

mod autostart;
mod cron;
mod other;
mod owners;
mod shell;
#[cfg(test)]
mod tests;
mod units;

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sysman_config::edit::write_atomic;

pub use autostart::disable;
pub use units::Session;

use super::systemd::Runner;

/// Start-up files are a few kilobytes; anything past this is not read into memory.
const READ_LIMIT: u64 = 1024 * 1024;
const TEXT_LIMIT: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Unit,
    Timer,
    DropIn,
    Cron,
    Autostart,
    Shell,
    Preload,
    Udev,
    Modules,
    SshKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Owner {
    Package(String),
    None,
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Stays the same while the item does, whatever it comes to run.
    pub id: String,
    /// Changes when what it runs does.
    pub fingerprint: String,
    pub kind: Kind,
    pub name: String,
    pub runs: String,
    pub user: String,
    /// The file that makes it start; not cleaned, so a view must clean it before drawing it.
    pub path: PathBuf,
    /// Seconds since the epoch.
    pub changed: Option<u64>,
    pub enabled: bool,
    pub owner: Owner,
    /// `None` where the package manager records no checksum, or the file could not be read.
    pub modified_since_install: Option<bool>,
    /// A unit, timer or drop-in of the user manager.
    pub user_manager: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreadable {
    pub what: String,
    pub why: String,
}

#[derive(Debug, Default)]
pub struct Items {
    pub items: Vec<Item>,
    pub unreadable: Vec<Unreadable>,
}

/// Every startup item under `root`; `home` is the user's home as that root sees it. Blocking; call it off the UI thread.
pub fn load(root: &Path, home: &Path, uid: u32, runner: &dyn Runner, session: &Session) -> Items {
    let mut found = Found::new(root, uid);
    units::load(&mut found, home, session);
    cron::load(&mut found, runner);
    autostart::load(&mut found, session);
    shell::load(&mut found, home);
    other::load(&mut found, home);
    let mut out = found.out;
    owners::fill(root, runner, &mut out);
    out.items
        .sort_by(|a, b| (a.kind, &a.name, &a.id).cmp(&(b.kind, &b.name, &b.id)));
    // identical cron lines and repeated keys would otherwise share an id
    let mut seen: BTreeMap<String, u32> = BTreeMap::new();
    for item in &mut out.items {
        let n = seen.entry(item.id.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            item.id = format!("{}#{n}", item.id);
        }
    }
    out
}

/// Items by id, each with the fingerprint it had.
pub type Set = BTreeMap<String, String>;

/// What the user has looked at and what they called expected.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marks {
    /// `None` until a first look, so that nothing is new then.
    pub seen: Option<Set>,
    #[serde(default)]
    pub expected: Set,
}

impl Marks {
    pub fn path() -> PathBuf {
        sysman_config::data_dir().join("startup.json")
    }

    /// A missing file is no marks; an unreadable one is an error, so it is never overwritten by empty ones.
    pub fn load(path: &Path) -> Result<Self, String> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        write_atomic(path, &serde_json::to_string(self)?)
    }

    /// Adds to what was seen, so that a source that could not be read this time is not new the next.
    pub fn look(&mut self, items: &[Item]) {
        let set = self.seen.get_or_insert_default();
        for item in items.iter().filter(|i| i.enabled) {
            set.insert(item.id.clone(), item.fingerprint.clone());
        }
    }

    pub fn expect(&mut self, item: &Item) {
        self.expected.insert(item.id.clone(), item.fingerprint.clone());
    }
}

/// Enabled items no package installed; an unknown owner is not one of them.
pub fn not_packaged(items: &[Item]) -> Vec<&Item> {
    items.iter().filter(|i| i.enabled && i.owner == Owner::None).collect()
}

pub fn new_since<'a>(items: &'a [Item], seen: Option<&Set>) -> Vec<&'a Item> {
    let Some(seen) = seen else {
        return Vec::new();
    };
    items.iter().filter(|i| i.enabled && !holds(seen, i)).collect()
}

/// An item that has come to run something else is no longer the expected one.
pub fn expected<'a>(items: &'a [Item], expected: &Set) -> Vec<&'a Item> {
    items.iter().filter(|i| holds(expected, i)).collect()
}

fn holds(set: &Set, item: &Item) -> bool {
    set.get(&item.id) == Some(&item.fingerprint)
}

/// Text from another program's file, made safe to draw.
fn clean(text: &str) -> String {
    text.chars()
        .take(TEXT_LIMIT)
        .map(|c| match c {
            '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

fn hash(parts: &[&str]) -> String {
    let mut sha = Sha256::new();
    for part in parts {
        sha.update((part.len() as u64).to_le_bytes());
        sha.update(part.as_bytes());
    }
    hex(&sha.finalize())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Where `path` leads inside `root`, following links as a system booted from `root` would.
fn resolve(root: &Path, path: &Path) -> io::Result<PathBuf> {
    let mut todo: VecDeque<_> = path.components().map(|c| c.as_os_str().to_owned()).collect();
    let mut done = PathBuf::from("/");
    let mut links = 0;
    while let Some(part) = todo.pop_front() {
        match Path::new(&part).components().next() {
            Some(Component::ParentDir) => {
                done.pop();
            }
            Some(Component::Normal(_)) => {
                let next = done.join(&part);
                match fs::read_link(under(root, &next)) {
                    Ok(target) => {
                        links += 1;
                        // left unfollowed, the link would next be followed outside the root
                        if links > 40 {
                            return Err(io::Error::from_raw_os_error(libc::ELOOP));
                        }
                        if target.is_absolute() {
                            done = PathBuf::from("/");
                        }
                        for c in target.components().rev() {
                            todo.push_front(c.as_os_str().to_owned());
                        }
                    }
                    Err(_) => done = next,
                }
            }
            _ => {}
        }
    }
    Ok(done)
}

/// `stat` of what `path` leads to inside `root`.
fn stat(root: &Path, path: &Path) -> io::Result<fs::Metadata> {
    fs::metadata(under(root, &resolve(root, path)?))
}

/// Linked to `/dev/null`, which turns a file off.
fn is_masked(root: &Path, path: &Path) -> bool {
    resolve(root, path).is_ok_and(|target| target == Path::new("/dev/null"))
}

fn under(root: &Path, path: &Path) -> PathBuf {
    root.join(path.strip_prefix("/").unwrap_or(path))
}

/// Opens a regular file only: a pipe or device would block or never end.
fn open(root: &Path, path: &Path) -> io::Result<(fs::File, fs::Metadata)> {
    let real = under(root, &resolve(root, path)?);
    let meta = fs::metadata(&real)?;
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    Ok((fs::File::open(real)?, meta))
}

fn modified(meta: &fs::Metadata) -> Option<u64> {
    Some(meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs())
}

/// The collectors' view of the root and what they have found so far.
struct Found<'a> {
    root: &'a Path,
    user: String,
    out: Items,
}

impl<'a> Found<'a> {
    fn new(root: &'a Path, uid: u32) -> Self {
        let mut found = Self {
            root,
            user: format!("uid {uid}"),
            out: Items::default(),
        };
        let passwd = found.text(Path::new("/etc/passwd")).unwrap_or_default();
        let name = passwd.lines().find_map(|line| {
            let mut fields = line.split(':');
            let name = fields.next()?;
            (fields.nth(1)?.parse() == Ok(uid)).then(|| clean(name))
        });
        if let Some(name) = name {
            found.user = name;
        }
        found
    }

    fn unreadable(&mut self, what: impl AsRef<str>, why: impl AsRef<str>) {
        let entry = Unreadable {
            what: clean(what.as_ref()),
            why: clean(why.as_ref()),
        };
        if !self.out.unreadable.contains(&entry) {
            self.out.unreadable.push(entry);
        }
    }

    /// The file's text; `None` when there is no file, or with the reason noted when it cannot be read.
    fn text(&mut self, path: &Path) -> Option<String> {
        let read = open(self.root, path).and_then(|(file, meta)| {
            if meta.len() > READ_LIMIT {
                return Err(io::Error::other("too large to read"));
            }
            let mut bytes = Vec::new();
            file.take(READ_LIMIT).read_to_end(&mut bytes)?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        });
        match read {
            Ok(text) => Some(text),
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    self.unreadable(path.to_string_lossy(), e.to_string());
                }
                None
            }
        }
    }

    fn exists(&self, path: &Path) -> bool {
        stat(self.root, path).is_ok_and(|m| m.is_file())
    }

    /// Whether something other than a folder is there, whatever it is; one that cannot be looked at is noted.
    fn present(&mut self, path: &Path) -> bool {
        match stat(self.root, path) {
            Ok(meta) => !meta.is_dir(),
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    self.unreadable(path.to_string_lossy(), e.to_string());
                }
                false
            }
        }
    }

    /// The names in a folder, sorted; a folder that is not there has none.
    fn names(&mut self, dir: &Path) -> Vec<String> {
        let real = resolve(self.root, dir).map(|d| under(self.root, &d));
        let read = real.and_then(fs::read_dir).and_then(|entries| {
            entries
                .map(|e| Ok(e?.file_name().to_string_lossy().into_owned()))
                .collect()
        });
        match read {
            Ok(names) => {
                let mut names: Vec<String> = names;
                names.sort();
                names
            }
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    self.unreadable(dir.to_string_lossy(), e.to_string());
                }
                Vec::new()
            }
        }
    }

    /// The files of several folders by name, an earlier folder's file hiding a later one of the same name. A link to
    /// `/dev/null` hides it and is itself left out.
    fn layered(&mut self, dirs: &[PathBuf], suffix: &str) -> Vec<(String, PathBuf)> {
        let mut by_name = BTreeMap::new();
        for dir in dirs {
            for name in self.names(dir) {
                if name.ends_with(suffix) {
                    let path = dir.join(&name);
                    by_name.entry(name).or_insert(path);
                }
            }
        }
        by_name.retain(|_, path| !is_masked(self.root, path));
        by_name.into_iter().collect()
    }

    /// A new item, enabled and for the current user; owner and checksum are filled once all are found.
    fn add(&mut self, kind: Kind, id: String, name: &str, runs: &str, path: &Path, fingerprint: String) -> &mut Item {
        let target = stat(self.root, path);
        let link = fs::symlink_metadata(under(self.root, path));
        // repointing a link changes what runs without touching the file it now leads to
        let changed = [target, link].into_iter().filter_map(|m| modified(&m.ok()?)).max();
        self.out.items.push(Item {
            id,
            fingerprint,
            kind,
            name: clean(name),
            runs: clean(runs),
            user: self.user.clone(),
            path: path.to_owned(),
            changed,
            enabled: true,
            owner: Owner::None,
            modified_since_install: None,
            user_manager: false,
        });
        self.out.items.last_mut().expect("just pushed")
    }

    /// The fingerprint of a whole file: its bytes, or its size and time when it is too large to read.
    fn content(&mut self, path: &Path) -> String {
        match self.text(path) {
            Some(text) => hash(&[&text]),
            None => match open(self.root, path) {
                Ok((_, meta)) => hash(&["unread", &meta.len().to_string(), &format!("{:?}", modified(&meta))]),
                Err(_) => hash(&["unread"]),
            },
        }
    }
}
