use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

use crate::format::bytes;

/// An assistant, and what is to be done to use it in Ask. Without an account it can be ready and still ask to sign in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub name: &'static str,
    pub maker: &'static str,
    pub step: Step,
    /// The user's own program, wherever it came from.
    pub program: Option<PathBuf>,
    /// What [`start`] would fetch. `None` where there is nothing to fetch.
    pub download: Option<Download>,
    /// What sysman put there and [`remove`] takes away again.
    pub installed: Option<Installed>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Ready,
    /// The user has the assistant, and only what connects it is missing.
    Connect,
    Install,
    /// It works, and this sysman has a newer one of what it installed.
    Update,
    Problem(Problem),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Download {
    pub parts: Vec<Part>,
    pub installed_bytes: u64,
    pub into: PathBuf,
}

impl Download {
    pub fn bytes(&self) -> u64 {
        self.parts.iter().map(|part| part.bytes).sum()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub what: &'static str,
    pub from: &'static str,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub version: String,
    pub folder: PathBuf,
    /// Only what connects the user's own program, not an assistant of its own.
    pub connector_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    NoNetwork,
    /// Something between here and the maker does not let it through.
    Blocked(String),
    /// Somebody else answered for the maker, or a certificate is not trusted here.
    NotSafe(String),
    /// The maker's server failed, with its number.
    Server(String, u16),
    Broken(String),
    WrongContent,
    Space {
        needed: u64,
        free: u64,
    },
    DiskFull,
    /// A folder or file could not be used.
    Disk(String),
    NotForThisProcessor,
    /// Only the distribution has Node for this system.
    NoNode,
    /// The user's own program is older than sysman can work with.
    TooOld {
        name: &'static str,
        oldest: u32,
    },
    /// This kernel can't hold it back.
    Hold(&'static str),
    NotTried(&'static str),
    DoesNotStart(String),
    /// Another install or removal is running, in this window or elsewhere.
    Busy,
    InUse(&'static str),
    NotOffered,
    Unexpected(String),
}

impl Problem {
    /// Why, and what to do about it.
    pub fn text(&self) -> String {
        match self {
            Self::NoNetwork => "The internet could not be reached. Check the connection, then try again.".into(),
            Self::Blocked(host) => format!(
                "{host} did not allow the download. A company network or a proxy may block it. Try another network."
            ),
            Self::NotSafe(host) => format!(
                "The connection to {host} is not safe, so nothing was fetched. Check the date of this computer and \
                 whether the network asks you to sign in first."
            ),
            Self::Server(host, number) => {
                format!("{host} has a problem of its own (error {number}). Try again later.")
            }
            Self::Broken(host) => format!("The download from {host} kept breaking off. Try again."),
            Self::WrongContent => {
                "What came is not what was expected. Nothing was installed. Try again, and on another network if it \
                 happens again."
                    .into()
            }
            Self::Space { needed, free } => format!(
                "There is not enough space: {} are needed and {} are free. Make some room, then try again.",
                bytes(*needed as f64),
                bytes(*free as f64)
            ),
            Self::DiskFull => "The disk is full. Nothing was installed. Make some room, then try again.".into(),
            Self::Disk(why) => format!("sysman could not use its own folder: {why}."),
            Self::NotForThisProcessor => "It is not made for the processor of this computer.".into(),
            Self::NoNode => {
                "It needs Node.js 22 or newer with npm. Install nodejs and npm with the package manager of your \
                 system, then try again."
                    .into()
            }
            Self::TooOld { name, oldest } => {
                format!("Your {name} is too old. sysman works with version {oldest} and newer. Update {name} first.")
            }
            Self::Hold(name) => format!(
                "{name} only asks first where Linux can hold it back, and this version can't. A newer Linux can."
            ),
            Self::NotTried(name) => format!("{name} does not work inside sysman yet."),
            Self::DoesNotStart(why) => {
                format!("It was fetched but does not start here, so it was not installed: {why}")
            }
            Self::Busy => {
                "Another assistant is being installed or removed right now. Try again when that is done.".into()
            }
            Self::InUse(name) => format!("{name} is in use. End its conversation, then try again."),
            Self::NotOffered => "sysman does not install this assistant.".into(),
            Self::Unexpected(why) => format!("It did not work: {why}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Stopped,
    Failed(Problem),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Preparing,
    Fetching(&'static str),
    Unpacking(&'static str),
    Checking,
    Finishing,
}

impl Phase {
    pub fn text(self) -> String {
        match self {
            Self::Preparing => "Getting ready".into(),
            Self::Fetching(what) => format!("Fetching {what}"),
            Self::Unpacking(what) => format!("Unpacking {what}"),
            Self::Checking => "Checking that it starts".into(),
            Self::Finishing => "Almost done".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    /// Bytes of this phase. `of` is 0 where the size is not known.
    pub done: u64,
    pub of: u64,
}

struct Going {
    progress: Progress,
    outcome: Option<Outcome>,
    stop: bool,
}

struct Shared {
    name: &'static str,
    going: Mutex<Going>,
    over: Condvar,
}

/// An install or update that is running or over. Clones are the same one; dropping them all does not stop it.
#[derive(Clone)]
pub struct Work(Arc<Shared>);

impl Work {
    fn new(name: &'static str) -> Self {
        Self(Arc::new(Shared {
            name,
            going: Mutex::new(Going {
                progress: Progress {
                    phase: Phase::Preparing,
                    done: 0,
                    of: 0,
                },
                outcome: None,
                stop: false,
            }),
            over: Condvar::new(),
        }))
    }

    /// One that stands still, to be shown.
    #[cfg(any(test, debug_assertions, feature = "test-support"))]
    pub fn made_up(name: &'static str, progress: Progress, outcome: Option<Outcome>) -> Self {
        let work = Self::new(name);
        *work.0.going.lock().unwrap() = Going {
            progress,
            outcome,
            stop: false,
        };
        work
    }

    pub fn name(&self) -> &'static str {
        self.0.name
    }

    pub fn progress(&self) -> Progress {
        self.0.going.lock().unwrap().progress
    }

    /// Returns at once; [`Outcome::Stopped`] follows, or [`Outcome::Done`] if it was too late.
    pub fn stop(&self) {
        self.0.going.lock().unwrap().stop = true;
    }

    /// `None` while it runs.
    pub fn outcome(&self) -> Option<Outcome> {
        self.0.going.lock().unwrap().outcome.clone()
    }

    /// Blocks until it is over.
    pub fn wait(&self) -> Outcome {
        let going = self.0.going.lock().unwrap();
        let going = self.0.over.wait_while(going, |g| g.outcome.is_none()).unwrap();
        going.outcome.clone().unwrap_or(Outcome::Stopped)
    }
}

/// The assistants sysman can install, and others that are on this computer. Blocks, for seconds on a slow computer: some
/// programs are run to learn their version.
pub fn offers() -> Vec<Offer> {
    vec![]
}

/// Installs, connects or updates it for this user, on a thread of its own. The one that already runs if it is the same.
pub fn start(_name: &str) -> Result<Work, Problem> {
    Err(Problem::NotOffered)
}

/// The one that runs in this program, in whichever window it was started.
pub fn running() -> Option<Work> {
    None
}

/// Whether one runs anywhere, also in another program of this user.
pub fn is_running() -> bool {
    false
}

/// Starts it for a moment to see whether it answers, without an account and without a question to it. Blocks.
pub fn check(_name: &str) -> Result<(), Problem> {
    Err(Problem::NotOffered)
}

/// Takes away what sysman installed for it, never the user's own program, settings or login. Blocks.
pub fn remove(_name: &str) -> Result<(), Problem> {
    Err(Problem::NotOffered)
}
