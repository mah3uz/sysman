use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::CString;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use journal::Entry;
use journal::categories::ids;
use journal::findings::trusted_manager_entry;
use journal::patterns::Patterns;
use journal::reader::{Access, Fields, Filter, Seek};
use schema::processes::Process;
use schema::series::escape;

use super::Thing;
use super::facts::*;
use crate::changes::{self, Changes};
use crate::history::{History, ProcField, db_path};
use crate::live::socket_path;
use crate::startup::{self, clean};
use crate::systemd::System;
use crate::units::log::{self, Failed, LogError};
use crate::units::{self, Id, Manager, Unit};
use crate::{boot, connections, hardware, logs, now, open_files, process, why};

const DAY_S: i64 = 86_400;
const USUAL_S: i64 = 14 * DAY_S;
const USUAL_PROGRAM_S: i64 = 7 * DAY_S;
const LATEST_S: i64 = 3_600;
const LATEST_MAX_AGE_S: i64 = 300;
const QUARTER_S: i64 = 900;
const USUAL_MIN_POINTS: usize = 48;
const USUAL_MIN_POINTS_PROGRAM: usize = 24;
const EARLIER_STARTS: usize = 20;
const STARTS_COMPARED_LEAST: usize = 3;
const STARTING_US: u64 = 180_000_000;
const ASK_SOUND: Duration = Duration::from_secs(3);
const MAX_FIELD: usize = 4 * 1024;
const COMMON_MOST: usize = 20_000;
const COMMON_TIME: Duration = Duration::from_millis(1_500);
const COMMON_US: u64 = 30 * DAY_S as u64 * 1_000_000;
const BESIDE_BEFORE: usize = 3;
const BESIDE_AFTER: usize = 2;
const BESIDE_US: u64 = 60_000_000;
const NO_HISTORY: &str = "sysmand has not recorded any history yet";
const RUNTIMES: &[&str] = &[
    "python", "node", "bash", "dash", "zsh", "sh", "perl", "ruby", "java", "electron", "bwrap", "busybox", "wine",
];

type Command = (String, Vec<String>, bool, u64, u64, u64, u64, u32, i32, i32);
type Connected = Result<Box<dyn Manager>, String>;

#[derive(Default)]
pub struct Live {
    managers: [Mutex<Option<Connected>>; 2],
    table: Mutex<Vec<Process>>,
}

impl Live {
    pub fn new() -> Self {
        Self::default()
    }

    fn manager<T>(&self, user: bool, ask: impl FnOnce(&dyn Manager) -> Read<T>) -> Read<T> {
        let mut slot = self.managers[usize::from(user)]
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let connected = slot.get_or_insert_with(|| units::connect(user));
        let answer = match connected {
            Ok(m) => ask(&**m),
            Err(e) => return Err(e.clone()),
        };
        // one call that ran out of time stands for the rest, or each would wait out its own limit
        if let Err(e) = &answer
            && e.contains("did not answer")
        {
            *slot = Some(Err(e.clone()));
        }
        answer
    }
}

fn history() -> Read<History> {
    let path = db_path();
    if !path.exists() {
        return Err(NO_HISTORY.into());
    }
    History::complete_to(&path, now_s()).map_err(|e| format!("History unavailable: {e}"))
}

fn now_s() -> i64 {
    (logs::now_us() / 1_000_000) as i64
}

fn me() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

fn read(path: impl AsRef<Path>) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    Some(text.trim().to_owned()).filter(|t| !t.is_empty())
}

fn fact(u: Unit) -> UnitFact {
    UnitFact {
        exit_status: u.exit.map(|e| e.status),
        restarts: u.restarts.unwrap_or(0),
        since_us: u.since,
        name: u.name,
        user: u.user,
        description: u.description,
        load: if u.load.is_empty() { "loaded".into() } else { u.load },
        active: u.active,
        sub: u.sub,
        file_state: u.file_state,
        result: u.result,
        main_pid: u.main_pid,
        triggered_by: u.triggered_by,
        files: u.fragment.into_iter().chain(u.drop_ins).collect(),
        ..UnitFact::default()
    }
}

pub fn usual(mut values: Vec<f64>, least: usize, span_s: i64) -> Option<Usual> {
    if values.len() < least || span_s < DAY_S {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let at = |share: f64| values[((values.len() - 1) as f64 * share).round() as usize];
    Some(Usual {
        low: at(0.05),
        typical: at(0.5),
        high: at(0.95),
        days: span_s as f64 / DAY_S as f64,
    })
}

fn usual_of(h: &History, path: &str, scale: f64) -> Option<Usual> {
    let (from, to) = (now_s() - USUAL_S, now_s() - LATEST_S);
    let points = h.series(path, from, to, ((to - from) / QUARTER_S) as u32).ok()?;
    let span = points.last()?.t - points.first()?.t;
    usual(points.iter().map(|b| b.avg * scale).collect(), USUAL_MIN_POINTS, span)
}

fn latest(h: &History, path: &str) -> Option<f64> {
    let now = now_s();
    Some(h.series(path, now - LATEST_MAX_AGE_S, now + 1, 5).ok()?.last()?.avg)
}

fn stall(kind: &str) -> Option<f64> {
    let text = read(format!("/proc/pressure/{kind}"))?;
    let some = text.lines().find(|l| l.starts_with("some "))?;
    some.split_whitespace()
        .find_map(|w| w.strip_prefix("avg10="))?
        .parse()
        .ok()
}

fn meminfo(key: &str) -> Option<f64> {
    let text = read("/proc/meminfo")?;
    let line = text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?;
    line.split_whitespace().next()?.parse().ok()
}

// Browsers and editors name their helper processes differently, so the program file groups them.
fn program_name(comm: &str, exe: Option<&str>) -> String {
    let file = exe
        .map(|e| e.trim_end_matches(" (deleted)"))
        .and_then(|e| e.rsplit('/').next());
    let known = file.filter(|f| !f.is_empty() && !RUNTIMES.iter().any(|r| f.starts_with(r)));
    clean(known.unwrap_or(comm))
}

/// The unit named by the text of `/proc/<pid>/cgroup`, and whether it is the user's manager that runs it.
pub fn unit_of(cgroup: &str) -> Option<(String, bool)> {
    let path = cgroup
        .lines()
        .find_map(|l| l.strip_prefix("0::").or_else(|| l.strip_prefix("1:name=systemd:")))?;
    let unit = path
        .split('/')
        .rfind(|p| p.ends_with(".service") || p.ends_with(".scope"))?;
    let user = path.contains("/user@") && !unit.starts_with("user@");
    Some((why::unescape(unit), user))
}

fn process_fact(p: &Process) -> ProcessFact {
    let dir = PathBuf::from(format!("/proc/{}", p.pid));
    let unit = fs::read_to_string(dir.join("cgroup")).ok().and_then(|c| unit_of(&c));
    ProcessFact {
        pid: p.pid,
        ppid: p.ppid,
        start_time: p.start_time,
        name: program_name(&p.comm, p.exe.as_deref()),
        command: p.cmdline.clone(),
        state: p.state.clone(),
        cpu_pct: Some(p.cpu_pct),
        memory: p.rss_bytes,
        write_bps: p.write_bps,
        net_bps: p.net_rx_bps.zip(p.net_tx_bps).map(|(r, t)| r + t),
        mine: fs::metadata(&dir).is_ok_and(|m| m.uid() == me()),
        user_unit: unit.as_ref().is_some_and(|u| u.1),
        unit: unit.map(|u| u.0),
        replaced: p.exe.as_deref().is_some_and(|e| e.ends_with(" (deleted)")),
    }
}

fn started_s() -> Option<u64> {
    read("/proc/stat")?
        .lines()
        .find_map(|l| l.strip_prefix("btime ")?.trim().parse().ok())
}

fn own_processes() -> Vec<Process> {
    let boot = started_s().unwrap_or(0);
    // SAFETY: sysconf has no preconditions.
    let (page, ticks) = unsafe { (libc::sysconf(libc::_SC_PAGESIZE), libc::sysconf(libc::_SC_CLK_TCK)) };
    let pids = fs::read_dir("/proc").into_iter().flatten().flatten();
    pids.filter_map(|e| {
        let pid: u32 = e.file_name().to_str()?.parse().ok()?;
        let stat = open_files::proc_text(Path::new("/proc"), pid, "stat").ok()?;
        let (head, tail) = stat.rsplit_once(')')?;
        let fields: Vec<&str> = tail.split_whitespace().collect();
        Some(Process {
            pid,
            ppid: fields.get(1)?.parse().ok()?,
            comm: head.split_once('(')?.1.to_owned(),
            state: (*fields.first()?).to_owned(),
            rss_bytes: fields.get(21)?.parse::<u64>().ok()? * page.max(0) as u64,
            start_time: boot + fields.get(19)?.parse::<u64>().ok()? / ticks.max(1) as u64,
            exe: fs::read_link(e.path().join("exe"))
                .ok()
                .map(|p| p.to_string_lossy().into_owned()),
            ..Process::default()
        })
    })
    .collect()
}

fn pci_kind(class: u32) -> Option<&'static str> {
    Some(match class >> 8 {
        0x0401 | 0x0403 => "sound card",
        0x0280 => "wireless network card",
        0x0200 => "wired network card",
        0x0300..=0x0302 | 0x0380 => "graphics card",
        0x0101 | 0x0104..=0x0108 => "disk controller",
        0x0c03 => "usb controller",
        _ => return None,
    })
}

fn wifi_blocks() -> Vec<(Option<String>, bool)> {
    let entries = fs::read_dir("/sys/class/rfkill")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path());
    let wifi = entries.filter(|p| read(p.join("type")).as_deref() == Some("wlan"));
    wifi.filter_map(|p| {
        let is = |f: &str| read(p.join(f)).as_deref() == Some("1");
        (is("soft") || is("hard")).then(|| (read(p.join("name")), is("hard")))
    })
    .collect()
}

fn joined(parts: [Option<&str>; 2], or: &str) -> String {
    let text = parts.into_iter().flatten().collect::<Vec<_>>().join(" ");
    clean(if text.is_empty() { or } else { &text })
}

pub fn devices_of(inv: &hardware::Inventory, blocked: &[(Option<String>, bool)]) -> Vec<DeviceFact> {
    let mut out = Vec::new();
    let mut slots: BTreeMap<&str, String> = BTreeMap::new();
    for n in &inv.nets {
        let slot = n.bus.as_deref().and_then(|b| b.strip_prefix("PCI "));
        let pci = slot.and_then(|s| inv.pci.iter().find(|p| p.slot == s));
        slots.extend(pci.map(|p| (p.slot.as_str(), format!("net:{}", n.name))));
        let label = pci.map_or_else(
            || "Network adapter".to_owned(),
            |p| joined([p.vendor.as_deref(), p.device.as_deref()], &p.slot),
        );
        let block = blocked.iter().find(|b| n.wireless && (b.0.is_none() || b.0 == n.phy));
        let down = n.state.as_deref() == Some("down") && block.is_none();
        let kind = if n.wireless {
            "wireless network card"
        } else {
            "wired network card"
        };
        out.push(DeviceFact {
            id: format!("net:{}", n.name),
            label: format!("{label} ({})", n.name),
            kind: kind.into(),
            names: [Some(n.name.clone()), slot.map(str::to_owned)]
                .into_iter()
                .flatten()
                .collect(),
            driver: n.driver.clone(),
            off: block.map(|b| {
                if b.1 {
                    "it is switched off by a switch or key"
                } else {
                    "it is switched off"
                }
                .into()
            }),
            turn_on: block.filter(|b| !b.1).map(|_| "rfkill unblock wifi".into()),
            down: down.then(|| {
                if n.wireless {
                    "it is not connected to a network"
                } else {
                    "no cable is connected"
                }
                .into()
            }),
            ..DeviceFact::default()
        });
    }
    for p in inv.pci.iter().filter(|p| !slots.contains_key(p.slot.as_str())) {
        let known = pci_kind(p.class);
        let name = p.class_name.as_deref().unwrap_or("pci device").to_lowercase();
        out.push(DeviceFact {
            id: format!("pci:{}", p.slot),
            label: joined([p.vendor.as_deref(), p.device.as_deref()], &p.slot),
            kind: known.map_or(name, str::to_owned),
            names: vec![p.slot.clone()],
            driver: p.driver.clone(),
            needs_driver: known.is_some(),
            ..DeviceFact::default()
        });
    }
    for u in inv.usb.iter().filter(|u| !u.root) {
        let has = |d: &str| u.drivers.iter().any(|x| x == d);
        let radio = u.class == 0xe0;
        if radio && !u.drivers.is_empty() {
            continue;
        }
        let kind = match () {
            _ if radio => "bluetooth adapter",
            _ if has("snd-usb-audio") => "sound card",
            _ if has("usblp") || u.class == 7 => "printer",
            _ if has("usb-storage") || has("uas") => "usb disk",
            _ => "usb device",
        };
        out.push(DeviceFact {
            id: format!("usb:{}", u.port),
            label: clean(&u.title()),
            kind: kind.into(),
            names: vec![format!("usb {}", u.port)],
            driver: u.drivers.first().cloned(),
            needs_driver: radio,
            ..DeviceFact::default()
        });
    }
    if !out.iter().any(|d| d.kind == "sound card") {
        out.extend(inv.sound.iter().map(|s| DeviceFact {
            id: format!("sound:{}", s.index),
            label: clean(&s.name),
            kind: "sound card".into(),
            names: vec![s.driver.clone()],
            driver: Some(s.driver.clone()),
            ..DeviceFact::default()
        }));
    }
    for b in &inv.bluetooth {
        let off = b.radio.as_deref().filter(|r| r.starts_with("Off"));
        let hard = off.is_some_and(|r| r.contains("hard"));
        out.push(DeviceFact {
            id: format!("bt:{}", b.name),
            label: clean(
                b.chip
                    .as_deref()
                    .filter(|c| !c.is_empty())
                    .unwrap_or("Bluetooth adapter"),
            ),
            kind: "bluetooth adapter".into(),
            names: vec![b.name.clone()],
            off: off.map(|_| {
                if hard {
                    "it is switched off by a switch or key"
                } else {
                    "it is switched off"
                }
                .into()
            }),
            turn_on: off.filter(|_| !hard).map(|_| "rfkill unblock bluetooth".into()),
            ..DeviceFact::default()
        });
    }
    out.extend(inv.displays.iter().map(|d| DeviceFact {
        id: format!("display:{}-{}", d.card, d.connector),
        label: clean(&d.name),
        kind: "display".into(),
        names: vec![d.connector.clone()],
        ..DeviceFact::default()
    }));
    out.extend(
        inv.supplies
            .iter()
            .filter(|s| s.is_system_battery())
            .map(|s| DeviceFact {
                id: format!("power:{}", s.name),
                label: format!("Battery {}", clean(&s.name)),
                kind: "battery".into(),
                names: vec![s.name.clone()],
                ..DeviceFact::default()
            }),
    );
    out
}

fn sysfs_devices() -> Vec<DeviceFact> {
    let names = |dir: &str| {
        let mut names: Vec<String> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    let mut out = Vec::new();
    for name in names("/sys/class/video4linux") {
        let dir = Path::new("/sys/class/video4linux").join(&name);
        if read(dir.join("index")).as_deref() == Some("0") {
            out.push(DeviceFact {
                id: format!("video:{name}"),
                label: clean(&read(dir.join("name")).unwrap_or_else(|| "Camera".into())),
                kind: "camera".into(),
                node: Some(format!("/dev/{name}")),
                names: vec![name],
                ..DeviceFact::default()
            });
        }
    }
    for name in names("/sys/class/block") {
        let dir = Path::new("/sys/class/block").join(&name);
        if dir.join("partition").exists() || !dir.join("device").exists() {
            continue;
        }
        let model = read(dir.join("device/model"));
        // the kernel names an NVMe drive by its controller, "nvme0", as well as by its disk
        let controller = name
            .strip_prefix("nvme")
            .and_then(|n| n.split_once('n'))
            .map(|(n, _)| format!("nvme{n}"));
        out.push(DeviceFact {
            id: format!("disk:{name}"),
            label: format!("{} ({name})", clean(model.as_deref().unwrap_or("Disk"))),
            kind: "disk".into(),
            names: [Some(name), controller].into_iter().flatten().collect(),
            ..DeviceFact::default()
        });
    }
    out
}

pub fn parse_sinks(info: &str, list: &str) -> Option<DeviceFact> {
    let default = info.lines().find_map(|l| l.strip_prefix("Default Sink: "))?.trim();
    let mut fact = DeviceFact {
        id: "sound:output".into(),
        kind: "sound output".into(),
        ..DeviceFact::default()
    };
    if default == "auto_null" || default == "@DEFAULT_SINK@" || default.is_empty() {
        fact.label = "Sound output".into();
        fact.off = Some("no output is available, so sound goes nowhere".into());
        return Some(fact);
    }
    let of = |block: &str, key: &str| {
        let line = block.lines().find_map(|l| l.trim_start().strip_prefix(key));
        line.map(|v| v.trim().to_owned())
    };
    let sink = list
        .split("\nSink #")
        .find(|b| of(b, "Name: ").as_deref() == Some(default))?;
    fact.label = clean(&of(sink, "Description: ").unwrap_or_else(|| default.to_owned()));
    let levels: Vec<u32> = of(sink, "Volume: ")
        .iter()
        .flat_map(|v| v.split_whitespace())
        .filter_map(|w| w.strip_suffix('%')?.parse().ok())
        .collect();
    if of(sink, "Mute: ").as_deref() == Some("yes") {
        fact.off = Some("it is muted".into());
        fact.turn_on = Some("pactl set-sink-mute @DEFAULT_SINK@ 0".into());
    } else if !levels.is_empty() && levels.iter().all(|l| *l == 0) {
        fact.off = Some("its volume is at 0 %".into());
        fact.turn_on = Some("pactl set-sink-volume @DEFAULT_SINK@ 40%".into());
    }
    let port = of(sink, "Active Port: ");
    let line = port.and_then(|p| sink.lines().find(|l| l.trim_start().starts_with(&format!("{p}: "))));
    if line.is_some_and(|l| l.contains("not available")) {
        fact.down = Some("nothing is plugged into it".into());
    }
    Some(fact)
}

pub fn line_of(e: &Entry, me: u32) -> Option<Line> {
    let get = |k: &str| e.get(k);
    let own = get("_UID").and_then(|u| u.parse::<u32>().ok());
    let text: String = e.message().chars().take(1_000).collect();
    let mut line = Line {
        t_us: e.t_us,
        kernel: get("_TRANSPORT") == Some("kernel"),
        priority: e.priority(),
        program: clean(get("_COMM").or(get("SYSLOG_IDENTIFIER")).unwrap_or("")),
        text,
        ..Line::default()
    };
    if line.kernel {
        let since: Option<u64> = get("_SOURCE_MONOTONIC_TIMESTAMP").and_then(|t| t.parse().ok());
        line.starting = since.is_some_and(|t| t < STARTING_US);
        if let Some((_, killed)) = line.text.split_once("ut of memory: Killed process ") {
            let (pid, rest) = killed.split_once(" (")?;
            line.kind = LineKind::OutOfMemory;
            line.pid = pid.parse().ok();
            line.program = clean(rest.split_once(')')?.0);
        }
        return Some(line);
    }
    // any user may log this message ID; only the crash handler's own word counts
    let handler = get("_SYSTEMD_UNIT").is_some_and(|u| u.starts_with("systemd-coredump@"));
    if get("MESSAGE_ID") == Some(ids::COREDUMP) && (own == Some(0) || handler) {
        line.kind = LineKind::Crash;
        line.program = program_name(get("COREDUMP_COMM")?, get("COREDUMP_EXE"));
        line.pid = get("COREDUMP_PID").and_then(|p| p.parse().ok());
        line.text = line.text.lines().next().unwrap_or_default().to_owned();
        return Some(line);
    }
    let service = |u: &&str| u.ends_with(".service") && !u.starts_with("user@") && !u.starts_with("app-");
    let (unit, user) = if trusted_manager_entry(e, me) {
        (get("UNIT").or(get("USER_UNIT")), get("USER_UNIT").is_some())
    } else if get("_SYSTEMD_USER_UNIT").is_some() {
        (get("_SYSTEMD_USER_UNIT").filter(|_| own == Some(me)), true)
    } else {
        (get("_SYSTEMD_UNIT"), false)
    };
    line.unit = unit.filter(service).map(str::to_owned);
    line.user = user;
    Some(line)
}

impl Machine for Live {
    fn now_us(&self) -> u64 {
        logs::now_us()
    }

    fn cores(&self) -> u32 {
        std::thread::available_parallelism().map_or(1, |n| n.get() as u32)
    }

    fn units(&self, user: bool) -> Read<Vec<UnitFact>> {
        let units = self.manager(user, |m| units::list(m, user))?;
        Ok(units.into_iter().map(fact).collect())
    }

    fn unit(&self, name: &str, user: bool) -> Read<UnitFact> {
        let id = Id {
            name: name.to_owned(),
            user,
        };
        let (unit, props) = self.manager(user, |m| {
            units::read(m, &id).map_err(|e| match e {
                units::ReadError::Gone => "it is gone".to_owned(),
                units::ReadError::Failed(e) => e,
            })
        })?;
        let list = |key: &str| units::get::<Vec<String>>(&props, key).unwrap_or_default();
        let needs: BTreeSet<String> = ["Requires", "Requisite", "BindsTo"]
            .into_iter()
            .flat_map(list)
            .collect();
        // slices, targets and the root mount are needed by nearly everything, so they link nothing
        let linking = |n: &String| [".service", ".socket", ".mount"].iter().any(|k| n.ends_with(k)) && n != "-.mount";
        let text = |key: &str| units::get::<String>(&props, key).unwrap_or_default();
        let tried = units::get::<u64>(&props, "ConditionTimestamp").is_some_and(|t| t > 0);
        let commands = units::get::<Vec<Command>>(&props, "ExecStart").unwrap_or_default();
        let settings = units::get::<Vec<(String, bool)>>(&props, "EnvironmentFiles").unwrap_or_default();
        let named = commands
            .iter()
            .flat_map(|c| &c.1)
            .skip(1)
            .filter(|a| a.starts_with('/'));
        let named = named.chain(settings.iter().map(|s| &s.0)).cloned();
        let pid = units::get::<u32>(&props, "ExecMainPID").filter(|p| *p > 0);
        let main = unit.invocation.clone().zip(pid);
        let known = fact(unit);
        Ok(UnitFact {
            needs: needs.into_iter().filter(linking).collect(),
            one_shot: text("Type") == "oneshot",
            skipped: tried && units::get::<bool>(&props, "ConditionResult") == Some(false),
            needed_by: ["RequiredBy", "RequisiteOf", "BoundBy"]
                .into_iter()
                .flat_map(list)
                .collect(),
            runs_as: text("User"),
            program: commands.first().map(|c| c.0.clone()),
            folder: Some(text("WorkingDirectory")).filter(|f| f.starts_with('/')),
            files: known.files.iter().cloned().chain(named).collect(),
            guarded: !["", "no"].contains(&text("ProtectSystem").as_str()),
            main,
            ..known
        })
    }

    fn processes(&self) -> (Vec<ProcessFact>, Option<String>) {
        let asked = socket_path().ok_or("is not running").and_then(|p| {
            process::table(&p).map_err(|e| match e.downcast_ref().map(std::io::Error::kind) {
                Some(ErrorKind::NotFound | ErrorKind::ConnectionRefused) => "is not running",
                _ => "did not answer",
            })
        });
        let silent = asked.as_ref().err().copied();
        let rows = asked.map_or_else(|_| own_processes(), |t| t.rows);
        let programs = rows
            .iter()
            .filter(|p| p.pid != 2 && p.ppid != 2 && p.pid != std::process::id());
        let mut facts: Vec<ProcessFact> = programs.map(process_fact).collect();
        if silent.is_some() {
            facts.iter_mut().for_each(|p| p.cpu_pct = None);
        }
        let unread = if let Some(why) = silent {
            Some(format!("How much each program uses is not known: sysmand {why}"))
        } else if facts.iter().all(|p| p.net_bps.is_none()) {
            Some("What each program sends and receives is only known with the helper".into())
        } else {
            None
        };
        *self.table.lock().unwrap_or_else(PoisonError::into_inner) = rows;
        (facts, unread)
    }

    fn devices(&self) -> Read<Vec<DeviceFact>> {
        let mut devices = devices_of(&hardware::read_inventory(), &wifi_blocks());
        devices.extend(sysfs_devices());
        if devices.is_empty() {
            return Err("This system shows no hardware, as in a container".into());
        }
        Ok(devices)
    }

    fn sound_output(&self) -> Read<Option<DeviceFact>> {
        let running = own_processes().into_iter().any(|p| {
            ["pipewire-pulse", "pulseaudio"].contains(&p.comm.as_str())
                && fs::metadata(format!("/proc/{}", p.pid)).is_ok_and(|m| m.uid() == me())
        });
        // asking when none runs could start one
        if !running {
            return Err("No sound server that can be asked is running for this user".into());
        }
        let cancel = AtomicBool::new(false);
        let ask = |args: &[&str]| match changes::run_within(ASK_SOUND, &cancel, "pactl", args) {
            Ok(ran) if ran.ok => Ok(ran.stdout),
            Ok(_) => Err("The sound server did not answer".to_owned()),
            Err(e) => Err(format!("Mute and volume could not be read: pactl {e}")),
        };
        Ok(parse_sinks(&ask(&["info"])?, &ask(&["list", "sinks"])?))
    }

    fn volumes(&self) -> (Vec<VolumeFact>, Option<String>) {
        let mounts = match fs::read_to_string("/proc/self/mountinfo") {
            Ok(mounts) => mounts,
            Err(e) => return (Vec::new(), Some(format!("Mounts could not be read ({e})"))),
        };
        let now = now_s();
        let recorded = history()
            .and_then(|h| now::load_disks(&h, now))
            .map(|d| d.volumes)
            .unwrap_or_default();
        let (mut out, mut unread) = (Vec::new(), Vec::new());
        let watched = now::watched(&mounts, now::removable);
        let spaces = now::spaces(&watched);
        for (mount, space) in watched.into_iter().zip(spaces) {
            let now::Space { total, used, available } = match space {
                Ok(space) if space.total > 0 => space,
                Ok(_) => continue,
                Err(why) => {
                    unread.push(format!("{mount}: {why}"));
                    continue;
                }
            };
            let mut volume = VolumeFact {
                total,
                used,
                available,
                ..VolumeFact::default()
            };
            if let Some(v) = recorded.iter().find(|v| v.mount == mount) {
                volume.days_until_full = now::days_until_full(v, now as f64).ok().flatten();
                let day = v.used.iter().find(|p| p.0 >= (now - DAY_S) as f64);
                volume.grew_day = day.map(|p| used as f64 - p.1).filter(|_| v.used.len() > 1);
                let (first, last) = (v.used.first(), day);
                volume.usual_growth_day = first.zip(last).and_then(|(a, b)| {
                    let days = (b.0 - a.0) / DAY_S as f64;
                    (days >= 1.).then(|| (b.1 - a.1) / days)
                });
            }
            volume.mount = mount;
            out.push(volume);
        }
        (out, (!unread.is_empty()).then(|| unread.join("; ")))
    }

    fn measures(&self) -> (Vec<Measure>, Option<String>) {
        let mut out = Vec::new();
        let mut add = |thing: Thing, what, label: &str, now: Option<f64>, usual| {
            out.extend(now.map(|now| Measure {
                thing,
                what,
                label: label.to_owned(),
                now,
                usual,
            }));
        };
        let total = meminfo("MemTotal").filter(|t| *t > 0.);
        let free = meminfo("MemAvailable").zip(total).map(|(a, t)| 100. * a / t);
        let h = history();
        let stored = h.as_ref().ok();
        let usual = |path: &str, scale| stored.and_then(|h| usual_of(h, path, scale));
        let of_memory = total.and_then(|t| usual("/memory/available_bytes", 100. / (t * 1024.)));
        add(
            Thing::Computer,
            What::MemoryAvailablePct,
            "Free memory",
            free,
            of_memory,
        );
        add(
            Thing::Computer,
            What::MemoryStall,
            "Waiting for memory",
            stall("memory"),
            None,
        );
        add(Thing::Computer, What::DiskStall, "Waiting for disks", stall("io"), None);
        for (path, what, label) in [
            ("/cpu/total_pct", What::Cpu, "Processor"),
            ("/cpu/temp_c", What::Temperature, "Processor temperature"),
        ] {
            add(
                Thing::Computer,
                what,
                label,
                stored.and_then(|h| latest(h, path)),
                usual(path, 1.),
            );
        }
        for e in fs::read_dir("/sys/class/net").into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !e.path().join("device").exists() || read(e.path().join("operstate")).as_deref() != Some("up") {
                continue;
            }
            let thing = || Thing::Device(format!("net:{name}"));
            let path = |field: &str| format!("/net/interfaces/{}/{field}", escape(&name));
            let wireless = e.path().join("wireless").exists() || e.path().join("phy80211").exists();
            if wireless {
                // the rate of a wireless link follows its use, so only the signal is compared
                let signal = stored.and_then(|h| latest(h, &path("signal_dbm")));
                add(thing(), What::Signal, "Signal", signal, usual(&path("signal_dbm"), 1.));
            } else {
                let speed = read(e.path().join("speed"))
                    .and_then(|s| s.parse().ok())
                    .filter(|s: &f64| *s > 0.);
                add(
                    thing(),
                    What::LinkSpeed,
                    "Link speed",
                    speed,
                    usual(&path("link_mbps"), 1.),
                );
            }
        }
        (out, h.err())
    }

    fn usual_of_program(&self, name: &str, what: What) -> Read<Option<Usual>> {
        let comms: BTreeSet<String> = {
            let table = self.table.lock().unwrap_or_else(PoisonError::into_inner);
            let own = table.iter().filter(|p| program_name(&p.comm, p.exe.as_deref()) == name);
            own.map(|p| p.comm.clone()).collect()
        };
        let h = history()?;
        let (from, to) = (now_s() - USUAL_PROGRAM_S, now_s() - LATEST_S);
        let failed = |e: anyhow::Error| format!("History unavailable: {e}");
        let ids = h
            .procs_named(&comms.into_iter().collect::<Vec<_>>(), from)
            .map_err(failed)?;
        let field = if what == What::Memory {
            ProcField::Rss
        } else {
            ProcField::Cpu
        };
        let points = h
            .procs_sum(&ids, field, from, to, ((to - from) / QUARTER_S) as u32)
            .map_err(failed)?;
        let span = points.last().map_or(0, |l| l.t - points[0].t);
        Ok(usual(
            points.iter().map(|b| b.avg).collect(),
            USUAL_MIN_POINTS_PROGRAM,
            span,
        ))
    }

    fn restart_needed(&self) -> Option<Vec<String>> {
        now::restart_needed(Path::new("/")).ok().flatten()
    }

    fn log(&self, from_us: u64, to_us: u64, stop: Stop, each: &mut dyn FnMut(Line)) -> Read<LogEnd> {
        const FIELDS: &[&str] = &[
            "MESSAGE",
            "MESSAGE_ID",
            "PRIORITY",
            "SYSLOG_IDENTIFIER",
            "UNIT",
            "USER_UNIT",
            "COREDUMP_COMM",
            "COREDUMP_EXE",
            "COREDUMP_PID",
            "_COMM",
            "_PID",
            "_UID",
            "_TRANSPORT",
            "_SOURCE_MONOTONIC_TIMESTAMP",
            "_SYSTEMD_UNIT",
            "_SYSTEMD_USER_UNIT",
        ];
        let status = logs::status();
        if status.no_journal {
            return Err("This system keeps no journal".into());
        }
        let failed = |e: anyhow::Error| format!("The journal could not be read ({e})");
        let mut journal = logs::open_journal().map_err(failed)?;
        let warnings = ["0", "1", "2", "3", "4"].map(|p| ("PRIORITY", p));
        journal
            .set_data_threshold(MAX_FIELD)
            .and_then(|()| journal.set_filter(&Filter::default().any(warnings)))
            .and_then(|()| journal.seek(Seek::Realtime(to_us.saturating_add(1))))
            .map_err(failed)?;
        let mut crashed = HashSet::new();
        let mut reached_us = to_us;
        let mut cut = false;
        while let Some(e) = journal.previous(Fields::Only(FIELDS)).map_err(failed)? {
            if e.t_us < from_us {
                reached_us = from_us;
                break;
            }
            reached_us = reached_us.min(e.t_us);
            if stop.now() {
                cut = true;
                break;
            }
            if let Some(line) = line_of(&e, me()) {
                // the kernel and the crash handler may both report one end
                if line.kind == LineKind::Message || line.pid.is_none_or(|p| crashed.insert(p)) {
                    each(line);
                }
            }
        }
        let own_only = status.access == Access::OwnOnly;
        let cut = cut && !own_only;
        let unread = if own_only {
            Some("Only your own journal can be read".to_owned())
        } else if cut {
            Some("The journal was too large to read all of the last days".to_owned())
        } else {
            (!status.crash_reports).then(|| "Without systemd-coredump, crashes of programs are not recorded".to_owned())
        };
        Ok(LogEnd {
            reached_us,
            unread,
            cut,
            only_crashes: !own_only && !cut,
        })
    }

    fn changes(&self, from_us: u64, to_us: u64, stop: Stop) -> Changes {
        changes::load(from_us, to_us, stop.cancel)
    }

    fn happened(&self, from_us: u64, to_us: u64, stop: Stop) -> Changes {
        changes::happened(from_us, to_us, stop.cancel)
    }

    fn start_up(&self) -> Read<StartUp> {
        let now = boot::read()?;
        if now.starting {
            return Err("The computer is still starting".into());
        }
        let us = |v: Option<u64>| v.unwrap_or(0) as f64 / 1e6;
        let on_path: HashSet<&str> = now.chain.iter().map(|l| l.name.as_str()).collect();
        let mut out = StartUp {
            began_us: started_s().map(|s| s * 1_000_000),
            total_s: now.phases.iter().map(|p| us(p.length_us)).sum(),
            starts: 1,
            units: now
                .longest()
                .into_iter()
                .filter(|u| u.length_us.is_some_and(|l| l >= 1_000_000))
                .map(|u| Activation {
                    name: u.name.clone(),
                    took_s: us(u.length_us),
                    on_path: on_path.contains(u.name.as_str()),
                })
                .collect(),
            ..StartUp::default()
        };
        match boot::read_trend() {
            Ok(mut starts) => {
                starts.pop();
                let from = starts.len().saturating_sub(EARLIER_STARTS);
                let mut totals: Vec<f64> = starts[from..].iter().map(|b| b.total_us() as f64 / 1e6).collect();
                totals.sort_by(f64::total_cmp);
                if totals.len() >= STARTS_COMPARED_LEAST {
                    out.usual_s = Some(totals[totals.len() / 2]);
                    out.longest_usual_s = Some(totals[(totals.len() - 1) * 9 / 10]);
                }
                out.starts += totals.len() as u32;
            }
            Err(e) => out.unread = Some(e),
        }
        Ok(out)
    }

    fn holders(&self, node: &str, _: Stop) -> Read<Vec<Holder>> {
        let users = open_files::users_of(open_files::Target::Path(node.into()), &Arc::default())?;
        let table = self.table.lock().unwrap_or_else(PoisonError::into_inner);
        let pids = users.found.answer.processes.iter().map(|p| p.pid);
        Ok(pids
            .filter_map(|pid| {
                let p = table.iter().find(|p| p.pid == pid)?;
                Some(Holder {
                    pid,
                    name: program_name(&p.comm, p.exe.as_deref()),
                })
            })
            .collect())
    }

    fn about(&self, pid: u32, start_time: u64) -> (Vec<String>, Vec<String>) {
        let table = self.table.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let why = why::explain(pid, start_time, &table);
        let lines = [Some(why.sentence), why.if_you_end]
            .into_iter()
            .flatten()
            .chain(why.facts)
            .collect();
        (lines, why.chain)
    }

    fn failed_run(&self, unit: &UnitFact, at_us: Option<u64>) -> Read<Option<Failed>> {
        let id = Id {
            name: unit.name.clone(),
            user: unit.user,
        };
        let main = unit.main.as_ref().map(|(run, pid)| (run.as_str(), *pid));
        log::failed(&id, me(), main, at_us).map_err(|e| match e {
            LogError::NotPermitted => "Only your own journal can be read".into(),
            LogError::Failed(e) => format!("The journal could not be read ({e})"),
        })
    }

    fn path(&self, path: &str) -> PathFact {
        let mut fact = PathFact {
            path: path.to_owned(),
            ..PathFact::default()
        };
        match fs::metadata(path) {
            Ok(m) => {
                fact.there = Some(true);
                fact.mode = m.mode() & 0o7777;
                fact.owner = logs::user_name(m.uid()).unwrap_or_else(|| m.uid().to_string());
            }
            Err(e) if [libc::ENOENT, libc::ENOTDIR].contains(&e.raw_os_error().unwrap_or(0)) => {
                fact.there = Some(false);
                fact.package = self.package_of(path);
                fact.again = install_again();
            }
            Err(_) => {}
        }
        let above = Path::new(path).ancestors().find(|p| p.exists());
        fact.read_only = above.and_then(|p| p.to_str()).is_some_and(is_read_only);
        fact
    }

    fn port(&self, port: u16) -> Read<PortFact> {
        let asked = socket_path()
            .ok_or_else(|| "no session folder".to_owned())
            .and_then(|p| process::listeners(&p).map_err(|e| e.to_string()));
        let all = asked.map(|l| l.listeners).or_else(|_| {
            schema::listeners::read_net(Path::new("/proc/net")).map_err(|e| format!("Ports could not be read ({e})"))
        })?;
        let own: Vec<_> = all.into_iter().filter(|l| l.port == port).collect();
        let mut by: Vec<Holder> = Vec::new();
        for h in own.iter().flat_map(|l| &l.holders) {
            if !by.iter().any(|b| b.name == h.comm) {
                by.push(Holder {
                    pid: h.pid,
                    name: h.comm.clone(),
                });
            }
        }
        Ok(PortFact {
            port,
            open: !own.is_empty(),
            by,
            usual: connections::service(schema::connections::Proto::Tcp, port).map(str::to_owned),
        })
    }

    fn package_of(&self, path: &str) -> Option<String> {
        startup::owner(Path::new("/"), &System, Path::new(path)).ok().flatten()
    }

    fn common(&self, line: &AskedLine, stop: Stop) -> Read<Common> {
        let failed = |e: anyhow::Error| format!("The journal could not be read ({e})");
        let from = |name: &str| match &line.unit {
            _ if name == "kernel" => vec![("_TRANSPORT", name.to_owned())],
            Some((unit, false)) => vec![("_SYSTEMD_UNIT", unit.clone()), ("UNIT", unit.clone())],
            Some((unit, true)) => vec![("_SYSTEMD_USER_UNIT", unit.clone()), ("USER_UNIT", unit.clone())],
            None => vec![
                ("SYSLOG_IDENTIFIER", name.to_owned()),
                ("_COMM", name.to_owned()),
                ("_SYSTEMD_UNIT", format!("{name}.service")),
            ],
        };
        let filter = Filter::default().any(from(&line.source));
        let mut journal = logs::open_journal().map_err(failed)?;
        journal
            .set_data_threshold(MAX_FIELD)
            .and_then(|()| journal.set_filter(&filter))
            .map_err(failed)?;
        let mut out = Common::default();
        if let Some(at) = line.at_us {
            let mut take = |forward: bool, most: usize| {
                let from = if forward { at.saturating_add(1) } else { at };
                journal.seek(Seek::Realtime(from)).map_err(failed)?;
                let mut found = Vec::new();
                while found.len() < most {
                    let next = if forward {
                        journal.next(Fields::All)
                    } else {
                        journal.previous(Fields::All)
                    };
                    match next.map_err(failed)? {
                        Some(e) if e.t_us.abs_diff(at) <= BESIDE_US => found.extend(line_of(&e, me())),
                        _ => break,
                    }
                }
                Ok::<_, String>(found)
            };
            out.beside = take(false, BESIDE_BEFORE + 1)?;
            out.beside.reverse();
            out.beside.extend(take(true, BESIDE_AFTER)?);
        }
        let now = logs::now_us();
        let (began, mut patterns) = (std::time::Instant::now(), Patterns::default());
        let asked = patterns.add(&line.source, None, &line.text, 6, line.at_us.unwrap_or(now));
        out.read_from_us = now.saturating_sub(COMMON_US);
        journal.seek(Seek::Tail).map_err(failed)?;
        let mut read = 0;
        while let Some(e) = journal
            .previous(Fields::Only(&[
                "MESSAGE",
                "PRIORITY",
                "SYSLOG_IDENTIFIER",
                "_COMM",
                "_TRANSPORT",
                "_SYSTEMD_UNIT",
                "_SYSTEMD_USER_UNIT",
            ]))
            .map_err(failed)?
        {
            if e.t_us < out.read_from_us {
                break;
            }
            read += 1;
            if read > COMMON_MOST || began.elapsed() > COMMON_TIME || stop.now() {
                out.read_from_us = e.t_us;
                break;
            }
            patterns.add(&line.source, None, e.message(), 6, e.t_us);
        }
        let like = patterns.get(asked);
        (out.count, out.first_us) = (like.count.saturating_sub(1), like.first_us);
        Ok(out)
    }
}

fn is_read_only(path: &str) -> bool {
    let Ok(path) = CString::new(path) else { return false };
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `path` is NUL-terminated and `s` is a valid place for the result, which was zeroed before.
    unsafe { libc::statvfs(path.as_ptr(), s.as_mut_ptr()) == 0 && s.assume_init().f_flag & libc::ST_RDONLY != 0 }
}

fn install_again() -> Option<String> {
    let managers = [
        ("/var/lib/pacman/local", "sudo pacman -S"),
        ("/var/lib/dpkg/info", "sudo apt install --reinstall"),
        ("/usr/bin/zypper", "sudo zypper install --force"),
        ("/usr/bin/dnf", "sudo dnf reinstall"),
    ];
    let own = managers.iter().find(|(sign, _)| Path::new(sign).exists());
    own.map(|(_, command)| (*command).to_owned())
}
