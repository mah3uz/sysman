use anyhow::Result;
use serde_json::Value;

use crate::collector::{Collector, NoOptions};
use crate::sys::Sys;

const BACKLIGHT: &str = "/sys/class/backlight";

pub struct Display(Sys);

impl Display {
    pub fn new(_: NoOptions, sys: Sys) -> Self {
        Self(sys)
    }

    /// Lower is better: the kernel's own preference between the ways to drive one panel.
    fn rank(&self, name: &str) -> Option<u8> {
        match self.0.read_opt(format!("{BACKLIGHT}/{name}/type"))?.as_str() {
            "firmware" => Some(0),
            "platform" => Some(1),
            "raw" => {
                let enabled = self.0.read_opt(format!("{BACKLIGHT}/{name}/device/enabled"));
                Some(if enabled.as_deref() == Some("enabled") { 2 } else { 3 })
            }
            _ => None,
        }
    }

    fn external(&self, name: &str) -> bool {
        let connector = std::fs::canonicalize(self.0.path(format!("{BACKLIGHT}/{name}/device")))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        !["eDP", "LVDS", "DSI"]
            .iter()
            .any(|kind| connector.contains(kind) || name.contains(kind))
    }

    fn level(&self, name: &str) -> Option<f64> {
        // `brightness` is cached; `actual_brightness` asks the hardware and can wake a sleeping GPU
        let read = |field: &str| self.0.int_opt(format!("{BACKLIGHT}/{name}/{field}"));
        let (value, max) = (read("brightness")?, read("max_brightness")?);
        if max <= 0 || !(0..=max).contains(&value) {
            return None;
        }
        let off = read("bl_power").is_some_and(|p| p != 0);
        Some(if off { 0.0 } else { value as f64 * 100.0 / max as f64 })
    }
}

impl Collector for Display {
    fn sample(&mut self) -> Result<Option<Value>> {
        let best = self
            .0
            .list(BACKLIGHT)
            .into_iter()
            .filter_map(|name| Some((self.rank(&name)?, self.external(&name), name)))
            .min();
        let Some(brightness_pct) = best.and_then(|(_, _, name)| self.level(&name)) else {
            return Ok(None);
        };
        Ok(Some(serde_json::to_value(schema::display::Display { brightness_pct })?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Fixture, assert_schema};

    fn device(f: Fixture, name: &str, kind: &str, value: &str) -> Fixture {
        let dir = format!("sys/class/backlight/{name}");
        f.file(&format!("{dir}/type"), kind)
            .file(&format!("{dir}/brightness"), value)
            .file(&format!("{dir}/max_brightness"), "200")
    }

    fn connector(f: &Fixture, name: &str, target: &str) {
        let dir = f.path().join("sys/devices").join(target);
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(dir, f.path().join(format!("sys/class/backlight/{name}/device"))).unwrap();
    }

    fn percent(f: &Fixture) -> Option<f64> {
        let v = Display::new(NoOptions {}, f.sys()).sample().unwrap()?;
        assert_schema::<schema::display::Display>(&v);
        v["brightness_pct"].as_f64()
    }

    #[test]
    fn firmware_then_platform_then_raw() {
        // NVIDIA or AMD laptop with an ACPI or EC control beside the GPU's own
        let f = device(Fixture::new(), "amdgpu_bl1", "raw", "20");
        assert_eq!(percent(&f), Some(10.0));
        // Intel Mac
        let f = device(f, "gmux_backlight", "platform", "40");
        assert_eq!(percent(&f), Some(20.0));
        let f = device(f, "nvidia_wmi_ec_backlight", "firmware", "60");
        assert_eq!(percent(&f), Some(30.0));
    }

    #[test]
    fn the_raw_device_of_a_lit_internal_panel_wins() {
        // ARM and hybrid laptops: names say nothing, the connector does
        let f = device(Fixture::new(), "card0-backlight", "raw", "20");
        let f = device(f, "card1-backlight", "raw", "40");
        let f = device(f, "card2-backlight", "raw", "60");
        connector(&f, "card0-backlight", "card0-eDP-9");
        connector(&f, "card1-backlight", "card1-DP-1");
        connector(&f, "card2-backlight", "card2-DSI-1");
        assert_eq!(percent(&f), Some(10.0), "none says enabled: any raw, internal first");
        let f = f.file("sys/devices/card1-DP-1/enabled", "enabled\n");
        assert_eq!(percent(&f), Some(20.0), "an enabled one before a dark internal one");
        let f = f.file("sys/devices/card2-DSI-1/enabled", "enabled\n");
        assert_eq!(percent(&f), Some(30.0), "of the enabled, the internal one");
    }

    #[test]
    fn a_blanked_panel_is_zero_and_bad_limits_are_nothing() {
        let f = device(Fixture::new(), "apple-panel-bl", "platform", "100");
        let f = f.file("sys/class/backlight/apple-panel-bl/actual_brightness", "7");
        assert_eq!(percent(&f), Some(50.0), "the cached value, not the hardware's");
        let f = f.file("sys/class/backlight/apple-panel-bl/bl_power", "4");
        assert_eq!(percent(&f), Some(0.0));
        for max in ["0", "99", "bad"] {
            let f = device(Fixture::new(), "intel_backlight", "raw", "100")
                .file("sys/class/backlight/intel_backlight/max_brightness", max);
            assert_eq!(percent(&f), None, "{max}");
        }
        assert_eq!(percent(&Fixture::new()), None);
    }
}
