use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::group::Group;
use super::{limit, tree};

pub const ARGUMENT: &str = "--agent-keeper";

const FIRST_FD: RawFd = 3;
const GENTLY: Duration = Duration::from_secs(2);
const AT_MOST: Duration = Duration::from_secs(5);
const SWEEP_MILLIS: i32 = 5000;
const TICK: Duration = Duration::from_millis(20);
/// Reaped in one go; an agent that forks without end must not keep the keeper from anything else.
const AT_ONCE: usize = 1000;
/// Longer than the keeper needs to end all.
pub(crate) const KEEPER_TAKES: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Job {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// All of it; nothing is inherited.
    pub env: BTreeMap<String, String>,
    pub folder: PathBuf,
    pub hold: Hold,
}

/// The child does not start if one is asked for and the kernel then refuses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Hold {
    Nothing,
    /// All that the kernel can hold. Only these places may be written to.
    All(Vec<PathBuf>),
    /// Only the way to sockets of others, except these.
    Sockets(Vec<PathBuf>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Word {
    /// With the control group that the agent runs in, if it has one.
    Up(Option<PathBuf>),
    NotStarted(String),
    Over(Option<i32>, Option<i32>),
    /// The last one. True when nothing that the agent started is left.
    Done(bool),
}

pub(crate) struct Kept {
    pub keeper: Child,
    /// Closing it ends the agent and all it started; the kernel closes it if this program dies.
    pub control: File,
    pub words: File,
    pub stdin: File,
    pub stdout: File,
    pub stderr: File,
}

pub(crate) fn start(job: &Job) -> io::Result<Kept> {
    let mut spec = serde_json::to_vec(job)?;
    spec.push(b'\n');
    let (their_in, stdin) = io::pipe()?;
    let (stdout, their_out) = io::pipe()?;
    let (stderr, their_err) = io::pipe()?;
    let (their_control, control) = io::pipe()?;
    let (words, their_words) = io::pipe()?;
    let theirs: [OwnedFd; 5] = [
        their_in.into(),
        their_out.into(),
        their_err.into(),
        their_control.into(),
        their_words.into(),
    ];
    let mut command = Command::new("/proc/self/exe");
    #[cfg(not(any(test, feature = "test-support")))]
    command.arg(ARGUMENT);
    #[cfg(any(test, feature = "test-support"))]
    super::tests::as_keeper(&mut command);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let fds = theirs.each_ref().map(AsRawFd::as_raw_fd);
    // SAFETY: the closure only makes system calls on descriptors that stay open until after the spawn.
    unsafe {
        command.pre_exec(move || hand_over(fds));
    }
    let keeper = command.spawn()?;
    drop(theirs);
    let mut kept = Kept {
        keeper,
        control: File::from(OwnedFd::from(control)),
        words: File::from(OwnedFd::from(words)),
        stdin: File::from(OwnedFd::from(stdin)),
        stdout: File::from(OwnedFd::from(stdout)),
        stderr: File::from(OwnedFd::from(stderr)),
    };
    if let Err(e) = kept.control.write_all(&spec) {
        drop(kept.control);
        kept.keeper.wait().ok();
        return Err(e);
    }
    Ok(kept)
}

fn hand_over(fds: [RawFd; 5]) -> io::Result<()> {
    let checked = |done: libc::c_int| {
        if done < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(done)
        }
    };
    let mut high = [0; 5];
    for (fd, high) in fds.into_iter().zip(&mut high) {
        // SAFETY: only duplicates an open descriptor, clear of the numbers that are filled next.
        *high = checked(unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, FIRST_FD + 5) })?;
    }
    for (i, fd) in high.into_iter().enumerate() {
        // SAFETY: as above.
        checked(unsafe { libc::dup2(fd, FIRST_FD + i as RawFd) })?;
    }
    Ok(())
}

pub fn run() -> ! {
    let Some(fds) = taken() else {
        std::process::exit(2);
    };
    let [stdin, stdout, stderr, mut control, mut words] = fds;
    // SAFETY: both only change this process.
    unsafe {
        libc::setsid();
        libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1 as libc::c_ulong, 0, 0, 0);
    }
    let started = close_on_exec()
        .and_then(|()| read_job(&mut control))
        .and_then(|job| launch(&job, stdin, stdout, stderr));
    let (child, group) = match started {
        Ok(started) => started,
        Err(e) => {
            tell(&mut words, &Word::NotStarted(e.to_string()));
            tell(&mut words, &Word::Done(true));
            std::process::exit(1);
        }
    };
    tell(&mut words, &Word::Up(group.as_ref().map(|g| g.folder().to_owned())));
    if let Some(status) = watch(child.id() as i32, &control) {
        tell(&mut words, &Word::Over(status.code(), status.signal()));
    }
    let gone = end_all(group.as_ref());
    drop(group);
    tell(&mut words, &Word::Done(gone));
    std::process::exit(0);
}

/// Whatever sysman or a library in it left open is not for the agent, which could write through it.
fn close_on_exec() -> io::Result<()> {
    for entry in fs::read_dir("/proc/self/fd")? {
        if let Some(fd) = entry?.file_name().to_str().and_then(|n| n.parse::<RawFd>().ok())
            && fd >= FIRST_FD
        {
            // SAFETY: only sets a flag, and fails on the descriptor that listed them if that is closed by now.
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
    }
    Ok(())
}

fn taken() -> Option<[File; 5]> {
    let fds: [RawFd; 5] = std::array::from_fn(|i| FIRST_FD + i as RawFd);
    // SAFETY: only sets a flag, and fails on a descriptor that is not open.
    let open = fds
        .iter()
        .all(|&fd| unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == 0);
    // SAFETY: they were made for this process by `hand_over`, and nothing else here owns them.
    open.then(|| fds.map(|fd| unsafe { File::from_raw_fd(fd) }))
}

fn tell(words: &mut File, word: &Word) {
    if let Ok(mut line) = serde_json::to_vec(word) {
        line.push(b'\n');
        words.write_all(&line).ok();
    }
}

fn read_job(control: &mut File) -> io::Result<Job> {
    let mut line = vec![];
    let mut byte = [0];
    while control.read(&mut byte)? == 1 {
        if byte[0] == b'\n' {
            return Ok(serde_json::from_slice(&line)?);
        }
        line.push(byte[0]);
    }
    Err(io::ErrorKind::UnexpectedEof.into())
}

fn launch(job: &Job, stdin: File, stdout: File, stderr: File) -> io::Result<(Child, Option<Group>)> {
    let needed = |rules: Option<_>| rules.ok_or_else(|| io::Error::other("the kernel does not hold it"));
    let rules = match &job.hold {
        Hold::Nothing => None,
        Hold::All(writable) => Some(needed(limit::ruleset(writable)?)?),
        Hold::Sockets(open) => Some(needed(limit::sockets(open)?)?),
    };
    #[cfg(any(test, feature = "test-support"))]
    let group = (!job.env.contains_key(super::tests::NO_GROUP))
        .then(Group::make)
        .flatten();
    #[cfg(not(any(test, feature = "test-support")))]
    let group = Group::make();
    let entrance = group.as_ref().and_then(|g| g.entrance().ok());
    let keeper = std::process::id() as libc::pid_t;
    let mut command = Command::new(&job.program);
    command
        .args(&job.args)
        .env_clear()
        .envs(&job.env)
        .current_dir(&job.folder)
        .stdin(stdin)
        .stdout(stdout)
        .stderr(stderr);
    // SAFETY: the closure only makes system calls.
    unsafe {
        command.pre_exec(move || {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong, 0, 0, 0);
            if libc::getppid() != keeper {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            if let Some(entrance) = &entrance {
                libc::write(entrance.as_raw_fd(), c"0".as_ptr().cast(), 1);
            }
            limit::no_more_rights()?;
            rules.as_ref().map_or(Ok(()), limit::restrict)
        });
    }
    let child = command.spawn()?;
    // Some systems let a user make a group but not move a process into it.
    Ok((child, group.filter(|g| !g.empty())))
}

/// `None` when sysman closed the control pipe or died, which reads the same.
fn watch(child: i32, control: &File) -> Option<ExitStatus> {
    // SAFETY: takes numbers; the child is not yet waited for, so the number is still its own.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, child, 0) } as RawFd;
    let mut fds = [control.as_raw_fd(), fd].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    let mut more = false;
    loop {
        // SAFETY: the pointer and count describe `fds`.
        unsafe { libc::poll(fds.as_mut_ptr(), 2, if more { 0 } else { SWEEP_MILLIS }) };
        let reaped: Vec<_> = std::iter::from_fn(reap).take(AT_ONCE).collect();
        if let Some(&(_, status)) = reaped.iter().find(|(pid, _)| *pid == child) {
            return Some(status);
        }
        if fds[0].revents != 0 {
            return None;
        }
        more = reaped.len() == AT_ONCE;
    }
}

fn reap() -> Option<(i32, ExitStatus)> {
    let mut status = 0;
    // SAFETY: `status` is a valid place to write to.
    let pid = unsafe { libc::waitpid(-1, &raw mut status, libc::WNOHANG) };
    (pid > 0).then(|| (pid, ExitStatus::from_raw(status)))
}

fn childless() -> bool {
    // SAFETY: with these flags it only asks, and writes nothing through the null pointer.
    let asked = unsafe {
        libc::waitid(
            libc::P_ALL,
            0,
            std::ptr::null_mut(),
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    asked == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD)
}

/// Orphans come to this process, so its own children are all there are. False when one that forks fast got away.
fn end_all(group: Option<&Group>) -> bool {
    let start = Instant::now();
    let mut asked = HashSet::new();
    let own = std::process::id() as i32;
    while !childless() && start.elapsed() < GENTLY + AT_MOST {
        let gently = start.elapsed() < GENTLY;
        for pid in tree::children(own) {
            if !gently || asked.insert(pid) {
                // SAFETY: only sends a signal to a child that has not been waited for.
                unsafe { libc::kill(pid, if gently { libc::SIGTERM } else { libc::SIGKILL }) };
            }
        }
        if let Some(group) = group.filter(|_| !gently) {
            group.kill();
        }
        if std::iter::from_fn(reap).take(AT_ONCE).count() < AT_ONCE {
            std::thread::sleep(TICK);
            std::iter::from_fn(reap).take(AT_ONCE).for_each(drop);
        }
    }
    childless()
}
