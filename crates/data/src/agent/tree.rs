use std::fs;
use std::time::Duration;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Use {
    pub programs: usize,
    /// Memory shared between them is counted once.
    pub memory_bytes: u64,
    /// Since the start, ended ones included; two readings give the share of a processor.
    pub processor: Duration,
}

struct Process {
    pid: i32,
    parent: i32,
    ticks: u64,
}

fn read(pid: i32) -> Option<Process> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // the name before it may hold spaces and brackets
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_ascii_whitespace().collect();
    let ticks = fields.get(11..15)?.iter().filter_map(|n| n.parse::<u64>().ok()).sum();
    Some(Process {
        pid,
        parent: fields.get(1)?.parse().ok()?,
        ticks,
    })
}

fn all() -> Vec<Process> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return vec![];
    };
    entries
        .flatten()
        .filter_map(|e| read(e.file_name().to_str()?.parse().ok()?))
        .collect()
}

pub(super) fn children(of: i32) -> Vec<i32> {
    all().into_iter().filter(|p| p.parent == of).map(|p| p.pid).collect()
}

pub(super) fn parent(pid: i32) -> Option<i32> {
    read(pid).map(|process| process.parent)
}

fn memory(pid: i32) -> u64 {
    let field = |file: &str, name: &str| {
        let text = fs::read_to_string(format!("/proc/{pid}/{file}")).ok()?;
        let line = text.lines().find_map(|l| l.strip_prefix(name))?;
        line.split_ascii_whitespace().next()?.parse::<u64>().ok()
    };
    field("smaps_rollup", "Pss:")
        .or_else(|| field("status", "VmRSS:"))
        .map_or(0, |kib| kib * 1024)
}

pub(crate) fn usage(root: i32) -> Option<Use> {
    let processes = all();
    let mut found: Vec<&Process> = processes.iter().filter(|p| p.pid == root).collect();
    let mut at = 0;
    while let Some(parent) = found.get(at).map(|p| p.pid) {
        found.extend(processes.iter().filter(|p| p.parent == parent));
        at += 1;
    }
    if found.is_empty() {
        return None;
    }
    // SAFETY: takes a number and returns one.
    let per_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    Some(Use {
        programs: found.len(),
        memory_bytes: found.iter().map(|p| memory(p.pid)).sum(),
        processor: Duration::from_secs_f64(found.iter().map(|p| p.ticks).sum::<u64>() as f64 / per_second),
    })
}
