mod autostart;
mod cron;
mod other;
mod others;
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
pub use others::{items as items_of, others};
pub(crate) use owners::owner;
pub(crate) use schema::startup::clean;
pub use units::Session;

use super::systemd::Runner;
use super::units::Id;

const READ_LIMIT: u64 = 1024 * 1024;
/// Named among what could not be read when no package manager could say whose a file is.
pub const OWNERSHIP: &str = "package ownership";
const OTHERS: &str = "other:";
const OTHERS_TABLES: &str = "other:tables";
const OTHERS_HOMES: &str = "other:homes";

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
    Generator(Option<String>),
    None,
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub fingerprint: String,
    pub kind: Kind,
    pub name: String,
    /// What its file says it is for, or when it runs.
    pub description: String,
    pub runs: String,
    pub user: String,
    /// The file that makes it start; not cleaned, so a view must clean it before drawing it.
    pub path: PathBuf,
    pub changed: Option<u64>,
    pub enabled: bool,
    pub owner: Owner,
    pub modified_since_install: Option<bool>,
    pub user_manager: bool,
}

impl Item {
    pub fn unit(&self) -> Option<Id> {
        // the id keeps the unit's own name, which for a linked unit need not be the file's
        let name = self.id.strip_prefix("unit:")?.split_once(':')?.1;
        Some(Id {
            name: name.to_owned(),
            user: self.user_manager,
        })
    }

    pub fn of_others(&self) -> bool {
        self.id.starts_with(OTHERS)
    }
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
    tell_apart(&mut out.items);
    out
}

/// Identical cron lines and repeated keys would otherwise share an id.
fn tell_apart(items: &mut [Item]) {
    let mut seen: BTreeMap<String, u32> = BTreeMap::new();
    for item in items {
        let n = seen.entry(item.id.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            item.id = format!("{}#{n}", item.id);
        }
    }
}

/// What `/etc/ld.so.preload` names, each with the package its library belongs to.
pub fn preloaded(root: &Path, runner: &dyn Runner) -> Items {
    let mut found = Found::new(root, 0);
    other::preload(&mut found);
    let mut out = found.out;
    for item in &mut out.items {
        item.path = PathBuf::from(&item.name);
    }
    if !out.items.is_empty() {
        owners::fill(root, runner, &mut out);
    }
    out
}

pub type Set = BTreeMap<String, String>;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marks {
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

    /// Other users' items come only with the helper's answer, so its first one is a first look too.
    pub fn look_at_others(&mut self, items: &[Item], homes: bool) {
        self.look(items);
        let first = [true, homes].into_iter().zip([OTHERS_TABLES, OTHERS_HOMES]);
        let seen = self.seen.get_or_insert_default();
        seen.extend(
            first
                .filter(|(read, _)| *read)
                .map(|(_, id)| (id.to_owned(), String::new())),
        );
    }

    pub fn expect(&mut self, item: &Item, expected: bool) {
        if expected {
            self.expected.insert(item.id.clone(), item.fingerprint.clone());
        } else {
            self.expected.remove(&item.id);
        }
    }
}

pub fn not_packaged(items: &[Item]) -> Vec<&Item> {
    items.iter().filter(|i| i.enabled && i.owner == Owner::None).collect()
}

pub fn new_since<'a>(items: &'a [Item], seen: Option<&Set>) -> Vec<&'a Item> {
    let Some(seen) = seen else {
        return Vec::new();
    };
    let compared = |i: &Item| match i.kind {
        _ if !i.id.starts_with(OTHERS) => true,
        Kind::Cron => seen.contains_key(OTHERS_TABLES),
        _ => seen.contains_key(OTHERS_HOMES),
    };
    let new = |i: &&Item| i.enabled && compared(i) && !holds(seen, i);
    items.iter().filter(new).collect()
}

pub fn expected<'a>(items: &'a [Item], expected: &Set) -> Vec<&'a Item> {
    items.iter().filter(|i| holds(expected, i)).collect()
}

fn holds(set: &Set, item: &Item) -> bool {
    set.get(&item.id) == Some(&item.fingerprint)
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

fn stat(root: &Path, path: &Path) -> io::Result<fs::Metadata> {
    fs::metadata(under(root, &resolve(root, path)?))
}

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
            description: String::new(),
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
