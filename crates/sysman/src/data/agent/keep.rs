use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{limit, tree};

pub const ARGUMENT: &str = "--agent-keeper";

const FIRST_FD: RawFd = 3;
const GENTLY: Duration = Duration::from_secs(2);
const AT_MOST: Duration = Duration::from_secs(5);
const SWEEP_MILLIS: i32 = 5000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Job {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub folder: PathBuf,
    pub writable: Vec<PathBuf>,
    /// The child does not start if this is asked for and the kernel then refuses.
    pub hold: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Word {
    Up,
    NotStarted(String),
    /// Its exit code, or the signal that ended it.
    Over(Option<i32>, Option<i32>),
}

pub(super) struct Kept {
    pub keeper: Child,
    /// Closing it ends the agent and all it started; the kernel closes it if this program dies.
    pub control: File,
    pub words: File,
    pub stdin: File,
    pub stdout: File,
    pub stderr: File,
}

pub(super) fn start(job: &Job) -> io::Result<Kept> {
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
    #[cfg(not(test))]
    command.arg(ARGUMENT);
    #[cfg(test)]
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

/// The whole life of the small process between sysman and an agent. It never returns.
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
    let started = read_job(&mut control).and_then(|job| launch(&job, stdin, stdout, stderr));
    let child = match started {
        Ok(child) => child,
        Err(e) => {
            tell(&mut words, &Word::NotStarted(e.to_string()));
            std::process::exit(1);
        }
    };
    tell(&mut words, &Word::Up);
    if let Some(status) = watch(child.id() as i32, &control) {
        tell(&mut words, &Word::Over(status.code(), status.signal()));
    }
    end_all();
    std::process::exit(0);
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

fn launch(job: &Job, stdin: File, stdout: File, stderr: File) -> io::Result<Child> {
    let rules = if job.hold {
        Some(limit::ruleset(&job.writable)?.ok_or_else(|| io::Error::other("the kernel does not hold it"))?)
    } else {
        None
    };
    let keeper = std::process::id() as libc::pid_t;
    let mut command = Command::new(&job.program);
    command
        .args(&job.args)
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
            rules.as_ref().map_or(Ok(()), limit::restrict)
        });
    }
    command.spawn()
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
    loop {
        // SAFETY: the pointer and count describe `fds`.
        unsafe { libc::poll(fds.as_mut_ptr(), 2, SWEEP_MILLIS) };
        let mut over = None;
        while let Some((pid, status)) = reap() {
            if pid == child {
                over = Some(status);
            }
        }
        if over.is_some() {
            return over;
        }
        if fds[0].revents != 0 {
            return None;
        }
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

/// Orphans come to this process, so ending only its own children reaches all, and none of those numbers can be reused.
fn end_all() {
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
        std::thread::sleep(Duration::from_millis(20));
        while reap().is_some() {}
    }
}
