use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, ResolveFlags, Stat, StatxFlags, fchmod, fstat, fsync, mkdirat,
    openat, openat2, renameat_with, statat, statx, unlinkat,
};
use rustix::io::Errno;

use super::super::diskmap::encode;
use super::measure::PROFILE;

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

pub(super) const STOPPED: &str = "You stopped it before this was done.";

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

    #[cfg(test)]
    pub(super) fn born_later(&self) -> Self {
        let born = self.born.map(|(s, ns)| (s + 1, ns));
        Self { born, ..self.clone() }
    }

    pub(super) fn same_disk(&self, other: &Self) -> bool {
        self.dev == other.dev
    }
}

/// What was listed: the folder, and for the Trash each thing in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Seen {
    pub id: Id,
    pub inside: Vec<(OsString, Id)>,
}

pub(super) struct Stop<'a> {
    pub cancel: &'a AtomicBool,
    pub until: Instant,
}

impl Stop<'_> {
    pub(super) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn check(&self) -> Result<(), String> {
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
        Errno::NOSPC | Errno::DQUOT | Errno::FBIG => {
            "The disk is too full even for the note the Trash keeps. Empty the Trash first."
        }
        Errno::NOSYS => "This system is too old for sysman to check a folder safely.",
        _ => return format!("The system refused it ({}).", std::io::Error::from(e)),
    }
    .into()
}

/// The folder above and the name, for a path written in the one plain way.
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

struct Look<'a> {
    uid: u32,
    dev: u64,
    no_profile: bool,
    stop: &'a Stop<'a>,
    bytes: u64,
    linked: HashSet<u64>,
}

/// Looks at everything inside and returns its size, or why it may not be touched.
pub(super) fn inspect(held: &Held, uid: u32, no_profile: bool, stop: &Stop) -> Result<u64, String> {
    let dir = openat(&held.dir, ".", LIST, Mode::empty()).map_err(why)?;
    let top = fstat(&dir).map_err(why)?;
    let mut look = Look {
        uid,
        dev: top.st_dev,
        no_profile,
        stop,
        bytes: top.st_blocks as u64 * 512,
        linked: HashSet::new(),
    };
    look.folder(&dir, 0)?;
    Ok(look.bytes)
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
                return Err("Another disk is attached inside it.".into());
            }
            if self.no_profile && name.to_str().is_some_and(|n| PROFILE.contains(&n)) {
                return Err("It holds saved logins or cookies, which are not a cache.".into());
            }
            let folder = is_dir(&stat);
            if folder || stat.st_nlink == 1 || self.linked.insert(stat.st_ino) {
                self.bytes += stat.st_blocks as u64 * 512;
            }
            if folder {
                match below(dir, &name, LIST) {
                    Ok(inner) => self.folder(&inner, depth + 1)?,
                    Err(Errno::NOENT) => {}
                    Err(Errno::XDEV) => return Err("Another disk is attached inside it.".into()),
                    Err(_) => return Err(UNREAD.into()),
                }
            }
        }
        Ok(())
    }
}

/// The home Trash, held open.
pub(super) struct Bin {
    files: OwnedFd,
    info: OwnedFd,
}

pub(super) const ELSEWHERE: &str =
    
    "The Trash is on another disk, or another part of this one, so moving it there would copy it and free nothing.";

impl Bin {
    /// `data` is the folder the Trash stands in; what is missing of the Trash is made.
    pub(super) fn open(data: &Path, uid: u32, item: &Id) -> Result<Self, String> {
        let data = openat2(CWD, data, HOLD, Mode::empty(), NO_LINKS).map_err(|e| format!("The Trash: {}", why(e)))?;
        let trash = Self::part(&data, "Trash", uid, item)?;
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
pub(super) fn to_trash(held: &Held, path: &Path, bin: &Bin, deleted_at: &str) -> Result<(), String> {
    for n in 1..NAMES {
        let name = match n {
            1 => held.name.clone(),
            n => with(&held.name, &format!(".{n}")),
        };
        let note = with(&name, ".trashinfo");
        // made first and never over another, the note is what claims the name
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = match openat(&bin.info, &note, flags, Mode::RUSR | Mode::WUSR) {
            Err(Errno::EXIST) => continue,
            made => made.map_err(why)?,
        };
        let forget = || unlinkat(&bin.info, &note, AtFlags::empty());
        let text = format!("[Trash Info]\nPath={}\nDeletionDate={deleted_at}\n", encode(path));
        let mut file = File::from(file);
        let written = file.write_all(text.as_bytes()).and_then(|()| file.sync_all());
        if let Err(e) = written {
            let _ = forget();
            return Err(why(Errno::from_io_error(&e).unwrap_or(Errno::IO)));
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
                return Err(if e == Errno::XDEV { ELSEWHERE.into() } else { why(e) });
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
                "Something else took its place, so that was put back.".into()
            }
            Err(_) => "Something else took its place and is now in the Trash; restore it from there.".into(),
        });
    }
    Err("The Trash has too many things of that name.".into())
}

#[derive(Default)]
pub(super) struct Emptied {
    pub gone: u64,
    pub left: Vec<(PathBuf, String)>,
}

/// Every name in the Trash at `path`, to tell later what was there when it was shown.
pub(super) fn listed(path: &Path) -> Vec<(OsString, Id)> {
    let files = path.join("files");
    let Ok(dir) = openat(CWD, &files, LIST, Mode::empty()) else {
        return Vec::new();
    };
    let Ok(names) = names(&dir) else { return Vec::new() };
    names
        .flatten()
        .filter_map(|name| Some((name.clone(), Id::inside(&dir, &name).ok()?)))
        .collect()
}

/// Removes for good what was `inside` when it was listed, and nothing that came later.
pub(super) fn empty(held: &Held, inside: &[(OsString, Id)], uid: u32, stop: &Stop) -> Result<Emptied, String> {
    let files = match below(&held.dir, OsStr::new("files"), LIST) {
        Err(Errno::NOENT) => return Ok(Emptied::default()),
        found => found.map_err(why)?,
    };
    let info = below(&held.dir, OsStr::new("info"), LIST).ok();
    let stat = fstat(&files).map_err(why)?;
    if stat.st_uid != uid {
        return Err("It belongs to another user.".into());
    }
    let mut out = Emptied::default();
    let mut remover = Remover {
        uid,
        dev: stat.st_dev,
        stop,
        gone: 0,
    };
    for (name, id) in inside {
        if stop.check().is_err() {
            break;
        }
        match Id::inside(&files, name) {
            Err(Errno::NOENT) => continue,
            Ok(now) if now == *id => {}
            _ => {
                out.left
                    .push((name.into(), "It came after sysman looked, so it was left.".into()));
                continue;
            }
        }
        match remover.remove(&files, name, 0) {
            Ok(()) => {
                if let Some(info) = &info {
                    let _ = unlinkat(info, with(name, ".trashinfo"), AtFlags::empty());
                }
            }
            Err(why) => out.left.push((name.into(), why)),
        }
    }
    out.gone = remover.gone;
    Ok(out)
}

pub(super) struct Remover<'a> {
    pub uid: u32,
    pub dev: u64,
    pub stop: &'a Stop<'a>,
    /// Everything that went, at any depth.
    pub gone: u64,
}

impl Remover<'_> {
    fn unlink(&mut self, dir: &OwnedFd, name: &OsStr, flags: AtFlags) -> Result<(), String> {
        match unlinkat(dir, name, flags) {
            Ok(()) => self.gone += 1,
            Err(Errno::NOENT) => {}
            Err(e) => return Err(why(e)),
        }
        Ok(())
    }

    /// Goes on past what can't be removed and returns the first reason.
    pub(super) fn remove(&mut self, dir: &OwnedFd, name: &OsStr, depth: usize) -> Result<(), String> {
        self.stop.check()?;
        let found = match stat(dir, name) {
            Err(Errno::NOENT) => return Ok(()),
            found => found.map_err(why)?,
        };
        if found.st_uid != self.uid {
            return Err("Some of it belongs to another user.".into());
        }
        if !is_dir(&found) {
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
        // some programs write-protect their own folders, and nothing in one can be removed until that is lifted
        if now.st_mode & 0o300 != 0o300 {
            fchmod(&inner, Mode::RWXU).map_err(why)?;
        }
        let mut first = Ok(());
        let inside: Result<Vec<OsString>, Errno> = names(&inner).and_then(|names| names.collect());
        for name in inside.map_err(why)? {
            let done = self.remove(&inner, &name, depth + 1);
            self.stop.check()?;
            first = first.and(done);
        }
        first?;
        self.unlink(dir, name, AtFlags::REMOVEDIR)
    }
}
