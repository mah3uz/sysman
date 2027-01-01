use std::collections::{HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use schema::helper::{Request, SOCKET};
use schema::open_files::mounts::{Table, below, join};
use schema::open_files::{self, Answer, Deleted, Dev, Entry, Holder, Kind, Missed, Place, Query, Use};
use serde::de::DeserializeOwned;

use crate::format::plural;

const ROOT: &str = "/";
const POLL: Duration = Duration::from_millis(50);
const WALK_LIMIT: Duration = Duration::from_secs(5);
/// A walk past its limit by this much is waiting in the kernel, where nothing can stop it.
const STUCK: Duration = Duration::from_secs(2);
/// The helper may first finish another request, then takes up to 5 s for this one.
const HELPER_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_LINKS: usize = 40;
const STOPPED: &str = "Stopped";

pub type Cancel = Arc<AtomicBool>;

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Path(PathBuf),
    Device { block: bool, numbers: Vec<Dev> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Found<T> {
    pub answer: T,
    /// Why other users' processes may be missing; absent when the helper answered.
    pub others: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Users {
    pub found: Found<Answer>,
    /// The mount the target is on. An entry with another mount keeps the disk busy, but not this mount.
    pub mount: Option<u32>,
    /// Mounts inside the target, which must be unmounted before it.
    pub mounts_inside: Vec<PathBuf>,
}

/// One file of a process, with all it is used for.
#[derive(Debug, Clone, PartialEq)]
pub struct Grouped {
    pub path: PathBuf,
    pub kind: Kind,
    pub deleted: Option<bool>,
    pub uses: Vec<Use>,
    pub held: Option<u64>,
}

pub fn grouped<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> Vec<Grouped> {
    let mut out: Vec<Grouped> = Vec::new();
    let mut known = HashMap::new();
    for e in entries {
        let removed = e.deleted.is_some_and(|d| d).then_some((e.dev, e.ino));
        let at = *known.entry((&e.path, removed)).or_insert(out.len());
        match out.get_mut(at) {
            Some(file) if file.uses.contains(&e.used) => {}
            Some(file) => file.uses.push(e.used),
            None => out.push(Grouped {
                path: e.path.clone(),
                kind: e.kind,
                deleted: e.deleted,
                uses: vec![e.used],
                held: e.held,
            }),
        }
    }
    out
}

/// What the user works on comes first, what every program has comes last.
pub fn rank(kind: Kind, uses: &[Use]) -> u8 {
    let is = |used| uses.contains(&used);
    let both = is(Use::ReadWrite);
    match kind {
        _ if both || is(Use::Write) => 0,
        Kind::Folder if is(Use::Cwd) => 2,
        _ if both || is(Use::Read) || is(Use::Handle) => 1,
        _ if is(Use::Program) => 3,
        _ if is(Use::Root) => 4,
        _ => 5,
    }
}

/// Whether a program reaches a mount only through another one, so that it does not stop this one being unmounted.
pub fn elsewhere(entries: &[Entry], mount: Option<u32>, inside: &[PathBuf]) -> bool {
    let through_another =
        |e: &Entry| e.mount.is_some() && e.mount != mount && !inside.iter().any(|m| e.path.starts_with(m));
    mount.is_some() && !entries.is_empty() && entries.iter().all(through_another)
}

pub fn headline(count: usize, drive: bool, whole: bool) -> String {
    let it = if drive { "this drive" } else { "it" };
    match (count, whole) {
        (0, true) => format!("No program uses {it}"),
        (0, false) => format!("None of the programs that could be read uses {it}"),
        (1, true) => format!("1 program uses {it}"),
        (n, true) => format!("{} use {it}", plural(n, "program", "programs")),
        (n, false) => {
            let some = plural(n, "program uses", "programs use");
            format!("At least {some} {it}")
        }
    }
}

/// Everything was looked at, and nothing left out of the answer.
pub fn whole_answer(missed: &Missed, cut: Option<u64>) -> bool {
    *missed == Missed::default() && cut.is_none()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Short {
    pub line: String,
    /// The privileged helper could change it.
    pub helper: bool,
}

/// Why a list may be short. Empty only when everything was read.
pub fn why_short(missed: &Missed, others: Option<&str>) -> Vec<Short> {
    let mut out = Vec::new();
    let mut say = |line, helper| out.push(Short { line, helper });
    let some = plural(missed.unread as usize, "program", "programs");
    let unread = match (missed.unread, missed.hidden, others) {
        (0, false, _) => None,
        (_, true, _) => Some("This system hides the programs of other users, so they are missing here".into()),
        (_, _, Some(_)) => Some(format!("{some} of the system or of other users could not be read")),
        (_, _, None) => Some(format!("{some} could not be read, not even by the privileged helper")),
    };
    if let Some(line) = unread {
        let why = others.map(|why| format!(" {why}.")).unwrap_or_default();
        say(format!("{line}.{why}"), others.is_some());
    }
    if missed.unreached > 0 {
        let left = plural(missed.unreached as usize, "program was", "programs were");
        say(format!("It took too long, so {left} not looked at."), false);
    }
    if missed.unchecked > 0 {
        let left = plural(missed.unchecked as usize, "open file", "open files");
        let why = match others {
            Some(_) => "only the privileged helper may look at them, or they are on a server that may not answer",
            None => "they are on a server that may not answer",
        };
        say(format!("{left} could not be checked: {why}."), false);
    }
    out
}

pub fn open_of(pid: u32, start_time: u64, cancel: &Cancel) -> Result<Found<Answer>, String> {
    let start_ticks = start_ticks(pid, start_time).ok_or("The process has ended")?;
    let own = run(cancel, move |stop| {
        open_files::open_of(Path::new(ROOT), pid, start_ticks, stop)
    })?;
    let answer = match own {
        Ok(answer) => answer,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            ask(Path::new(SOCKET), &Request::Open { pid, start_ticks }, cancel)?
        }
        Err(e) => return Err(e.to_string()),
    };
    Ok(Found { answer, others: None })
}

/// A program can put bytes into its name and command line that are not text, and must not be hidden by them.
pub fn proc_text(proc_root: &Path, pid: u32, file: &str) -> std::io::Result<String> {
    let bytes = std::fs::read(proc_root.join(pid.to_string()).join(file))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn start_time(pid: u32) -> Option<u64> {
    started_at(ticks(pid)?)
}

fn ticks(pid: u32) -> Option<u64> {
    let stat = proc_text(Path::new("/proc"), pid, "stat").ok()?;
    // comm may contain spaces and parentheses, so fields are counted from the last ")"
    stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()
}

fn start_ticks(pid: u32, start_time: u64) -> Option<u64> {
    let ticks = ticks(pid)?;
    // the kernel works the boot time out again from a clock that is being corrected, so it can move by a second
    (started_at(ticks)?.abs_diff(start_time) <= 1).then_some(ticks)
}

pub fn started_at(start_ticks: u64) -> Option<u64> {
    let system = std::fs::read_to_string("/proc/stat").ok()?;
    let boot: u64 = system
        .lines()
        .find_map(|l| l.strip_prefix("btime "))?
        .trim()
        .parse()
        .ok()?;
    // SAFETY: sysconf has no preconditions.
    let per_second = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) })
        .ok()
        .filter(|&n| n > 0)?;
    Some(boot + start_ticks / per_second)
}

pub fn users_of(target: Target, cancel: &Cancel) -> Result<Users, String> {
    let resolved = run(cancel, move |_| {
        resolve(&Table::own().map_err(|e| e.to_string())?, target)
    })??;
    let query = resolved.query;
    let request = Request::Users { of: query.clone() };
    let own = move |stop: Stop| open_files::users_of(Path::new(ROOT), &query, stop);
    Ok(Users {
        found: join_both(Path::new(SOCKET), &request, own, merge_users, cancel)?,
        mount: resolved.mount,
        mounts_inside: resolved.mounts_inside,
    })
}

pub fn deleted_held(cancel: &Cancel) -> Result<Found<Deleted>, String> {
    let own = |stop: Stop| Ok(open_files::deleted_held(Path::new(ROOT), stop));
    join_both(Path::new(SOCKET), &Request::Deleted, own, merge_deleted, cancel)
}

type Stop<'a> = &'a dyn Fn() -> bool;

trait Partial {
    fn missed(&self) -> &Missed;
}

impl Partial for Answer {
    fn missed(&self) -> &Missed {
        &self.missed
    }
}

impl Partial for Deleted {
    fn missed(&self) -> &Missed {
        &self.missed
    }
}

/// The helper's answer, completed by this user's own reading where it is missing or says it is not whole.
fn join_both<T: Partial + DeserializeOwned + Send + 'static>(
    socket: &Path,
    request: &Request,
    own: impl FnOnce(Stop) -> Result<T, String> + Send + 'static,
    merge: impl FnOnce(T, T) -> T,
    cancel: &Cancel,
) -> Result<Found<T>, String> {
    let helper: Result<T, String> = ask(socket, request, cancel);
    if cancel.load(Ordering::Relaxed) {
        return Err(STOPPED.into());
    }
    match helper {
        Ok(answer) if answer.missed().unread + answer.missed().unreached == 0 => Ok(Found { answer, others: None }),
        Ok(answer) => {
            let answer = match run(cancel, own)? {
                Ok(own) => merge(answer, own),
                Err(_) => answer,
            };
            Ok(Found { answer, others: None })
        }
        Err(why) => Ok(Found {
            answer: run(cancel, own)??,
            others: Some(why),
        }),
    }
}

fn merge_users(helper: Answer, own: Answer) -> Answer {
    let mut answer = helper;
    let known = |a: &Answer, pid, start| a.processes.iter().any(|p| (p.pid, p.start_ticks) == (pid, start));
    let cut = answer.total.is_some() || own.total.is_some();
    let (mut entries, mut added) = (answer.total.unwrap_or_else(|| count(&answer)), Vec::new());
    for p in own.processes {
        if !known(&answer, p.pid, p.start_ticks) {
            entries += p.total.unwrap_or(p.entries.len() as u64);
            added.push(p);
        }
    }
    answer.processes.extend(added);
    answer.processes.sort_by_key(|p| p.pid);
    answer.total = cut.then_some(entries);
    answer
}

fn count(answer: &Answer) -> u64 {
    answer.processes.iter().map(|p| p.entries.len() as u64).sum()
}

fn merge_deleted(helper: Deleted, own: Deleted) -> Deleted {
    let mut answer = helper;
    for file in own.files {
        let same = answer.files.iter_mut().find(|f| (f.dev, f.ino) == (file.dev, file.ino));
        match same {
            Some(known) => {
                let new: Vec<Holder> = file
                    .holders
                    .into_iter()
                    .filter(|h| !known.holders.contains(h))
                    .collect();
                known.holders.extend(new);
            }
            // a cut answer may have counted it already
            None if answer.total.is_none() => {
                answer.bytes += if file.memory { 0 } else { file.held };
                answer.files.push(file);
            }
            None => {}
        }
    }
    answer.files.sort_by_key(|f| std::cmp::Reverse(f.held));
    answer
}

/// Runs `work` on a thread of its own, so that a caller is free again even when the kernel never lets `work` go on.
fn run<T: Send + 'static>(cancel: &Cancel, work: impl FnOnce(Stop) -> T + Send + 'static) -> Result<T, String> {
    let (tx, rx) = mpsc::channel();
    let started = Instant::now();
    let stop = cancel.clone();
    thread::Builder::new()
        .name("open-files".into())
        .spawn(move || {
            let _ = tx.send(work(&|| stop.load(Ordering::Relaxed) || started.elapsed() > WALK_LIMIT));
        })
        .map_err(|e| e.to_string())?;
    loop {
        match rx.recv_timeout(POLL) {
            _ if cancel.load(Ordering::Relaxed) => return Err(STOPPED.into()),
            Ok(done) => return Ok(done),
            Err(RecvTimeoutError::Timeout) if started.elapsed() < WALK_LIMIT + STUCK => {}
            Err(RecvTimeoutError::Timeout) => return Err("A process or a disk does not answer".into()),
            Err(RecvTimeoutError::Disconnected) => return Err("Reading the open files failed".into()),
        }
    }
}

pub(super) fn ask<T: DeserializeOwned>(socket: &Path, request: &Request, cancel: &AtomicBool) -> Result<T, String> {
    let deadline = Instant::now() + HELPER_TIMEOUT;
    let mut stream = crate::socket::connect(socket, HELPER_TIMEOUT).map_err(|e| match e.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => "The privileged helper is not running".to_string(),
        ErrorKind::PermissionDenied => "This user may not ask the privileged helper".to_string(),
        _ => format!("The privileged helper could not be reached: {e}"),
    })?;
    let broken = |e: std::io::Error| format!("The privileged helper could not be asked: {e}");
    stream.set_read_timeout(Some(POLL)).map_err(broken)?;
    stream.set_write_timeout(Some(HELPER_TIMEOUT)).map_err(broken)?;
    let line = serde_json::to_string(request).map_err(|e| e.to_string())?;
    // an older helper answers a long line before it has read all of it, and then hangs up
    let sent = stream.write_all(format!("{line}\n").as_bytes());
    let mut reply = Vec::new();
    let mut chunk = [0u8; 65536];
    while !reply.ends_with(b"\n") {
        if cancel.load(Ordering::Relaxed) {
            return Err(STOPPED.into());
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                sent.map_err(broken)?;
                return Err("The privileged helper hung up".into());
            }
            Ok(n) => reply.extend_from_slice(&chunk[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                if Instant::now() > deadline {
                    return Err("The privileged helper gave no answer in time".into());
                }
            }
            Err(e) => return Err(broken(e)),
        }
    }
    #[derive(serde::Deserialize)]
    struct Refusal {
        error: String,
    }
    if let Ok(Refusal { error }) = serde_json::from_slice(&reply) {
        let older = error.starts_with("expected ") || error == "request line too long";
        return Err(match older {
            true => "The privileged helper is older than this app; restart it".into(),
            false => format!("The privileged helper: {error}"),
        });
    }
    serde_json::from_slice(&reply).map_err(|_| "The privileged helper's answer could not be read".into())
}

#[derive(Debug)]
struct Resolved {
    query: Query,
    mount: Option<u32>,
    mounts_inside: Vec<PathBuf>,
}

/// Turns what the user named into numbers, without asking a server or another process's filesystem anything.
fn resolve(mounts: &Table, target: Target) -> Result<Resolved, String> {
    let path = match target {
        Target::Device { block, numbers } => return Ok(device(mounts, block, numbers)),
        Target::Path(path) => path,
    };
    let (path, local) = follow(mounts, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    let bytes = path.as_os_str().as_bytes();
    let (mount, _) = mounts.at(0, bytes).ok_or("The folder is on no known mount")?;
    if local {
        let meta = path
            .symlink_metadata()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let kind = meta.file_type();
        if kind.is_block_device() || kind.is_char_device() {
            let number = numbers(meta.rdev());
            return Ok(device(mounts, kind.is_block_device(), vec![number]));
        }
        if !kind.is_dir() {
            return Ok(Resolved {
                query: Query::File {
                    dev: numbers(meta.dev()),
                    ino: meta.ino(),
                },
                mount: Some(mount.id),
                mounts_inside: Vec::new(),
            });
        }
    }
    let inside = mount.inside(bytes).ok_or("The folder is on no known mount")?;
    let mut mounts_inside: Vec<PathBuf> = mounts
        .all()
        .filter(|m| below(bytes, &m.point).is_some_and(|rest| !rest.is_empty()))
        .map(|m| OsStr::from_bytes(&m.point).into())
        .collect();
    mounts_inside.sort();
    mounts_inside.dedup();
    Ok(Resolved {
        query: Query::Below(Place {
            mount: mount.id,
            fs: mount.fs,
            path: OsString::from_vec(inside).into(),
        }),
        mount: Some(mount.id),
        mounts_inside,
    })
}

fn numbers(dev: u64) -> Dev {
    Dev(libc::major(dev), libc::minor(dev))
}

/// Follows links no further than the first mount that may not answer: from there on the name is taken as it is.
fn follow(mounts: &Table, path: &Path) -> std::io::Result<(PathBuf, bool)> {
    if !path.is_absolute() {
        return Err(std::io::Error::new(ErrorKind::InvalidInput, "not an absolute path"));
    }
    let parts = |p: &Path| -> Vec<Vec<u8>> {
        let all = p.as_os_str().as_bytes().split(|b| *b == b'/');
        all.filter(|c| !matches!(*c, b"" | b".")).map(<[u8]>::to_vec).collect()
    };
    let answers = |path: &[u8]| mounts.at(0, path).is_some_and(|(_, local)| local);
    let mut left: VecDeque<Vec<u8>> = parts(path).into();
    let mut at: Vec<u8> = b"/".to_vec();
    let mut links = 0;
    while let Some(part) = left.pop_front() {
        if part == b".." {
            let parent = Path::new(OsStr::from_bytes(&at)).parent().unwrap_or(Path::new("/"));
            at = parent.as_os_str().as_bytes().to_vec();
            continue;
        }
        let next = join(&at, &[b"/", part.as_slice()].concat());
        if !answers(&next) {
            at = next;
            continue;
        }
        match std::fs::read_link(OsStr::from_bytes(&next)) {
            Ok(to) => {
                links += 1;
                if links > MAX_LINKS {
                    return Err(std::io::Error::other("too many symbolic links"));
                }
                if to.is_absolute() {
                    at = b"/".to_vec();
                }
                parts(&to).into_iter().rev().for_each(|p| left.push_front(p));
            }
            Err(e) if e.kind() == ErrorKind::InvalidInput => at = next,
            Err(e) => return Err(e),
        }
    }
    let local = answers(&at);
    Ok((OsString::from_vec(at).into(), local))
}

/// A disk is also used by everything on its filesystems, those on its partitions and those on what is stacked on it.
fn device(mounts: &Table, block: bool, numbers: Vec<Dev>) -> Resolved {
    let numbers = if block {
        stacked(Path::new("/sys/dev/block"), numbers)
    } else {
        numbers
    };
    let mut filesystems = Vec::new();
    if block {
        for m in mounts.all() {
            let source = || {
                let path = Path::new(OsStr::from_bytes(&m.source));
                path.starts_with("/dev")
                    .then(|| follow(mounts, path).ok())?
                    .filter(|(_, local)| *local)
            };
            let on_it = numbers.contains(&m.fs)
                || source()
                    .and_then(|(path, _)| path.symlink_metadata().ok())
                    .is_some_and(|s| s.file_type().is_block_device() && numbers.contains(&self::numbers(s.rdev())));
            if on_it && !filesystems.contains(&m.fs) {
                filesystems.push(m.fs);
            }
        }
    }
    Resolved {
        query: Query::Device {
            block,
            numbers,
            filesystems,
        },
        mount: None,
        mounts_inside: Vec::new(),
    }
}

fn stacked(sys: &Path, numbers: Vec<Dev>) -> Vec<Dev> {
    let mut found = numbers;
    let mut i = 0;
    while let Some(Dev(major, minor)) = found.get(i).copied() {
        i += 1;
        let dir = sys.join(format!("{major}:{minor}"));
        let parts = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path());
        let parts = parts.filter(|p| p.join("partition").exists());
        let above = std::fs::read_dir(dir.join("holders"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path());
        for child in parts.chain(above) {
            let number = std::fs::read_to_string(child.join("dev")).ok().and_then(|t| {
                let (major, minor) = t.trim().split_once(':')?;
                Some(Dev(major.parse().ok()?, minor.parse().ok()?))
            });
            if let Some(n) = number.filter(|n| !found.contains(n)) {
                found.push(n);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests;
