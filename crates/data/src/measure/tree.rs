use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process};

use super::super::find_files::shown;
use super::{Missing, Numbers, Reading};

const ROUNDS: u32 = 10;
const ROUND: Duration = Duration::from_millis(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub pid: i32,
    pub name: String,
}

pub(super) enum Place {
    /// The control group that only this command is in.
    Group(PathBuf),
    /// All that did not leave the session of this process, for want of a group.
    Session(i32, Missing),
}

pub(super) struct Tree {
    pub place: Place,
    /// A process of sysman's own that keeps the group there until its numbers were read.
    pub holder: Option<i32>,
}

/// Reads the line of `/proc/self/cgroup` that the command was started with.
pub(super) fn group(groups: &Path, line: &str, unit: &str) -> Result<PathBuf, Missing> {
    let below = Path::new(line.strip_prefix("0::/").ok_or(Missing::OldGroups)?);
    let folder = groups.join(below);
    // anything else is a group with other programs in it, which would be counted and ended too
    let own = below.file_name().is_some_and(|name| name == unit);
    if own && folder.is_dir() {
        Ok(folder)
    } else {
        Err(Missing::NoSession)
    }
}

impl Tree {
    pub fn processes(&self) -> Vec<Process> {
        let mut pids = Vec::new();
        match &self.place {
            Place::Group(folder) => members(folder, &mut pids),
            Place::Session(session, _) => in_session(*session, &mut pids),
        }
        pids.retain(|&pid| pid > 1 && Some(pid) != self.holder);
        let name = |pid| fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        let named = |pid| Process {
            pid,
            name: shown(name(pid).trim_end()),
        };
        pids.into_iter().map(named).collect()
    }

    pub fn signal(&self, signal: Signal) {
        for process in self.processes() {
            if let Some(pid) = Pid::from_raw(process.pid) {
                kill_process(pid, signal).ok();
            }
        }
    }

    pub fn kill(&self) {
        if let Place::Group(folder) = &self.place
            && fs::write(folder.join("cgroup.kill"), "1").is_ok()
        {
            return;
        }
        for _ in 0..ROUNDS {
            self.signal(Signal::KILL);
            thread::sleep(ROUND);
        }
    }

    pub fn now(&self) -> Numbers {
        self.numbers("memory.current")
    }

    pub fn total(&self) -> Numbers {
        self.numbers("memory.peak")
    }

    fn numbers(&self, memory: &str) -> Numbers {
        let folder = match &self.place {
            Place::Group(folder) => folder,
            Place::Session(_, why) => return Numbers::none(*why),
        };
        if !folder.is_dir() {
            return Numbers::none(Missing::Gone);
        }
        let read = |name: &str| fs::read_to_string(folder.join(name)).ok();
        let cpu = read("cpu.stat").unwrap_or_default();
        let stat = read("memory.stat").ok_or(Missing::NoMemoryCount);
        let highest = match read(memory).and_then(|text| text.trim().parse().ok()) {
            Some(bytes) => Ok(bytes),
            None if folder.join("memory.current").exists() => Err(Missing::OldKernel),
            None => Err(Missing::NoMemoryCount),
        };
        let disk = read("io.stat").ok_or(Missing::NoDiskCount);
        Numbers {
            user_us: field(&cpu, "user_usec").ok_or(Missing::Gone),
            system_us: field(&cpu, "system_usec").ok_or(Missing::Gone),
            memory: highest,
            files: stat.and_then(|stat| {
                let part = |name| field(&stat, name).ok_or(Missing::NoMemoryCount);
                Ok(part("active_file")? + part("inactive_file")?)
            }),
            read: disk.as_ref().map(|io| sum(io, "rbytes=", stacked)).map_err(|why| *why),
            written: disk.map(|io| sum(&io, "wbytes=", stacked)),
        }
    }

    pub fn ran_out_of_memory(&self) -> bool {
        let Place::Group(folder) = &self.place else {
            return false;
        };
        let events = fs::read_to_string(folder.join("memory.events")).unwrap_or_default();
        field(&events, "oom_kill").is_some_and(|n| n > 0)
    }
}

impl Numbers {
    pub(super) fn none(why: Missing) -> Self {
        Self {
            user_us: Err(why),
            system_us: Err(why),
            memory: Err(why),
            files: Err(why),
            read: Err(why),
            written: Err(why),
        }
    }

    /// Without what was used before the command itself began.
    pub(super) fn since(self, before: &Self) -> Self {
        let less = |now: Reading, before: Reading| now.map(|n| n.saturating_sub(before.unwrap_or(0)));
        Self {
            user_us: less(self.user_us, before.user_us),
            system_us: less(self.system_us, before.system_us),
            read: less(self.read, before.read),
            written: less(self.written, before.written),
            ..self
        }
    }
}

fn field(text: &str, name: &str) -> Option<u64> {
    text.lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(' ')?.trim().parse().ok())
}

/// A disk made of others, as an encrypted one is, whose reads and writes are counted again on those.
fn stacked(device: &str) -> bool {
    fs::read_dir(format!("/sys/dev/block/{device}/slaves")).is_ok_and(|mut below| below.next().is_some())
}

pub(super) fn sum(io: &str, name: &str, stacked: fn(&str) -> bool) -> u64 {
    let lines = io.lines().filter(|line| !line.split(' ').next().is_some_and(stacked));
    let values = lines
        .flat_map(str::split_whitespace)
        .filter_map(|word| word.strip_prefix(name));
    values.filter_map(|n| n.parse::<u64>().ok()).sum()
}

fn members(folder: &Path, out: &mut Vec<i32>) {
    let pids = fs::read_to_string(folder.join("cgroup.procs")).unwrap_or_default();
    out.extend(pids.lines().filter_map(|pid| pid.parse::<i32>().ok()));
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            members(&entry.path(), out);
        }
    }
}

fn in_session(session: i32, out: &mut Vec<i32>) {
    for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
            continue;
        };
        let stat = fs::read(entry.path().join("stat")).unwrap_or_default();
        let stat = String::from_utf8_lossy(&stat);
        // the name before it can hold spaces and brackets of its own
        let fields: Vec<_> = stat.rsplit(')').next().unwrap_or("").split_whitespace().collect();
        if let [state, _, _, of, ..] = fields[..]
            && !matches!(state, "Z" | "X")
            && of.parse() == Ok(session)
        {
            out.push(pid);
        }
    }
}
