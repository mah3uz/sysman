use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub mod mounts;
mod scan;

pub use scan::{deleted_held, open_of, users_of};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Dev(pub u32, pub u32);

/// What `users_of` looks for, in numbers that mean the same in every mount namespace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Query {
    File {
        dev: Dev,
        ino: u64,
    },
    Below(Place),
    Device {
        block: bool,
        numbers: Vec<Dev>,
        /// Filesystems, as in [`Place::fs`], whose every user counts as a user of the device.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        filesystems: Vec<Dev>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub mount: u32,
    /// The device number in `mountinfo`, which on btrfs differs from the one `stat` gives.
    pub fs: Dev,
    /// From the top of the filesystem, not of the mount.
    #[serde(with = "raw_path")]
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Use {
    Read,
    Write,
    ReadWrite,
    /// Opened with `O_PATH`: neither read nor written, but it keeps the mount busy.
    Handle,
    Cwd,
    Root,
    Program,
    Mapped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    File,
    Folder,
    Device,
    Pipe,
    Socket,
    Memory,
    Anon,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    #[serde(rename = "use")]
    pub used: Use,
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fd: Option<u32>,
    /// As the process sees it, without the kernel's " (deleted)" when `deleted` is `Some(true)`.
    #[serde(with = "raw_path")]
    pub path: PathBuf,
    /// As `stat` gives it, or the filesystem's own number where a `stat` could block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev: Option<Dev>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ino: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdev: Option<Dev>,
    /// `None` when the name says so but the file could not be looked at.
    pub deleted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Space taken, which for a sparse file is less than `size`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Process {
    pub pid: u32,
    pub start_ticks: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
    pub entries: Vec<Entry>,
    /// How many there were, when `entries` was cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Missed {
    pub unread: u64,
    pub unreached: u64,
    /// Open files whose identity could not be learned without risking a wait for a dead server.
    pub unchecked: u64,
    /// `/proc` is mounted with `hidepid`, so other users' processes are not even counted in `unread`.
    pub hidden: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    pub processes: Vec<Process>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    #[serde(flatten)]
    pub missed: Missed,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Deleted {
    pub files: Vec<Held>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// Disk space of every file, those cut from `files` included and those in memory left out.
    pub bytes: u64,
    #[serde(flatten)]
    pub missed: Missed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Held {
    #[serde(with = "raw_path")]
    pub path: PathBuf,
    pub dev: Dev,
    pub ino: u64,
    pub size: u64,
    pub held: u64,
    /// On `tmpfs` or the like: it holds memory, not disk space.
    pub memory: bool,
    pub holders: Vec<Holder>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more_holders: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    pub pid: u32,
    pub start_ticks: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

pub(crate) mod raw_path {
    use std::ffi::OsString;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Text(String),
        Bytes(Vec<u8>),
    }

    pub fn serialize<S: Serializer>(path: &Path, s: S) -> Result<S::Ok, S::Error> {
        match path.to_str() {
            Some(text) => text.serialize(s),
            None => path.as_os_str().as_bytes().serialize(s),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<PathBuf, D::Error> {
        Ok(match Raw::deserialize(d)? {
            Raw::Text(text) => text.into(),
            Raw::Bytes(bytes) => OsString::from_vec(bytes).into(),
        })
    }
}
