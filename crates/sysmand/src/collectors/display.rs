use anyhow::Result;
use serde_json::Value;

use crate::collector::{Collector, NoOptions};
use crate::sys::Sys;

pub struct Display(Sys);

impl Display {
    pub fn new(_: NoOptions, sys: Sys) -> Self {
        Self(sys)
    }
}

impl Collector for Display {
    fn sample(&mut self) -> Result<Option<Value>> {
        let read = |field| self.0.int_opt(format!("/sys/class/backlight/intel_backlight/{field}"));
        let (Some(actual), Some(max)) = (read("actual_brightness"), read("max_brightness")) else {
            return Ok(None);
        };
        if max <= 0 || !(0..=max).contains(&actual) {
            return Ok(None);
        }
        Ok(Some(serde_json::to_value(schema::display::Display {
            brightness_pct: actual as f64 * 100.0 / max as f64,
        })?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Fixture;

    #[test]
    fn actual_backlight_fraction_requires_valid_limits() {
        let f = Fixture::new();
        let mut display = Display::new(NoOptions {}, f.sys());
        assert!(display.sample().unwrap().is_none());
        let f = f
            .file("sys/class/backlight/intel_backlight/actual_brightness", "33600")
            .file("sys/class/backlight/intel_backlight/max_brightness", "96000");
        assert_eq!(display.sample().unwrap().unwrap()["brightness_pct"], 35.0);
        for max in ["0", "100", "bad"] {
            std::fs::write(f.path().join("sys/class/backlight/intel_backlight/max_brightness"), max).unwrap();
            assert!(display.sample().unwrap().is_none());
        }
    }
}
