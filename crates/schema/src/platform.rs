use serde::{Deserialize, Serialize};

/// What the whole computer draws, from one source; sources are never added together.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Platform {
    pub power_w: f64,
    pub source: Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Sensor,
    Battery,
    Firmware,
}
