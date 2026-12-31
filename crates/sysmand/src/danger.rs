use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

const CALM_S: f64 = 30.0;
const HOLD_S: f64 = 120.0;

#[derive(Default)]
pub struct Danger {
    limits: Value,
    /// Sensors read inside their limits at least once.
    trusted: BTreeSet<String>,
    verdicts: BTreeMap<&'static str, bool>,
    counts: BTreeMap<&'static str, u64>,
    failing: BTreeSet<String>,
    cpu_pct: Option<f64>,
    last: Option<f64>,
    every: f64,
    seen: f64,
    synced: f64,
}

impl Danger {
    pub fn set_meta(&mut self, meta: &Value) {
        self.limits = meta["modules"]["hwmon"]["info"]["limits"].clone();
    }

    /// The seconds between samples, so that a slow pace is not taken for a sleep.
    pub fn expect(&mut self, every: u64) {
        self.every = every as f64;
    }

    /// Danger now or lately.
    pub fn near(&self) -> bool {
        self.last.is_none_or(|t| t - self.seen <= HOLD_S)
    }

    /// Whether this sample is to be on disk before the next: danger now or lately, or 30 s since the last time.
    pub fn must_sync(&mut self, sample: &Value, kernel_error: bool) -> bool {
        let Some(t) = sample["t"].as_f64() else {
            return true;
        };
        // a start, a wake-up or a clock step: what came before says nothing about now
        let away = CALM_S.max(self.every * 1.5);
        let resumed = self.last.replace(t).is_none_or(|last| t < last || t - last > away);
        if self.dangerous(sample) || kernel_error || resumed {
            self.seen = t;
        }
        // samples are not taken exactly on their second
        let due = resumed || t - self.synced > CALM_S - 0.5;
        let sync = due || t - self.seen <= HOLD_S;
        if sync {
            self.synced = t;
        }
        sync
    }

    fn dangerous(&mut self, s: &Value) -> bool {
        let happened = [
            self.failed(s),
            self.rose("oom", s.pointer("/memory/oom_kills_total").and_then(Value::as_u64)),
            s["storage"].is_object() && self.drives(&s["storage"]),
        ];
        if s["errors"].get("cpu").is_some() {
            self.verdicts.remove("cpu");
        }
        if s["cpu"].is_object() {
            let bad = self.cpu(&s["cpu"]);
            self.verdicts.insert("cpu", bad);
        }
        if let Some(chips) = s["hwmon"].as_object() {
            let bad = self.sensors(chips);
            self.verdicts.insert("hwmon", bad);
        }
        let judges = [
            ("gpu", gpu as fn(&Value) -> bool),
            ("memory", memory),
            ("power", battery),
            ("pressure", stalled),
        ];
        for (module, judge) in judges {
            if s[module].is_object() {
                self.verdicts.insert(module, judge(&s[module]));
            }
        }
        // without processor readings nothing tells calm from danger
        let blind = !self.verdicts.contains_key("cpu");
        blind || happened.contains(&true) || self.verdicts.values().any(|bad| *bad)
    }

    fn cpu(&mut self, cpu: &Value) -> bool {
        let temp = cpu["temp_c"].as_f64();
        let Some(pct) = cpu["total_pct"].as_f64() else {
            return true;
        };
        let before = self.cpu_pct.replace(pct).unwrap_or(pct);
        // without a temperature, load is the only sign of heat
        let busy = if temp.is_some() { 80.0 } else { 50.0 };
        pct >= busy || pct - before >= 50.0 || hot(temp)
    }

    fn sensors(&mut self, chips: &Map<String, Value>) -> bool {
        let mut bad = false;
        for (chip, kinds) in chips {
            for kind in ["temp", "in"] {
                for (label, value) in kinds[kind].as_object().into_iter().flatten() {
                    let limits = &self.limits[chip][kind][label];
                    let Some(value) = value.as_f64().filter(|_| limits.is_object()) else {
                        continue;
                    };
                    let id = format!("{chip}/{kind}/{label}");
                    if !beyond(kind, value, limits) {
                        self.trusted.insert(id);
                    } else if self.trusted.contains(&id) {
                        // one beyond its limits from the start has limits the board never set
                        bad = true;
                    }
                }
            }
        }
        bad
    }

    fn failed(&mut self, s: &Value) -> bool {
        let keys = |v: &Value, of: &str| -> Vec<String> {
            let names = v.as_object().into_iter().flatten();
            names.map(|(k, _)| format!("{of}{k}")).collect()
        };
        let mut new = false;
        for name in keys(&s["errors"], "") {
            new |= self.failing.insert(name);
        }
        for name in s.as_object().into_iter().flatten().map(|(k, _)| k) {
            self.failing.remove(name);
        }
        if s["gpu"].is_object() {
            let now = keys(&s["gpu"]["backend_errors"], "gpu/");
            self.failing.retain(|f| !f.starts_with("gpu/") || now.contains(f));
            for name in now {
                new |= self.failing.insert(name);
            }
        }
        new
    }

    fn drives(&mut self, storage: &Value) -> bool {
        let mut errors = 0;
        for smart in storage["smart"].as_object().into_iter().flatten().map(|(_, v)| v) {
            errors += smart["media_errors"].as_u64().unwrap_or(0);
            errors += smart["warnings"].as_array().map_or(0, Vec::len) as u64;
            errors += u64::from(smart["passed"] == false);
        }
        for fs in storage["btrfs"].as_object().into_iter().flatten().map(|(_, v)| v) {
            for device in fs["device_errors"].as_object().into_iter().flatten().map(|(_, v)| v) {
                let counters = device.as_object().into_iter().flatten();
                errors += counters.filter_map(|(_, v)| v.as_u64()).sum::<u64>();
            }
        }
        let devices = storage["devices"].as_object();
        let present = devices.map_or(0, Map::len) as u64;
        let dead = devices
            .into_iter()
            .flatten()
            .filter(|(_, d)| d["state"] == "dead")
            .count() as u64;
        let gone = self.counts.get("drives").is_some_and(|before| present < *before);
        self.counts.insert("drives", present);
        self.rose("drive errors", Some(errors + dead)) || gone
    }

    fn rose(&mut self, what: &'static str, now: Option<u64>) -> bool {
        now.is_some_and(|now| self.counts.insert(what, now).is_some_and(|before| now > before))
    }
}

fn hot(temp_c: Option<f64>) -> bool {
    temp_c.is_some_and(|t| t >= 85.0)
}

fn beyond(kind: &str, value: f64, limits: &Value) -> bool {
    // an unset limit reads 0, -273 or 65261
    let sane = |v: &f64| *v > 0.0 && (kind != "temp" || *v < 150.0);
    let limit = |name: &str| limits[name].as_f64().filter(sane);
    let over = |l: Option<f64>| l.is_some_and(|l| value >= l);
    if kind == "temp" {
        return over(limit("max")) || over(limit("crit").map(|c| c - 10.0));
    }
    let under = |l: Option<f64>| l.is_some_and(|l| value <= l);
    over(limit("max")) || over(limit("crit")) || under(limit("min")) || under(limit("lcrit"))
}

fn gpu(gpu: &Value) -> bool {
    gpu["devices"].as_object().into_iter().flatten().any(|(_, d)| {
        let temp = d["temp_c"].as_f64();
        let share = d["power_w"]
            .as_f64()
            .zip(d["power_limit_w"].as_f64().filter(|l| *l > 0.0))
            .map(|(w, limit)| w / limit);
        let slowed = d["throttle_reasons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .any(|r| ["therm", "brake", "prochot"].iter().any(|w| r.contains(w)));
        // utilisation is of the current clock, so it only stands in where nothing better is read
        let busy = share.is_none() && temp.is_none() && d["util_pct"].as_f64().is_some_and(|u| u >= 90.0);
        hot(temp) || share.is_some_and(|s| s >= 0.6) || slowed || busy
    })
}

fn memory(m: &Value) -> bool {
    let read = |k: &str| m[k].as_f64();
    let (Some(total), Some(available)) = (read("total_bytes"), read("available_bytes")) else {
        return false;
    };
    let swap = read("swap_total_bytes").unwrap_or(0.0);
    let swap_free = read("swap_free_bytes").unwrap_or(0.0);
    available < total * 0.1 && (swap == 0.0 || swap_free < swap * 0.25)
}

fn stalled(p: &Value) -> bool {
    let full = |what: &str| p[what]["full"]["avg10"].as_f64().unwrap_or(0.0);
    full("memory") >= 10.0 || full("io") >= 60.0
}

fn battery(supplies: &Value) -> bool {
    supplies.as_object().into_iter().flatten().any(|(_, s)| {
        let system = ["Battery", "UPS"].iter().any(|k| s["type"] == *k) && s["scope"] != "Device";
        let low = s["capacity"].as_i64().is_some_and(|c| c <= 10) || s["capacity_level"] == "Critical";
        system && s["status"] == "Discharging" && low
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn calm(t: i64) -> Value {
        json!({
            "t": t as f64 + 0.01,
            "cpu": {"total_pct": 5.0, "temp_c": 45.0},
            "gpu": {"devices": {"0": {"temp_c": 40.0, "util_pct": 99.0, "power_w": 20.0, "power_limit_w": 300.0}}},
            "hwmon": {
                "nct6799/x": {"in": {"in1": 12.0, "in2": 3.3}, "temp": {"AUX": 127.0}},
                "nvme/nvme0": {"temp": {"Composite": 40.0}}
            },
            "memory": {
                "total_bytes": 8000, "available_bytes": 5000, "swap_total_bytes": 4000, "swap_free_bytes": 100,
                "oom_kills_total": 3
            },
            "power": {
                "BAT0": {"type": "Battery", "status": "Discharging", "capacity": 60},
                "hidpp_battery_0": {"type": "Battery", "scope": "Device", "status": "Discharging", "capacity": 3}
            },
            "pressure": {"memory": {"full": {"avg10": 0.5}}, "io": {"full": {"avg10": 20.0}}},
            "storage": {
                "devices": {"nvme0n1": {"state": "live"}, "sda": {"state": "running"}},
                "smart": {"nvme0n1": {"passed": false, "media_errors": 7, "warnings": ["spare"]}},
                "btrfs": {"u": {"device_errors": {"1": {"missing": 0, "write_errs": 2}}}}
            }
        })
    }

    fn with(t: i64, path: &str, value: Value) -> Value {
        let mut s = calm(t);
        *s.pointer_mut(path).unwrap_or_else(|| panic!("no {path}")) = value;
        s
    }

    fn without(t: i64, module: &str) -> Value {
        let mut s = calm(t);
        s.as_object_mut().unwrap().remove(module);
        s
    }

    fn settled() -> Danger {
        let mut d = Danger::default();
        d.set_meta(&json!({"modules": {"hwmon": {"info": {"limits": {
            "nct6799/x": {
                "in": {"in1": {"min": 11.4, "max": 12.6}, "in2": {"min": 0.0, "max": 0.0}},
                "temp": {"AUX": {"max": 80.0}}
            },
            "nvme/nvme0": {"temp": {"Composite": {"max": 81.8, "crit": 84.8, "min": -273.1}}}
        }}}}}));
        for t in (0..=1000).step_by(2) {
            d.must_sync(&calm(t), false);
        }
        d.synced = 1000.0;
        d
    }

    #[test]
    fn a_calm_machine_loses_at_most_thirty_seconds_in_a_power_cut() {
        for interval in [1, 2, 5, 7, 10, 60] {
            let mut d = Danger::default();
            let mut synced = 0;
            for t in (0..3600).step_by(interval) {
                if d.must_sync(&calm(t), false) {
                    synced = t;
                }
                assert!(
                    t - synced <= 30,
                    "every {interval} s: at {t} the newest on disk is {synced}"
                );
            }
        }
        let mut d = settled();
        let forced = (1002..1602)
            .step_by(2)
            .filter(|t| d.must_sync(&calm(*t), false))
            .count();
        assert_eq!(
            forced, 20,
            "and a forced write is what wears the disk, so no more than that"
        );
    }

    #[test]
    fn each_sign_of_danger_forces_its_own_sample_and_the_two_minutes_after() {
        let signs = [
            ("a busy processor", with(1002, "/cpu/total_pct", json!(80.0))),
            ("a load jump", with(1002, "/cpu/total_pct", json!(56.0))),
            ("a hot processor", with(1002, "/cpu/temp_c", json!(85.0))),
            ("a hot graphics card", with(1002, "/gpu/devices/0/temp_c", json!(85.0))),
            (
                "a graphics card near its power limit",
                with(1002, "/gpu/devices/0/power_w", json!(180.0)),
            ),
            (
                "a drive near its own limit",
                with(1002, "/hwmon/nvme~1nvme0/temp/Composite", json!(75.0)),
            ),
            ("a sagging rail", with(1002, "/hwmon/nct6799~1x/in/in1", json!(11.3))),
            ("little memory", with(1002, "/memory/available_bytes", json!(700))),
            (
                "a process killed for memory",
                with(1002, "/memory/oom_kills_total", json!(4)),
            ),
            ("a memory stall", with(1002, "/pressure/memory/full/avg10", json!(10.0))),
            ("a disk stall", with(1002, "/pressure/io/full/avg10", json!(60.0))),
            ("an almost empty battery", with(1002, "/power/BAT0/capacity", json!(10))),
            (
                "a new media error",
                with(1002, "/storage/smart/nvme0n1/media_errors", json!(8)),
            ),
            (
                "a new btrfs error",
                with(1002, "/storage/btrfs/u/device_errors/1/write_errs", json!(3)),
            ),
            (
                "a dead controller",
                with(1002, "/storage/devices/nvme0n1/state", json!("dead")),
            ),
            (
                "a drive that is gone",
                with(1002, "/storage/devices", json!({"sda": {"state": "running"}})),
            ),
        ];
        for (what, sample) in signs {
            assert!(!settled().must_sync(&calm(1002), false), "calm before");
            let mut d = settled();
            assert!(
                d.must_sync(&sample, false),
                "{what}: it may be the last reading there is"
            );
            for t in (1004..=1122).step_by(2) {
                assert!(d.must_sync(&calm(t), false), "{what}: the end can follow it, at {t}");
            }
            assert!(!d.must_sync(&calm(1124), false), "{what}: calm again");
        }
    }

    #[test]
    fn a_gpu_or_collector_that_stops_answering_forces_once_not_for_as_long_as_it_stays_silent() {
        let mut lost = calm(1002);
        lost["gpu"]["backend_errors"] = json!({"0": "timeout"});
        let mut failed = without(1002, "gpu");
        failed["errors"] = json!({"gpu": "timeout: no reply within 1.5 s"});
        for sample in [lost, failed] {
            let mut d = settled();
            let mut forced = Vec::new();
            for t in (1002..1402).step_by(2) {
                let mut s = sample.clone();
                s["t"] = json!(t);
                if d.must_sync(&s, false) {
                    forced.push(t);
                }
            }
            assert_eq!(
                forced[..60],
                (1002..1122).step_by(2).collect::<Vec<_>>(),
                "a hang often ends in a reset"
            );
            assert!(forced.len() < 75, "a driver that never answers must not force for ever");
        }
        let mut d = settled();
        assert!(
            d.must_sync(&calm(1002), true),
            "a kernel error may come just before the end"
        );
    }

    #[test]
    fn a_machine_with_few_sensors_is_judged_by_its_load() {
        let bare = |t: i64, pct: f64| json!({"t": t, "cpu": {"total_pct": pct}});
        let mut d = Danger::default();
        for t in (0..300).step_by(2) {
            d.must_sync(&bare(t, 40.0), false);
        }
        d.synced = 298.0;
        assert!(!d.must_sync(&bare(300, 40.0), false));
        assert!(d.must_sync(&bare(302, 50.0), false), "nothing would show it is hot");
        assert!(!settled().must_sync(&with(1002, "/cpu/total_pct", json!(54.0)), false));
    }

    #[test]
    fn a_machine_whose_processor_cannot_be_read_is_never_called_calm() {
        let mut d = Danger::default();
        for t in (0..600).step_by(2) {
            assert!(d.must_sync(&without(t, "cpu"), false), "the module can be off, at {t}");
        }
        let mut d = settled();
        let mut s = without(1002, "cpu");
        s["errors"] = json!({"cpu": "timeout"});
        for t in (1002..1602).step_by(2) {
            s["t"] = json!(t);
            assert!(d.must_sync(&s, false), "or stop answering, at {t}");
        }
    }

    #[test]
    fn a_start_a_wake_up_and_a_clock_step_are_forced() {
        assert!(
            Danger::default().must_sync(&calm(1000), false),
            "a machine that keeps crashing at boot"
        );
        for t in [4000, 400] {
            let mut d = settled();
            assert!(d.must_sync(&calm(t), false), "{t}");
            assert!(d.must_sync(&calm(t + 2), false), "a wake-up is when drivers fail");
            for t in (t + 4..t + 300).step_by(2) {
                d.must_sync(&calm(t), false);
            }
            let forced = (t + 300..t + 360).step_by(2).filter(|t| d.must_sync(&calm(*t), false));
            assert!(
                forced.count() <= 2,
                "a clock set back by hours must not force until it catches up"
            );
        }
    }

    #[test]
    fn a_slow_pace_is_not_taken_for_waking_up_again_and_again() {
        for every in [5, 60] {
            let mut d = settled();
            d.expect(every);
            for t in (1000 + every as i64..3000).step_by(every as usize) {
                d.must_sync(&calm(t), false);
                assert!(!d.near(), "every {every} s, at {t}");
            }
            d.must_sync(&calm(4000), false);
            assert!(d.near(), "a sleep still is one");
        }
    }

    #[test]
    fn danger_stays_near_for_two_minutes_and_a_start_counts() {
        assert!(Danger::default().near());
        let mut d = settled();
        assert!(!d.near());
        d.must_sync(&with(1002, "/cpu/temp_c", json!(95.0)), false);
        assert!(d.near());
        for t in (1004..=1130).step_by(2) {
            d.must_sync(&calm(t), false);
            assert_eq!(d.near(), t <= 1122, "{t}");
        }
        d.must_sync(&calm(1132), true);
        assert!(d.near(), "an error of the kernel");
    }
}
