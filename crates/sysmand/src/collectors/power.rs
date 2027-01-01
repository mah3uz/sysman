use std::time::Instant;

use anyhow::Result;
use schema::power::Supply;
use serde_json::Value;

use crate::collector::{Collector, NoOptions};
use crate::sys::Sys;

const POWERCAP: &str = "/sys/class/powercap";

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

pub struct Power {
    previous: Option<Energy>,
    sys: Sys,
}

impl Power {
    pub fn new(_: NoOptions, sys: Sys) -> Result<Self> {
        Ok(Self { sys, previous: None })
    }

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

    fn supply(&self, name: &str) -> Supply {
        let text = |k: &str| self.sys.read_opt(format!("/sys/class/power_supply/{name}/{k}"));
        let int = |k: &str| text(k).and_then(|v| v.parse::<i64>().ok());
        let micro = |k: &str| int(k).map(|v| v as f64 / 1_000_000.0);
        let kind = text("type");
        let voltage_v = micro("voltage_now");
        let power_w = micro("power_now").or_else(|| {
            if kind.as_deref() != Some("Battery") {
                return None;
            }
            Some(micro("current_now")?.abs() * voltage_v.filter(|v| *v > 0.0)?)
        });
        Supply {
            kind,
            status: text("status"),
            model_name: text("model_name"),
            manufacturer: text("manufacturer"),
            capacity_level: text("capacity_level"),
            scope: text("scope"),
            capacity: int("capacity"),
            online: int("online"),
            cycle_count: int("cycle_count"),
            energy_wh: micro("energy_now"),
            energy_full_wh: micro("energy_full"),
            energy_full_design_wh: micro("energy_full_design"),
            charge_full_ah: micro("charge_full"),
            charge_full_design_ah: micro("charge_full_design"),
            power_w,
            voltage_v,
        }
    }
}

impl Collector for Power {
    fn sample(&mut self) -> Result<Option<Value>> {
        let supplies = self
            .sys
            .list("/sys/class/power_supply")
            .into_iter()
            .map(|name| {
                let supply = self.supply(&name);
                (name, supply)
            })
            .collect();
        let current = self.platform_energy();
        let platform_w = current
            .as_ref()
            .zip(self.previous.as_ref())
            .and_then(|(now, old)| now.watts(old));
        self.previous = current;
        Ok(Some(serde_json::to_value(schema::power::PowerSample {
            supplies,
            platform_w,
        })?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Fixture, assert_schema};

    const BASE: &str = "sys/class/power_supply";

    #[test]
    fn direct_psys_requires_two_good_readings_after_a_gap() {
        let dir = "sys/class/powercap/intel-rapl:2";
        let f = Fixture::new()
            .file(&format!("{dir}/name"), "psys")
            .file(&format!("{dir}/max_energy_range_uj"), "1000000000")
            .file(&format!("{dir}/energy_uj"), "1000000");
        let mut p = Power::new(NoOptions {}, f.sys()).unwrap();
        assert!(p.sample().unwrap().unwrap().get("platform_w").is_none());
        let file = f.path().join(dir).join("energy_uj");
        std::fs::write(&file, "bad").unwrap();
        assert!(p.sample().unwrap().unwrap().get("platform_w").is_none());
        std::fs::write(&file, "2000000").unwrap();
        assert!(p.sample().unwrap().unwrap().get("platform_w").is_none());
        p.previous.as_mut().unwrap().time -= std::time::Duration::from_secs(2);
        std::fs::write(file, "22000000").unwrap();
        let v = p.sample().unwrap().unwrap();
        assert!((0.0..=10.0).contains(&v["platform_w"].as_f64().unwrap()));
    }

    #[test]
    fn battery_watts_prefer_native_and_use_current_magnitude_as_fallback() {
        let f = laptop()
            .file(&format!("{BASE}/BAT0/current_now"), "1000000")
            .file(&format!("{BASE}/BAT1/type"), "Battery")
            .file(&format!("{BASE}/BAT1/current_now"), "-750000")
            .file(&format!("{BASE}/BAT1/voltage_now"), "14000000")
            .file(&format!("{BASE}/BAT2/type"), "Battery")
            .file(&format!("{BASE}/BAT2/current_now"), "750000");
        let v = sample(&f);
        assert_eq!(v["BAT0"]["power_w"], 8.5);
        assert_eq!(v["BAT1"]["power_w"], 10.5);
        assert!(v["BAT2"].get("power_w").is_none());
    }

    #[test]
    fn psys_watts_validate_wrap_range_time_and_draw() {
        let t = Instant::now();
        let reading = |uj, seconds| Energy {
            id: "intel-rapl:1".into(),
            uj,
            range: 10_000_000_000,
            time: t + std::time::Duration::from_secs(seconds),
        };
        let old = reading(9_990_000_000, 0);
        assert_eq!(reading(10_000_000, 2).watts(&old), Some(10.0));
        assert_eq!(reading(10_000_000, 0).watts(&old), None);
        assert_eq!(reading(10_000_000_001, 1).watts(&old), None);
        assert_eq!(reading(0, 1).watts(&reading(5_000_000_000, 0)), None);
        assert_eq!(reading(1, 1).watts(&reading(1, 0)), None);
    }

    #[test]
    fn platform_uses_named_zone_and_helper_when_counter_unreadable() {
        let f = laptop()
            .file("sys/class/powercap/intel-rapl:0/name", "package-0")
            .file("sys/class/powercap/intel-rapl:3/name", "psys");
        let mut p = Power::new(NoOptions {}, f.sys()).unwrap();
        assert!(p.sample().unwrap().unwrap().get("platform_w").is_none());
        f.fake_helper(|_| {
            serde_json::json!({"rapl": {"intel-rapl:3": {
                "name": "psys", "energy_uj": 21000000, "max_energy_range_uj": 1000000000
            }}})
        });
        p.previous = Some(Energy {
            id: "intel-rapl:3".into(),
            uj: 1000000,
            range: 1000000000,
            time: Instant::now() - std::time::Duration::from_secs(2),
        });
        let v = p.sample().unwrap().unwrap();
        assert_schema::<schema::power::PowerSample>(&v);
        assert!((0.0..=10.0).contains(&v["platform_w"].as_f64().unwrap()));
        assert_eq!(v["BAT0"]["power_w"], 8.5);
    }

    fn laptop() -> Fixture {
        Fixture::new()
            .file(&format!("{BASE}/BAT0/type"), "Battery\n")
            .file(&format!("{BASE}/BAT0/status"), "Discharging\n")
            .file(&format!("{BASE}/BAT0/model_name"), "DELL 8N0YK \n")
            .file(&format!("{BASE}/BAT0/manufacturer"), "SMP\n")
            .file(&format!("{BASE}/BAT0/capacity_level"), "Normal\n")
            .file(&format!("{BASE}/BAT0/capacity"), "79\n")
            .file(&format!("{BASE}/BAT0/cycle_count"), "213\n")
            .file(&format!("{BASE}/BAT0/energy_now"), "41230000\n")
            .file(&format!("{BASE}/BAT0/energy_full"), "52000000\n")
            .file(&format!("{BASE}/BAT0/energy_full_design"), "57000000\n")
            .file(&format!("{BASE}/BAT0/power_now"), "8500000\n")
            .file(&format!("{BASE}/BAT0/voltage_now"), "12100000\n")
            .file(&format!("{BASE}/AC/type"), "Mains\n")
            .file(&format!("{BASE}/AC/online"), "0\n")
            .file(&format!("{BASE}/hidpp_battery_0/type"), "Battery\n")
            .file(&format!("{BASE}/hidpp_battery_0/status"), "Discharging\n")
            .file(
                &format!("{BASE}/hidpp_battery_0/model_name"),
                "Wireless Mouse MX Master 3\n",
            )
            .file(&format!("{BASE}/hidpp_battery_0/manufacturer"), "Logitech\n")
            .file(&format!("{BASE}/hidpp_battery_0/capacity_level"), "Full\n")
            .file(&format!("{BASE}/hidpp_battery_0/online"), "1\n")
            .file(&format!("{BASE}/hidpp_battery_0/scope"), "Device\n")
            .file(&format!("{BASE}/hidpp_battery_0/serial_number"), "46-59-53-80\n")
    }

    fn sample(f: &Fixture) -> Value {
        let v = Power::new(NoOptions {}, f.sys()).unwrap().sample().unwrap().unwrap();
        assert_schema::<schema::power::PowerSample>(&v);
        v
    }

    #[test]
    fn supplies_are_keyed_by_sysfs_name() {
        let v = sample(&laptop());
        assert_eq!(
            v.as_object().unwrap().keys().collect::<Vec<_>>(),
            ["AC", "BAT0", "hidpp_battery_0"]
        );
    }

    #[test]
    fn peripheral_battery_keeps_scope_device_and_system_battery_has_none() {
        // without scope, a mouse at 40% is indistinguishable from the laptop battery
        let v = sample(&laptop());
        assert_eq!(v["hidpp_battery_0"]["scope"], "Device");
        assert!(v["BAT0"].get("scope").is_none());
    }

    #[test]
    fn laptop_battery_fields_and_unit_conversions() {
        let b = &sample(&laptop())["BAT0"];
        assert_eq!(b["type"], "Battery");
        assert_eq!(b["status"], "Discharging");
        assert_eq!(b["model_name"], "DELL 8N0YK");
        assert_eq!(b["capacity"], 79);
        assert_eq!(b["cycle_count"], 213);
        assert_eq!(b["energy_wh"], 41.23);
        assert_eq!(b["energy_full_wh"], 52.0);
        assert_eq!(b["power_w"], 8.5);
        assert_eq!(b["voltage_v"], 12.1);
    }

    #[test]
    fn design_capacity_is_collected_so_health_can_be_computed() {
        let b = &sample(&laptop())["BAT0"];
        assert_eq!(b["energy_full_design_wh"], 57.0);
        let health = b["energy_full_wh"].as_f64().unwrap() / b["energy_full_design_wh"].as_f64().unwrap();
        assert!((health - 0.912).abs() < 1e-3);
    }

    #[test]
    fn a_pack_reporting_charge_gives_the_charge_pair_in_amp_hours() {
        // a pack exposing only charge_* would otherwise have no health at all
        let f = Fixture::new()
            .file(&format!("{BASE}/BAT1/type"), "Battery\n")
            .file(&format!("{BASE}/BAT1/charge_full"), "4800000\n")
            .file(&format!("{BASE}/BAT1/charge_full_design"), "5544000\n");
        let b = &sample(&f)["BAT1"];
        assert_eq!(b["charge_full_ah"], 4.8);
        assert_eq!(b["charge_full_design_ah"], 5.544);
        assert!(b.get("energy_full_design_wh").is_none());
    }

    #[test]
    fn fields_a_supply_does_not_expose_are_absent_not_zero() {
        // an AC adapter has no capacity; a 0 would read as an empty battery
        let v = sample(&laptop());
        assert_eq!(v["AC"], serde_json::json!({"type": "Mains", "online": 0}));
        assert!(v["hidpp_battery_0"].get("capacity").is_none());
    }

    #[test]
    fn machine_without_supplies_gives_an_empty_map() {
        assert_eq!(sample(&Fixture::new()), serde_json::json!({}));
    }
}
