use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, ResolveFlags, Stat, StatxFlags, fchmod, fstat, fsync,
    linkat, mkdirat, openat, openat2, renameat, renameat_with, statat, statx, unlinkat,
};
use rustix::io::Errno;

use super::super::diskmap::encode;
use super::measure;

const HOLD: OFlags = OFlags::PATH
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const LIST: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const NO_LINKS: ResolveFlags = ResolveFlags::NO_SYMLINKS.union(ResolveFlags::NO_MAGICLINKS);
/// Each level holds a folder open, and a program may only have so many.
const DEEPEST: usize = 200;
const NAMES: usize = 10_000;
const NOTE: u64 = 64 << 10;

pub(super) const STOPPED: &str = "You stopped it before this was done.";
const OTHER_PART: &str = "Part of it is on another disk, or on another part of this one.";
const LATER: &str = "It came after sysman looked, so it was left.";
pub(super) const CHANGED: &str = "It changed after sysman looked, so it was left.";
pub(super) const FULL: &str = "The disk is too full even for the note the Trash keeps.";
const TAKEN: &str = "It was moved meanwhile, so sysman stopped there. What was removed before that is gone.";

/// The time of birth tells a folder from a later one that was given the same number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Id {
    dev: (u32, u32),
    ino: u64,
    born: Option<(i64, u32)>,
}

impl Id {
    pub(super) fn at(path: &Path) -> Option<Self> {
        Some(Self::of(CWD, path.as_os_str(), AtFlags::SYMLINK_NOFOLLOW).ok()?.0)
    }

    fn of(dir: impl AsFd, name: &OsStr, flags: AtFlags) -> Result<(Self, u32), Errno> {
        let stat = statx(
            dir,
            name,
            flags | AtFlags::NO_AUTOMOUNT,
            StatxFlags::BASIC_STATS | StatxFlags::BTIME,
        )?;
        let born = stat.stx_mask & StatxFlags::BTIME.bits() != 0;
        let id = Self {
            dev: (stat.stx_dev_major, stat.stx_dev_minor),
            ino: stat.stx_ino,
            born: born.then_some((stat.stx_btime.tv_sec, stat.stx_btime.tv_nsec)),
        };
        Ok((id, stat.stx_uid))
    }

    fn held(dir: impl AsFd) -> Result<(Self, u32), Errno> {
        Self::of(dir, OsStr::new(""), AtFlags::EMPTY_PATH)
    }

    fn inside(dir: impl AsFd, name: &OsStr) -> Result<Self, Errno> {
        Ok(Self::of(dir, name, AtFlags::SYMLINK_NOFOLLOW)?.0)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn born_later(&self) -> Self {
        let born = self.born.map(|(s, ns)| (s + 1, ns));
        Self { born, ..self.clone() }
    }

    pub(super) fn same_disk(&self, other: &Self) -> bool {
        self.dev == other.dev
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Seen {
    pub id: Id,
    pub at: SystemTime,
    /// What was said to be in it; more than that needs a new yes.
    pub told: BTreeSet<String>,
    pub inside: Arc<[Thrown]>,
}

/// One thing in a Trash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thrown {
    pub name: OsString,
    /// Where it was before, when its note says so.
    pub from: Option<PathBuf>,
    pub(super) id: Id,
}

impl Seen {
    pub(super) fn of(path: &Path, at: SystemTime, told: BTreeSet<String>) -> Option<Self> {
        let id = Id::at(path)?;
        let inside = Arc::default();
        Some(Self { id, at, told, inside })
    }
}

pub(super) fn new_since(what: &str) -> String {
    format!("This was not so when sysman looked: {what}")
}

pub(super) struct Stop<'a> {
    pub cancel: &'a AtomicBool,
    pub until: Instant,
}

impl Stop<'_> {
    pub(super) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub(super) fn check(&self) -> Result<(), String> {
        if self.cancelled() {
            Err(STOPPED.into())
        } else if Instant::now() >= self.until {
            Err("It took too long.".into())
        } else {
            Ok(())
        }
    }
}

fn why(e: Errno) -> String {
    match e {
        Errno::NOENT => "It is no longer there.",
        Errno::NOTDIR | Errno::LOOP => "There is a link or a file in its place, or on the way to it.",
        Errno::XDEV => "Another disk is attached there.",
        Errno::ACCESS | Errno::PERM => "You have no permission for that.",
        Errno::ROFS => "The disk can only be read.",
        Errno::NOSPC | Errno::DQUOT | Errno::FBIG => FULL,
        Errno::NOTEMPTY => "Something was put into it meanwhile, so it was left.",
        Errno::NOSYS => "This system is too old for sysman to check a folder safely.",
        _ => return format!("The system refused it ({}).", std::io::Error::from(e)),
    }
    .into()
}

pub(super) fn parts(path: &Path) -> Result<(&Path, &OsStr), String> {
    let plain: PathBuf = path.components().collect();
    let odd = !path.is_absolute()
        || plain.as_os_str() != path.as_os_str()
        || path.components().any(|c| c == Component::ParentDir)
        || path.as_os_str().as_bytes().contains(&0);
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if !odd => Ok((parent, name)),
        _ => Err("Its path is not a plain full path.".into()),
    }
}

/// One folder and the one above it, held open so that neither can be swapped for another.
pub(super) struct Held {
    parent: OwnedFd,
    name: OsString,
    dir: OwnedFd,
    pub id: Id,
}

pub(super) fn hold(path: &Path, uid: u32) -> Result<Held, String> {
    let (parent, name) = parts(path)?;
    let parent = openat2(CWD, parent, HOLD, Mode::empty(), NO_LINKS).map_err(why)?;
    let dir = below(&parent, name, HOLD).map_err(why)?;
    let (id, owner) = Id::held(&dir).map_err(why)?;
    if owner != uid {
        return Err("It belongs to another user.".into());
    }
    Ok(Held {
        parent,
        name: name.to_owned(),
        dir,
        id,
    })
}

/// A folder straight below `dir`: no link and no other disk.
fn below(dir: impl AsFd, name: &OsStr, flags: OFlags) -> Result<OwnedFd, Errno> {
    let how = NO_LINKS | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV;
    openat2(dir, name, flags, Mode::empty(), how)
}

fn names(dir: impl AsFd) -> Result<impl Iterator<Item = Result<OsString, Errno>>, Errno> {
    let entries = Dir::read_from(dir)?.filter_map(|entry| match entry {
        Ok(entry) => match entry.file_name().to_bytes() {
            b"." | b".." => None,
            name => Some(Ok(OsStr::from_bytes(name).to_owned())),
        },
        Err(e) => Some(Err(e)),
    });
    Ok(entries)
}

fn stat(dir: impl AsFd, name: &OsStr) -> Result<Stat, Errno> {
    statat(dir, name, AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT)
}

fn is_dir(stat: &Stat) -> bool {
    FileType::from_raw_mode(stat.st_mode) == FileType::Directory
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Found {
    /// What comes free; a file with a name left elsewhere keeps its space.
    pub bytes: u64,
    pub things: u64,
}

struct Look<'a> {
    uid: u32,
    dev: u64,
    told: &'a BTreeSet<String>,
    levels: usize,
    stop: &'a Stop<'a>,
    bytes: u64,
    things: u64,
    /// The bytes of files with several names, and how many of those were not seen.
    linked: HashMap<u64, (u64, u64)>,
}

/// Looks at everything inside, and at the names down to `levels`.
pub(super) fn inspect(
    held: &Held,
    uid: u32,
    told: &BTreeSet<String>,
    levels: usize,
    stop: &Stop,
) -> Result<Found, String> {
    let own = (levels > 0).then(|| measure::kept(&held.name)).flatten();
    if let Some(own) = own.filter(|own| !told.contains(*own)) {
        return Err(new_since(own));
    }
    let dir = openat(&held.dir, ".", LIST, Mode::empty()).map_err(why)?;
    let top = fstat(&dir).map_err(why)?;
    let mut look = Look {
        uid,
        dev: top.st_dev,
        told,
        levels,
        stop,
        bytes: top.st_blocks as u64 * 512,
        things: 0,
        linked: HashMap::new(),
    };
    look.folder(&dir, 0)?;
    let whole = look.linked.values().filter(|(_, unseen)| *unseen == 0);
    Ok(Found {
        bytes: look.bytes + whole.map(|(bytes, _)| bytes).sum::<u64>(),
        things: look.things,
    })
}

impl Look<'_> {
    fn folder(&mut self, dir: &OwnedFd, depth: usize) -> Result<(), String> {
        const UNREAD: &str = "Some of it can't be read, so sysman can't check it.";
        if depth > DEEPEST {
            return Err("Its folders go too deep to be checked.".into());
        }
        for name in names(dir).map_err(|_| UNREAD)? {
            self.stop.check()?;
            let name = name.map_err(|_| UNREAD)?;
            let stat = match stat(dir, &name) {
                Err(Errno::NOENT) => continue,
                found => found.map_err(|_| UNREAD)?,
            };
            if stat.st_uid != self.uid {
                return Err("Some of it belongs to another user.".into());
            }
            if stat.st_dev != self.dev {
                return Err(OTHER_PART.into());
            }
            let named = (depth < self.levels).then(|| measure::kept(&name)).flatten();
            if let Some(named) = named.filter(|n| !self.told.contains(*n)) {
                return Err(new_since(named));
            }
            let folder = is_dir(&stat);
            let bytes = stat.st_blocks as u64 * 512;
            self.things += 1;
            if folder || stat.st_nlink == 1 {
                self.bytes += bytes;
            } else {
                let linked = self.linked.entry(stat.st_ino).or_insert((bytes, stat.st_nlink));
                linked.1 = linked.1.saturating_sub(1);
            }
            if folder {
                match below(dir, &name, LIST) {
                    Ok(inner) => self.folder(&inner, depth + 1)?,
                    Err(Errno::NOENT) => {}
                    Err(Errno::XDEV) => return Err(OTHER_PART.into()),
                    Err(_) => return Err(UNREAD.into()),
                }
            }
        }
        Ok(())
    }
}

pub(super) struct Bin {
    files: OwnedFd,
    info: OwnedFd,
}

pub(super) const ELSEWHERE: &str =
    "The Trash is on another disk, or another part of this one, so moving it there would copy it and free nothing.";

/// Why a thing did not go to the Trash.
#[derive(Debug)]
pub(super) enum Refused {
    /// The Trash can't take it; it could still be removed for good.
    Trash(String),
    Thing(String),
    /// Something else had its place and is in the Trash now.
    Swapped,
}

impl Bin {
    pub(super) fn open(base: &Path, name: &str, uid: u32, item: &Id) -> Result<Self, String> {
        let base = openat2(CWD, base, HOLD, Mode::empty(), NO_LINKS).map_err(|e| format!("The Trash: {}", why(e)))?;
        let trash = Self::part(&base, name, uid, item)?;
        Ok(Self {
            files: Self::part(&trash, "files", uid, item)?,
            info: Self::part(&trash, "info", uid, item)?,
        })
    }

    fn part(dir: &OwnedFd, name: &str, uid: u32, item: &Id) -> Result<OwnedFd, String> {
        // on the wrong disk nothing is made either
        if !Id::held(dir).map_err(why)?.0.same_disk(item) {
            return Err(ELSEWHERE.into());
        }
        match mkdirat(dir, name, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(e) => return Err(format!("The Trash could not be made. {}", why(e))),
        }
        let part = match below(dir, OsStr::new(name), LIST) {
            Err(Errno::XDEV) => return Err(ELSEWHERE.into()),
            found => found.map_err(|e| format!("The Trash can't be used. {}", why(e)))?,
        };
        let (id, owner) = Id::held(&part).map_err(why)?;
        if !id.same_disk(item) {
            return Err(ELSEWHERE.into());
        }
        if owner != uid {
            return Err("The Trash belongs to another user.".into());
        }
        Ok(part)
    }
}

fn with(name: &OsStr, end: &str) -> OsString {
    let mut out = name.to_owned();
    out.push(end);
    out
}

/// A move within the disk, never a copy, by the freedesktop trash specification.
pub(super) fn to_trash(held: &Held, path: &Path, bin: &Bin, deleted_at: &str) -> Result<(), Refused> {
    for n in 1..NAMES {
        let name = match n {
            1 => held.name.clone(),
            n => with(&held.name, &format!(".{n}")),
        };
        let note = note(&name);
        // made first and never over another, the note is what claims the name
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = match openat(&bin.info, &note, flags, Mode::RUSR | Mode::WUSR) {
            Err(Errno::EXIST) => continue,
            made => made.map_err(|e| Refused::Trash(why(e)))?,
        };
        let forget = || unlinkat(&bin.info, &note, AtFlags::empty());
        let text = format!("[Trash Info]\nPath={}\nDeletionDate={deleted_at}\n", encode(path));
        let mut file = File::from(file);
        let written = file.write_all(text.as_bytes()).and_then(|()| file.sync_all());
        if let Err(e) = written {
            let _ = forget();
            return Err(Refused::Trash(why(Errno::from_io_error(&e).unwrap_or(Errno::IO))));
        }
        let _ = fsync(&bin.info);
        match renameat_with(&held.parent, &held.name, &bin.files, &name, RenameFlags::NOREPLACE) {
            Ok(()) => {}
            Err(Errno::EXIST) => {
                let _ = forget();
                continue;
            }
            Err(e) => {
                let _ = forget();
                return Err(match e {
                    Errno::XDEV => Refused::Trash(ELSEWHERE.into()),
                    Errno::NOSPC | Errno::DQUOT => Refused::Trash(why(e)),
                    _ => Refused::Thing(why(e)),
                });
            }
        }
        // the name could be given to something else up to the very move
        if Id::inside(&bin.files, &name).as_ref() == Ok(&held.id) {
            return Ok(());
        }
        let back = renameat_with(&bin.files, &name, &held.parent, &held.name, RenameFlags::NOREPLACE);
        return Err(match back {
            Ok(()) => {
                let _ = forget();
                Refused::Thing("Something else took its place, so that was put back.".into())
            }
            Err(_) => Refused::Swapped,
        });
    }
    Err(Refused::Trash("The Trash has too many things of that name.".into()))
}

#[derive(Default)]
pub(super) struct Emptied {
    pub gone: u64,
    /// Why it ended before all was seen to.
    pub ended: Option<String>,
    /// Things thrown away after the look are still there.
    pub newer: bool,
    pub left: Vec<(PathBuf, String)>,
}

/// `top` is what the notes of a Trash that is not at home count their paths from.
pub(super) fn listed(path: &Path, top: Option<&Path>) -> Arc<[Thrown]> {
    let folder = |name| openat(CWD, path.join(name), LIST, Mode::empty());
    let Ok(dir) = folder("files") else {
        return Arc::default();
    };
    let Ok(names) = names(&dir) else { return Arc::default() };
    let info = folder("info").ok();
    let one = |name: OsString| {
        let id = Id::inside(&dir, &name).ok()?;
        let from = info.as_ref().and_then(|info| came_from(info, &name));
        let from = from.map(|from| top.map_or(from.clone(), |top| top.join(from)));
        Some(Thrown { name, from, id })
    };
    names.flatten().filter_map(one).collect()
}

fn came_from(info: &OwnedFd, name: &OsStr) -> Option<PathBuf> {
    let mut text = Vec::new();
    read_note(info, &note(name)).ok()?.read_to_end(&mut text).ok()?;
    let path = text
        .split(|b| *b == b'\n')
        .find_map(|line| line.strip_prefix(b"Path="))?;
    let mut out = Vec::new();
    let mut rest = path;
    while let [first, more @ ..] = rest {
        let coded = (*first == b'%')
            .then(|| std::str::from_utf8(more.get(..2)?).ok())
            .flatten();
        match coded.and_then(|two| u8::from_str_radix(two, 16).ok()) {
            Some(byte) => {
                out.push(byte);
                rest = &more[2..];
            }
            None => {
                out.push(*first);
                rest = more;
            }
        }
    }
    (!out.is_empty()).then(|| OsString::from_vec(out).into())
}

/// The clock that file times are taken from. The usual one is ahead of it, so a file made just after would seem older.
pub(super) fn file_clock() -> SystemTime {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    match unsafe { libc::clock_gettime(libc::CLOCK_REALTIME_COARSE, &mut now) } {
        0 => UNIX_EPOCH + Duration::new(now.tv_sec as u64, now.tv_nsec as u32),
        _ => SystemTime::now(),
    }
}

/// The same moment counts as later: that clock moves in steps, and what may be new is kept.
pub(super) fn changed_since(stat: &Stat, at: SystemTime) -> bool {
    let at = at.duration_since(UNIX_EPOCH).unwrap_or_default();
    (stat.st_ctime as i128, stat.st_ctime_nsec as i128) >= (at.as_secs().into(), at.subsec_nanos().into())
}

fn note(name: &OsStr) -> OsString {
    with(name, ".trashinfo")
}

fn read_note(info: &OwnedFd, name: &OsStr) -> Result<std::io::Take<File>, Errno> {
    let read = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let note = openat(info, name, read, Mode::empty())?;
    if FileType::from_raw_mode(fstat(&note)?.st_mode) != FileType::RegularFile {
        return Err(Errno::INVAL);
    }
    Ok(File::from(note).take(NOTE))
}

/// `Ok(false)` when there is no such note.
fn copy_note(info: &OwnedFd, from: &OsStr, to: &OsStr) -> Result<bool, Errno> {
    match linkat(info, from, info, to, AtFlags::empty()) {
        Ok(()) => return Ok(true),
        Err(Errno::NOENT) => return Ok(false),
        Err(Errno::EXIST) => return Err(Errno::EXIST),
        Err(_) => {}
    }
    let mut from = read_note(info, from)?;
    let new = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let made = File::from(openat(info, to, new, Mode::RUSR | Mode::WUSR)?);
    let copied = std::io::copy(&mut from, &mut &made);
    copied.map(|_| true).map_err(|e| {
        let _ = unlinkat(info, to, AtFlags::empty());
        Errno::from_io_error(&e).unwrap_or(Errno::IO)
    })
}

fn rename_free(dir: &OwnedFd, from: &OsStr, to: &OsStr) -> Result<(), Errno> {
    match renameat_with(dir, from, dir, to, RenameFlags::NOREPLACE) {
        // NTFS and some others can't be asked to never replace
        Err(Errno::INVAL) => rename_if_free(dir, from, to),
        done => done,
    }
}

pub(super) fn rename_if_free(dir: &OwnedFd, from: &OsStr, to: &OsStr) -> Result<(), Errno> {
    match stat(dir, to) {
        Err(Errno::NOENT) => renameat(dir, from, dir, to),
        Err(e) => Err(e),
        Ok(_) => Err(Errno::EXIST),
    }
}

/// Gives a thing in the Trash another name and tells which note is its own then. It has one at every moment.
fn relocate(files: &OwnedFd, info: Option<&OwnedFd>, from: &OsStr, to: &OsStr) -> Result<Option<OsString>, Errno> {
    let copied = info.map_or(Ok(false), |info| copy_note(info, &note(from), &note(to)));
    if copied == Err(Errno::EXIST) {
        return Err(Errno::EXIST);
    }
    let moved = rename_free(files, from, to);
    if let (Some(info), Ok(true)) = (info, copied) {
        let spare = if moved.is_ok() { from } else { to };
        let _ = unlinkat(info, note(spare), AtFlags::empty());
    }
    moved?;
    Ok(match copied {
        Ok(true) => Some(note(to)),
        Ok(false) => None,
        // a full disk has no room for a second note, so the first one stays
        Err(_) => Some(note(from)),
    })
}

/// A name that a file manager shows, so that nothing is hidden when sysman is ended half way.
fn aside() -> OsString {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    format!("sysman is removing this {}-{}", std::process::id(), now.as_nanos()).into()
}

/// Removes for good what was `inside` when it was listed, and nothing that came or changed later.
pub(super) fn empty(held: &Held, seen: &Seen, uid: u32, stop: &Stop) -> Result<Emptied, String> {
    let files = match below(&held.dir, OsStr::new("files"), LIST) {
        Err(Errno::NOENT) => return Ok(Emptied::default()),
        found => found.map_err(why)?,
    };
    let info = below(&held.dir, OsStr::new("info"), LIST).ok();
    let found = fstat(&files).map_err(why)?;
    if found.st_uid != uid {
        return Err("It belongs to another user.".into());
    }
    let trash = Level::of(&held.parent, &held.name, &fstat(&held.dir).map_err(why)?, None);
    let within = Level::of(&held.dir, OsStr::new("files"), &found, Some(&trash));
    let mut out = Emptied::default();
    let mut remover = Remover {
        uid,
        dev: found.st_dev,
        since: seen.at,
        stop,
        gone: 0,
        linked: HashSet::new(),
    };
    for Thrown { name, id, .. } in seen.inside.iter() {
        if let Err(why) = stop.check() {
            out.ended = Some(why);
            break;
        }
        if let Err(why) = empty_one(&files, info.as_ref(), (name, id), &within, &mut remover) {
            out.left.push((name.into(), why));
        }
    }
    out.gone = remover.gone;
    if out.ended.is_none() {
        let left: HashSet<&OsStr> = out.left.iter().map(|(name, _)| name.as_os_str()).collect();
        let now = openat(&files, ".", LIST, Mode::empty()).and_then(names);
        out.newer = now.is_ok_and(|mut now| now.any(|name| name.is_ok_and(|n| !left.contains(n.as_os_str()))));
    }
    Ok(out)
}

fn empty_one(
    files: &OwnedFd,
    info: Option<&OwnedFd>,
    (name, id): (&OsStr, &Id),
    within: &Level,
    remover: &mut Remover,
) -> Result<(), String> {
    match Id::inside(files, name) {
        Err(Errno::NOENT) => return Ok(()),
        Ok(now) if now == *id => {}
        _ => return Err(LATER.into()),
    }
    match stat(files, name) {
        Err(Errno::NOENT) => return Ok(()),
        found if remover.changed(&found.map_err(why)?) => return Err(CHANGED.into()),
        _ => {}
    }
    // Restore finds nothing under the old name from here on, instead of a folder that is half gone
    let aside = aside();
    let own_note = match relocate(files, info, name, &aside) {
        Err(Errno::NOENT) => return Ok(()),
        moved => moved.map_err(why)?,
    };
    let done = if Id::inside(files, &aside).as_ref() == Ok(id) {
        remover.remove(files, &aside, Some(id.ino), Some(within), 0)
    } else {
        Err(LATER.into())
    };
    let forget = |name: &OsStr| {
        if let Some(info) = info {
            let _ = unlinkat(info, name, AtFlags::empty());
        }
    };
    let Err(because) = done else {
        if let Some(own_note) = own_note {
            forget(&own_note);
        }
        return Ok(());
    };
    match relocate(files, info, &aside, name) {
        Ok(_) => Err(because),
        Err(Errno::NOENT) => {
            forget(&note(&aside));
            Err(because)
        }
        Err(_) => Err(format!(
            "{because} It is in the Trash as \u{201c}{}\u{201d}, and can be restored from there.",
            aside.display()
        )),
    }
}

/// Removes a folder for good where it is, but not what came or changed after the look. Tells how much went.
pub(super) fn delete(held: &Held, since: SystemTime, uid: u32, stop: &Stop) -> (u64, Result<(), String>) {
    let mut remover = Remover {
        uid,
        dev: 0,
        since,
        stop,
        gone: 0,
        linked: HashSet::new(),
    };
    let done = fstat(&held.dir).map_err(why).and_then(|found| {
        remover.dev = found.st_dev;
        remover.remove(&held.parent, &held.name, Some(held.id.ino), None, 0)
    });
    (remover.gone, done)
}

/// A folder and those above it, to tell whether it is still where it was found.
pub(super) struct Level<'a> {
    dir: &'a OwnedFd,
    name: &'a OsStr,
    number: (u64, u64),
    up: Option<&'a Level<'a>>,
}

impl<'a> Level<'a> {
    pub(super) fn of(dir: &'a OwnedFd, name: &'a OsStr, stat: &Stat, up: Option<&'a Level<'a>>) -> Self {
        let number = (stat.st_dev, stat.st_ino);
        Self { dir, name, number, up }
    }

    fn in_place(&self) -> bool {
        let here = stat(self.dir, self.name).is_ok_and(|s| (s.st_dev, s.st_ino) == self.number);
        here && self.up.is_none_or(Level::in_place)
    }
}

pub(super) struct Remover<'a> {
    pub uid: u32,
    pub dev: u64,
    pub since: SystemTime,
    pub stop: &'a Stop<'a>,
    pub gone: u64,
    /// Files with several names, whose time changes as one of them goes.
    pub linked: HashSet<u64>,
}

impl Remover<'_> {
    fn changed(&self, stat: &Stat) -> bool {
        changed_since(stat, self.since) && !self.linked.contains(&stat.st_ino)
    }

    fn unlink(&mut self, dir: &OwnedFd, name: &OsStr, flags: AtFlags) -> Result<(), String> {
        match unlinkat(dir, name, flags) {
            Ok(()) => self.gone += 1,
            Err(Errno::NOENT) => {}
            Err(e) => return Err(why(e)),
        }
        Ok(())
    }

    /// `number` is that of the thing itself when it was checked before.
    pub(super) fn remove(
        &mut self,
        dir: &OwnedFd,
        name: &OsStr,
        number: Option<u64>,
        up: Option<&Level>,
        depth: usize,
    ) -> Result<(), String> {
        self.stop.check()?;
        let found = match stat(dir, name) {
            Err(Errno::NOENT) if number.is_some() => return Err(TAKEN.into()),
            Err(Errno::NOENT) => return Ok(()),
            found => found.map_err(why)?,
        };
        if found.st_uid != self.uid {
            return Err("Some of it belongs to another user.".into());
        }
        if number.is_none() && self.changed(&found) {
            return Err(CHANGED.into());
        }
        // a person can take it out at any time, and open folders would go along
        if number.is_some_and(|n| n != found.st_ino) || !up.is_none_or(Level::in_place) {
            return Err(TAKEN.into());
        }
        if !is_dir(&found) {
            if found.st_nlink > 1 {
                self.linked.insert(found.st_ino);
            }
            return self.unlink(dir, name, AtFlags::empty());
        }
        if depth > DEEPEST {
            return Err("Its folders go too deep.".into());
        }
        let inner = below(dir, name, LIST).map_err(why)?;
        let now = fstat(&inner).map_err(why)?;
        if (now.st_uid, now.st_dev) != (self.uid, self.dev) {
            return Err("Another disk or another user's folder is inside it.".into());
        }
        if now.st_ino != found.st_ino {
            return Err(TAKEN.into());
        }
        // some programs write-protect their own folders, and nothing in one can be removed until that is lifted
        if now.st_mode & 0o300 != 0o300 {
            fchmod(&inner, Mode::RWXU).map_err(why)?;
        }
        let here = Level::of(dir, name, &now, up);
        let mut first = Ok(());
        let inside: Result<Vec<OsString>, Errno> = names(&inner).and_then(|names| names.collect());
        for name in inside.map_err(why)? {
            let done = self.remove(&inner, &name, None, Some(&here), depth + 1);
            self.stop.check()?;
            first = first.and(done);
        }
        first?;
        self.unlink(dir, name, AtFlags::REMOVEDIR)
    }
}
