use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// `chip` (`name/device`) → kind → label → value; `null` when the sensor could not be read.
pub type Hwmon = BTreeMap<String, BTreeMap<String, BTreeMap<String, Option<f64>>>>;

/// chip → kind → label → `min` | `max` | `crit` | `lcrit` → value
pub type Limits = BTreeMap<String, BTreeMap<String, BTreeMap<String, BTreeMap<String, f64>>>>;

/// chip → kind → label → the label the user gave the sensor in config.
pub type Labels = BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>;

/// chip → kind → label → the scaling config applies to its values and limits.
pub type Scaled = BTreeMap<String, BTreeMap<String, BTreeMap<String, Scale>>>;

/// Reported value = reading × `multiply` + `offset`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Scale {
    pub multiply: f64,
    pub offset: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HwmonMeta {
    pub units: BTreeMap<String, String>,
    pub note: String,
    pub limits: Limits,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: Labels,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scaled: Scaled,
}

impl HwmonMeta {
    /// The user's label for a sensor, else its own label, which stays its key in samples and history.
    pub fn label<'a>(&'a self, chip: &str, kind: &str, label: &'a str) -> &'a str {
        self.labels
            .get(chip)
            .and_then(|k| k.get(kind)?.get(label))
            .map_or(label, String::as_str)
    }
}
