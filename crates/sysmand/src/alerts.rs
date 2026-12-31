//! Decides from sample records when something needs the user's attention. It does no I/O; time is the record's `t`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use serde_json::Value;
use sysman_config::modules::hwmon;

use crate::config::{Alerts as Rules, Config, Rule};
use crate::quiet::Quiet;

const GIB: u64 = 1 << 30;
const REFIRE_QUIET_S: f64 = 3600.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Normal,
    Critical,
}

/// What is recorded about an alert, and what `new` takes back for the ones still open.
#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    pub rule: String,
    pub entity: String,
    pub severity: Severity,
    pub value: f64,
    pub threshold: f64,
    pub start: f64,
    pub ended: Option<f64>,
    /// Its latest change was held back by the quiet list.
    pub quiet: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub alert: Alert,
    pub notify: bool,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Fired(Notice),
    Escalated(Notice),
    Ended(Alert),
    /// A counter value to persist.
    Counter {
        key: String,
        value: u64,
    },
    /// The clock was set back and the quiet list follows it.
    Rewound,
}

/// (rule, entity)
type Key = (String, String);

#[derive(Default)]
struct State {
    pending: Option<f64>,
    firing: Option<Alert>,
    clearing: Option<f64>,
    read: Option<f64>,
    gap_s: f64,
}

struct Reading {
    bad: bool,
    /// Not `!bad`: the gap between the two is the hysteresis.
    cleared: bool,
    severity: Severity,
    value: f64,
    threshold: f64,
    fire_s: f64,
    clear_s: f64,
    gap_s: f64,
}

struct Drive {
    serial: Option<String>,
    model: Option<String>,
}

#[derive(Clone, Copy)]
struct Ram {
    total: u64,
    available: u64,
    swap_total: u64,
    swap_free: u64,
}

pub struct Alerts {
    rules: Rules,
    quiet: Arc<Quiet>,
    last_t: Option<f64>,
    chip_intervals: BTreeMap<String, u64>,
    intervals: BTreeMap<String, u64>,
    /// The seconds between samples, when no module can be read more often.
    every: u64,
    /// Keyed by block device name.
    drives: BTreeMap<String, Drive>,
    /// `max` of each temperature sensor on a drive chip; `None` until a meta record has hwmon info.
    limits: Option<BTreeMap<String, BTreeMap<String, f64>>>,
    states: BTreeMap<Key, State>,
    ended_at: BTreeMap<Key, f64>,
    counters: HashMap<String, u64>,
    /// Open alerts no reading can ever close.
    orphans: Vec<Alert>,
    psi: Option<(f64, f64)>,
    ram: Option<(f64, Ram)>,
    hwmon_read: Option<f64>,
    /// Custom rules whose series has not been seen, and when the wait began.
    unseen: BTreeSet<String>,
    unseen_since: Option<f64>,
}

impl Alerts {
    pub fn new(config: &Config, open_alerts: Vec<Alert>, counters: HashMap<String, u64>, quiet: Arc<Quiet>) -> Self {
        let chip_intervals = config
            .modules
            .get("hwmon")
            .and_then(|m| m.options.clone().try_into::<hwmon::Options>().ok())
            .unwrap_or_default()
            .chip_intervals;
        let rules = config.alerts.clone();
        let mut states = BTreeMap::new();
        let mut orphans = Vec::new();
        for alert in open_alerts {
            // "dev:" marks a drive without a serial, whose state does not outlive the daemon
            let drive = !alert.entity.starts_with("dev:");
            let wanted = rules.enabled
                && match alert.rule.as_str() {
                    "disk_space" => rules.disk_space,
                    "memory" => rules.memory,
                    "drive_health" => rules.drive_health && drive,
                    "drive_temp" => rules.drive_temp && drive,
                    rule => rule
                        .strip_prefix("custom.")
                        .and_then(|name| rules.custom.get(name))
                        .is_some_and(|c| c.series == alert.entity),
                };
            if wanted {
                let key = (alert.rule.clone(), alert.entity.clone());
                quiet.known(&key, alert.severity);
                let state = State {
                    firing: Some(alert),
                    ..State::default()
                };
                // an earlier end that never reached the database leaves two open rows; nothing would close the older one
                orphans.extend(states.insert(key, state).and_then(|s| s.firing));
            } else {
                orphans.push(alert);
            }
        }
        let unseen = match rules.enabled {
            true => rules.custom.keys().cloned().collect(),
            false => BTreeSet::new(),
        };
        Self {
            rules,
            quiet,
            last_t: None,
            chip_intervals,
            intervals: BTreeMap::new(),
            every: 0,
            drives: BTreeMap::new(),
            limits: None,
            states,
            ended_at: BTreeMap::new(),
            counters,
            orphans,
            psi: None,
            ram: None,
            hwmon_read: None,
            unseen,
            unseen_since: None,
        }
    }

    pub fn set_meta(&mut self, meta: &Value) {
        let Some(modules) = meta["modules"].as_object() else {
            return;
        };
        for (name, module) in modules {
            if let Some(s) = module["interval_s"].as_u64() {
                self.intervals.insert(name.clone(), s);
            }
        }
        if let Some(devices) = meta["modules"]["storage"]["info"]["devices"].as_object() {
            let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
            self.drives = devices
                .iter()
                .map(|(dev, d)| {
                    let drive = Drive {
                        serial: text(&d["serial"]),
                        model: text(&d["model"]),
                    };
                    (dev.clone(), drive)
                })
                .collect();
        }
        if let Some(chips) = meta["modules"]["hwmon"]["info"]["limits"].as_object() {
            let limits = chips
                .iter()
                .filter(|(chip, _)| chip.starts_with("nvme/") || chip.starts_with("drivetemp/"))
                .map(|(chip, kinds)| {
                    let max = kinds["temp"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .filter_map(|(label, l)| {
                            let max = l["max"].as_f64().filter(|m| *m > 0.0)?;
                            Some((label.clone(), max))
                        });
                    (chip.clone(), max.collect())
                })
                .collect();
            self.limits = Some(limits);
        }
    }

    /// The seconds since the last sample, unless one was missed.
    pub fn expect(&mut self, every: u64) {
        self.every = every;
    }

    /// Whether a value is past its limit, but not yet for as long as its rule asks.
    pub fn waiting(&self) -> bool {
        let fresh = |s: &State| self.last_t.zip(s.read).is_some_and(|(t, read)| t - read <= s.gap_s);
        self.states
            .values()
            .any(|s| s.pending.is_some() && s.firing.is_none() && fresh(s))
    }

    pub fn observe(&mut self, record: &Value) -> Vec<Change> {
        let mut out = Vec::new();
        let Some(t) = record["t"].as_f64() else {
            return out;
        };
        if self.last_t.replace(t).is_some_and(|last| t < last) && self.quiet.rewind(t) {
            out.push(Change::Rewound);
        }
        self.unplugged(record);
        for mut alert in self.orphans.drain(..) {
            alert.ended = Some(t);
            out.push(Change::Ended(alert));
        }
        if !self.rules.enabled {
            return out;
        }
        if self.rules.disk_space {
            self.disk_space(t, record, &mut out);
        }
        if self.rules.memory {
            self.memory(t, record, &mut out);
        }
        if self.rules.drive_health {
            self.drive_health(t, record, &mut out);
        }
        let woke = record.get("hwmon").is_some() && {
            let gap = 3.0 * self.interval("hwmon");
            self.hwmon_read
                .replace(t)
                .is_some_and(|last| t < last || t - last > gap)
        };
        if self.rules.drive_temp {
            self.drive_temp(t, woke, record, &mut out);
        }
        self.custom(t, woke, record, &mut out);
        self.ended_at.retain(|_, ended| t - *ended < REFIRE_QUIET_S);
        out
    }

    /// The custom rules, as (name, series), found to name a series that did not appear within three of its intervals
    /// from the start. Each is returned once.
    pub fn never_seen(&mut self, record: &Value) -> Vec<(String, String)> {
        let Some(t) = record["t"].as_f64().filter(|_| !self.unseen.is_empty()) else {
            return Vec::new();
        };
        let waited = t - *self.unseen_since.get_or_insert(t);
        let mut out = Vec::new();
        for name in std::mem::take(&mut self.unseen) {
            let series = &self.rules.custom[&name].series;
            if record.pointer(series).is_some_and(|v| !v.is_null()) {
                continue;
            }
            let (module, chip) = source(series);
            if waited > self.gap(module, chip.as_deref()) {
                out.push((name, series.clone()));
            } else {
                self.unseen.insert(name);
            }
        }
        out
    }

    fn interval(&self, module: &str) -> f64 {
        self.intervals.get(module).map_or(60.0, |s| (*s).max(self.every) as f64)
    }

    /// The configured read interval of an hwmon chip when it is slower than the module's.
    fn slow_chip(&self, chip: &str) -> Option<f64> {
        let name = chip.split('/').next().unwrap_or(chip);
        self.chip_intervals
            .iter()
            .filter(|(prefix, _)| name.starts_with(prefix.as_str()))
            .max_by_key(|(prefix, _)| prefix.len())
            .map(|(_, s)| *s as f64)
            .filter(|s| *s > self.interval("hwmon"))
    }

    fn chip_gap(&self, chip: &str) -> f64 {
        3.0 * self.slow_chip(chip).unwrap_or_else(|| self.interval("hwmon"))
    }

    fn gap(&self, module: &str, chip: Option<&str>) -> f64 {
        chip.map_or_else(|| 3.0 * self.interval(module), |c| self.chip_gap(c))
    }

    /// Whether an alert on a chip this record leaves out is only waiting for the chip's next read.
    fn awaits_chip(&mut self, key: &Key, chip: &str, t: f64, woke: bool) -> bool {
        if self.slow_chip(chip).is_none() {
            return false;
        }
        let gap = self.chip_gap(chip);
        let Some(state) = self.states.get_mut(key) else {
            return false;
        };
        if woke {
            (state.pending, state.clearing, state.read) = (None, None, Some(t));
        }
        t - *state.read.get_or_insert(t) <= gap
    }

    fn muted<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> bool {
        let bare = |s: &'a str| s.strip_prefix("/dev/").unwrap_or(s);
        names.into_iter().map(bare).any(|n| {
            self.rules
                .mute
                .iter()
                .any(|m| m.strip_prefix("/dev/").unwrap_or(m) == n)
        })
    }

    fn step(&mut self, key: Key, t: f64, r: Reading, text: impl FnOnce() -> (String, String), out: &mut Vec<Change>) {
        let state = self.states.entry(key.clone()).or_default();
        if state.read.is_some_and(|last| t < last || t - last > r.gap_s) {
            (state.pending, state.clearing) = (None, None);
        }
        (state.read, state.gap_s) = (Some(t), r.gap_s);
        if let Some(alert) = &mut state.firing {
            if r.cleared {
                if t - *state.clearing.get_or_insert(t) >= r.clear_s {
                    self.end(&key, t, out);
                }
                return;
            }
            state.clearing = None;
            if r.severity > alert.severity {
                (alert.severity, alert.value, alert.threshold) = (r.severity, r.value, r.threshold);
                alert.quiet = self.quiet.decide(&key, r.severity, t);
                let (title, body) = text();
                out.push(Change::Escalated(Notice {
                    alert: alert.clone(),
                    notify: !alert.quiet,
                    title,
                    body,
                }));
            }
        } else if !r.bad {
            self.states.remove(&key);
        } else if t - *state.pending.get_or_insert(t) >= r.fire_s {
            let recent = self.ended_at.get(&key).is_some_and(|e| t - e < REFIRE_QUIET_S);
            let quiet = self.quiet.decide(&key, r.severity, t);
            let alert = Alert {
                rule: key.0,
                entity: key.1,
                severity: r.severity,
                value: r.value,
                threshold: r.threshold,
                start: t,
                ended: None,
                quiet,
            };
            state.firing = Some(alert.clone());
            let (title, body) = text();
            out.push(Change::Fired(Notice {
                alert,
                notify: !quiet && (!recent || r.severity == Severity::Critical),
                title,
                body,
            }));
        }
    }

    fn end(&mut self, key: &Key, t: f64, out: &mut Vec<Change>) {
        if let Some(mut alert) = self.states.remove(key).and_then(|s| s.firing) {
            alert.ended = Some(t);
            self.quiet.over(key);
            // one nobody was told of must not hold back the next
            if !alert.quiet {
                self.ended_at.insert(key.clone(), t);
            }
            out.push(Change::Ended(alert));
        }
    }

    /// Closes the alerts of `rule` whose filesystem or device is gone.
    fn retain(&mut self, rule: &str, t: f64, present: &BTreeSet<String>, out: &mut Vec<Change>) {
        let gone: Vec<Key> = self
            .states
            .keys()
            .filter(|(r, entity)| r == rule && !present.contains(entity))
            .cloned()
            .collect();
        for key in gone {
            self.end(&key, t, out);
        }
    }

    fn disk_space(&mut self, t: f64, record: &Value, out: &mut Vec<Change>) {
        let Some(fs) = record["fs"].as_object() else {
            return;
        };
        let mut present = BTreeSet::new();
        for (mount, f) in fs {
            let removable = ["/run/media", "/media"]
                .iter()
                .any(|p| std::path::Path::new(mount).starts_with(p));
            let names = f["mounts"].as_array().into_iter().flatten().filter_map(Value::as_str);
            if removable || self.muted(names.chain(f["device"].as_str()).chain([mount.as_str()])) {
                continue;
            }
            present.insert(mount.clone());
            let (Some(pct), Some(avail)) = (f["used_pct"].as_f64(), f["avail_bytes"].as_u64()) else {
                continue;
            };
            let critical = pct >= 97.0 && avail < 5 * GIB;
            let reading = Reading {
                bad: pct >= 90.0 && avail < 20 * GIB,
                cleared: pct <= 88.0 || avail >= 22 * GIB,
                severity: if critical { Severity::Critical } else { Severity::Normal },
                value: pct,
                threshold: if critical { 97.0 } else { 90.0 },
                fire_s: 0.0,
                clear_s: 0.0,
                gap_s: 3.0 * self.interval("fs"),
            };
            let text = || {
                (
                    format!("{mount} is almost full"),
                    format!("{} left ({pct:.0}% used).", size(avail)),
                )
            };
            self.step(("disk_space".into(), mount.clone()), t, reading, text, out);
        }
        self.retain("disk_space", t, &present, out);
    }

    fn memory(&mut self, t: f64, record: &Value, out: &mut Vec<Change>) {
        let psi = record.pointer("/pressure/memory/full/avg60").and_then(Value::as_f64);
        let ram = record.get("memory").and_then(|m| {
            Some(Ram {
                total: m["total_bytes"].as_u64()?,
                available: m["available_bytes"].as_u64()?,
                swap_total: m["swap_total_bytes"].as_u64()?,
                swap_free: m["swap_free_bytes"].as_u64()?,
            })
        });
        if psi.is_none() && ram.is_none() {
            return;
        }
        self.psi = psi.map(|v| (t, v)).or(self.psi);
        self.ram = ram.map(|v| (t, v)).or(self.ram);
        let (psi_gap, ram_gap) = (3.0 * self.interval("pressure"), 3.0 * self.interval("memory"));
        let fresh = |read: f64, gap: f64| t >= read && t - read <= gap;
        let psi = self.psi.filter(|p| fresh(p.0, psi_gap)).map(|p| p.1);
        let ram = self.ram.filter(|r| fresh(r.0, ram_gap)).map(|r| r.1);
        // a kernel without PSI never sets `self.psi`, so only an input that went quiet blocks clearing
        let complete = psi.is_some() == self.psi.is_some() && ram.is_some() == self.ram.is_some();
        let stalled = psi.filter(|v| *v >= 20.0);
        let low = ram.filter(|r| r.available * 20 < r.total && (r.swap_total == 0 || r.swap_free * 10 < r.swap_total));
        let bad = stalled.is_some() || low.is_some();
        let (value, threshold) = match (stalled, ram) {
            (Some(v), _) => (v, 20.0),
            (None, Some(r)) => (100.0 * r.available as f64 / r.total as f64, 5.0),
            (None, None) => (0.0, 20.0),
        };
        let reading = Reading {
            bad,
            cleared: !bad && complete,
            severity: Severity::Normal,
            value,
            threshold,
            fire_s: 30.0,
            clear_s: 120.0,
            gap_s: psi_gap.max(ram_gap),
        };
        let text = || {
            let body = match (stalled, low) {
                (_, Some(r)) => format!("{} of {} left.", size(r.available), size(r.total)),
                (v, None) => format!(
                    "Programs stalled waiting for memory {:.0}% of the last minute.",
                    v.unwrap_or_default()
                ),
            };
            ("Memory is running low".to_string(), body)
        };
        self.step(("memory".into(), String::new()), t, reading, text, out);
    }

    fn drive_id(&self, dev: &str) -> String {
        match self.drives.get(dev).and_then(|d| d.serial.as_ref()) {
            Some(serial) => serial.clone(),
            None => format!("dev:{dev}"),
        }
    }

    /// The new value when a counter rose; the first value seen, or a lower one, is only the baseline.
    fn rise(&mut self, key: String, value: u64, persist: bool, out: &mut Vec<Change>) -> Option<u64> {
        let last = self.counters.insert(key.clone(), value);
        if persist && last != Some(value) {
            out.push(Change::Counter { key, value });
        }
        last.filter(|last| value > *last)
    }

    /// The meta record is not remade on hotplug, so a name that comes back may be another drive.
    fn unplugged(&mut self, record: &Value) {
        let Some(devices) = record["storage"]["devices"].as_object() else {
            return;
        };
        let other_gone = |dev: &String| !dev.starts_with("nvme") && !devices.contains_key(dev);
        let lost = self.drives.keys().any(other_gone);
        self.drives.retain(|dev, _| devices.contains_key(dev));
        self.counters.retain(|key, _| {
            key.strip_prefix("alerts/media_errors/dev:")
                .is_none_or(|dev| devices.contains_key(dev))
        });
        self.quiet.unplugged(|entity| match entity.strip_prefix("dev:") {
            Some(name) => match name.strip_prefix("nvme/").and_then(|n| n.split('/').next()) {
                Some(ctl) => devices.keys().any(|dev| dev.starts_with(&format!("{ctl}n"))),
                None => devices.contains_key(name.split('/').next().unwrap_or(name)),
            },
            // the sensor of such a drive does not say which one it is in
            None => !lost,
        });
    }

    fn drive_health(&mut self, t: f64, record: &Value, out: &mut Vec<Change>) {
        let Some(storage) = record.get("storage") else {
            return;
        };
        let mut present = BTreeSet::new();
        for dev in storage["devices"].as_object().into_iter().flatten().map(|d| d.0) {
            if !self.muted([dev.as_str()]) {
                present.insert(self.drive_id(dev));
            }
        }
        for (dev, smart) in storage["smart"].as_object().into_iter().flatten() {
            let id = self.drive_id(dev);
            let muted = self.muted([dev.as_str()]);
            let name = self
                .drives
                .get(dev)
                .and_then(|d| d.model.clone())
                .unwrap_or_else(|| dev.clone());
            if let (false, Some(passed)) = (muted, smart["passed"].as_bool()) {
                let warnings: Vec<&str> = smart["warnings"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let serious: Vec<&str> = warnings.iter().copied().filter(|w| *w != "temperature").collect();
                // NVMe clears `passed` for any warning bit, so a lone temperature warning is not a failure
                let bad = !serious.is_empty() || (!passed && warnings.is_empty());
                let text = || {
                    let why = match serious.is_empty() {
                        true => String::new(),
                        false => format!(" ({})", serious.join(", ")),
                    };
                    (
                        format!("{name} is failing"),
                        format!("The drive reports a health failure{why}. Back up its data."),
                    )
                };
                self.step(("drive_health".into(), id.clone()), t, self.verdict(bad), text, out);
            }
            let Some(errors) = smart["media_errors"].as_u64() else {
                continue;
            };
            let persist = !id.starts_with("dev:");
            let key = format!("alerts/media_errors/{id}");
            let last = self.counters.get(&key).copied();
            if let (Some(_), false) = (self.rise(key, errors, persist, out), muted) {
                let last = last.unwrap_or_default();
                out.push(self.risen(
                    format!("{id}/media_errors"),
                    t,
                    (errors, last),
                    format!("{name} has new media errors"),
                    format!("{} more, {errors} in total. Back up its data.", errors - last),
                ));
            }
        }
        for (uuid, fs) in storage["btrfs"].as_object().into_iter().flatten() {
            let name = fs["label"]
                .as_str()
                .map_or_else(|| format!("btrfs {}", uuid.get(..8).unwrap_or(uuid)), String::from);
            for (devid, device) in fs["device_errors"].as_object().into_iter().flatten() {
                let entity = format!("btrfs/{uuid}/{devid}");
                present.insert(entity.clone());
                if let Some(missing) = device["missing"].as_u64() {
                    let text = || {
                        (
                            format!("{name} is missing a drive"),
                            format!("Device {devid} of this btrfs filesystem is absent."),
                        )
                    };
                    let reading = self.verdict(missing != 0);
                    self.step(("drive_health".into(), entity.clone()), t, reading, text, out);
                }
                let (mut risen, mut now, mut before) = (Vec::new(), 0, 0);
                for (counter, value) in device.as_object().into_iter().flatten() {
                    let (false, Some(value)) = (counter == "missing", value.as_u64()) else {
                        continue;
                    };
                    let key = format!("alerts/{entity}/{counter}");
                    let last = self.counters.get(&key).copied().unwrap_or_default();
                    if self.rise(key, value, true, out).is_some() {
                        risen.push(format!("{counter} +{}", value - last));
                        (now, before) = (now + value, before + last);
                    }
                }
                if !risen.is_empty() {
                    out.push(self.risen(
                        format!("{entity}/errors"),
                        t,
                        (now, before),
                        format!("{name} has new disk errors"),
                        format!("Device {devid}: {}. Check the drive and its cable.", risen.join(", ")),
                    ));
                }
            }
        }
        self.retain("drive_health", t, &present, out);
    }

    /// A risen counter: it fired and ended in the same moment. A failing drive's counters can rise at every reading,
    /// so rises within an hour of a notified one are recorded only.
    fn risen(&mut self, entity: String, t: f64, (value, last): (u64, u64), title: String, body: String) -> Change {
        let key = ("drive_health".to_string(), entity);
        let quiet = self.quiet.decide(&key, Severity::Critical, t);
        let notify = !quiet && self.ended_at.get(&key).is_none_or(|e| t - e >= REFIRE_QUIET_S);
        if notify {
            self.ended_at.insert(key.clone(), t);
        }
        Change::Fired(Notice {
            alert: Alert {
                rule: key.0,
                entity: key.1,
                severity: Severity::Critical,
                value: value as f64,
                threshold: last as f64,
                start: t,
                ended: Some(t),
                quiet,
            },
            notify,
            title,
            body,
        })
    }

    fn verdict(&self, bad: bool) -> Reading {
        Reading {
            bad,
            cleared: !bad,
            severity: Severity::Critical,
            value: f64::from(u8::from(bad)),
            threshold: 1.0,
            fire_s: 0.0,
            clear_s: 0.0,
            gap_s: 3.0 * self.interval("storage"),
        }
    }

    fn drive_temp(&mut self, t: f64, woke: bool, record: &Value, out: &mut Vec<Change>) {
        let Some(hwmon) = record.get("hwmon") else {
            return;
        };
        let Some(limits) = self.limits.take() else {
            return;
        };
        let mut present = BTreeSet::new();
        for (chip, sensors) in &limits {
            let (kind, ctl) = chip.split_once('/').unwrap_or((chip, ""));
            // only NVMe can be traced from its chip to a block device, hence to a serial and model
            let namespace = format!("{ctl}n");
            let blocks: Vec<&String> = self
                .drives
                .keys()
                .filter(|d| kind == "nvme" && d.starts_with(&namespace))
                .collect();
            if self.muted(blocks.iter().map(|b| b.as_str()).chain([ctl])) {
                continue;
            }
            let drive = blocks.first().and_then(|b| self.drives.get(*b));
            let base = match drive.and_then(|d| d.serial.clone()) {
                Some(serial) => serial,
                None if kind == "nvme" => format!("dev:{chip}"),
                None => chip.clone(),
            };
            let name = drive.and_then(|d| d.model.clone()).unwrap_or_else(|| chip.clone());
            for (label, &max) in sensors {
                let key = ("drive_temp".to_string(), format!("{base}/{label}"));
                let Some(values) = hwmon.get(chip) else {
                    if self.awaits_chip(&key, chip, t, woke) {
                        present.insert(key.1);
                    }
                    continue;
                };
                present.insert(key.1.clone());
                let Some(temp) = values["temp"][label].as_f64() else {
                    continue;
                };
                let reading = Reading {
                    bad: temp >= max,
                    cleared: temp <= max - 5.0,
                    severity: Severity::Normal,
                    value: temp,
                    threshold: max,
                    fire_s: 60.0,
                    clear_s: 120.0,
                    gap_s: self.chip_gap(chip),
                };
                let text = || {
                    (
                        format!("{name} is too hot"),
                        format!("{temp:.0} °C, its limit is {max:.0} °C."),
                    )
                };
                self.step(key, t, reading, text, out);
            }
        }
        self.limits = Some(limits);
        self.retain("drive_temp", t, &present, out);
    }

    fn custom(&mut self, t: f64, woke: bool, record: &Value, out: &mut Vec<Change>) {
        let rules = std::mem::take(&mut self.rules.custom);
        for (name, rule) in &rules {
            self.custom_rule(name, rule, t, woke, record, out);
        }
        self.rules.custom = rules;
    }

    fn custom_rule(&mut self, name: &str, rule: &Rule, t: f64, woke: bool, record: &Value, out: &mut Vec<Change>) {
        let (module, chip) = source(&rule.series);
        if record.get(module).is_none() {
            return;
        }
        let key = (format!("custom.{name}"), rule.series.clone());
        let Some(value) = record.pointer(&rule.series) else {
            // a missing leaf is a missing value; a missing parent is a filesystem or device that left
            let parent = rule.series.rsplit_once('/').map_or("", |p| p.0);
            if record.pointer(parent).is_none() && !chip.is_some_and(|c| self.awaits_chip(&key, &c, t, woke)) {
                self.end(&key, t, out);
            }
            return;
        };
        let Some(value) = value
            .as_f64()
            .or_else(|| value.as_bool().map(|b| f64::from(u8::from(b))))
        else {
            return;
        };
        let (bad, limit, side) = match (rule.above, rule.below) {
            (Some(limit), _) => (value > limit, limit, "above"),
            (None, limit) => {
                let limit = limit.unwrap_or_default();
                (value < limit, limit, "below")
            }
        };
        let reading = Reading {
            bad,
            cleared: !bad,
            severity: Severity::Normal,
            value,
            threshold: limit,
            fire_s: rule.hold as f64,
            clear_s: rule.hold as f64,
            gap_s: self.gap(module, chip.as_deref()),
        };
        let text = || {
            (
                format!("{name}: {side} {limit}"),
                format!("{} is {value}, {side} {limit}.", rule.series),
            )
        };
        self.step(key, t, reading, text, out);
    }
}

/// The module of a series, and its chip when that is hwmon, whose chips can have their own intervals.
fn source(series: &str) -> (&str, Option<String>) {
    let mut parts = series.split('/').skip(1);
    let module = parts.next().unwrap_or_default();
    let chip = parts.next().filter(|_| module == "hwmon");
    (module, chip.map(|c| c.replace("~1", "/").replace("~0", "~")))
}

fn size(bytes: u64) -> String {
    match bytes {
        b if b >= GIB => format!("{:.1} GiB", b as f64 / GIB as f64),
        b => format!("{} MiB", b >> 20),
    }
}

#[cfg(test)]
mod tests {
    use schema::quiet::Span;
    use serde_json::json;

    use super::*;
    use crate::quiet::tests::{ask, list_of};

    const UUID: &str = "37f6d04c-3e11-418d-b7b4-c8cc11706c28";
    const CPU_HOT: &str = "[alerts.custom.cpu-hot]\nseries = \"/cpu/temp_c\"\nabove = 92\nfor = 60";

    fn alerts(toml: &str, open: Vec<Alert>, counters: HashMap<String, u64>) -> Alerts {
        quieted(toml, open, counters, Arc::default())
    }

    fn quieted(toml: &str, open: Vec<Alert>, counters: HashMap<String, u64>, quiet: Arc<Quiet>) -> Alerts {
        let mut a = Alerts::new(&Config::parse(toml).unwrap(), open, counters, quiet);
        a.set_meta(&meta("WD-A", "WD-B"));
        a
    }

    fn plain() -> Alerts {
        alerts("", Vec::new(), HashMap::new())
    }

    fn meta(serial0: &str, serial1: &str) -> Value {
        let drive = |model: &str, serial: &str| json!({"model": model, "serial": serial});
        let max = |m: f64| json!({"temp": {"Composite": {"max": m}}});
        json!({"type": "meta", "modules": {
            "fs": {"interval_s": 30}, "memory": {"interval_s": 2}, "pressure": {"interval_s": 2},
            "cpu": {"interval_s": 2},
            "storage": {"interval_s": 60, "info": {"devices": {
                "nvme0n1": drive("Alpha 2TB", serial0),
                "nvme1n1": drive("Beta 1TB", serial1),
                "sda": {"model": "Stick", "serial": null},
            }}},
            "hwmon": {"interval_s": 2, "info": {"limits": {
                "nvme/nvme0": max(70.0),
                "nvme/nvme1": max(0.0),
                "drivetemp/0:0:0:0": max(-1.0),
                "spd5118/4-0050": max(55.0),
            }}},
        }})
    }

    fn sample(t: f64, mut modules: Value) -> Value {
        modules["type"] = "sample".into();
        modules["t"] = t.into();
        modules
    }

    /// Feeds `body` every `step` seconds over `from..=to`.
    fn run(a: &mut Alerts, from: u32, to: u32, step: usize, body: &Value) -> Vec<Change> {
        (from..=to)
            .step_by(step)
            .flat_map(|t| a.observe(&sample(f64::from(t), body.clone())))
            .collect()
    }

    fn fired(changes: &[Change]) -> Vec<&Notice> {
        changes
            .iter()
            .filter_map(|c| match c {
                Change::Fired(n) => Some(n),
                _ => None,
            })
            .collect()
    }

    fn ended(changes: &[Change]) -> usize {
        changes.iter().filter(|c| matches!(c, Change::Ended(_))).count()
    }

    fn open(changes: &[Change]) -> Vec<Alert> {
        fired(changes).iter().map(|n| n.alert.clone()).collect()
    }

    fn fs(mount: &str, pct: f64, avail_gib: f64) -> Value {
        json!({"fs": {mount: {
            "device": "/dev/sdb1", "mounts": [mount],
            "used_pct": pct, "avail_bytes": (avail_gib * GIB as f64) as u64,
        }}})
    }

    #[test]
    fn a_disk_needs_both_a_high_share_and_little_room() {
        // a percentage alone cries wolf on big drives, free space alone on small partitions
        for (pct, gib) in [(90.0, 400.0), (89.9, 1.0), (90.0, 20.0), (50.0, 0.5)] {
            assert_eq!(run(&mut plain(), 0, 60, 30, &fs("/", pct, gib)), [], "{pct} {gib}");
        }
        let changes = plain().observe(&sample(0.0, fs("/", 97.0, 4.2)));
        let n = fired(&changes)[0];
        assert_eq!(n.title, "/ is almost full");
        assert_eq!(n.body, "4.2 GiB left (97% used).");
        assert_eq!((n.alert.severity, n.notify), (Severity::Critical, true));
    }

    #[test]
    fn removable_and_muted_filesystems_stay_quiet() {
        for mount in ["/run/media/me/backup", "/media/cd"] {
            assert_eq!(plain().observe(&sample(0.0, fs(mount, 99.0, 1.0))), []);
        }
        for mute in ["/data", "/dev/sdb1", "sdb1"] {
            let mut a = alerts(&format!("[alerts]\nmute = [\"{mute}\"]"), Vec::new(), HashMap::new());
            assert_eq!(a.observe(&sample(0.0, fs("/data", 99.0, 1.0))), [], "{mute}");
        }
        assert_eq!(
            fired(&plain().observe(&sample(0.0, fs("/media-server", 99.0, 1.0)))).len(),
            1
        );
    }

    #[test]
    fn a_disk_hovering_at_the_line_is_announced_once() {
        let mut a = plain();
        assert_eq!(fired(&a.observe(&sample(0.0, fs("/", 90.0, 10.0)))).len(), 1);
        for (t, pct, gib) in [(30.0, 89.0, 10.0), (60.0, 90.0, 10.0), (90.0, 90.0, 21.0)] {
            assert_eq!(a.observe(&sample(t, fs("/", pct, gib))), []);
        }
        // a record without the module says nothing about the disk
        assert_eq!(a.observe(&sample(91.0, json!({"cpu": {}}))), []);
        assert_eq!(ended(&a.observe(&sample(120.0, fs("/", 88.0, 10.0)))), 1);
        // back within the hour: recorded, not repeated, until it gets critical
        let again = a.observe(&sample(150.0, fs("/", 91.0, 10.0)));
        assert!(!fired(&again)[0].notify);
        let worse = a.observe(&sample(180.0, fs("/", 98.0, 1.0)));
        assert!(matches!(&worse[..], [Change::Escalated(n)] if n.notify));
        assert_eq!(a.observe(&sample(210.0, fs("/", 95.0, 8.0))), []);
        assert_eq!(ended(&a.observe(&sample(240.0, fs("/", 95.0, 22.0)))), 1);
        assert!(fired(&a.observe(&sample(4000.0, fs("/", 91.0, 10.0))))[0].notify);
    }

    #[test]
    fn a_full_disk_is_not_announced_again_after_a_restart_and_leaving_closes_it() {
        let before = open(&plain().observe(&sample(0.0, fs("/data", 95.0, 1.0))));
        let mut a = alerts("", before.clone(), HashMap::new());
        assert_eq!(a.observe(&sample(500.0, fs("/data", 95.0, 1.0))), []);
        let gone = a.observe(&sample(530.0, json!({"fs": {}})));
        assert!(matches!(&gone[..], [Change::Ended(x)] if x.start == 0.0 && x.ended == Some(530.0)));
        // switched off since: the row must not stay active for ever
        let mut off = alerts("[alerts]\ndisk_space = false", before, HashMap::new());
        assert_eq!(ended(&off.observe(&sample(500.0, json!({})))), 1);
    }

    #[test]
    fn disks_that_came_and_went_are_forgotten_after_the_quiet_hour() {
        let mut a = plain();
        for n in 0..100 {
            a.observe(&sample(f64::from(n) * 60.0, fs(&format!("/disk{n}"), 95.0, 1.0)));
        }
        a.observe(&sample(6000.0, json!({"fs": {}})));
        assert_eq!(a.ended_at.len(), 60);
        a.observe(&sample(9600.0, json!({"fs": {}})));
        assert_eq!(a.ended_at.len(), 0);
    }

    fn mem(avail: u64, swap_total: u64, swap_free: u64) -> Value {
        json!({"memory": {"total_bytes": 100 * GIB, "available_bytes": avail * GIB,
            "swap_total_bytes": swap_total * GIB, "swap_free_bytes": swap_free * GIB}})
    }

    fn psi(avg60: f64) -> Value {
        json!({"pressure": {"memory": {"full": {"avg60": avg60}}}})
    }

    #[test]
    fn memory_fires_only_when_held_for_30_s() {
        let mut a = plain();
        assert_eq!(run(&mut a, 0, 28, 2, &mem(4, 0, 0)), []);
        assert_eq!(fired(&a.observe(&sample(30.0, mem(4, 0, 0)))).len(), 1);
        // plenty of swap, or memory exactly on the line, or a stall just short of it
        for body in [mem(4, 10, 1), mem(5, 0, 0), psi(19.9)] {
            assert_eq!(run(&mut plain(), 0, 120, 2, &body), [], "{body}");
        }
        for body in [mem(4, 100, 9), psi(20.0)] {
            assert_eq!(fired(&run(&mut plain(), 0, 120, 2, &body)).len(), 1, "{body}");
        }
    }

    #[test]
    fn a_hold_never_spans_a_sleep() {
        let mut a = plain();
        run(&mut a, 0, 20, 2, &psi(50.0));
        // 8 s is more than three 2 s intervals: the 30 s start over
        assert_eq!(run(&mut a, 28, 56, 2, &psi(50.0)), []);
        assert_eq!(fired(&run(&mut a, 58, 58, 2, &psi(50.0))).len(), 1);
    }

    #[test]
    fn memory_clears_after_two_quiet_minutes_and_survives_a_restart() {
        let before = open(&run(&mut plain(), 0, 30, 2, &psi(50.0)));
        let mut a = alerts("", before, HashMap::new());
        assert_eq!(run(&mut a, 100, 200, 2, &psi(50.0)), []);
        assert_eq!(run(&mut a, 202, 300, 2, &psi(1.0)), []);
        assert_eq!(run(&mut a, 302, 310, 2, &psi(30.0)), []);
        assert_eq!(run(&mut a, 312, 430, 2, &psi(1.0)), []);
        // time asleep is not time seen quiet
        assert_eq!(run(&mut a, 1000, 1118, 2, &psi(1.0)), []);
        assert_eq!(ended(&run(&mut a, 1120, 1120, 2, &psi(1.0))), 1);
    }

    #[test]
    fn a_stalled_pressure_module_does_not_read_as_relief() {
        let mut a = plain();
        run(&mut a, 0, 30, 2, &psi(50.0));
        assert_eq!(run(&mut a, 32, 400, 2, &mem(50, 0, 0)), []);
    }

    fn smart(dev: &str, passed: bool, warnings: &[&str], media: u64) -> Value {
        json!({"storage": {
            "devices": {"nvme0n1": {}, "nvme1n1": {}, "sda": {}},
            "smart": {dev: {"passed": passed, "warnings": warnings, "media_errors": media}},
            "btrfs": {},
        }})
    }

    fn counters(changes: &[Change]) -> HashMap<String, u64> {
        changes
            .iter()
            .filter_map(|c| match c {
                Change::Counter { key, value } => Some((key.clone(), *value)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_failing_verdict_is_critical_but_a_warm_drive_is_not_failing() {
        let mut a = plain();
        // NVMe clears `passed` for its temperature bit too
        let warm = a.observe(&sample(0.0, smart("nvme0n1", false, &["temperature"], 0)));
        assert_eq!(fired(&warm), Vec::<&Notice>::new());
        let bad = a.observe(&sample(60.0, smart("nvme0n1", false, &["temperature", "read_only"], 0)));
        let n = fired(&bad)[0];
        assert_eq!(
            (n.alert.entity.as_str(), n.alert.severity),
            ("WD-A", Severity::Critical)
        );
        assert_eq!(n.title, "Alpha 2TB is failing");

        let mut again = alerts("", open(&bad), HashMap::new());
        assert_eq!(
            fired(&again.observe(&sample(500.0, smart("nvme0n1", false, &["read_only"], 0)))).len(),
            0
        );
        // the helper stopping is not the drive recovering
        let quiet = json!({"storage": {"devices": {"nvme0n1": {}}, "btrfs": {}}});
        assert_eq!(again.observe(&sample(560.0, quiet)), []);
        assert_eq!(ended(&again.observe(&sample(620.0, smart("nvme0n1", true, &[], 0)))), 1);
    }

    #[test]
    fn a_risen_counter_is_reported_once_even_across_a_restart() {
        let first = plain().observe(&sample(0.0, smart("nvme0n1", true, &[], 5)));
        // what a drive already had when first seen is not news
        assert_eq!(fired(&first), Vec::<&Notice>::new());
        let mut a = alerts("", Vec::new(), counters(&first));
        assert_eq!(a.observe(&sample(60.0, smart("nvme0n1", true, &[], 5))), []);
        let rose = a.observe(&sample(120.0, smart("nvme0n1", true, &[], 7)));
        assert_eq!(fired(&rose)[0].alert.ended, Some(120.0));
        assert_eq!(fired(&rose)[0].body, "2 more, 7 in total. Back up its data.");
        assert_eq!(a.observe(&sample(180.0, smart("nvme0n1", true, &[], 7))), []);
        let lower = a.observe(&sample(240.0, smart("nvme0n1", true, &[], 1)));
        assert_eq!((fired(&lower).len(), counters(&lower).len()), (0, 1));
        assert_eq!(
            fired(&a.observe(&sample(300.0, smart("nvme0n1", true, &[], 2)))).len(),
            1
        );
    }

    #[test]
    fn a_drive_adding_errors_at_every_reading_is_announced_hourly() {
        let mut a = plain();
        let notified: Vec<f64> = (0..=65)
            .flat_map(|i| a.observe(&sample(f64::from(i) * 60.0, smart("nvme0n1", true, &[], i as u64))))
            .filter_map(|c| match c {
                Change::Fired(n) if n.notify => Some(n.alert.start),
                _ => None,
            })
            .collect();
        assert_eq!(notified, [60.0, 3660.0]);
    }

    #[test]
    fn a_drive_plugged_in_under_a_used_name_does_not_inherit_the_old_ones_errors() {
        for dev in ["nvme0n1", "sda"] {
            let mut a = plain();
            a.observe(&sample(0.0, smart(dev, true, &[], 1)));
            a.observe(&sample(60.0, json!({"storage": {"devices": {}, "btrfs": {}}})));
            let other = a.observe(&sample(120.0, smart(dev, true, &[], 50)));
            assert_eq!(fired(&other), Vec::<&Notice>::new(), "{dev}");
        }
    }

    #[test]
    fn swapped_device_names_do_not_look_like_new_errors() {
        let mut both = smart("nvme0n1", true, &[], 0);
        both["storage"]["smart"]["nvme1n1"] = json!({"passed": true, "media_errors": 9});
        let saved = counters(&plain().observe(&sample(0.0, both.clone())));
        let mut a = alerts("", Vec::new(), saved);
        a.set_meta(&meta("WD-B", "WD-A"));
        let devices = both["storage"]["smart"].as_object_mut().unwrap();
        let (x, y) = (devices["nvme0n1"].clone(), devices["nvme1n1"].clone());
        (devices["nvme0n1"], devices["nvme1n1"]) = (y, x);
        assert_eq!(a.observe(&sample(500.0, both)), []);
    }

    #[test]
    fn a_drive_without_a_serial_is_never_persisted() {
        let mut a = plain();
        let first = a.observe(&sample(0.0, smart("sda", true, &[], 1)));
        assert_eq!(counters(&first), HashMap::new());
        let rose = a.observe(&sample(60.0, smart("sda", true, &[], 2)));
        assert_eq!((fired(&rose).len(), counters(&rose).len()), (1, 0));
        let failing = open(&a.observe(&sample(120.0, smart("sda", false, &[], 2))));
        // after a restart the old row is closed: nothing proves `sda` is still that drive
        let mut b = alerts("", failing, HashMap::new());
        assert_eq!(ended(&b.observe(&sample(500.0, json!({})))), 1);
    }

    fn btrfs(missing: u8, read_errs: u64) -> Value {
        json!({"storage": {"devices": {}, "btrfs": {UUID: {
            "label": "pool",
            "device_errors": {"2": {"missing": missing, "read_errs": read_errs, "write_errs": 0}},
        }}}})
    }

    #[test]
    fn btrfs_reports_a_missing_device_and_new_errors() {
        let mut a = plain();
        let first = a.observe(&sample(0.0, btrfs(0, 3)));
        assert_eq!(fired(&first), Vec::<&Notice>::new());
        let changes = a.observe(&sample(60.0, btrfs(1, 4)));
        let titles: Vec<_> = fired(&changes).iter().map(|n| n.title.as_str()).collect();
        assert_eq!(titles, ["pool is missing a drive", "pool has new disk errors"]);
        assert_eq!(
            fired(&changes)[1].body,
            "Device 2: read_errs +1. Check the drive and its cable."
        );

        let mut b = alerts("", open(&changes[..1]), counters(&first));
        assert_eq!(fired(&b.observe(&sample(500.0, btrfs(1, 3)))).len(), 0);
        assert_eq!(ended(&b.observe(&sample(560.0, btrfs(0, 3)))), 1);
    }

    fn temp(chip: &str, c: f64) -> Value {
        json!({"hwmon": {chip: {"temp": {"Composite": c}}}})
    }

    #[test]
    fn only_drive_chips_with_a_real_limit_can_overheat() {
        for chip in ["nvme/nvme1", "drivetemp/0:0:0:0", "spd5118/4-0050"] {
            assert_eq!(run(&mut plain(), 0, 120, 2, &temp(chip, 99.0)), [], "{chip}");
        }
    }

    #[test]
    fn a_hot_drive_is_reported_after_a_minute_and_cleared_well_below_its_limit() {
        let hot = temp("nvme/nvme0", 70.0);
        let mut a = plain();
        assert_eq!(run(&mut a, 0, 56, 2, &hot), []);
        // most records carry no hwmon at all on a slow module; that must not lose the limits
        assert_eq!(a.observe(&sample(58.0, json!({}))), []);
        assert_eq!(run(&mut plain(), 0, 120, 2, &temp("nvme/nvme0", 69.9)), []);
        let changes = run(&mut a, 60, 60, 2, &hot);
        assert_eq!(fired(&changes)[0].alert.entity, "WD-A/Composite");
        assert_eq!(fired(&changes)[0].body, "70 °C, its limit is 70 °C.");

        let mut b = alerts("", open(&changes), HashMap::new());
        assert_eq!(run(&mut b, 100, 300, 2, &temp("nvme/nvme0", 66.0)), []);
        assert_eq!(run(&mut b, 302, 420, 2, &temp("nvme/nvme0", 65.0)), []);
        assert_eq!(ended(&run(&mut b, 422, 422, 2, &temp("nvme/nvme0", 65.0))), 1);
        let gone = alerts("", open(&changes), HashMap::new()).observe(&sample(9.0, json!({"hwmon": {}})));
        assert_eq!(ended(&gone), 1);
    }

    #[test]
    fn a_chip_read_less_often_still_counts_and_is_not_taken_for_removed() {
        let config = "[modules.hwmon]\nchip_intervals = { nvme = 10 }";
        let mut a = alerts(config, Vec::new(), HashMap::new());
        let mut changes = Vec::new();
        for t in (0..=200).step_by(2) {
            let body = if t % 10 == 0 {
                temp("nvme/nvme0", 80.0)
            } else {
                json!({"hwmon": {}})
            };
            changes.extend(a.observe(&sample(f64::from(t), body)));
        }
        assert_eq!((fired(&changes).len(), ended(&changes)), (1, 0));
        // after a sleep the chip may simply not be due yet
        assert_eq!(a.observe(&sample(5000.0, json!({"hwmon": {}}))), []);
        assert_eq!(ended(&run(&mut a, 5002, 5040, 2, &json!({"hwmon": {}}))), 1);
    }

    fn cpu(c: f64) -> Value {
        json!({"cpu": {"temp_c": c}})
    }

    #[test]
    fn a_custom_rule_fires_and_clears_only_after_its_hold() {
        let mut a = alerts(CPU_HOT, Vec::new(), HashMap::new());
        assert_eq!(run(&mut a, 0, 120, 2, &cpu(92.0)), []);
        assert_eq!(run(&mut a, 122, 180, 2, &cpu(93.0)), []);
        let changes = run(&mut a, 182, 182, 2, &cpu(93.0));
        assert_eq!(fired(&changes)[0].body, "/cpu/temp_c is 93, above 92.");
        assert_eq!(run(&mut a, 184, 242, 2, &cpu(90.0)), []);
        assert_eq!(run(&mut a, 244, 244, 2, &cpu(93.0)), []);
        assert_eq!(run(&mut a, 246, 304, 2, &cpu(90.0)), []);
        // a sensor that could not be read says nothing
        assert_eq!(run(&mut a, 306, 306, 2, &json!({"cpu": {"temp_c": null}})), []);
        assert_eq!(ended(&run(&mut a, 308, 308, 2, &cpu(90.0))), 1);
    }

    #[test]
    fn a_custom_rule_forgets_a_hold_over_a_gap_and_keeps_an_alert_over_a_restart() {
        let mut a = alerts(CPU_HOT, Vec::new(), HashMap::new());
        run(&mut a, 0, 50, 2, &cpu(99.0));
        assert_eq!(run(&mut a, 100, 158, 2, &cpu(99.0)), []);
        let changes = run(&mut a, 160, 160, 2, &cpu(99.0));
        let mut b = alerts(CPU_HOT, open(&changes), HashMap::new());
        assert_eq!(run(&mut b, 500, 700, 2, &cpu(99.0)), []);
        let edited = CPU_HOT.replace("temp_c", "power_w");
        let mut c = alerts(&edited, open(&changes), HashMap::new());
        assert_eq!(ended(&c.observe(&sample(500.0, json!({})))), 1);
    }

    #[test]
    fn a_custom_rule_on_a_removed_device_closes_silently() {
        let rule = "[alerts.custom.gpu]\nseries = \"/gpu/devices/x/temp_c\"\nbelow = 10\nfor = 1";
        let mut a = alerts(rule, Vec::new(), HashMap::new());
        let cold = json!({"gpu": {"devices": {"x": {"temp_c": 5}}}});
        assert_eq!(fired(&run(&mut a, 0, 2, 2, &cold)).len(), 1);
        assert_eq!(ended(&run(&mut a, 4, 4, 2, &json!({"gpu": {"devices": {}}}))), 1);
    }

    #[test]
    fn the_main_switch_silences_everything() {
        let mut a = alerts(
            &format!("[alerts]\nenabled = false\n{CPU_HOT}"),
            Vec::new(),
            HashMap::new(),
        );
        assert_eq!(run(&mut a, 0, 90, 2, &cpu(99.0)), []);
        assert_eq!(a.observe(&sample(90.0, fs("/", 99.0, 1.0))), []);
    }

    #[test]
    fn of_two_open_rows_for_one_alert_the_older_is_closed() {
        // the end of the first was lost with the power; left alone it would show as active for ever
        let open_at = |start: f64| Alert {
            rule: "disk_space".into(),
            entity: "/".into(),
            severity: Severity::Normal,
            value: 91.0,
            threshold: 90.0,
            start,
            ended: None,
            quiet: false,
        };
        let mut a = alerts("", vec![open_at(100.0), open_at(500.0)], HashMap::new());
        let changes = a.observe(&sample(900.0, fs("/", 91.0, 10.0)));
        let [Change::Ended(closed)] = &changes[..] else {
            panic!("{changes:?}");
        };
        assert_eq!((closed.start, closed.ended), (100.0, Some(900.0)));
    }

    #[test]
    fn a_custom_series_that_never_appears_is_named_once() {
        let rule =
            |name: &str, series: &str| format!("[alerts.custom.{name}]\nseries = \"{series}\"\nabove = 1\nfor = 5\n");
        let toml = rule("typo", "/cpu/tmp_c") + &rule("late", "/fs/~1/used_pct") + &rule("fine", "/cpu/temp_c");
        let mut a = alerts(&toml, Vec::new(), HashMap::new());
        let mut named = Vec::new();
        for t in (0..=200u32).step_by(2) {
            let mut body = json!({"cpu": {"temp_c": 40.0}});
            if t == 60 {
                body["fs"] = fs("/", 50.0, 100.0)["fs"].clone();
            }
            for (name, _) in a.never_seen(&sample(f64::from(t), body)) {
                named.push((t, name));
            }
        }
        // three 2 s intervals for cpu; fs has 90 s, and came in time
        assert_eq!(named, [(8, "typo".to_string())]);
        let mut off = alerts(
            &format!("[alerts]\nenabled = false\n{toml}"),
            Vec::new(),
            HashMap::new(),
        );
        assert_eq!(off.never_seen(&sample(0.0, json!({}))), []);
        assert_eq!(off.never_seen(&sample(999.0, json!({}))), []);
    }

    const DAY: f64 = 1_800_000_000.0;

    fn told(changes: &[Change]) -> Vec<&str> {
        let told = changes.iter().filter_map(|c| match c {
            Change::Fired(n) | Change::Escalated(n) if n.notify => Some(n.title.as_str()),
            _ => None,
        });
        told.collect()
    }

    fn watching(asks: &[schema::quiet::Quiet]) -> (Alerts, Arc<Quiet>) {
        let quiet = Arc::new(list_of(asks, DAY));
        (quieted("", Vec::new(), HashMap::new(), quiet.clone()), quiet)
    }

    #[test]
    fn a_quiet_alert_is_recorded_and_everything_else_about_the_disk_still_speaks() {
        let (mut a, _) = watching(&[
            ask("disk_space", Some("/"), Span::Good),
            ask("drive_temp", Some("WD-A/Composite"), Span::Good),
        ]);
        let full = a.observe(&sample(DAY, fs("/", 99.0, 1.0)));
        assert!(
            told(&full).is_empty() && fired(&full)[0].alert.quiet,
            "in the history all the same"
        );
        let (mut never, _) = watching(&[ask("disk_space", Some("/"), Span::Good)]);
        never.observe(&sample(DAY, fs("/", 91.0, 10.0)));
        let worse = never.observe(&sample(DAY + 30.0, fs("/", 99.0, 1.0)));
        assert!(
            matches!(&worse[..], [Change::Escalated(n)] if !n.notify && n.alert.quiet),
            "never is never"
        );
        let other = a.observe(&sample(DAY + 1.0, fs("/home", 99.0, 1.0)));
        assert_eq!(told(&other), ["/home is almost full"]);
        let mut dying = smart("nvme0n1", false, &["read_only"], 0);
        assert_eq!(
            told(&a.observe(&sample(DAY + 2.0, dying.clone()))),
            ["Alpha 2TB is failing"]
        );
        dying["storage"]["smart"]["nvme0n1"]["media_errors"] = 5.into();
        assert_eq!(
            told(&a.observe(&sample(DAY + 62.0, dying))),
            ["Alpha 2TB has new media errors"]
        );
    }

    #[test]
    fn quiet_for_today_gives_way_to_critical_and_its_end_sends_nothing_old() {
        let (mut a, _) = watching(&[ask("disk_space", None, Span::Today)]);
        let mut both = fs("/a", 98.0, 1.0);
        both["fs"]["/b"] = fs("/b", 91.0, 10.0)["fs"]["/b"].clone();
        let first = json!({"fs": {"/a": fs("/a", 91.0, 10.0)["fs"]["/a"], "/b": both["fs"]["/b"]}});
        assert!(told(&a.observe(&sample(DAY, first))).is_empty());
        let worse = a.observe(&sample(DAY + 30.0, both.clone()));
        assert!(matches!(&worse[..], [Change::Escalated(n)] if n.notify && !n.alert.quiet));
        let tomorrow = DAY + 90_000.0;
        assert_eq!(a.observe(&sample(tomorrow, both.clone())), [], "there are no reminders");
        both["fs"]["/b"] = fs("/b", 98.0, 1.0)["fs"]["/b"].clone();
        assert_eq!(told(&a.observe(&sample(tomorrow + 30.0, both))), ["/b is almost full"]);
    }

    #[test]
    fn an_alert_nobody_was_told_of_does_not_hold_back_the_next() {
        // it cleared at 23:50 while quiet; at 00:20 it is news
        let (mut a, quiet) = watching(&[ask("disk_space", Some("/"), Span::Good)]);
        a.observe(&sample(DAY, fs("/", 91.0, 10.0)));
        quiet.remove(1, DAY).unwrap();
        assert_eq!(
            a.observe(&sample(DAY + 30.0, fs("/", 91.0, 10.0))),
            [],
            "an undo sends nothing missed"
        );
        assert_eq!(ended(&a.observe(&sample(DAY + 60.0, fs("/", 50.0, 100.0)))), 1);
        assert_eq!(
            told(&a.observe(&sample(DAY + 90.0, fs("/", 91.0, 10.0)))),
            ["/ is almost full"]
        );

        let (mut a, quiet) = watching(&[ask("drive_health", Some("WD-A/media_errors"), Span::Today)]);
        a.observe(&sample(DAY, smart("nvme0n1", true, &[], 1)));
        let rose = a.observe(&sample(DAY + 60.0, smart("nvme0n1", true, &[], 2)));
        assert!(told(&rose).is_empty() && fired(&rose)[0].alert.quiet);
        quiet.remove(1, DAY).unwrap();
        let rose = a.observe(&sample(DAY + 120.0, smart("nvme0n1", true, &[], 3)));
        assert_eq!(told(&rose), ["Alpha 2TB has new media errors"]);
    }

    #[test]
    fn a_silenced_drive_stays_the_silenced_one_when_the_names_swap() {
        let (mut a, _) = watching(&[ask("drive_health", Some("WD-A"), Span::Good)]);
        a.set_meta(&meta("WD-B", "WD-A"));
        let mut both = smart("nvme0n1", false, &["read_only"], 0);
        both["storage"]["smart"]["nvme1n1"] = json!({"passed": false, "warnings": ["read_only"]});
        let changes = a.observe(&sample(DAY, both));
        let of = |entity: &str| fired(&changes).into_iter().find(|n| n.alert.entity == entity).unwrap();
        assert!(of("WD-B").notify, "a dying drive that nobody silenced");
        assert!(!of("WD-A").notify);
    }

    #[test]
    fn a_drive_without_a_serial_number_takes_its_entry_with_it() {
        let sensors = [("drive_health", "dev:sda"), ("drive_temp", "drivetemp/0:0:0:0/temp1")];
        let (mut a, quiet) = watching(&sensors.map(|(rule, entity)| ask(rule, Some(entity), Span::Today)));
        a.observe(&sample(DAY, smart("sda", true, &[], 0)));
        assert_eq!(quiet.list(DAY).len(), 2);
        let gone = json!({"storage": {"devices": {"nvme0n1": {}, "nvme1n1": {}}, "smart": {}, "btrfs": {}}});
        a.observe(&sample(DAY + 60.0, gone));
        assert_eq!(quiet.list(DAY), []);
        // another stick, under the same name
        let failing = a.observe(&sample(DAY + 120.0, smart("sda", false, &["x"], 0)));
        assert_eq!(told(&failing), ["sda is failing"]);
    }

    #[test]
    fn a_critical_alert_open_before_a_restart_was_critical_when_it_is_silenced_after() {
        let before = open(&plain().observe(&sample(DAY, fs("/", 98.0, 1.0))));
        let quiet: Arc<Quiet> = Arc::default();
        let mut a = quieted("", before, HashMap::new(), quiet.clone());
        assert!(
            quiet
                .add(ask("disk_space", Some("/"), Span::Today), DAY)
                .unwrap()
                .critical
        );
        assert_eq!(ended(&a.observe(&sample(DAY + 30.0, fs("/", 50.0, 100.0)))), 1);
        assert!(told(&a.observe(&sample(DAY + 60.0, fs("/", 98.0, 1.0)))).is_empty());
    }

    #[test]
    fn a_clock_set_back_is_noticed_at_the_next_sample() {
        let (mut a, quiet) = watching(&[ask("disk_space", Some("/"), Span::Today)]);
        assert_eq!(a.observe(&sample(DAY + 1.0, json!({}))), []);
        let back = DAY - 1e7;
        assert_eq!(a.observe(&sample(back, json!({}))), [Change::Rewound], "to be saved");
        assert!(!quiet.hides("disk_space", "/", Severity::Normal, back + 90_000.0));
    }

    #[test]
    fn a_rule_measures_time_and_not_samples_over_a_change_of_pace() {
        let mut a = alerts(CPU_HOT, Vec::new(), HashMap::new());
        a.expect(5);
        assert_eq!(run(&mut a, 0, 95, 5, &cpu(50.0)), []);
        assert!(!a.waiting());
        assert_eq!(run(&mut a, 100, 100, 5, &cpu(95.0)), []);
        assert!(a.waiting(), "the usual pace is needed to see it through");
        a.expect(2);
        assert_eq!(run(&mut a, 102, 158, 2, &cpu(95.0)), []);
        assert_eq!(
            fired(&run(&mut a, 160, 160, 2, &cpu(95.0))).len(),
            1,
            "60 s after it was seen"
        );
        assert!(!a.waiting(), "told, so it can last at any pace");

        assert_eq!(run(&mut a, 162, 170, 2, &cpu(50.0)), []);
        a.expect(5);
        assert_eq!(run(&mut a, 175, 220, 5, &cpu(50.0)), []);
        assert_eq!(
            ended(&run(&mut a, 225, 225, 5, &cpu(50.0))),
            1,
            "at the first sample 60 s after it cooled"
        );
    }

    #[test]
    fn one_missed_sample_of_a_slow_pace_does_not_start_a_rule_over() {
        // at 2 s two can be missed; without the slow pace known, one at 5 s would already look like a sleep
        let mut a = alerts(CPU_HOT, Vec::new(), HashMap::new());
        a.expect(5);
        assert_eq!(run(&mut a, 0, 50, 10, &cpu(95.0)), []);
        assert_eq!(fired(&run(&mut a, 60, 60, 5, &cpu(95.0))).len(), 1);
        let mut a = alerts(CPU_HOT, Vec::new(), HashMap::new());
        a.expect(5);
        run(&mut a, 0, 50, 5, &cpu(95.0));
        assert_eq!(run(&mut a, 70, 125, 5, &cpu(95.0)), [], "a sleep still does");
    }

    #[test]
    fn a_value_that_is_gone_does_not_hold_the_usual_pace_for_ever() {
        let mut a = alerts(CPU_HOT, Vec::new(), HashMap::new());
        run(&mut a, 0, 10, 2, &cpu(95.0));
        a.observe(&sample(12.0, json!({"cpu": {}})));
        assert!(a.waiting(), "it can come back");
        run(&mut a, 14, 18, 2, &json!({"cpu": {}}));
        assert!(!a.waiting());
    }
}
