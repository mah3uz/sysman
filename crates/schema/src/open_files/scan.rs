use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, OsString};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, Statx, StatxFlags, openat, readlinkat, statx};
use rustix::io::Errno;

use super::mounts::{FdInfo, Mount, Table, below, join};
use super::{Answer, Deleted, Dev, Entry, Held, Holder, Kind, Missed, Process, Query, Use};

type Stop<'a> = &'a dyn Fn() -> bool;

const MAX_ENTRIES: usize = 10_000;
const MAX_BYTES: usize = 4 << 20;
const MAX_HOLDERS: usize = 100;
const DELETED: &[u8] = b" (deleted)";
const PF_KTHREAD: u32 = 0x0020_0000;

/// Everything one process has open; `NotFound` once that instance has ended.
pub fn open_of(root: &Path, pid: u32, start_ticks: u64, stop: Stop) -> io::Result<Answer> {
    let ended = || io::Error::new(io::ErrorKind::NotFound, "the process has ended");
    let proc = Proc::open(root, pid)
        .filter(|p| p.start_ticks == start_ticks)
        .ok_or_else(ended)?;
    let mut walk = Walk::new(root, stop);
    let mut kept = Kept::default();
    let view = walk.view(&proc)?;
    let mut taking = kept.taking();
    walk.process(&proc, view, &Filter::All, &mut |seen| taking.push(seen.entry()))?;
    if !proc.alive() {
        return Err(ended());
    }
    if stop() {
        walk.missed.unreached = 1;
    }
    kept.add(&proc, taking);
    Ok(kept.answer(walk.missed))
}

pub fn users_of(root: &Path, query: &Query, stop: Stop) -> Result<Answer, String> {
    let mut walk = Walk::new(root, stop);
    let filter = walk.filter(query)?;
    let mut kept = Kept::default();
    walk.each(|walk, proc, view| {
        let mut taking = kept.taking();
        let read = walk.process(proc, view, &filter, &mut |seen| taking.push(seen.entry()));
        if taking.total > 0 && proc.alive() {
            kept.add(proc, taking);
        }
        read
    });
    Ok(kept.answer(walk.missed))
}

/// Deleted files that still take space, each once however many descriptors and processes hold it.
pub fn deleted_held(root: &Path, stop: Stop) -> Deleted {
    let mut walk = Walk::new(root, stop);
    let mut found = Leftovers::default();
    walk.each(|walk, proc, view| {
        let uid = OnceCell::new();
        walk.process(proc, view, &Filter::Deleted, &mut |seen| {
            if let Some(file) = seen.held() {
                let uid = *uid.get_or_init(|| proc.uid());
                found.add(
                    file,
                    Holder {
                        pid: proc.pid,
                        start_ticks: proc.start_ticks,
                        uid,
                    },
                );
            }
        })
    });
    found.answer(walk.missed)
}

/// One process instance. Reads go through its open directory, which never turns into a later process with the same pid.
struct Proc {
    pid: u32,
    dir: OwnedFd,
    start_ticks: u64,
    /// A kernel thread, or a process that has exited and is only waiting to be noticed.
    empty: bool,
    /// The first thread has exited and only threads whose files `/proc/PID/fd` no longer shows are left.
    headless: bool,
}

impl Proc {
    fn open(root: &Path, pid: u32) -> Option<Self> {
        let path = root.join("proc").join(pid.to_string());
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let dir = openat(CWD, &path, flags, Mode::empty()).ok()?;
        let stat = read_at(&dir, "stat").ok()?;
        // comm may contain spaces and parentheses, so fields are counted from the last ")"
        let tail = &stat[stat.iter().rposition(|b| *b == b')')? + 1..];
        let mut fields = std::str::from_utf8(tail).ok()?.split_ascii_whitespace();
        let state = fields.next()?;
        let flags: u32 = fields.nth(5)?.parse().ok()?;
        let threads: u32 = fields.nth(10)?.parse().ok()?;
        let start_ticks = fields.nth(1)?.parse().ok()?;
        Some(Self {
            pid,
            dir,
            start_ticks,
            empty: flags & PF_KTHREAD != 0 || (state == "Z" && threads <= 1),
            headless: state == "Z" && threads > 1,
        })
    }

    fn alive(&self) -> bool {
        read_at(&self.dir, "stat").is_ok()
    }

    // The directory's owner is root for a process that may not be dumped, whoever runs it.
    fn uid(&self) -> Option<u32> {
        let status = read_at(&self.dir, "status").ok()?;
        let line = status.split(|b| *b == b'\n').find_map(|l| l.strip_prefix(b"Uid:"))?;
        std::str::from_utf8(line)
            .ok()?
            .split_ascii_whitespace()
            .next()?
            .parse()
            .ok()
    }

    fn link(&self, name: &str) -> io::Result<Vec<u8>> {
        Ok(readlinkat(&self.dir, name, Vec::new())?.into_bytes())
    }

    fn stat(&self, name: impl rustix::path::Arg) -> Result<Statx, Errno> {
        let flags = AtFlags::STATX_DONT_SYNC | AtFlags::NO_AUTOMOUNT;
        statx(&self.dir, name, flags, StatxFlags::BASIC_STATS)
    }

    fn file(&self, name: &str) -> io::Result<File> {
        open_at(&self.dir, name)
    }
}

fn open_at(dir: &OwnedFd, name: &str) -> io::Result<File> {
    Ok(openat(dir, name, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty())?.into())
}

fn read_at(dir: &OwnedFd, name: &str) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    open_at(dir, name)?.read_to_end(&mut out)?;
    Ok(out)
}

/// One thing a process holds, before it is known whether anyone wants it.
struct Seen<'a> {
    used: Use,
    kind: Kind,
    fd: Option<u32>,
    text: &'a [u8],
    mount: Option<&'a Mount>,
    ino: Option<u64>,
    stat: Option<Statx>,
}

impl Seen<'_> {
    fn deleted(&self) -> Option<bool> {
        match &self.stat {
            _ if !self.text.ends_with(DELETED) || !self.text.starts_with(b"/") => Some(false),
            Some(st) => Some(st.stx_nlink == 0),
            None => None,
        }
    }

    fn path(&self) -> PathBuf {
        let name = match self.deleted() {
            Some(true) => &self.text[..self.text.len() - DELETED.len()],
            _ => self.text,
        };
        OsString::from_vec(name.to_vec()).into()
    }

    fn entry(&self) -> Entry {
        let st = self.stat.as_ref();
        let sized = st.filter(|_| matches!(self.kind, Kind::File | Kind::Memory));
        Entry {
            used: self.used,
            kind: self.kind,
            fd: self.fd,
            path: self.path(),
            dev: st.map(dev).or(self.mount.map(|m| m.fs)),
            ino: st.map(|s| s.stx_ino).or(self.ino),
            rdev: st.filter(|_| self.kind == Kind::Device).map(rdev),
            deleted: self.deleted(),
            size: sized.map(|s| s.stx_size),
            held: sized.map(|s| s.stx_blocks * 512),
            mount: self.mount.map(|m| m.id),
        }
    }

    fn held(&self) -> Option<Held> {
        let st = self.stat.as_ref().filter(|_| self.kind == Kind::File)?;
        (self.deleted() == Some(true)).then(|| Held {
            path: self.path(),
            dev: dev(st),
            ino: st.stx_ino,
            size: st.stx_size,
            held: st.stx_blocks * 512,
            memory: self.mount.is_some_and(Mount::memory),
            holders: Vec::new(),
            more_holders: 0,
        })
    }
}

fn dev(st: &Statx) -> Dev {
    Dev(st.stx_dev_major, st.stx_dev_minor)
}

fn rdev(st: &Statx) -> Dev {
    Dev(st.stx_rdev_major, st.stx_rdev_minor)
}

fn kind_of(st: &Statx) -> Kind {
    match FileType::from_raw_mode(st.stx_mode.into()) {
        FileType::Directory => Kind::Folder,
        FileType::CharacterDevice | FileType::BlockDevice => Kind::Device,
        FileType::Fifo => Kind::Pipe,
        FileType::Socket => Kind::Socket,
        _ => Kind::File,
    }
}

enum Filter {
    All,
    Deleted,
    File {
        dev: Dev,
        ino: u64,
    },
    Below(HashMap<Dev, Vec<Vec<u8>>>),
    Device {
        block: bool,
        numbers: Vec<Dev>,
        filesystems: Vec<Dev>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Verdict {
    Yes,
    No,
    Unknown,
}

impl Filter {
    fn judge(&self, seen: &Seen) -> Verdict {
        let yes = |matches| if matches { Verdict::Yes } else { Verdict::No };
        let Some(mount) = seen.mount else {
            return match self {
                Self::All => Verdict::Yes,
                _ if seen.kind == Kind::Anon => Verdict::No,
                _ => Verdict::Unknown,
            };
        };
        match self {
            Self::All => Verdict::Yes,
            Self::Deleted if seen.stat.is_none() => Verdict::Unknown,
            Self::Deleted => Verdict::Yes,
            Self::File { dev: d, ino } => yes(seen.stat.as_ref().is_some_and(|s| dev(s) == *d && s.stx_ino == *ino)),
            Self::Device {
                block,
                numbers,
                filesystems,
            } => {
                let node = if *block {
                    FileType::BlockDevice
                } else {
                    FileType::CharacterDevice
                };
                let is_one =
                    |s: &Statx| FileType::from_raw_mode(s.stx_mode.into()) == node && numbers.contains(&rdev(s));
                yes(filesystems.contains(&mount.fs) || seen.stat.as_ref().is_some_and(is_one))
            }
            Self::Below(places) => match (places.get(&mount.fs), mount.inside(seen.text)) {
                (None, _) => Verdict::No,
                (Some(_), None) => Verdict::Unknown,
                (Some(tops), Some(path)) => yes(tops.iter().any(|top| below(top, &path).is_some())),
            },
        }
    }
}

struct Walk<'a> {
    root: &'a Path,
    stop: Stop<'a>,
    table: Table,
    views: HashMap<(Vec<u8>, Vec<u8>), usize>,
    all_mounts: bool,
    missed: Missed,
}

impl<'a> Walk<'a> {
    fn new(root: &'a Path, stop: Stop<'a>) -> Self {
        Self {
            root,
            stop,
            table: Table::new(),
            views: HashMap::new(),
            all_mounts: false,
            missed: Missed::default(),
        }
    }

    // Newest first, so that what the user started is seen before the time runs out.
    fn pids(&self) -> Vec<u32> {
        let names = std::fs::read_dir(self.root.join("proc"))
            .into_iter()
            .flatten()
            .flatten();
        let mut pids: Vec<u32> = names.filter_map(|e| e.file_name().to_str()?.parse().ok()).collect();
        pids.sort_unstable_by(|a, b| b.cmp(a));
        pids
    }

    fn each(&mut self, mut look: impl FnMut(&mut Self, &Proc, usize) -> io::Result<()>) {
        self.missed.hidden = self.root.join("proc/1").symlink_metadata().is_err();
        let pids = self.pids();
        for (i, pid) in pids.iter().enumerate() {
            if (self.stop)() {
                self.missed.unreached = (pids.len() - i) as u64;
                return;
            }
            let Some(proc) = Proc::open(self.root, *pid).filter(|p| !p.empty) else {
                continue;
            };
            let looked = match proc.headless {
                true => Err(io::ErrorKind::PermissionDenied.into()),
                false => self.view(&proc).and_then(|view| look(self, &proc, view)),
            };
            if (self.stop)() {
                self.missed.unreached = (pids.len() - i) as u64;
                return;
            }
            if looked.is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied) {
                self.missed.unread += 1;
            }
        }
    }

    fn view(&mut self, proc: &Proc) -> io::Result<usize> {
        let key = (proc.link("ns/mnt")?, proc.link("root")?);
        if let Some(view) = self.views.get(&key) {
            return Ok(*view);
        }
        let namespace = number_in(&key.0).unwrap_or(0);
        let view = self.table.add(proc.file("mountinfo")?, &key.1, namespace, self.stop);
        self.views.insert(key, view);
        Ok(view)
    }

    // A descriptor keeps the mount it was opened through, which may be in the namespace of the process that passed it on.
    fn load_all_mounts(&mut self) {
        if std::mem::replace(&mut self.all_mounts, true) {
            return;
        }
        for pid in self.pids() {
            if (self.stop)() {
                return;
            }
            let Some(proc) = Proc::open(self.root, pid).filter(|p| !p.empty) else {
                continue;
            };
            if self.view(&proc).is_err()
                && let Ok(file) = proc.file("mountinfo")
            {
                self.table.add_unseen(file, self.stop);
            }
        }
    }

    fn filter(&mut self, query: &Query) -> Result<Filter, String> {
        let place = match query {
            Query::File { dev, ino } => return Ok(Filter::File { dev: *dev, ino: *ino }),
            Query::Device {
                block,
                numbers,
                filesystems,
            } => {
                return Ok(Filter::Device {
                    block: *block,
                    numbers: numbers.clone(),
                    filesystems: filesystems.clone(),
                });
            }
            Query::Below(place) => place,
        };
        self.load_all_mounts();
        let top = std::os::unix::ffi::OsStrExt::as_bytes(place.path.as_os_str());
        let mount = self.table.get(place.mount).filter(|m| m.fs == place.fs);
        let (mount, rest) = mount
            .and_then(|m| Some((m, below(&m.root, top)?)))
            .ok_or("that folder's filesystem is no longer mounted there")?;
        let seen_at = join(&mount.point, rest);
        let mut places = HashMap::from([(place.fs, vec![top.to_vec()])]);
        for m in self.table.all() {
            if m.namespace == mount.namespace && m.id != mount.id && below(&seen_at, &m.point).is_some() {
                places.entry(m.fs).or_default().push(m.root.clone());
            }
        }
        Ok(Filter::Below(places))
    }

    fn process(&mut self, proc: &Proc, view: usize, filter: &Filter, take: &mut dyn FnMut(&Seen)) -> io::Result<()> {
        let exe = self.links(proc, view, filter, take)?;
        self.descriptors(proc, filter, take)?;
        self.maps(proc, view, &exe, filter, take)
    }

    fn settle(missed: &mut Missed, filter: &Filter, seen: &Seen, take: &mut dyn FnMut(&Seen)) {
        match filter.judge(seen) {
            Verdict::Yes => take(seen),
            Verdict::No => {}
            Verdict::Unknown => missed.unchecked += 1,
        }
    }

    fn links(&mut self, proc: &Proc, view: usize, filter: &Filter, take: &mut dyn FnMut(&Seen)) -> io::Result<Vec<u8>> {
        let mut exe = Vec::new();
        for (name, used, kind) in [
            ("cwd", Use::Cwd, Kind::Folder),
            ("root", Use::Root, Kind::Folder),
            ("exe", Use::Program, Kind::File),
        ] {
            let text = match proc.link(name) {
                Ok(text) => text,
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Err(e),
                Err(_) => continue,
            };
            if !matches!(filter, Filter::Deleted) || (used == Use::Program && text.ends_with(DELETED)) {
                let (mount, local) = self.table.at(view, &text).unzip();
                let stat = local.unwrap_or(false).then(|| proc.stat(name).ok()).flatten();
                let seen = Seen {
                    used,
                    kind,
                    fd: None,
                    text: &text,
                    mount,
                    ino: None,
                    stat,
                };
                Self::settle(&mut self.missed, filter, &seen, take);
            }
            if used == Use::Program {
                exe = text;
            }
        }
        Ok(exe)
    }

    fn descriptors(&mut self, proc: &Proc, filter: &Filter, take: &mut dyn FnMut(&Seen)) -> io::Result<()> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let mut dir = Dir::new(openat(&proc.dir, "fd", flags, Mode::empty())?)?;
        while let Some(Ok(item)) = dir.read() {
            if (self.stop)() {
                return Ok(());
            }
            if let Some(fd) = number(item.file_name()) {
                self.descriptor(proc, fd, filter, take);
            }
        }
        Ok(())
    }

    fn descriptor(&mut self, proc: &Proc, fd: u32, filter: &Filter, take: &mut dyn FnMut(&Seen)) {
        let link = format!("fd/{fd}");
        let text = match readlinkat(&proc.dir, &link, Vec::new()) {
            Ok(text) => text.into_bytes(),
            // the kernel cannot name a path longer than a page, but the file is still open
            Err(Errno::NAMETOOLONG) => Vec::new(),
            Err(_) => return,
        };
        let anonymous = !text.is_empty() && !text.starts_with(b"/") || text.starts_with(b"/dmabuf:");
        if match filter {
            Filter::All => false,
            Filter::Deleted => anonymous || !text.ends_with(DELETED),
            _ => anonymous,
        } {
            return;
        }
        let kind = match text.as_slice() {
            t if t.starts_with(b"socket:[") => Kind::Socket,
            t if t.starts_with(b"pipe:[") => Kind::Pipe,
            _ if anonymous => Kind::Anon,
            _ => Kind::File,
        };
        // some anonymous files print long tables in fdinfo, and only a pipe has a direction worth knowing
        let info = if anonymous && kind != Kind::Pipe {
            None
        } else {
            let Some(info) = read_at(&proc.dir, &format!("fdinfo/{fd}"))
                .ok()
                .and_then(|t| FdInfo::parse(&t))
            else {
                return;
            };
            Some(info)
        };
        let used = info.as_ref().map_or(Use::ReadWrite, |i| access(i.flags));
        if anonymous {
            let ino = number_in(&text);
            let seen = Seen {
                used,
                kind,
                fd: Some(fd),
                text: &text,
                mount: None,
                ino,
                stat: None,
            };
            return Self::settle(&mut self.missed, filter, &seen, take);
        }
        let Some(info) = info else { return };
        if self.table.get(info.mount).is_none() {
            self.load_all_mounts();
        }
        let mount = self.table.get(info.mount);
        let stat = mount.filter(|m| m.local()).and_then(|_| proc.stat(link.as_str()).ok());
        let kind = match &stat {
            Some(st) if Some(dev(st)) == self.table.shm() => Kind::Memory,
            Some(st) => kind_of(st),
            None if info.flags & OFlags::DIRECTORY.bits() != 0 => Kind::Folder,
            None => kind,
        };
        let seen = Seen {
            used,
            kind,
            fd: Some(fd),
            text: &text,
            mount,
            ino: info.ino,
            stat,
        };
        Self::settle(&mut self.missed, filter, &seen, take);
    }

    fn maps(
        &mut self,
        proc: &Proc,
        view: usize,
        exe: &[u8],
        filter: &Filter,
        take: &mut dyn FnMut(&Seen),
    ) -> io::Result<()> {
        let mut lines = BufReader::new(proc.file("maps")?);
        let mut line = Vec::new();
        let mut known = HashSet::new();
        while !(self.stop)() && lines.read_until(b'\n', &mut line)? > 0 {
            if let Some(map) = Map::parse(&line).filter(|m| m.name != exe)
                && known.insert((map.dev, map.ino))
            {
                self.mapped(proc, view, &map, filter, take);
            }
            line.clear();
        }
        Ok(())
    }

    fn mapped(&mut self, proc: &Proc, view: usize, map: &Map, filter: &Filter, take: &mut dyn FnMut(&Seen)) {
        let memory = self.table.shm() == Some(map.dev);
        if match filter {
            Filter::All => false,
            Filter::Deleted => memory || !map.name.ends_with(DELETED),
            _ => memory,
        } {
            return;
        }
        let (mount, local) = match memory {
            true => (None, true),
            false => self
                .table
                .at(view, &map.name)
                .map_or((None, false), |(m, local)| (Some(m), local)),
        };
        let wants_stat = match filter {
            // overlay names its files by the number they have on the filesystem below it
            Filter::File { ino, .. } => map.ino == *ino || mount.is_some_and(|m| m.fstype == "overlay"),
            Filter::Device { .. } => mount.is_some_and(Mount::memory),
            Filter::Below(places) => mount.is_some_and(|m| places.contains_key(&m.fs)),
            Filter::All | Filter::Deleted => true,
        };
        let stat = (wants_stat && local).then(|| map.stat(proc)).flatten();
        let kind = match &stat {
            _ if memory => Kind::Memory,
            _ if !map.name.starts_with(b"/") => Kind::Anon,
            Some(st) => kind_of(st),
            None => Kind::File,
        };
        let seen = Seen {
            used: Use::Mapped,
            kind,
            fd: None,
            text: &map.name,
            mount,
            ino: Some(map.ino),
            stat,
        };
        if let (Filter::File { dev, ino }, None) = (filter, &seen.stat)
            && map.ino == *ino
        {
            // these give their files numbers of their own, so the pair in `maps` proves nothing
            if mount.is_some_and(|m| matches!(m.fstype.as_str(), "btrfs" | "overlay" | "bcachefs")) {
                self.missed.unchecked += 1;
            } else if map.dev == *dev {
                take(&seen);
            }
            return;
        }
        Self::settle(&mut self.missed, filter, &seen, take);
    }
}

struct Map {
    range: (u64, u64),
    dev: Dev,
    ino: u64,
    name: Vec<u8>,
}

impl Map {
    fn parse(line: &[u8]) -> Option<Self> {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let mut fields = line.splitn(6, |b| *b == b' ');
        let mut text = || std::str::from_utf8(fields.next()?).ok();
        let (from, to) = text()?.split_once('-')?;
        let range = (u64::from_str_radix(from, 16).ok()?, u64::from_str_radix(to, 16).ok()?);
        let (_perms, _offset) = (text()?, text()?);
        let (major, minor) = text()?.split_once(':')?;
        let dev = Dev(
            u32::from_str_radix(major, 16).ok()?,
            u32::from_str_radix(minor, 16).ok()?,
        );
        let ino = text()?.parse().ok().filter(|&n| n != 0)?;
        let name = fields.next()?.trim_ascii_start();
        Some(Self {
            range,
            dev,
            ino,
            name: newlines(name),
        })
    }

    /// Only a privileged reader may follow the exact link; others go by name and check that it is the same file.
    fn stat(&self, proc: &Proc) -> Option<Statx> {
        match proc.stat(format!("map_files/{:x}-{:x}", self.range.0, self.range.1)) {
            Ok(st) => Some(st),
            Err(Errno::PERM) => {
                let by_name = [b"root", self.name.as_slice()].concat();
                proc.stat(by_name.as_slice()).ok().filter(|st| st.stx_ino == self.ino)
            }
            Err(_) => None,
        }
    }
}

/// `maps` writes a newline in a name as `\012` and nothing else escaped.
fn newlines(name: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(name.len());
    let mut rest = name;
    while let Some((first, more)) = rest.split_first() {
        match rest.strip_prefix(b"\\012") {
            Some(after) => {
                out.push(b'\n');
                rest = after;
            }
            None => {
                out.push(*first);
                rest = more;
            }
        }
    }
    out
}

fn access(flags: u32) -> Use {
    if flags & OFlags::PATH.bits() != 0 {
        return Use::Handle;
    }
    match flags & 3 {
        0 => Use::Read,
        1 => Use::Write,
        2 => Use::ReadWrite,
        _ => Use::Handle,
    }
}

fn number(name: &CStr) -> Option<u32> {
    name.to_str().ok()?.parse().ok()
}

/// `N` in `socket:[N]`.
fn number_in(text: &[u8]) -> Option<u64> {
    let from = text.iter().rposition(|b| *b == b'[')? + 1;
    std::str::from_utf8(text[from..].strip_suffix(b"]")?).ok()?.parse().ok()
}

/// About what an entry takes in an answer, a byte that JSON escapes counted as escaped.
fn cost(path: &Path) -> usize {
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str());
    let plain = std::str::from_utf8(bytes).is_ok();
    let escaped = |b: &&u8| b.is_ascii_control() || **b == b'"' || **b == b'\\';
    200 + if plain {
        bytes.len() + 5 * bytes.iter().filter(escaped).count()
    } else {
        4 * bytes.len()
    }
}

/// The entries one process adds to an answer.
struct Taking {
    entries: Vec<Entry>,
    most: usize,
    bytes: usize,
    total: usize,
}

impl Taking {
    fn push(&mut self, entry: Entry) {
        self.total += 1;
        self.bytes += cost(&entry.path);
        if self.entries.len() < self.most && self.bytes <= MAX_BYTES {
            self.entries.push(entry);
        }
    }
}

/// Entries within the answer's limits. When they are exceeded the processes with the most lose theirs first, so one busy
/// process cannot hide the others.
struct Kept {
    processes: Vec<Process>,
    most: usize,
    count: usize,
    bytes: usize,
    total: usize,
}

impl Default for Kept {
    fn default() -> Self {
        Self {
            processes: Vec::new(),
            most: MAX_ENTRIES,
            count: 0,
            bytes: 0,
            total: 0,
        }
    }
}

impl Kept {
    fn taking(&self) -> Taking {
        Taking {
            entries: Vec::new(),
            most: self.most,
            bytes: 0,
            total: 0,
        }
    }

    fn add(&mut self, proc: &Proc, taking: Taking) {
        self.total += taking.total;
        self.count += taking.entries.len();
        self.bytes += taking.entries.iter().map(|e| cost(&e.path)).sum::<usize>();
        self.processes.push(Process {
            pid: proc.pid,
            start_ticks: proc.start_ticks,
            uid: proc.uid(),
            total: Some(taking.total as u64),
            entries: taking.entries,
        });
        while self.over() && self.most > 1 {
            self.most /= 2;
            self.processes.iter_mut().for_each(|p| p.entries.truncate(self.most));
            self.measure();
        }
        while self.over() {
            self.processes.pop();
            self.measure();
        }
    }

    fn over(&self) -> bool {
        self.count > MAX_ENTRIES || self.bytes > MAX_BYTES
    }

    fn measure(&mut self) {
        let entries = || self.processes.iter().flat_map(|p| &p.entries);
        (self.count, self.bytes) = (entries().count(), entries().map(|e| cost(&e.path)).sum());
    }

    fn answer(mut self, missed: Missed) -> Answer {
        for p in &mut self.processes {
            p.total = p.total.filter(|&t| t > p.entries.len() as u64);
        }
        self.processes.sort_by_key(|p| p.pid);
        Answer {
            processes: self.processes,
            total: (self.total > self.count).then_some(self.total as u64),
            missed,
        }
    }
}

#[derive(Default)]
struct Leftovers {
    seen: HashSet<(Dev, u64)>,
    kept: HashMap<(Dev, u64), (Held, Option<Holder>)>,
    cost: usize,
    bytes: u64,
}

impl Leftovers {
    fn add(&mut self, file: Held, holder: Holder) {
        let key = (file.dev, file.ino);
        if self.seen.insert(key) {
            self.bytes += if file.memory { 0 } else { file.held };
            self.cost += cost(&file.path);
            self.kept.insert(key, (file, None));
        }
        if let Some((file, last)) = self.kept.get_mut(&key)
            && last.replace(holder) != Some(holder)
            && file.holders.last() != Some(&holder)
        {
            if file.holders.len() < MAX_HOLDERS {
                file.holders.push(holder);
            } else {
                file.more_holders += 1;
            }
        }
        // cut well below the limit, so that sorting stays rare
        if self.kept.len() > 2 * MAX_ENTRIES || self.cost > 2 * MAX_BYTES {
            let largest = self.largest();
            self.cost = largest.iter().map(|f| cost(&f.path)).sum();
            self.kept = largest.into_iter().map(|f| ((f.dev, f.ino), (f, None))).collect();
        }
    }

    fn largest(&mut self) -> Vec<Held> {
        let mut files: Vec<Held> = std::mem::take(&mut self.kept).into_values().map(|(f, _)| f).collect();
        files.sort_by(|a, b| (b.held, a.dev, a.ino).cmp(&(a.held, b.dev, b.ino)));
        let mut left = MAX_BYTES;
        let mut fits = |f: &Held| {
            let cost = cost(&f.path) + 60 * f.holders.len();
            left.checked_sub(cost).inspect(|l| left = *l).is_some()
        };
        let most = files
            .iter()
            .take(MAX_ENTRIES)
            .map_while(|f| fits(f).then_some(()))
            .count();
        files.truncate(most);
        files
    }

    fn answer(mut self, missed: Missed) -> Deleted {
        let total = self.seen.len();
        let mut files = self.largest();
        files.iter_mut().for_each(|f| f.holders.sort_by_key(|h| h.pid));
        Deleted {
            total: (total > files.len()).then_some(total as u64),
            files,
            bytes: self.bytes,
            missed,
        }
    }
}

#[cfg(test)]
mod tests;
