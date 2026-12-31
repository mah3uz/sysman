use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Exec {
    pub t: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_end: Option<f64>,
    pub pid: u32,
    pub ppid: u32,
    pub uid: u32,
    pub comm: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cmdline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
}

/// How the recording of every program that starts is going, and what is stored of it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    pub state: ActivityState,
    /// Why nothing is recorded just now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// When the recording that runs now began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ActivityMode>,
    pub command_lines: bool,
    /// Since `since`.
    pub lost: Lost,
    /// Each program that started, in `execs`.
    pub programs: Rows,
    /// How often each started in an hour, in `exec_hourly`.
    pub hours: Rows,
    pub max_bytes: u64,
    /// Times, from until before, of which only the hourly counts are known because too many programs started.
    pub counts_only: Vec<(i64, i64)>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityState {
    #[default]
    Off,
    Starting,
    On,
    /// The disk is nearly full.
    Paused,
    /// This system does not report programs starting.
    Unsupported,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityMode {
    Full,
    Counts,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Lost {
    /// Starts and ends the kernel could not deliver.
    pub events: u64,
    /// Records that could not be written, as the disk or the queue before it was too slow.
    pub records: u64,
    /// Starts that are recorded without a name, as the program had ended before it could be read.
    pub nameless: u64,
    /// Starts of other users' programs that this system hides, so without a name too.
    pub hidden: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Rows {
    pub rows: u64,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oldest: Option<i64>,
}
