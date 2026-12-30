use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::os::fd::AsRawFd;
use std::path::Path;

use rustix::fs::{AtFlags, MemfdFlags, StatxFlags, memfd_create, statx};

use super::Dev;

/// Mounts read from other processes are other users' data, so what they may cost is bounded.
const MAX_BYTES: usize = 32 << 20;
const MEMORY: [&str; 5] = ["kernel shm", "tmpfs", "ramfs", "hugetlbfs", "devtmpfs"];
/// Filesystems whose `stat` never waits for a server or another process. One not listed is not trusted.
const LOCAL: [&str; 51] = [
    "kernel shm",
    "adfs",
    "affs",
    "apfs",
    "aufs",
    "bcachefs",
    "befs",
    "bfs",
    "binder",
    "binfmt_misc",
    "bpf",
    "btrfs",
    "cgroup",
    "cgroup2",
    "configfs",
    "debugfs",
    "devpts",
    "devtmpfs",
    "ecryptfs",
    "efivarfs",
    "erofs",
    "exfat",
    "ext2",
    "ext3",
    "ext4",
    "f2fs",
    "fusectl",
    "hfs",
    "hfsplus",
    "hugetlbfs",
    "iso9660",
    "jfs",
    "mqueue",
    "msdos",
    "nilfs2",
    "nsfs",
    "ntfs3",
    "overlay",
    "proc",
    "pstore",
    "ramfs",
    "reiserfs",
    "securityfs",
    "squashfs",
    "sysfs",
    "tmpfs",
    "tracefs",
    "udf",
    "vfat",
    "xfs",
    "zfs",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Mount {
    pub id: u32,
    pub fs: Dev,
    pub root: Vec<u8>,
    pub point: Vec<u8>,
    pub fstype: String,
    pub source: Vec<u8>,
    pub namespace: u64,
}

impl Mount {
    pub fn local(&self) -> bool {
        LOCAL.contains(&self.fstype.as_str())
    }

    pub fn memory(&self) -> bool {
        MEMORY.contains(&self.fstype.as_str())
    }

    /// `path`, as seen where this is mounted, from the top of the filesystem.
    pub fn inside(&self, path: &[u8]) -> Option<Vec<u8>> {
        Some(join(&self.root, below(&self.point, path)?))
    }
}

/// The part of `path` after the folder `base`, empty for the folder itself.
pub fn below<'a>(base: &[u8], path: &'a [u8]) -> Option<&'a [u8]> {
    let rest = if base == b"/" { path } else { path.strip_prefix(base)? };
    match rest {
        b"" | b"/" => Some(b""),
        [b'/', ..] => Some(rest),
        _ => None,
    }
}

pub fn join(base: &[u8], rest: &[u8]) -> Vec<u8> {
    match (base, rest) {
        (_, b"") => base.to_vec(),
        (b"/", _) => rest.to_vec(),
        _ => [base, rest].concat(),
    }
}

#[derive(Debug, Clone, Copy)]
struct Point {
    id: u32,
    local: bool,
}

/// What one root folder in one mount namespace sees, by mount point.
#[derive(Debug, Default)]
struct View(HashMap<Vec<u8>, Point>);

#[derive(Debug, Default)]
pub struct Table {
    by_id: HashMap<u32, Mount>,
    views: Vec<View>,
    bytes: usize,
    shm: Option<Dev>,
}

impl Table {
    pub fn new() -> Self {
        let mut table = Self::default();
        if let Some((id, fs)) = shm_mount() {
            let (root, point, source) = (b"/".to_vec(), Vec::new(), Vec::new());
            let fstype = "kernel shm".to_string();
            table.shm = Some(fs);
            table.by_id.insert(
                id,
                Mount {
                    id,
                    fs,
                    root,
                    point,
                    fstype,
                    source,
                    namespace: 0,
                },
            );
        }
        table
    }

    /// The mounts this process sees, as view 0.
    pub fn own() -> std::io::Result<Self> {
        let mut table = Self::new();
        table.add(File::open("/proc/self/mountinfo")?, b"/", 0, &|| false);
        Ok(table)
    }

    pub fn get(&self, id: u32) -> Option<&Mount> {
        self.by_id.get(&id)
    }

    pub fn all(&self) -> impl Iterator<Item = &Mount> {
        self.by_id.values()
    }

    /// The filesystem of `memfd` and System V shared memory, which no `mountinfo` lists.
    pub fn shm(&self) -> Option<Dev> {
        self.shm
    }

    /// Adds a `mountinfo` read by a process whose root folder is `root`, and returns its view.
    pub fn add(&mut self, mountinfo: impl Read, root: &[u8], namespace: u64, stop: &dyn Fn() -> bool) -> usize {
        let mut view = View::default();
        let mut lines = BufReader::new(mountinfo);
        let mut line = Vec::new();
        while self.bytes < MAX_BYTES && !stop() && matches!(lines.read_until(b'\n', &mut line), Ok(n) if n > 0) {
            if let Some(mut mount) = parse(&line, namespace) {
                if root != b"/" {
                    mount.point = join(root, if mount.point == b"/" { b"" } else { &mount.point });
                }
                self.bytes += 2 * line.len() + 300;
                let local = mount.local();
                view.0
                    .entry(mount.point.clone())
                    .and_modify(|p| {
                        p.id = mount.id;
                        p.local &= local;
                    })
                    .or_insert(Point { id: mount.id, local });
                self.by_id.entry(mount.id).or_insert(mount);
            }
            line.clear();
        }
        self.views.push(view);
        self.views.len() - 1
    }

    /// Adds the mounts of a process that may not be looked into, unless its namespace is known already.
    pub fn add_unseen(&mut self, mountinfo: impl Read, stop: &dyn Fn() -> bool) {
        let mut lines = BufReader::with_capacity(4096, mountinfo);
        let mut first = Vec::new();
        let known = lines.read_until(b'\n', &mut first).is_err()
            || parse(&first, 0).is_none_or(|m| self.by_id.contains_key(&m.id));
        if !known {
            self.add(first.as_slice().chain(lines), b"/", 0, stop);
        }
    }

    /// The mount `path` is on, and whether no mount on the way to it needs a server or another process.
    pub fn at(&self, view: usize, path: &[u8]) -> Option<(&Mount, bool)> {
        let points = &self.views.get(view)?.0;
        let (mut found, mut local) = (None, true);
        let mut rest = path;
        loop {
            if let Some(p) = points.get(rest) {
                found = found.or(Some(p.id));
                local &= p.local;
            }
            if rest == b"/" {
                break;
            }
            rest = match rest.iter().rposition(|b| *b == b'/')? {
                0 => b"/",
                cut => &rest[..cut],
            };
        }
        Some((self.by_id.get(&found?)?, local))
    }
}

fn shm_mount() -> Option<(u32, Dev)> {
    let fd = memfd_create("sysman", MemfdFlags::CLOEXEC).ok()?;
    let st = statx(&fd, "", AtFlags::EMPTY_PATH, StatxFlags::BASIC_STATS).ok()?;
    let info = std::fs::read(Path::new("/proc/self/fdinfo").join(fd.as_raw_fd().to_string())).ok()?;
    Some((FdInfo::parse(&info)?.mount, Dev(st.stx_dev_major, st.stx_dev_minor)))
}

pub(super) struct FdInfo {
    pub flags: u32,
    pub mount: u32,
    /// Absent before Linux 5.14.
    pub ino: Option<u64>,
}

impl FdInfo {
    pub fn parse(text: &[u8]) -> Option<Self> {
        let field = |name: &[u8]| {
            let line = text.split(|b| *b == b'\n').find_map(|l| l.strip_prefix(name))?;
            Some(std::str::from_utf8(line).ok()?.trim())
        };
        Some(Self {
            flags: u32::from_str_radix(field(b"flags:")?, 8).ok()?,
            mount: field(b"mnt_id:")?.parse().ok()?,
            ino: field(b"ino:").and_then(|n| n.parse().ok()),
        })
    }
}

fn parse(line: &[u8], namespace: u64) -> Option<Mount> {
    let mut fields = line.trim_ascii_end().split(|b| *b == b' ');
    let number = |f: &[u8]| std::str::from_utf8(f).ok()?.parse::<u32>().ok();
    let id = number(fields.next()?)?;
    let mut numbers = fields.nth(1)?.split(|b| *b == b':');
    let fs = Dev(number(numbers.next()?)?, number(numbers.next()?)?);
    let (root, point) = (unescape(fields.next()?), unescape(fields.next()?));
    fields.find(|f| *f == b"-")?;
    Some(Mount {
        id,
        fs,
        root,
        point,
        fstype: String::from_utf8_lossy(fields.next()?).into_owned(),
        source: unescape(fields.next().unwrap_or_default()),
        namespace,
    })
}

pub(super) fn unescape(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let octal = match text.get(i..i + 4) {
            Some([b'\\', a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7']) => {
                Some((a - b'0') << 6 | (b - b'0') << 3 | (c - b'0'))
            }
            _ => None,
        };
        out.push(octal.unwrap_or(text[i]));
        i += if octal.is_some() { 4 } else { 1 };
    }
    out
}
