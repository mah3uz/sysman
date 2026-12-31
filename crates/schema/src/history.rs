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
