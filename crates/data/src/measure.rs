use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use async_channel::Receiver;
use serde::{Deserialize, Serialize};

use super::agent::step::quoted;

#[cfg(any(test, feature = "test-support"))]
pub mod fake;
pub mod history;
mod output;
mod run;
#[cfg(test)]
mod tests;
mod tree;

pub use output::Shown;
pub use tree::Process;

use output::Output;
use run::{Job, Msg};

pub const MOST_RUNS: u32 = 20;
const SHELL: &str = "/bin/sh";
const OTHER_USER: [&str; 6] = ["sudo", "sudoedit", "doas", "su", "pkexec", "run0"];

/// A number of the kernel's own count, or why there is none.
pub type Reading = Result<u64, Missing>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Missing {
    NoSession,
    OldGroups,
    NoMemoryCount,
    OldKernel,
    NoDiskCount,
    Gone,
}

impl Missing {
    pub fn words(self) -> &'static str {
        match self {
            Self::NoSession => {
                "systemd could not give the command a group of its own here, and only that counts all it starts"
            }
            Self::OldGroups => "this system uses the first version of control groups, which sysman does not read",
            Self::NoMemoryCount => "this system does not count memory for programs that a user starts",
            Self::OldKernel => "Linux keeps the highest memory use only from version 5.19 on",
            Self::NoDiskCount => "this system does not count disk use for programs that a user starts",
            Self::Gone => "something other than sysman ended the whole group before it could be read",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Numbers {
    pub user_us: Reading,
    pub system_us: Reading,
    /// At its highest, or at this moment in `Event::Live`. Files that Linux keeps in memory count too.
    pub memory: Reading,
    /// The part of the memory that is files, at the end.
    pub files: Reading,
    /// What came from and reached the disk until the end; what is written later is not in it.
    pub read: Reading,
    pub written: Reading,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ended {
    Code(i32),
    Signal(i32),
    OutOfMemory,
    Stopped,
}

impl Ended {
    pub fn words(self) -> String {
        match self {
            Self::Code(0) => "It ended without an error.".into(),
            Self::Code(127) => "It ended with code 127, which mostly means that the command was not found.".into(),
            Self::Code(code @ 129..=192) => format!(
                "It ended with code {code}, which a shell gives when signal {} ended a program.",
                code - 128
            ),
            Self::Code(code) => format!("It ended with code {code}, which mostly means that something did not work."),
            Self::Signal(signal) => format!("Signal {signal} ended it."),
            Self::OutOfMemory => "Linux ended it or a part of it because memory ran out.".into(),
            Self::Stopped => "You stopped it.".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Measured {
    /// Microseconds since 1970.
    pub at_us: u64,
    /// Without the time the computer slept.
    pub time: Duration,
    pub slept: Duration,
    pub ended: Ended,
    pub numbers: Numbers,
}

impl Measured {
    /// How many processor cores were busy at once, on average.
    pub fn cores(&self) -> Result<f64, Missing> {
        let busy = self.numbers.user_us? + self.numbers.system_us?;
        Ok(busy as f64 / self.time.as_micros().max(1) as f64)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub warm_up: Option<Measured>,
    pub runs: Vec<Measured>,
    /// Why there are fewer runs than were asked for.
    pub cut: Option<String>,
    /// What the command started and is still running; `Run::stop` ends it.
    pub left: Vec<Process>,
}

/// After each of them `Run::output` can have more.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Started {
        run: u32,
        of: u32,
        warm_up: bool,
    },
    Output,
    Live {
        time: Duration,
        numbers: Numbers,
    },
    Measured(Measured),
    Finished(Report),
    /// What was left running has ended, but for these.
    LeftEnded(Vec<Process>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// From 1 to `MOST_RUNS`.
    pub runs: u32,
    /// One more run before the others, which does not count.
    pub warm_up: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            runs: 1,
            warm_up: false,
        }
    }
}

/// Dropped while the command runs, it ends all of it at once. Dropped later, what was left running goes on.
pub struct Run {
    pub events: Receiver<Event>,
    output: Arc<Output>,
    asks: mpsc::Sender<Msg>,
}

impl Run {
    /// Asks the command and all it started to end, and ends what is still there after a few seconds.
    pub fn stop(&self) {
        self.asks.send(Msg::Stop).ok();
    }

    pub fn stop_now(&self) {
        self.asks.send(Msg::StopNow).ok();
    }

    /// Of the run that is going on, or else of the last one.
    pub fn output(&self) -> Shown {
        self.output.shown()
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.asks.send(Msg::Dropped).ok();
    }
}

struct Tools {
    systemd_run: OsString,
    own_group: PathBuf,
    groups: PathBuf,
    shell: PathBuf,
    /// The names of the units begin with it.
    name: &'static str,
    grace: Duration,
}

impl Tools {
    fn real() -> Self {
        Self {
            systemd_run: "systemd-run".into(),
            own_group: "/proc/self/cgroup".into(),
            groups: "/sys/fs/cgroup".into(),
            shell: shell(std::env::var_os("SHELL")),
            name: "sysman-measure",
            grace: Duration::from_secs(5),
        }
    }
}

fn shell(own: Option<OsString>) -> PathBuf {
    let own = own.map(PathBuf::from).filter(|s| s.is_absolute() && s.is_file());
    own.filter(|s| !s.ends_with("nologin") && !s.ends_with("false"))
        .unwrap_or_else(|| SHELL.into())
}

/// Runs what the user typed with the user's shell. Only a click of the user may lead here.
pub fn start(command: &str, folder: &Path, options: Options) -> Result<Run, String> {
    if rustix::process::geteuid().is_root() {
        return Err("sysman runs as root here, and does not run commands as root.".into());
    }
    // no test of a view can run a command by mistake
    #[cfg(any(test, feature = "test-support"))]
    return fake::start(command, folder, options);
    #[cfg(not(any(test, feature = "test-support")))]
    start_with(Tools::real(), command, folder, options)
}

fn start_with(tools: Tools, command: &str, folder: &Path, options: Options) -> Result<Run, String> {
    if command.trim().is_empty() {
        return Err("There is no command yet.".into());
    }
    if command.contains('\0') {
        return Err("The command has a character in it that no program can be given.".into());
    }
    if !folder.is_dir() {
        return Err(format!("{} is not a folder that can be opened.", folder.display()));
    }
    let output = Arc::new(Output::default());
    let (asks, inbox) = mpsc::channel();
    let (events, receiver) = async_channel::unbounded();
    let job = Job {
        tools,
        command: argument(command),
        folder: folder.to_owned(),
        runs: options.runs.clamp(1, MOST_RUNS),
        warm_up: options.warm_up,
        output: output.clone(),
        events,
        asks: asks.clone(),
        inbox,
    };
    thread::Builder::new()
        .name("measure".into())
        .spawn(move || job.run())
        .map_err(|e| format!("The command could not be started: {e}."))?;
    Ok(Run {
        events: receiver,
        output,
        asks,
    })
}

/// A shell would take a command that begins with one of these for an option of its own.
fn argument(command: &str) -> String {
    let space = if command.starts_with(['-', '+']) { " " } else { "" };
    format!("{space}{command}")
}

/// What to know before this command is started.
pub fn advice(command: &str) -> Option<&'static str> {
    let programs = command.split([';', '|', '&', '\n', '(', '{', '`']).filter_map(|part| {
        let word = part.split_whitespace().find(|word| !word.contains('='))?;
        word.rsplit('/').next()
    });
    let found: Vec<_> = programs.filter(|p| OTHER_USER.contains(p)).collect();
    if found.iter().any(|p| !["pkexec", "run0"].contains(p)) {
        Some("This will probably fail: it asks for a password in a terminal, and sysman gives it none.")
    } else if !found.is_empty() {
        Some("Part of this runs as another user. sysman may not be able to count or stop that part.")
    } else {
        None
    }
}

/// A line for a terminal that runs the same and prints about the same numbers.
pub fn as_command(command: &str, folder: &Path) -> String {
    command_with(&shell(std::env::var_os("SHELL")), command, folder)
}

fn command_with(shell: &Path, command: &str, folder: &Path) -> String {
    // systemd would read a `$` as the start of a variable
    let command = argument(command).replace('$', "$$");
    format!(
        "systemd-run --user --wait --pipe --collect --setenv=PATH=\"$PATH\" --working-directory={} -- {} -c {}",
        quoted(&folder.to_string_lossy()),
        quoted(&shell.to_string_lossy()),
        quoted(&command),
    )
}
