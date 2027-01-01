use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ffi::CString;
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use super::{Change, Changes, Kind, LeftOut, Range, Source, Stop, Subject, Thing, When};
use crate::desktop::data_dirs;
use crate::diskmap::cache_dir;
use crate::logs::now_us;

const MAX_ENTRIES: usize = 200_000;
const BUSY_WINDOW_US: u64 = 3_600_000_000;
const BUSY_SLICES: u64 = 6;
const BUSY_FILES: usize = 10;
const BUSY_SPREAD: u32 = 3;
const PROFILE_DATABASES: usize = 3;
const GROUP_GAP_US: u64 = 60_000_000;
const GROUP_FROM: usize = 4;
const SHOWN_PATHS: usize = 50;
const NAMED: usize = 3;
// an editor sets both times at once, though not always in the same instant
const SAME_US: u64 = 2_000_000;
const CIFS: u32 = 0xff53_4d42;
const SMB2: u32 = 0xfe53_4d42;
const CEPH: u32 = 0x00c3_6400;
const PLAN9: u32 = 0x0102_1997;
const NOT_LOCAL: [u32; 10] = [
    libc::NFS_SUPER_MAGIC as u32,
    libc::SMB_SUPER_MAGIC as u32,
    libc::FUSE_SUPER_MAGIC as u32,
    libc::AFS_SUPER_MAGIC as u32,
    libc::CODA_SUPER_MAGIC as u32,
    libc::AUTOFS_SUPER_MAGIC as u32,
    CIFS,
    SMB2,
    CEPH,
    PLAN9,
];

pub(super) fn load(out: &mut Changes, range: Range, stop: &Stop) {
    let system = ["/etc", "/usr/local/etc", "/usr/local/lib/systemd"].map(PathBuf::from);
    let data = data_dirs().into_iter().next().unwrap_or_default();
    let user = [
        sysman_config::xdg("XDG_CONFIG_HOME", ".config"),
        data.join("applications"),
        data.join("systemd"),
    ];
    let now = now_us();
    let home = std::env::home_dir().and_then(|h| fs::canonicalize(h).ok());
    for (subject, roots, home) in [(Subject::SystemFiles, system, None), (Subject::UserFiles, user, home)] {
        let nixos = Path::new("/etc/NIXOS").exists();
        let mut walked = walk(&roots, home.as_deref(), range, now, nixos, &|| stop.now());
        // system files wait for the packages that explain them
        if subject == Subject::UserFiles {
            group_in(&mut walked.found, &roots.map(|r| fs::canonicalize(&r).unwrap_or(r)));
        }
        out.add(walked.found);
        out.left_out.extend(walked.left_out);
        out.check(subject, walked.unread);
    }
}

#[derive(Default)]
struct Walked {
    found: Vec<Change>,
    left_out: Vec<LeftOut>,
    unread: Vec<String>,
}

#[derive(Default)]
struct Recent {
    files: usize,
    slices: u32,
}

impl Recent {
    fn busy(&self) -> bool {
        // one burst is an edit or a checkout; files changed all through the hour are a program at work
        self.files >= BUSY_FILES && self.slices.count_ones() >= BUSY_SPREAD
    }
}

struct Folder {
    path: PathBuf,
    program: Option<PathBuf>,
    device: u64,
    profile: bool,
}

fn walk(
    roots: &[PathBuf],
    home: Option<&Path>,
    range: Range,
    now: u64,
    nixos: bool,
    stopped: &dyn Fn() -> bool,
) -> Walked {
    let mut out = Walked::default();
    let mut found: Vec<(PathBuf, Change)> = Vec::new();
    let mut recent: HashMap<PathBuf, Recent> = HashMap::new();
    let mut denied: Vec<PathBuf> = Vec::new();
    let mut seen = 0;
    let mut roots_read = 0;
    let mut queue: VecDeque<Folder> = VecDeque::new();
    for root in roots {
        let real = match fs::canonicalize(root) {
            Ok(real) => real,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                out.unread.push(format!("{} could not be read ({e})", shown(root)));
                continue;
            }
        };
        roots_read += 1;
        match (local(&real), fs::metadata(&real)) {
            (Ok(true), Ok(meta)) => queue.push_back(Folder {
                path: real,
                program: None,
                device: meta.dev(),
                profile: false,
            }),
            (Ok(false), _) => out
                .unread
                .push(format!("{} is on a network or user-mounted file system", shown(root))),
            (Err(e), _) | (_, Err(e)) => out.unread.push(format!("{} could not be read ({e})", shown(root))),
        }
    }
    if roots_read == 0 && out.unread.is_empty() {
        out.unread.push("None of the folders to look in exist".into());
    }

    'walk: while let Some(folder) = queue.pop_front() {
        let entries = match fs::read_dir(&folder.path) {
            Ok(entries) => entries,
            // gone since its parent was listed
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                denied.push(folder.path);
                continue;
            }
        };
        let mut names = Vec::new();
        for entry in entries {
            seen += 1;
            if seen > MAX_ENTRIES || stopped() {
                out.unread
                    .push("There were too many files to look at them all in time".into());
                break 'walk;
            }
            match entry {
                Ok(entry) => names.push(entry.file_name()),
                Err(_) => {
                    denied.push(folder.path.clone());
                    break;
                }
            }
        }
        let listed: HashSet<String> = names.iter().map(|n| n.to_string_lossy().into_owned()).collect();
        if listed.contains("CACHEDIR.TAG") || key_value_store(&listed) {
            continue;
        }
        let databases = listed.iter().filter(|n| database(n, &listed)).count();
        let profile = folder.profile || databases >= PROFILE_DATABASES;
        for name in names {
            let path = folder.path.join(&name);
            let Ok(mut meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let name = name.to_string_lossy();
            let link = meta.file_type().is_symlink();
            // each rebuild makes these anew
            if link && nixos && of_the_system(&path) {
                continue;
            }
            // settings kept in one folder of the home and linked from here are still this program's
            let followed = (link && folder.program.is_none())
                .then(|| inside(&path, &folder.path, home?))
                .flatten();
            let device = followed.as_ref().map_or(folder.device, Metadata::dev);
            let link = link && followed.is_none();
            meta = followed.unwrap_or(meta);
            let program = folder.program.clone().unwrap_or_else(|| path.clone());
            if meta.is_dir() {
                if cache_like(&name) || name == ".git" {
                    continue;
                }
                if meta.dev() != device {
                    out.left_out.push(LeftOut {
                        path,
                        why: "On another file system".into(),
                    });
                    continue;
                }
                queue.push_back(Folder {
                    path,
                    program: Some(program),
                    device,
                    profile,
                });
                continue;
            }
            // not even looked at: where it leads may be a server that does not answer
            if link && folder.program.is_none() && leads_out(&path, &folder.path) {
                out.left_out.push(LeftOut {
                    path: path.clone(),
                    why: "A link; changes where it leads are not seen".into(),
                });
            }
            if !(link || meta.is_file())
                || working_file(&name)
                || database(&name, &listed)
                || (profile && !written_by_hand(&name))
                || (link && unit_link(&folder.path))
            {
                continue;
            }
            let (written, touched) = times(&meta);
            if let Some(ago) = now.checked_sub(written).filter(|ago| *ago < BUSY_WINDOW_US) {
                let r = recent.entry(program.clone()).or_default();
                r.files += 1;
                r.slices |= 1 << (ago / (BUSY_WINDOW_US / BUSY_SLICES));
            }
            if let Some((when, kind)) = changed(written, touched, range) {
                let change = Change::new(when, kind, &path.to_string_lossy(), Source::FileTimes);
                found.push((program, change.touching(Thing::Path(path))));
            }
        }
    }

    let mut busy: Vec<PathBuf> = found
        .iter()
        .map(|(program, _)| program)
        .filter(|p| recent.get(*p).is_some_and(Recent::busy))
        .cloned()
        .collect();
    busy.sort();
    busy.dedup();
    found.retain(|(program, _)| busy.binary_search(program).is_err());
    out.found = found.into_iter().map(|(_, change)| change).collect();
    out.left_out.extend(busy.into_iter().map(|path| LeftOut {
        path,
        why: "Its files change all the time".into(),
    }));
    if !denied.is_empty() {
        denied.sort();
        denied.dedup();
        let names: Vec<String> = denied.iter().take(NAMED).map(|p| shown(p)).collect();
        let more = if denied.len() > NAMED {
            format!(" and {} more", denied.len() - NAMED)
        } else {
            String::new()
        };
        out.unread
            .push(format!("Not allowed to look in {}{more}", names.join(", ")));
        out.left_out.extend(denied.into_iter().map(|path| LeftOut {
            path,
            why: "Not allowed to look in it".into(),
        }));
    }
    out
}

fn shown(path: &Path) -> String {
    super::clean(&path.to_string_lossy())
}

fn local(path: &Path) -> io::Result<bool> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: a zeroed statfs is valid, and `path` ends in NUL and outlives the call.
    let kind = unsafe {
        let mut fs: libc::statfs = std::mem::zeroed();
        if libc::statfs(path.as_ptr(), &mut fs) != 0 {
            return Err(io::Error::last_os_error());
        }
        fs.f_type as u32
    };
    Ok(!NOT_LOCAL.contains(&kind))
}

pub(super) fn times(meta: &Metadata) -> (u64, u64) {
    let us = |s: i64, ns: i64| u64::try_from(s.saturating_mul(1_000_000) + ns / 1000).unwrap_or(0);
    (us(meta.mtime(), meta.mtime_nsec()), us(meta.ctime(), meta.ctime_nsec()))
}

pub(super) fn changed(written: u64, touched: u64, range: Range) -> Option<(When, Kind)> {
    match (range.holds(written), range.holds(touched)) {
        // a program may set the written time to anything, such as the day a package was built
        (true, true) if touched > written + SAME_US => Some((When::last(written, touched), Kind::FileWritten)),
        (_, true) if written + SAME_US >= touched => Some((When::last(touched, touched), Kind::FileWritten)),
        (true, _) => Some((When::last(written, written), Kind::FileWritten)),
        (false, true) => Some((When::last(touched, touched), Kind::FileMovedOrPermissions)),
        (false, false) => None,
    }
}

fn cache_like(name: &str) -> bool {
    let lower = name.to_lowercase();
    cache_dir(name)
        || lower.contains("cache")
        || matches!(lower.as_str(), "logs" | "log" | "tmp" | "temp" | "blob_storage")
}

fn key_value_store(listed: &HashSet<String>) -> bool {
    listed.contains("CURRENT") && listed.iter().any(|n| n.starts_with("MANIFEST-"))
}

fn database(name: &str, listed: &HashSet<String>) -> bool {
    let lower = name.to_lowercase();
    let ends = [".sqlite", ".sqlite3", ".db", ".db3", ".vscdb", ".ldb", ".mdb"];
    ends.iter().any(|e| lower.ends_with(e))
        || ["-journal", "-wal", "-shm"]
            .iter()
            .any(|e| lower.ends_with(e) || listed.contains(&format!("{name}{e}")))
}

fn working_file(name: &str) -> bool {
    let lower = name.to_lowercase();
    let ends = [
        ".lock", ".lck", ".pid", ".tmp", ".temp", ".swp", ".swx", ".log", ".part", ".socket", "~",
    ];
    ends.iter().any(|e| lower.ends_with(e))
        || lower.starts_with(".#")
        || matches!(lower.as_str(), "lock" | "lockfile")
        || name.ends_with("Lock")
}

fn written_by_hand(name: &str) -> bool {
    let end = name.rsplit_once('.').map_or("", |(_, end)| end);
    [
        "conf", "config", "cfg", "ini", "toml", "yaml", "yml", "json", "jsonc", "xml", "css", "lua", "kdl", "rc",
    ]
    .contains(&end)
}

fn inside(link: &Path, folder: &Path, home: &Path) -> Option<Metadata> {
    let to = fs::read_link(link).ok()?;
    // read before it is followed: a link out of the home may lead to a server that does not answer
    let mut named = folder.to_owned();
    for part in to.components() {
        match part {
            Component::ParentDir => drop(named.pop()),
            part => named.push(part),
        }
    }
    let real = fs::canonicalize(named.starts_with(home).then_some(link)?).ok()?;
    (real.starts_with(home) && !folder.starts_with(&real) && !real.starts_with(folder) && local(&real).ok()?)
        .then(|| fs::metadata(&real).ok())?
}

fn leads_out(link: &Path, root: &Path) -> bool {
    fs::read_link(link)
        .is_ok_and(|to| to.components().any(|c| c == Component::ParentDir) || to.is_absolute() && !to.starts_with(root))
}

pub(super) fn of_the_system(link: &Path) -> bool {
    fs::read_link(link).is_ok_and(|to| to.starts_with("/nix/store") || to.starts_with("/etc/static"))
}

fn unit_link(folder: &Path) -> bool {
    folder.components().any(|c| c.as_os_str() == "systemd")
}

pub(super) fn group(changes: &mut Vec<Change>) {
    let system = |c: &Change| matches!(c.touches.first(), Some(Thing::Path(p)) if p.starts_with("/etc") || p.starts_with("/usr"));
    let (mut files, rest) = std::mem::take(changes).into_iter().partition(system);
    group_in(&mut files, &[PathBuf::from("/etc")]);
    *changes = rest;
    changes.append(&mut files);
}

fn group_in(changes: &mut Vec<Change>, roots: &[PathBuf]) {
    let mut sets: BTreeMap<(PathBuf, bool), Vec<Change>> = BTreeMap::new();
    let mut rest = Vec::new();
    for change in changes.drain(..) {
        match (change.kind, change.touches.first()) {
            (Kind::FileWritten | Kind::FileMovedOrPermissions, Some(Thing::Path(path))) => {
                let program = if change.with_packages {
                    PathBuf::from("/etc")
                } else {
                    program_of(path, roots)
                };
                sets.entry((program, change.with_packages)).or_default().push(change);
            }
            _ => rest.push(change),
        }
    }
    for ((program, _), mut files) in sets {
        files.sort_by_key(|c| (c.when.to_us, c.when.from_us));
        let mut set: Vec<Change> = Vec::new();
        for file in files {
            if set
                .last()
                .is_some_and(|l| file.when.to_us - l.when.to_us > GROUP_GAP_US)
            {
                close(&program, std::mem::take(&mut set), &mut rest);
            }
            set.push(file);
        }
        close(&program, set, &mut rest);
    }
    *changes = rest;
}

fn close(program: &Path, set: Vec<Change>, out: &mut Vec<Change>) {
    if set.len() < GROUP_FROM {
        return out.extend(set);
    }
    let from = set.iter().map(|c| c.when.to_us).min().unwrap_or_default();
    let to = set.iter().map(|c| c.when.to_us).max().unwrap_or_default();
    let written = set.iter().any(|c| c.kind == Kind::FileWritten);
    let kind = if written {
        Kind::FileWritten
    } else {
        Kind::FileMovedOrPermissions
    };
    let mut one = Change::new(
        When::last(from, to),
        kind,
        &program.to_string_lossy(),
        Source::FileTimes,
    );
    one.with_packages = set[0].with_packages;
    one.more = set.len().saturating_sub(SHOWN_PATHS);
    one.touches = set.into_iter().flat_map(|c| c.touches).take(SHOWN_PATHS).collect();
    out.push(one);
}

fn program_of(path: &Path, roots: &[PathBuf]) -> PathBuf {
    let inside = roots
        .iter()
        .find_map(|root| Some(root.join(path.strip_prefix(root).ok()?.iter().next()?)));
    inside.unwrap_or_else(|| path.parent().unwrap_or(path).to_owned())
}

#[cfg(test)]
mod tests;
