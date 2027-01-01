use std::time::Instant;

use anyhow::Result;
use schema::platform::Source;
use serde_json::Value;

use crate::collector::{Collector, NoOptions};
use crate::collectors::power::battery_watts;
use crate::sys::Sys;

const HWMON: &str = "/sys/class/hwmon";
const POWERCAP: &str = "/sys/class/powercap";
const SUPPLIES: &str = "/sys/class/power_supply";

struct Energy {
    id: String,
    uj: u64,
    range: u64,
    time: Instant,
}

impl Energy {
    fn watts(&self, old: &Self) -> Option<f64> {
        if self.id != old.id || self.range != old.range || self.uj > self.range || old.uj > self.range {
            return None;
        }
        let delta = if self.uj >= old.uj {
            self.uj - old.uj
        } else {
            self.range - old.uj + self.uj
        };
        let watts = delta as f64 / 1e6 / self.time.duration_since(old.time).as_secs_f64();
        // Reject stuck counters and reset spikes outside a laptop's plausible range.
        (watts > 0.0 && watts <= 500.0).then_some(watts)
    }
}

pub struct Platform {
    previous: Option<Energy>,
    sys: Sys,
}

impl Platform {
    pub fn new(_: NoOptions, sys: Sys) -> Self {
        Self { sys, previous: None }
    }

    /// Apple's system management controller measures the whole machine.
    fn sensor(&self) -> Option<f64> {
        self.sys.list(HWMON).into_iter().find_map(|h| {
            let dir = format!("{HWMON}/{h}");
            if self.sys.read_opt(format!("{dir}/name"))? != "macsmc_hwmon" {
                return None;
            }
            let file = self.sys.list(&dir).into_iter().find(|f| {
                f.starts_with("power")
                    && f.ends_with("_label")
                    && self.sys.read_opt(format!("{dir}/{f}")).as_deref() == Some("Total System Power")
            })?;
            let input = self
                .sys
                .int_opt(format!("{dir}/{}", file.replace("_label", "_input")))?;
            let watts = input as f64 / 1e6;
            (watts > 0.0 && watts <= 500.0).then_some(watts)
        })
    }

    /// The drain of the system batteries, which is the whole computer only while nothing else supplies it.
    fn battery(&self) -> Option<f64> {
        let mut total = None;
        for name in self.sys.list(SUPPLIES) {
            let text = |k: &str| self.sys.read_opt(format!("{SUPPLIES}/{name}/{k}"));
            // a mouse or headset has a battery and `online` of its own
            if text("scope").as_deref() == Some("Device") {
                continue;
            }
            if text("type").as_deref() != Some("Battery") {
                if text("online").is_some_and(|v| v != "0") {
                    return None;
                }
                continue;
            }
            if text("present").as_deref() == Some("0") {
                continue;
            }
            match text("status").as_deref() {
                // one of two batteries often waits while the other drains
                Some("Discharging") => {
                    *total.get_or_insert(0.0) += battery_watts(&self.sys, &name, Some("Discharging"))?;
                }
                Some("Charging") => return None,
                _ => {}
            }
        }
        total
    }

    /// Intel's platform energy counter, as far as the firmware feeds it.
    fn platform_energy(&self) -> Option<Energy> {
        let id = self.sys.list(POWERCAP).into_iter().find(|id| {
            id.starts_with("intel-rapl:")
                && self.sys.read_opt(format!("{POWERCAP}/{id}/name")).as_deref() == Some("psys")
        })?;
        let read = |field| {
            self.sys
                .read_opt(format!("{POWERCAP}/{id}/{field}"))?
                .parse::<u64>()
                .ok()
        };
        let (uj, range, time) = if let (Some(uj), Some(range)) = (read("energy_uj"), read("max_energy_range_uj")) {
            (uj, range, Instant::now())
        } else {
            let (time, reading) = self.sys.helper().read()?;
            let zone = reading.rapl.get(&id).filter(|z| z.name == "psys")?;
            (zone.energy_uj, zone.max_energy_range_uj, time)
        };
        Some(Energy { id, uj, range, time })
    }

    fn reading(&mut self) -> Option<(f64, Source)> {
        let measured = self
            .sensor()
            .map(|w| (w, Source::Sensor))
            .or_else(|| self.battery().map(|w| (w, Source::Battery)));
        if measured.is_some() {
            // the counter starts anew, or its next figure would span the time on another source
            self.previous = None;
            return measured;
        }
        let current = self.platform_energy();
        let watts = current
            .as_ref()
            .zip(self.previous.as_ref())
            .and_then(|(now, old)| now.watts(old));
        self.previous = current;
        Some((watts?, Source::Firmware))
    }
}

impl Collector for Platform {
    fn sample(&mut self) -> Result<Option<Value>> {
        let Some((power_w, source)) = self.reading() else {
            return Ok(None);
        };
        Ok(Some(serde_json::to_value(schema::platform::Platform {
            power_w,
            source,
        })?))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::testutil::{Fixture, assert_schema};

    const ZONE: &str = "sys/class/powercap/intel-rapl:1";

    fn sample(p: &mut Platform) -> Option<Value> {
        let v = p.sample().unwrap();
        if let Some(v) = &v {
            assert_schema::<schema::platform::Platform>(v);
        }
        v
    }

    fn once(f: &Fixture) -> Option<Value> {
        sample(&mut Platform::new(NoOptions {}, f.sys()))
    }

    fn supply(f: Fixture, name: &str, fields: &[(&str, &str)]) -> Fixture {
        fields
            .iter()
            .fold(f, |f, (k, v)| f.file(&format!("sys/class/power_supply/{name}/{k}"), v))
    }

    fn psys(f: Fixture) -> Fixture {
        f.file(&format!("{ZONE}/name"), "psys")
            .file(&format!("{ZONE}/max_energy_range_uj"), "1000000000")
            .file(&format!("{ZONE}/energy_uj"), "1000000")
    }

    fn unplugged_laptop() -> Fixture {
        let f = supply(Fixture::new(), "AC", &[("type", "Mains"), ("online", "0")]);
        let f = supply(
            f,
            "BAT0",
            &[("type", "Battery"), ("status", "Discharging"), ("power_now", "8000000")],
        );
        supply(
            f,
            "hidpp_battery_0",
            &[
                ("type", "Battery"),
                ("scope", "Device"),
                ("status", "Discharging"),
                ("online", "1"),
            ],
        )
    }

    /// Two readings of the counter, two seconds and 20 J apart.
    fn advance(f: &Fixture, p: &mut Platform) -> Option<Value> {
        p.previous.as_mut()?.time -= Duration::from_secs(2);
        let file = f.path().join(ZONE).join("energy_uj");
        std::fs::write(file, "21000000").unwrap();
        sample(p)
    }

    #[test]
    fn a_computer_with_no_source_says_nothing() {
        assert_eq!(once(&Fixture::new()), None);
        // an AMD desktop: package energy is the processor's alone
        let amd = Fixture::new()
            .file("sys/class/powercap/intel-rapl:0/name", "package-0")
            .file("sys/class/powercap/intel-rapl:0/energy_uj", "5")
            .file("sys/class/hwmon/hwmon0/name", "amdgpu")
            .file("sys/class/hwmon/hwmon0/power1_label", "PPT")
            .file("sys/class/hwmon/hwmon0/power1_input", "30000000");
        let mut p = Platform::new(NoOptions {}, amd.sys());
        assert_eq!((sample(&mut p), sample(&mut p)), (None, None));
    }

    #[test]
    fn apples_total_system_sensor_comes_before_the_battery() {
        let f = unplugged_laptop()
            .file("sys/class/hwmon/hwmon3/name", "macsmc_hwmon")
            .file("sys/class/hwmon/hwmon3/power1_label", "AC Input Power")
            .file("sys/class/hwmon/hwmon3/power1_input", "99000000")
            .file("sys/class/hwmon/hwmon3/power2_label", "Total System Power")
            .file("sys/class/hwmon/hwmon3/power2_input", "12500000");
        assert_eq!(once(&f), Some(json!({"power_w": 12.5, "source": "sensor"})));
    }

    #[test]
    fn an_unplugged_laptop_sums_its_system_batteries() {
        // ARM: no charger entry, current and voltage only; Intel/AMD: two packs, one waiting
        let arm = supply(
            Fixture::new(),
            "battery",
            &[
                ("type", "Battery"),
                ("status", "Discharging"),
                ("current_now", "-500000"),
                ("voltage_now", "8000000"),
            ],
        );
        assert_eq!(once(&arm), Some(json!({"power_w": 4.0, "source": "battery"})));
        let two = supply(
            unplugged_laptop(),
            "BAT1",
            &[("type", "Battery"), ("status", "Discharging"), ("power_now", "2000000")],
        );
        assert_eq!(once(&two), Some(json!({"power_w": 10.0, "source": "battery"})));
        let waiting = supply(two, "BAT1", &[("status", "Not charging"), ("power_now", "0")]);
        let gone = supply(
            waiting,
            "BAT2",
            &[("type", "Battery"), ("present", "0"), ("status", "Discharging")],
        );
        assert_eq!(once(&gone), Some(json!({"power_w": 8.0, "source": "battery"})));
    }

    #[test]
    fn the_battery_says_nothing_when_plugged_in_or_a_reading_is_missing() {
        let plugged = supply(unplugged_laptop(), "AC", &[("online", "1")]);
        assert_eq!(once(&plugged), None);
        let usb = supply(
            unplugged_laptop(),
            "ucsi-source-psy-1",
            &[("type", "USB"), ("online", "1")],
        );
        assert_eq!(
            once(&usb),
            None,
            "USB-C supplies are supplies, and their volts are no draw"
        );
        // one pack unknown: the sum would be short
        let partial = supply(
            unplugged_laptop(),
            "BAT1",
            &[("type", "Battery"), ("status", "Discharging"), ("power_now", "0")],
        );
        assert_eq!(once(&partial), None);
        let charging = supply(
            unplugged_laptop(),
            "BAT1",
            &[("type", "Battery"), ("status", "Charging")],
        );
        assert_eq!(once(&charging), None);
    }

    #[test]
    fn firmware_counter_needs_two_readings_and_starts_anew_after_the_battery() {
        // an NVIDIA laptop: psys beside a charger
        let f = psys(supply(unplugged_laptop(), "AC", &[("online", "1")]));
        let mut p = Platform::new(NoOptions {}, f.sys());
        assert_eq!(sample(&mut p), None);
        let v = advance(&f, &mut p).unwrap();
        assert_eq!(v["source"], "firmware");
        assert!((9.0..=10.0).contains(&v["power_w"].as_f64().unwrap()), "{v}");

        let f = supply(f, "AC", &[("online", "0")]);
        assert_eq!(
            sample(&mut p).unwrap()["source"],
            "battery",
            "the battery wins while unplugged"
        );
        assert!(p.previous.is_none(), "no figure may span the time on the battery");
        let _f = supply(f, "AC", &[("online", "1")]);
        assert_eq!(sample(&mut p), None);
    }

    #[test]
    fn firmware_counter_leaves_gaps_for_bad_readings() {
        let f = psys(Fixture::new());
        let mut p = Platform::new(NoOptions {}, f.sys());
        assert_eq!(sample(&mut p), None);
        std::fs::write(f.path().join(ZONE).join("energy_uj"), "bad").unwrap();
        assert_eq!(sample(&mut p), None);
        std::fs::write(f.path().join(ZONE).join("energy_uj"), "2000000").unwrap();
        assert_eq!(sample(&mut p), None);
        assert!(advance(&f, &mut p).is_some());
    }

    #[test]
    fn psys_watts_validate_wrap_range_time_and_draw() {
        let t = Instant::now();
        let reading = |uj, seconds| Energy {
            id: "intel-rapl:1".into(),
            uj,
            range: 10_000_000_000,
            time: t + Duration::from_secs(seconds),
        };
        let old = reading(9_990_000_000, 0);
        assert_eq!(reading(10_000_000, 2).watts(&old), Some(10.0));
        assert_eq!(reading(10_000_000, 0).watts(&old), None);
        assert_eq!(reading(10_000_000_001, 1).watts(&old), None);
        assert_eq!(reading(0, 1).watts(&reading(5_000_000_000, 0)), None);
        assert_eq!(reading(1, 1).watts(&reading(1, 0)), None);
    }

    #[test]
    fn an_unreadable_counter_is_read_through_the_helper() {
        let f = Fixture::new().file("sys/class/powercap/intel-rapl:3/name", "psys");
        f.fake_helper(|_| {
            json!({"rapl": {"intel-rapl:3": {
                "name": "psys", "energy_uj": 21000000, "max_energy_range_uj": 1000000000
            }}})
        });
        let mut p = Platform::new(NoOptions {}, f.sys());
        p.previous = Some(Energy {
            id: "intel-rapl:3".into(),
            uj: 1000000,
            range: 1000000000,
            time: Instant::now() - Duration::from_secs(2),
        });
        assert_eq!(sample(&mut p).unwrap()["source"], "firmware");
    }
}
