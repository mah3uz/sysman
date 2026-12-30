mod areas;
mod facts;
mod live;
mod rank;
mod signs;
mod words;
mod world;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub use areas::{Area, Areas};
pub use facts::Machine;
pub use live::Live;

use super::units::Id;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Thing {
    Computer,
    Unit { name: String, user: bool },
    Process { pid: u32, start_time: u64 },
    Program(String),
    Device(String),
    Mount(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    Thing { thing: Thing, at_us: Option<u64> },
    Moment(u64),
    Words(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sure {
    Likely,
    Possible,
    Weak,
}

impl Sure {
    pub fn words(self) -> &'static str {
        match self {
            Self::Likely => "Very likely",
            Self::Possible => "Possibly",
            Self::Weak => "Only a weak sign",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    SystemServices,
    UserServices,
    Programs,
    Hardware,
    Sound,
    Disks,
    History,
    Log,
    Changes,
    StartUp,
    Holders,
}

impl Source {
    pub fn title(self) -> &'static str {
        match self {
            Self::SystemServices => "System services",
            Self::UserServices => "Your own services",
            Self::Programs => "Running programs",
            Self::Hardware => "Hardware",
            Self::Sound => "Sound output",
            Self::Disks => "Disks",
            Self::History => "Recorded history",
            Self::Log => "Log",
            Self::Changes => "Changes",
            Self::StartUp => "Start-up times",
            Self::Holders => "Programs using the device",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    pub source: Source,
    pub at_us: Option<u64>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Restart(Id),
    Start(Id),
    End { pid: u32, start_time: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Try {
    Act { action: Action, says: String },
    Copy { command: String, says: String },
    Say(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cause {
    pub thing: Thing,
    pub label: String,
    pub sentence: String,
    pub sure: Sure,
    pub why: Vec<String>,
    pub evidence: Vec<Evidence>,
    pub results: Vec<String>,
    pub tries: Vec<Try>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Looked {
    pub thing: Thing,
    pub label: String,
    pub state: String,
    pub links: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    pub source: Source,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Outcome {
    Found,
    #[default]
    NothingUnusual,
    NotPresent(String),
    NotKnown(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answer {
    pub outcome: Outcome,
    pub about: Vec<String>,
    pub causes: Vec<Cause>,
    pub looked_at: Vec<Looked>,
    pub read: Vec<Source>,
    pub unread: Vec<Unread>,
    pub reading: Vec<Source>,
    pub outside: Vec<String>,
}

// Blocks, for up to `LATE`: call it off the UI thread. `partial` gets each fuller answer as sources come in.
pub fn find(start: &Start, cancel: &AtomicBool, partial: &mut dyn FnMut(&Answer)) -> Answer {
    find_with(Arc::new(Live::new()), &Areas::load(), start, cancel, partial)
}

#[cfg(test)]
mod tests;
