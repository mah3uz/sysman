//! How this boot went, from the system manager's timestamps, and how earlier boots went, from what it logged.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use journal::Entry;
use journal::packages::{self, Change, Transaction};
use journal::reader::{self, Access, Fields, Filter, Journal, Seek};
use zbus::blocking::Connection;
use zbus::zvariant::OwnedObjectPath;

use super::why::{Props, bus_within, get_all};

const TIMEOUT: Duration = Duration::from_secs(5);
const SYSTEMD: &str = "org.freedesktop.systemd1";
const PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
const UNIT: &str = "org.freedesktop.systemd1.Unit";
/// A unit that began this soon after one it is ordered after was held back by it.
const DIRECTLY_US: u64 = 50_000;
const STARTUP_FINISHED: &str = "b07a249cd024414a82dd00cd181378ff";
const CONTAINERS: &[&str] = &[
    "systemd-nspawn",
    "lxc",
    "lxc-libvirt",
    "openvz",
    "docker",
    "podman",
    "rkt",
    "wsl",
    "proot",
    "pouch",
    "container-other",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseKind {
    Firmware,
    Loader,
    Kernel,
    Initrd,
    Userspace,
}

/// Times are microseconds on one axis, where the kernel started at 0; firmware and loader lie before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Phase {
    pub kind: PhaseKind,
    pub start_us: i64,
    /// Absent while the boot is still in this phase.
    pub length_us: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activation {
    pub name: String,
    pub start_us: i64,
    /// Until it became active, or gave up; absent while it is still starting.
    pub length_us: Option<u64>,
    /// The unit it is ordered after whose activation it began directly upon.
    pub waited_for: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub name: String,
    pub active_us: i64,
    pub length_us: Option<u64>,
    pub waited_for: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Boot {
    pub phases: Vec<Phase>,
    pub starting: bool,
    /// Units whose latest activation was part of this boot, by start. One restarted since is not listed.
    pub units: Vec<Activation>,
    /// From the default target down to what it waited on last; empty while still starting.
    pub chain: Vec<Link>,
}

impl Boot {
    pub fn longest(&self) -> Vec<&Activation> {
        let mut units: Vec<&Activation> = self.units.iter().collect();
        units.sort_by_key(|u| (Reverse(u.length_us), u.start_us));
        units
    }
}

trait System {
    fn manager(&self) -> Result<Props, String>;
    /// The `Unit` properties of every loaded unit.
    fn units(&self) -> Result<Vec<Props>, String>;
    fn default_target(&self) -> Result<String, String>;
}

struct Bus(Connection);

impl Bus {
    fn unit_path(&self, name: &str) -> Result<OwnedObjectPath, String> {
        self.0
            .call_method(Some(SYSTEMD), PATH, Some(MANAGER), "GetUnit", &(name,))
            .and_then(|m| m.body().deserialize())
            .map_err(|e| e.to_string())
    }
}

impl System for Bus {
    fn manager(&self) -> Result<Props, String> {
        get_all(&self.0, SYSTEMD, PATH, MANAGER)
    }

    fn units(&self) -> Result<Vec<Props>, String> {
        type Row = (
            String,
            String,
            String,
            String,
            String,
            String,
            OwnedObjectPath,
            u32,
            String,
            OwnedObjectPath,
        );
        let rows: Vec<Row> = self
            .0
            .call_method(Some(SYSTEMD), PATH, Some(MANAGER), "ListUnits", &())
            .and_then(|m| m.body().deserialize())
            .map_err(|e| e.to_string())?;
        // a unit removed since it was listed fails to read, and is skipped
        Ok(rows
            .iter()
            .filter_map(|r| get_all(&self.0, SYSTEMD, r.6.as_str(), UNIT).ok())
            .collect())
    }

    fn default_target(&self) -> Result<String, String> {
        let path = self.unit_path("default.target")?;
        let mut props = get_all(&self.0, SYSTEMD, path.as_str(), UNIT)?;
        Ok(take(&mut props, "Id").unwrap_or_default())
    }
}

fn take<T: TryFrom<zbus::zvariant::OwnedValue>>(props: &mut Props, key: &str) -> Option<T> {
    props.remove(key).and_then(|v| T::try_from(v).ok())
}

/// Reads this boot; blocks for one call per loaded unit.
pub fn read() -> Result<Boot, String> {
    if !std::path::Path::new("/run/systemd/system").is_dir() {
        return Err("This system is not run by systemd.".into());
    }
    read_from(&Bus(bus_within(true, TIMEOUT)?))
}

#[derive(Default)]
struct Times {
    activating: u64,
    active: u64,
    inactive: u64,
    after: Vec<String>,
}

impl Times {
    fn length(&self) -> Option<u64> {
        // a unit that never became active ran until it went inactive again
        [self.active, self.inactive]
            .into_iter()
            .find(|&end| end >= self.activating)
            .map(|end| end - self.activating)
    }
}

fn read_from(system: &dyn System) -> Result<Boot, String> {
    let mut manager = system.manager()?;
    let mut time = |key: &str| take::<u64>(&mut manager, key).unwrap_or(0);
    let firmware = time("FirmwareTimestampMonotonic");
    let loader = time("LoaderTimestampMonotonic");
    let initrd = time("InitRDTimestampMonotonic");
    let userspace = time("UserspaceTimestampMonotonic");
    let finish = time("FinishTimestampMonotonic");
    let virtualization: String = take(&mut manager, "Virtualization").unwrap_or_default();
    // in a container or after a soft reboot, the clock and the earlier phases are those of another start
    let userspace_only = CONTAINERS.contains(&virtualization.as_str())
        || take::<u32>(&mut manager, "SoftRebootsCount").is_some_and(|n| n > 0);
    let origin = if userspace_only { userspace } else { 0 };
    let at = |us: u64| us as i64 - origin as i64;

    let mut boot = Boot {
        starting: finish == 0,
        ..Boot::default()
    };
    let mut phase = |kind, start_us, length_us: Option<u64>| {
        if length_us != Some(0) {
            boot.phases.push(Phase {
                kind,
                start_us,
                length_us,
            });
        }
    };
    if !userspace_only {
        // firmware and loader count backwards from the kernel's start
        phase(
            PhaseKind::Firmware,
            -(firmware as i64),
            Some(firmware.saturating_sub(loader)),
        );
        phase(PhaseKind::Loader, -(loader as i64), Some(loader));
        let kernel_end = if initrd > 0 { initrd } else { userspace };
        phase(PhaseKind::Kernel, 0, Some(kernel_end));
        if initrd > 0 {
            phase(PhaseKind::Initrd, initrd as i64, Some(userspace.saturating_sub(initrd)));
        }
    }
    if userspace > 0 {
        let length = (finish > 0).then(|| finish.saturating_sub(userspace));
        phase(PhaseKind::Userspace, at(userspace), length);
    }

    let units: BTreeMap<String, Times> = system
        .units()?
        .into_iter()
        .filter_map(|mut p| {
            let name = take::<String>(&mut p, "Id")?;
            let mut time = |key: &str| take::<u64>(&mut p, key).unwrap_or(0);
            let times = Times {
                activating: time("InactiveExitTimestampMonotonic"),
                active: time("ActiveEnterTimestampMonotonic"),
                inactive: time("InactiveEnterTimestampMonotonic"),
                after: take(&mut p, "After").unwrap_or_default(),
            };
            Some((name, times))
        })
        .collect();
    let in_boot = |us: u64| us > 0 && (finish == 0 || us <= finish);
    let waited_for = |t: &Times| -> Option<String> {
        let (active, name) = t
            .after
            .iter()
            .filter_map(|n| Some((units.get(n)?.active, n)))
            .filter(|&(active, _)| in_boot(active) && active <= t.activating)
            .max()?;
        (t.activating - active <= DIRECTLY_US).then(|| name.clone())
    };

    boot.units = units
        .iter()
        .filter(|(_, t)| in_boot(t.activating))
        .map(|(name, t)| Activation {
            name: name.clone(),
            start_us: at(t.activating),
            length_us: t.length(),
            waited_for: waited_for(t),
        })
        .collect();
    boot.units.sort_by_key(|u| u.start_us);

    if finish > 0 {
        let mut seen = HashSet::new();
        let mut next = system.default_target().ok();
        while let Some(name) = next.take() {
            let Some(t) = units.get(&name).filter(|t| in_boot(t.active)) else {
                break;
            };
            seen.insert(name.clone());
            boot.chain.push(Link {
                active_us: at(t.active),
                length_us: (t.activating > 0 && t.active >= t.activating).then(|| t.active - t.activating),
                waited_for: waited_for(t),
                name,
            });
            // as `systemd-analyze critical-chain`: of what it is ordered after, the last to become active in the boot
            let times: HashMap<&String, u64> = t
                .after
                .iter()
                .filter_map(|n| Some((n, units.get(n)?.active)))
                .filter(|&(_, active)| in_boot(active))
                .collect();
            let latest = times.values().max().copied();
            next = times
                .iter()
                .filter(|&(n, &active)| Some(active) == latest && !seen.contains(*n))
                .map(|(n, _)| (*n).clone())
                .min();
        }
    }
    Ok(boot)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub id: String,
    /// When the boot finished, microseconds since the Unix epoch.
    pub finished_us: u64,
    pub firmware_us: Option<u64>,
    pub loader_us: Option<u64>,
    pub kernel_us: Option<u64>,
    pub initrd_us: Option<u64>,
    pub userspace_us: u64,
    /// Packages changed since the recorded boot before this one started.
    pub changes: Vec<Change>,
}

impl Recorded {
    pub fn total_us(&self) -> u64 {
        [
            self.firmware_us,
            self.loader_us,
            self.kernel_us,
            self.initrd_us,
            Some(self.userspace_us),
        ]
        .into_iter()
        .flatten()
        .sum()
    }

    fn started_us(&self) -> u64 {
        let running = self.kernel_us.unwrap_or(0) + self.initrd_us.unwrap_or(0) + self.userspace_us;
        self.finished_us.saturating_sub(running)
    }
}

/// Every boot the journal recorded as finished, oldest first.
pub fn read_trend() -> Result<Vec<Recorded>, String> {
    if reader::access() == Access::OwnOnly {
        return Err("Earlier boots are in the system journal, which this user may not read.".into());
    }
    let entries = startup_entries().map_err(|e| format!("The journal could not be read ({e})."))?;
    let mut boots = recorded(&entries);
    if let Some(first) = boots.first() {
        let history = packages::read_history(first.started_us()).map_err(|e| e.to_string())?;
        add_changes(&mut boots, &history);
    }
    Ok(boots)
}

fn startup_entries() -> anyhow::Result<Vec<Entry>> {
    const FIELDS: &[&str] = &[
        "MESSAGE_ID",
        "_PID",
        "_UID",
        "_BOOT_ID",
        "KERNEL_USEC",
        "INITRD_USEC",
        "USERSPACE_USEC",
        "MESSAGE",
    ];
    let mut journal = Journal::open()?;
    journal.set_filter(
        &Filter::default()
            .any([("MESSAGE_ID", STARTUP_FINISHED)])
            .any([("_PID", "1")])
            .any([("_UID", "0")]),
    )?;
    journal.seek(Seek::Head)?;
    let mut entries = Vec::new();
    while let Some(entry) = journal.next(Fields::Only(FIELDS))? {
        entries.push(entry);
    }
    Ok(entries)
}

fn recorded(entries: &[Entry]) -> Vec<Recorded> {
    let mut seen = HashSet::new();
    let mut boots: Vec<Recorded> = entries
        .iter()
        // any program may log this message ID; only the system manager's word counts
        .filter(|e| {
            e.get("MESSAGE_ID") == Some(STARTUP_FINISHED) && e.get("_PID") == Some("1") && e.get("_UID") == Some("0")
        })
        .filter_map(|e| {
            let us = |field| e.get(field).and_then(|v| v.parse::<u64>().ok()).filter(|&v| v > 0);
            let boot = Recorded {
                id: e.get("_BOOT_ID")?.to_owned(),
                finished_us: e.t_us,
                firmware_us: logged_span(e.message(), "firmware"),
                loader_us: logged_span(e.message(), "loader"),
                kernel_us: us("KERNEL_USEC"),
                initrd_us: us("INITRD_USEC"),
                userspace_us: us("USERSPACE_USEC")?,
                changes: Vec::new(),
            };
            // a soft reboot logs again within the same boot; the first is the one from power on
            seen.insert(boot.id.clone()).then_some(boot)
        })
        .collect();
    boots.sort_by_key(|b| b.finished_us);
    boots
}

/// Firmware and loader times are only in the message's text: `… 1min 2.345s (firmware) + 372ms (loader) + …`.
fn logged_span(message: &str, phase: &str) -> Option<u64> {
    let before = message.split_once(&format!(" ({phase})"))?.0;
    let span = before.rsplit(" + ").next()?;
    let span = span.strip_prefix("Startup finished in ").unwrap_or(span);
    span.split_whitespace().try_fold(0, |sum, word| {
        let unit = word.find(|c: char| c.is_ascii_alphabetic())?;
        let scale = match &word[unit..] {
            "h" => 3_600_000_000.0,
            "min" => 60_000_000.0,
            "s" => 1_000_000.0,
            "ms" => 1000.0,
            "us" => 1.0,
            _ => return None,
        };
        Some(sum + (word[..unit].parse::<f64>().ok()? * scale).round() as u64)
    })
}

fn add_changes(boots: &mut [Recorded], history: &[Transaction]) {
    for i in 1..boots.len() {
        let (since, until) = (boots[i - 1].started_us(), boots[i].started_us());
        boots[i].changes = history
            .iter()
            .filter(|t| t.end_us > since && t.end_us <= until)
            .flat_map(|t| t.changes.iter().cloned())
            .collect();
    }
}

#[cfg(test)]
mod tests;
