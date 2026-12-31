use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use schema::cgroups::cgroup_path;
use zbus::blocking::Connection;
use zbus::zvariant::Value;

use super::{Desk, Facts, Member, NORMAL, Unusual};
use crate::data::desktop::data_dirs;
use crate::data::open_files::start_time;
use crate::data::why::{Props, bus_within, get_all, object_path, take};

/// Pausing answers only once every process stands still, which one that waits for a disk puts off.
const TIMEOUT: Duration = Duration::from_secs(5);
const GROUPS: &str = "/sys/fs/cgroup";
const SYSTEMD: &str = "org.freedesktop.systemd1";
const MANAGER_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
const DBUS: &str = "org.freedesktop.DBus";

/// This user's service manager over the session bus, asked for once per piece of work.
#[derive(Default)]
pub struct Live {
    bus: OnceCell<Result<Connection, String>>,
}

/// A build under test runs on somebody's desktop and must not be able to pause it.
pub(super) fn reachable(unit: &str) -> Result<(), String> {
    let only = if cfg!(test) {
        "sysman-test-".to_owned()
    } else if cfg!(debug_assertions) {
        std::env::var("SYSMAN_DEV_CALM").unwrap_or_default()
    } else {
        return Ok(());
    };
    let name = unit.strip_prefix("app-").unwrap_or(unit);
    if only.is_empty() || !name.starts_with(&only) {
        return Err("A debug build leaves it alone; SYSMAN_DEV_CALM names what it may touch.".into());
    }
    Ok(())
}

fn numbers(text: &str) -> Vec<u32> {
    text.split_whitespace().filter_map(|n| n.parse().ok()).collect()
}

fn walk(folder: &Path, visit: &mut dyn FnMut(&Path) -> bool) {
    if !visit(folder) {
        return;
    }
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            walk(&entry.path(), visit);
        }
    }
}

fn group_of(folder: &Path) -> String {
    let path = folder.strip_prefix(GROUPS).unwrap_or(folder);
    format!("/{}", path.display())
}

fn folder_of(cgroup: &str) -> PathBuf {
    Path::new(GROUPS).join(cgroup.trim_start_matches('/'))
}

/// Path by inode of every Unix socket that has one; what a client holds has none.
fn sockets() -> HashMap<u64, String> {
    let text = fs::read_to_string("/proc/net/unix").unwrap_or_default();
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let mut fields = l.split_whitespace().skip(6);
            Some((fields.next()?.parse().ok()?, fields.next()?.to_owned()))
        })
        .collect()
}

/// Device numbers of the keyboards and mice.
fn keyboards() -> BTreeSet<u64> {
    let links = fs::read_dir("/dev/input/by-path").into_iter().flatten().flatten();
    links
        .filter(|l| {
            let name = l.file_name();
            let name = name.to_string_lossy();
            name.ends_with("-event-kbd") || name.ends_with("-event-mouse")
        })
        .filter_map(|l| fs::metadata(l.path()).ok())
        .map(|m| m.rdev())
        .collect()
}

fn libraries(maps: &str) -> Vec<String> {
    let names = maps.lines().filter_map(|l| {
        let path = &l[l.find('/')?..];
        let name = path.rsplit('/').next()?;
        name.contains(".so").then(|| name.to_owned())
    });
    names.collect::<BTreeSet<_>>().into_iter().collect()
}

fn parent_of(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

fn member(
    pid: u32,
    uid: u32,
    cgroup: &str,
    sockets: &HashMap<u64, String>,
    keyboards: &BTreeSet<u64>,
) -> Option<Member> {
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let read = |name: &str| fs::read_to_string(proc.join(name));
    let stat = read("stat").ok()?;
    let (head, rest) = stat.rsplit_once(')')?;
    let rest: Vec<&str> = rest.split_whitespace().collect();
    let status = read("status").ok()?;
    let ids = status.lines().find_map(|l| l.strip_prefix("Uid:"))?;
    let mut out = Member {
        pid,
        ppid: rest.get(1)?.parse().ok()?,
        start_ticks: rest.get(19)?.parse().ok()?,
        comm: head.split_once('(')?.1.to_owned(),
        exe: fs::read_link(proc.join("exe"))
            .ok()
            .map(|e| e.to_string_lossy().into_owned()),
        cgroup: cgroup.to_owned(),
        own: numbers(ids).iter().all(|id| *id == uid),
        libraries: read("maps").ok().map(|m| libraries(&m)),
        ..Member::default()
    };
    for fd in fs::read_dir(proc.join("fd")).into_iter().flatten().flatten() {
        let Ok(target) = fs::read_link(fd.path()) else { continue };
        let target = target.to_string_lossy();
        let socket = target.strip_prefix("socket:[").and_then(|s| s.strip_suffix(']'));
        if let Some(path) = socket.and_then(|i| sockets.get(&i.parse().ok()?)) {
            out.sockets.push(path.clone());
        } else if target.starts_with("/dev/input/") {
            out.reads_keys |= fs::metadata(fd.path()).is_ok_and(|m| keyboards.contains(&m.rdev()));
        }
    }
    Some(out)
}

fn weights_file() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    dir.is_absolute().then(|| dir.join("sysman-weights.json"))
}

fn weights() -> BTreeMap<String, u64> {
    let text = weights_file().and_then(|f| fs::read_to_string(f).ok());
    text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

impl Live {
    fn bus(&self) -> Result<&Connection, String> {
        let bus = self.bus.get_or_init(|| bus_within(false, TIMEOUT));
        bus.as_ref().map_err(Clone::clone)
    }

    fn change<B>(&self, unit: &str, method: &str, body: &B) -> Result<(), String>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        reachable(unit)?;
        self.bus()?
            .call_method(Some(SYSTEMD), MANAGER_PATH, Some(MANAGER), method, body)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

impl Desk for Live {
    fn uid(&self) -> u32 {
        rustix::process::getuid().as_raw()
    }

    fn cgroup(&self, pid: u32) -> Option<String> {
        let text = fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
        cgroup_path(&text).map(str::to_owned)
    }

    fn started(&self, pid: u32) -> Option<u64> {
        start_time(pid)
    }

    fn ancestry(&self) -> Vec<u32> {
        let own = Some(std::process::id());
        std::iter::successors(own, |pid| parent_of(*pid).filter(|p| *p > 1)).collect()
    }

    fn facts(&self, unit: &str) -> Result<Facts, String> {
        let bus = self.bus()?;
        let path = object_path(bus, SYSTEMD, MANAGER_PATH, MANAGER, "GetUnit", unit)?;
        let props = |kind: &str| get_all(bus, SYSTEMD, &path, &format!("{SYSTEMD}.{kind}"));
        let mut u = props("Unit")?;
        let mut own = props(match unit.rsplit_once('.') {
            Some((_, "scope")) => "Scope",
            Some((_, "slice")) => "Slice",
            _ => "Service",
        })?;
        let all = |u: &mut Props, keys: &[&str]| -> Vec<String> {
            let lists = keys.iter().flat_map(|k| take::<Vec<String>>(u, k));
            lists.flatten().collect()
        };
        Ok(Facts {
            control_group: take(&mut own, "ControlGroup").unwrap_or_default(),
            ties: all(&mut u, &["PartOf", "Requisite", "WantedBy", "OnSuccess", "OnFailure"]),
            needed_by: all(&mut u, &["RequiredBy", "BoundBy", "RequisiteOf"]),
            triggered_by: all(&mut u, &["TriggeredBy"]),
            bus_name: take(&mut own, "BusName").unwrap_or_default(),
            can_freeze: take(&mut u, "CanFreeze"),
            freezer: take(&mut u, "FreezerState").unwrap_or_default(),
            weight: take(&mut own, "CPUWeight").filter(|w| *w != u64::MAX),
            drop_ins: all(&mut u, &["DropInPaths"]),
            transient: take(&mut u, "Transient").unwrap_or_default(),
        })
    }

    fn members(&self, cgroup: &str) -> Result<Vec<Member>, String> {
        let (sockets, keyboards, uid) = (sockets(), keyboards(), self.uid());
        let (mut out, mut failed) = (Vec::new(), None);
        walk(&folder_of(cgroup), &mut |folder| {
            let of = group_of(folder);
            match fs::read_to_string(folder.join("cgroup.procs")) {
                Ok(pids) => out.extend(
                    numbers(&pids)
                        .into_iter()
                        .filter_map(|pid| member(pid, uid, &of, &sockets, &keyboards)),
                ),
                Err(e) => failed = Some(format!("sysman can't see what runs in it: {e}.")),
            }
            true
        });
        failed.map_or(Ok(out), Err)
    }

    fn inside(&self, cgroup: &str) -> Vec<String> {
        let entries = fs::read_dir(folder_of(cgroup)).into_iter().flatten().flatten();
        entries
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect()
    }

    fn shares_processor(&self, cgroup: &str) -> bool {
        let given = fs::read_to_string(folder_of(cgroup).join("cgroup.controllers"));
        given.is_ok_and(|g| g.split_whitespace().any(|c| c == "cpu"))
    }

    fn bus_names(&self) -> Result<Vec<(String, u32)>, String> {
        let bus = self.bus()?;
        let ask = |method: &str, name: Option<&str>| match name {
            Some(name) => bus.call_method(Some(DBUS), "/org/freedesktop/DBus", Some(DBUS), method, &(name,)),
            None => bus.call_method(Some(DBUS), "/org/freedesktop/DBus", Some(DBUS), method, &()),
        };
        let names: Vec<String> = ask("ListNames", None)
            .and_then(|m| m.body().deserialize())
            .map_err(|e| e.to_string())?;
        let known = names.into_iter().filter(|n| !n.starts_with(':'));
        Ok(known
            .filter_map(|name| {
                // a name can go between the two questions
                let answer = ask("GetConnectionUnixProcessID", Some(&name)).ok()?;
                Some((name, answer.body().deserialize().ok()?))
            })
            .collect())
    }

    fn entry(&self, id: &str) -> Option<String> {
        if id.is_empty() || id.contains('/') {
            return None;
        }
        let file = format!("applications/{id}.desktop");
        data_dirs().iter().find_map(|d| fs::read_to_string(d.join(&file)).ok())
    }

    fn unusual(&self) -> Vec<Unusual> {
        let uid = self.uid();
        let root = format!("/user.slice/user-{uid}.slice/user@{uid}.service");
        let mut out = Vec::new();
        walk(&folder_of(&root), &mut |folder| {
            let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap_or_default();
            let frozen = read("cgroup.events").lines().any(|l| l == "frozen 1");
            let low = read("cpu.weight").trim().parse().is_ok_and(|w: u64| w < NORMAL);
            if frozen || low {
                out.push(Unusual {
                    cgroup: group_of(folder),
                    frozen,
                    low,
                });
            }
            // what is inside a paused group is paused by it
            !frozen
        });
        out
    }

    fn recall(&self, unit: &str) -> Option<u64> {
        weights().get(unit).copied()
    }

    fn remember(&self, unit: &str, before: Option<u64>) -> Result<(), String> {
        let mut weights = weights();
        let known = match before {
            Some(weight) => weights.insert(unit.to_owned(), weight),
            None => weights.remove(unit),
        };
        if known == before {
            return Ok(());
        }
        let file = weights_file().ok_or("XDG_RUNTIME_DIR is not set")?;
        let next = file.with_extension("new");
        let text = serde_json::to_vec(&weights).map_err(|e| e.to_string())?;
        fs::write(&next, text)
            .and_then(|()| fs::rename(&next, &file))
            .map_err(|e| format!("Could not note its usual share: {e}"))
    }

    fn freeze(&self, unit: &str) -> Result<(), String> {
        self.change(unit, "FreezeUnit", &(unit,))
    }

    fn thaw(&self, unit: &str) -> Result<(), String> {
        self.change(unit, "ThawUnit", &(unit,))
    }

    fn weigh(&self, unit: &str, weight: Option<u64>) -> Result<(), String> {
        let value = Value::from(weight.unwrap_or(u64::MAX));
        self.change(unit, "SetUnitProperties", &(unit, true, vec![("CPUWeight", value)]))
    }
}
