use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// What the recorded history takes on the disk, and what bounds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct History {
    pub limit_bytes: u64,
    /// Whether the limit is the user's own rather than worked out from the size of the disk.
    pub limit_set: bool,
    pub used_bytes: u64,
    pub disk_free_bytes: u64,
    /// The disk is nearly full, so only 15-minute averages, events and alerts are recorded.
    pub reduced: bool,
    /// A history from before packed readings is still being converted; the limit waits for that.
    pub converting: bool,
    /// By one of `KINDS`.
    pub kinds: BTreeMap<String, Kept>,
}

pub const KINDS: [&str; 6] = ["points", "minutes", "quarters", "processes", "connections", "events"];

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub bytes: u64,
    pub oldest: Option<i64>,
}

/// Beside `KINDS`, what else a delete can name.
pub const CRASH_LOG: &str = "crash_log";

/// What to delete: some kinds or all, from `from` until before `to`, each open where it is missing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delete {
    pub kinds: Option<Vec<String>>,
    pub from: Option<i64>,
    pub to: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeletionState {
    Deleting,
    /// Everything asked for is deleted; the file is rewritten so that no remains stay in it.
    Rewriting,
    /// As before, but the disk has no room to rewrite the file yet, so remains cannot be ruled out.
    WaitingForRoom,
    Done,
}

/// A delete that was accepted, how far it is and what it did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Deletion {
    pub id: u64,
    pub state: DeletionState,
    pub kinds: Vec<String>,
    pub from: Option<i64>,
    pub to: i64,
    /// By kind, what is really gone: an average goes when any part of its time does.
    pub applied: BTreeMap<String, (Option<i64>, i64)>,
    pub asked: i64,
    /// Rows of the database removed or rewritten; a block of readings is one.
    pub rows: u64,
    pub log_lines: u64,
    pub freed_bytes: u64,
    /// How long nothing could be written while the file was rewritten; samples waited in memory.
    pub pause_ms: u64,
    /// Why it does not go on just now. It is tried again by itself.
    pub error: Option<String>,
}
