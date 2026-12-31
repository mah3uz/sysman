use serde::{Deserialize, Serialize};

/// Which alerts send no notification any more. Without `entity` it is all of the rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quiet {
    pub rule: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity: Option<String>,
    #[serde(rename = "for")]
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Span {
    Today,
    Good,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unquiet {
    pub id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// `[alerts] mute`, which only the user edits.
    Config,
    User,
}

/// One thing that sends no notification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// What `unquiet` takes; none for one from the config.
    pub id: Option<u64>,
    pub source: Source,
    /// None for one from the config, which holds for every rule about that mount point or device.
    pub rule: Option<String>,
    /// None for all of the rule.
    pub entity: Option<String>,
    pub title: String,
    pub since: Option<i64>,
    /// None for good.
    pub until: Option<i64>,
    /// It also ends when the collector stops, as the drive has no serial number to know it by.
    pub until_restart: bool,
    /// Critical alerts are held back too.
    pub critical: bool,
}

/// Whether crashes of apps are told; `app_crash` in the answer to `quiet_list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppCrash {
    pub state: CrashState,
    /// The other program that tells of crashes, as a person knows it.
    pub by: Option<String>,
    /// How that is known, or why crashes cannot be seen.
    pub why: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrashState {
    Told,
    /// `by` tells already.
    Quiet,
    /// Switched off, by itself or with all alerts.
    Off,
    /// The system does not log crashes where sysman reads them.
    Unseen,
}
