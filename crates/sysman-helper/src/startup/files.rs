use std::collections::VecDeque;
use std::ffi::OsString;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};

use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, ResolveFlags, Stat, StatxFlags, fstat, openat, openat2, readlinkat, statx,
};
use rustix::io::Errno;
use schema::open_files::mounts::Table;

pub const MAX_FILE: u64 = 64 << 10;
pub const MAX_NAMES: usize = 1000;
const MAX_LINKS: usize = 40;
/// Neither reads, waits for a pipe nor wakes a device: what it is can be checked before it is opened.
const LOOK: OFlags = OFlags::PATH.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);
const OPEN: OFlags = OFlags::RDONLY
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    Missing,
    /// A link to `/dev/null`, by which a user turns an entry off.
    Masked,
    Link,
    OtherMount,
    Remote,
    /// The helper's own unit puts an empty folder in its place.
    Hidden,
    NotAFile,
    Foreign,
    TooLarge,
    Busy,
    Os(Errno),
}

impl From<Errno> for Refused {
    fn from(e: Errno) -> Self {
        match e {
            Errno::NOENT | Errno::NOTDIR => Self::Missing,
            Errno::LOOP => Self::Link,
            Errno::XDEV => Self::OtherMount,
            Errno::WOULDBLOCK => Self::Busy,
            e => Self::Os(e),
        }
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => "there is no such file or folder",
            Self::Masked | Self::Link => "a symbolic link, which is not followed",
            Self::OtherMount => "a mount of its own, which is not entered",
            Self::Remote => "on a filesystem that may wait for a server",
            Self::Hidden => "hidden from the helper",
            Self::NotAFile => "not a regular file or folder",
            Self::Foreign => "it belongs to another user, or to root and this user may not read it",
            Self::TooLarge => "larger than 64 kB",
            Self::Busy => "another program holds it",
            Self::Os(e) => return write!(f, "{}", std::io::Error::from(*e)),
        })
    }
}

pub struct Dir {
    fd: OwnedFd,
    pub path: PathBuf,
    of_admin: bool,
}

impl Dir {
    /// Only the administrator can put files here, so one of theirs that the user may not read is still the user's.
    pub fn of_admin(self) -> Self {
        Self { of_admin: true, ..self }
    }
}

pub struct Text {
    pub text: String,
    pub changed: Option<u64>,
}

pub struct Files<'a> {
    root: OwnedFd,
    root_path: PathBuf,
    mounts: &'a Table,
    /// Root's uid, except in tests.
    pub admin: u32,
}

impl<'a> Files<'a> {
    pub fn new(root: &Path, mounts: &'a Table, admin: u32) -> std::io::Result<Self> {
        let fd = rustix::fs::open(root, LOOK | OFlags::DIRECTORY, Mode::empty())?;
        Ok(Self {
            root: fd,
            root_path: root.to_owned(),
            mounts,
            admin,
        })
    }

    /// A folder named by the administrator, on the way to which only the administrator's links are followed.
    pub fn dir(&self, path: &Path) -> Result<Dir, Refused> {
        let real = self.resolve(path)?;
        let fd = look(self.root.as_fd(), relative(&real), false)?;
        if kind(&fstat(&fd)?) != FileType::Directory {
            return Err(Refused::NotAFile);
        }
        Ok(Dir {
            fd,
            path: path.to_owned(),
            of_admin: false,
        })
    }

    fn resolve(&self, path: &Path) -> Result<PathBuf, Refused> {
        let mut left: VecDeque<OsString> = parts(path).into();
        let mut at = PathBuf::from("/");
        self.reachable(&at)?;
        let mut links = 0;
        while let Some(part) = left.pop_front() {
            if part == ".." {
                at.pop();
                continue;
            }
            let next = at.join(&part);
            self.reachable(&next)?;
            let fd = look(self.root.as_fd(), relative(&next), false)?;
            let stat = fstat(&fd)?;
            if kind(&stat) != FileType::Symlink {
                at = next;
                continue;
            }
            links += 1;
            if stat.st_uid != self.admin || links > MAX_LINKS {
                return Err(Refused::Link);
            }
            let to = target(&fd)?;
            if to.is_absolute() {
                at = "/".into();
            }
            parts(&to).into_iter().rev().for_each(|p| left.push_front(p));
        }
        Ok(at)
    }

    fn reachable(&self, path: &Path) -> Result<(), Refused> {
        let real = match relative(path) {
            p if p == Path::new(".") => self.root_path.clone(),
            p => self.root_path.join(p),
        };
        let (mount, local) = self.mounts.at(0, real.as_os_str().as_bytes()).ok_or(Refused::Remote)?;
        if mount.root.ends_with(b"/systemd/inaccessible/dir") {
            return Err(Refused::Hidden);
        }
        if local { Ok(()) } else { Err(Refused::Remote) }
    }

    pub fn read(&self, dir: &Dir, name: &Path, uid: u32) -> Result<Text, Refused> {
        self.content(look(dir.fd.as_fd(), name, true)?, dir.of_admin, uid)
    }

    /// A regular file for a reader that has its own limits.
    pub fn open(&self, dir: &Dir, name: &Path, uid: u32) -> Result<(File, Stat), Refused> {
        self.regular(look(dir.fd.as_fd(), name, true)?, dir.of_admin, uid)
    }

    fn regular(&self, fd: OwnedFd, of_admin: bool, uid: u32) -> Result<(File, Stat), Refused> {
        let stat = fstat(&fd)?;
        match kind(&stat) {
            FileType::RegularFile => {}
            FileType::Symlink if target(&fd)? == Path::new("/dev/null") => return Err(Refused::Masked),
            FileType::Symlink => return Err(Refused::Link),
            _ => return Err(Refused::NotAFile),
        }
        if !self.serves(&stat, of_admin, uid) {
            return Err(Refused::Foreign);
        }
        Ok((File::from(rustix::fs::open(itself(&fd), OPEN, Mode::empty())?), stat))
    }

    fn content(&self, fd: OwnedFd, of_admin: bool, uid: u32) -> Result<Text, Refused> {
        let (file, stat) = self.regular(fd, of_admin, uid)?;
        let mut bytes = Vec::new();
        let read = file.take(MAX_FILE + 1).read_to_end(&mut bytes);
        read.map_err(|e| Errno::from_io_error(&e).map_or(Refused::Os(Errno::IO), Refused::from))?;
        if bytes.len() as u64 > MAX_FILE {
            return Err(Refused::TooLarge);
        }
        Ok(Text {
            text: String::from_utf8_lossy(&bytes).into_owned(),
            changed: u64::try_from(stat.st_mtime).ok(),
        })
    }

    /// The names in a folder, and whether there were more than are given.
    pub fn names(&self, dir: &Dir, name: &Path, uid: u32) -> Result<(Vec<OsString>, bool), Refused> {
        let fd = look(dir.fd.as_fd(), name, true)?;
        let stat = fstat(&fd)?;
        match kind(&stat) {
            FileType::Directory => {}
            FileType::Symlink => return Err(Refused::Link),
            _ => return Err(Refused::NotAFile),
        }
        if !self.serves(&stat, dir.of_admin, uid) {
            return Err(Refused::Foreign);
        }
        let failed = |e: std::io::Error| Errno::from_io_error(&e).map_or(Refused::Os(Errno::IO), Refused::from);
        let mut entries = std::fs::read_dir(itself(&fd)).map_err(failed)?;
        let mut names = Vec::new();
        for entry in entries.by_ref().take(MAX_NAMES) {
            names.push(entry.map_err(failed)?.file_name());
        }
        let cut = entries.next().is_some();
        names.sort();
        Ok((names, cut))
    }

    pub fn is_file(&self, dir: &Dir, name: &Path) -> bool {
        look(dir.fd.as_fd(), name, true)
            .and_then(|fd| fstat(&fd))
            .is_ok_and(|s| kind(&s) == FileType::RegularFile)
    }

    /// 0 for what is not there any more.
    pub fn changed(&self, dir: &Dir, name: &Path) -> i64 {
        look(dir.fd.as_fd(), name, true)
            .and_then(|fd| fstat(&fd))
            .map_or(0, |s| s.st_mtime)
    }

    /// A user can hard link root's private file into their home, so root's files count only when that user could read them.
    fn serves(&self, stat: &Stat, of_admin: bool, uid: u32) -> bool {
        let anyone_reads = stat.st_mode & 0o004 != 0;
        stat.st_uid == uid || stat.st_uid == self.admin && (anyone_reads || of_admin && stat.st_nlink == 1)
    }
}

fn kind(stat: &Stat) -> FileType {
    FileType::from_raw_mode(stat.st_mode)
}

fn target(link: &OwnedFd) -> Result<PathBuf, Refused> {
    let to = readlinkat(link, "", Vec::new())?;
    Ok(OsString::from_vec(to.into_bytes()).into())
}

/// The same file again, whatever its name leads to by now.
fn itself(fd: &OwnedFd) -> String {
    format!("/proc/self/fd/{}", fd.as_raw_fd())
}

fn parts(path: &Path) -> Vec<OsString> {
    path.components()
        .filter(|c| matches!(c, Component::Normal(_) | Component::ParentDir))
        .map(|c| c.as_os_str().to_owned())
        .collect()
}

fn relative(path: &Path) -> &Path {
    match path.strip_prefix("/") {
        Ok(rest) if rest.as_os_str().is_empty() => Path::new("."),
        Ok(rest) => rest,
        Err(_) => path,
    }
}

/// Finds `path` below `dir` through no link at all; the last part may be one and is then not followed.
fn look(dir: BorrowedFd, path: &Path, same_mount: bool) -> Result<OwnedFd, Errno> {
    match by_kernel(dir, path, same_mount) {
        // the kernel is older, or a container's syscall filter does not know it
        Err(Errno::NOSYS | Errno::PERM) => by_hand(dir, path, same_mount),
        found => found,
    }
}

fn by_kernel(dir: BorrowedFd, path: &Path, same_mount: bool) -> Result<OwnedFd, Errno> {
    let mut how = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    how.set(ResolveFlags::NO_XDEV, same_mount);
    openat2(dir, path, LOOK, Mode::empty(), how)
}

fn by_hand(dir: BorrowedFd, path: &Path, same_mount: bool) -> Result<OwnedFd, Errno> {
    let mount = |fd: BorrowedFd| {
        let stat = statx(
            fd,
            "",
            AtFlags::EMPTY_PATH | AtFlags::STATX_DONT_SYNC,
            StatxFlags::MNT_ID,
        )?;
        let known = stat.stx_mask & StatxFlags::MNT_ID.bits() != 0;
        known.then_some(stat.stx_mnt_id).ok_or(Errno::NOSYS)
    };
    let start = if same_mount { Some(mount(dir)?) } else { None };
    let mut at = openat(dir, ".", LOOK, Mode::empty())?;
    for part in path.components() {
        match part {
            Component::Normal(part) => {
                if kind(&fstat(&at)?) == FileType::Symlink {
                    return Err(Errno::LOOP);
                }
                at = openat(&at, part, LOOK, Mode::empty())?;
                if start.is_some_and(|m| mount(at.as_fd()) != Ok(m)) {
                    return Err(Errno::XDEV);
                }
            }
            Component::CurDir => {}
            _ => return Err(Errno::XDEV),
        }
    }
    Ok(at)
}

#[cfg(test)]
mod tests;
