use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use super::ports::started;
use super::{Check, Kind, Machine, SECOND, State, clean, count, listed};
use crate::data::now::{restart_needed, unescape};

const TEMPORARY: [&str; 4] = ["/tmp/", "/var/tmp/", "/dev/shm/", "/memfd:"];
/// Tests and builds start programs from temporary folders all day, and end soon.
const STAYS_S: u64 = 600;
const DELETED: &str = " (deleted)";
const KERNEL_THREAD: u64 = 0x0020_0000;

struct Program {
    pid: u32,
    name: String,
    path: String,
    deleted: bool,
    terminal: bool,
    age_s: u64,
    since_us: u64,
}

#[derive(Default)]
pub(super) struct Programs {
    seen: Vec<Program>,
    /// Of other accounts, whose files may not be looked at.
    unread: usize,
    /// Other accounts' programs are not even listed.
    hidden: bool,
    /// Where AppImages are mounted while they run.
    images: Vec<String>,
    pub sshd: Option<String>,
}

fn images(m: &Machine) -> Vec<String> {
    let text = m.text("proc/self/mountinfo").unwrap_or_default();
    let image = |line: &str| {
        let (left, right) = line.split_once(" - ")?;
        let fuse = right.starts_with("fuse");
        fuse.then(|| left.split(' ').nth(4))
            .flatten()
            .map(|p| format!("{}/", unescape(p)))
    };
    text.lines().filter_map(image).collect()
}

pub(super) fn read(m: &Machine) -> Programs {
    let mut out = Programs {
        images: images(m),
        hidden: !m.has("proc/1"),
        ..Programs::default()
    };
    let up = m.text("proc/uptime").ok();
    let up: f64 = up.and_then(|t| t.split(' ').next()?.parse().ok()).unwrap_or_default();
    // SAFETY: sysconf has no preconditions.
    let per_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    for entry in fs::read_dir(m.root.join("proc")).into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let dir = entry.path();
        // it may have ended by now
        let Ok(stat) = fs::read(dir.join("stat")) else {
            continue;
        };
        let stat = String::from_utf8_lossy(&stat);
        let Some((name, rest)) = stat.split_once('(').and_then(|(_, r)| r.rsplit_once(')')) else {
            continue;
        };
        let field = |n: usize| rest.split_whitespace().nth(n).and_then(|v| v.parse::<u64>().ok());
        if field(6).is_some_and(|flags| flags & KERNEL_THREAD != 0) {
            continue;
        }
        if name == "sshd" && out.sshd.is_none() {
            let line = fs::read(dir.join("cmdline")).unwrap_or_default();
            let line = String::from_utf8_lossy(&line).replace('\0', " ");
            // each connection has a process of its own with the same name
            out.sshd = Some(line).filter(|l| l.contains("[listener]") || l.contains("-D"));
        }
        let path = match fs::read_link(dir.join("exe")) {
            Ok(path) => path.to_string_lossy().into_owned(),
            Err(e) => {
                out.unread += usize::from(e.kind() == io::ErrorKind::PermissionDenied);
                continue;
            }
        };
        let age_s = (up - field(19).unwrap_or_default() as f64 / per_second).max(0.) as u64;
        out.seen.push(Program {
            pid,
            name: clean(name),
            deleted: path.ends_with(DELETED),
            path: path.trim_end_matches(DELETED).to_owned(),
            terminal: field(4).is_some_and(|tty| tty != 0),
            age_s,
            since_us: m.now_us.saturating_sub(age_s * SECOND),
        });
    }
    out.seen.sort_by_key(|p| p.pid);
    out
}

impl Program {
    fn temporary(&self) -> bool {
        TEMPORARY.iter().any(|t| self.path.starts_with(t))
    }
}

impl Programs {
    /// Why one that runs from a temporary folder does so on purpose.
    fn expected(&self, p: &Program) -> Option<&'static str> {
        if self.images.iter().any(|i| p.path.starts_with(i.as_str())) {
            Some("an AppImage")
        } else if p.terminal {
            Some("started in a terminal")
        } else if p.age_s < STAYS_S {
            Some("just started")
        } else {
            None
        }
    }

    fn limits(&self, check: Check) -> Check {
        let check = check.fact("Looked at", count(self.seen.len(), "program", "programs"));
        if self.hidden {
            check.note("Programs of other accounts are hidden from you, and were not looked at.")
        } else if self.unread > 0 {
            let n = count(self.unread, "program", "programs");
            check.note(format!("{n} could not be looked at; most belong to other accounts."))
        } else {
            check
        }
    }
}

pub(super) fn temporary(all: &Programs) -> Check {
    let new = |state, found: String| Check::new(Kind::Programs, state, found);
    if all.seen.is_empty() {
        return all.limits(new(State::Unknown, "Where programs run from could not be read".into()));
    }
    let (expected, rest): (Vec<&Program>, Vec<&Program>) = all
        .seen
        .iter()
        .filter(|p| p.temporary())
        .partition(|p| all.expected(p).is_some());
    let mut check = if rest.is_empty() {
        new(State::Fine, "Your programs run from their usual folders".into())
    } else {
        let mut names: Vec<String> = rest.iter().map(|p| p.name.clone()).collect();
        names.sort();
        names.dedup();
        let runs = if names.len() == 1 { "keeps" } else { "keep" };
        let mut c = new(
            State::Look,
            format!("{} {runs} running from a temporary folder", listed(&names)),
        )
        .say(
            "Look it up in Processes, which shows what started it. If you know it, ignore this. If you don't, end it \
             there, and see what starts it again.",
        );
        let mut paths: Vec<&str> = rest.iter().map(|p| p.path.as_str()).collect();
        paths.sort_unstable();
        paths.dedup();
        c.print = clean(&paths.join(" "));
        c
    };
    for p in &rest {
        let gone = if p.deleted { ", file deleted" } else { "" };
        check = check.fact(
            format!("{} ({})", p.name, p.pid),
            format!("{}{gone} · since {}", clean(&p.path), started(p.since_us)),
        );
    }
    let mut left: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for p in expected {
        let names = left.entry(all.expected(p).unwrap_or_default()).or_default();
        if !names.contains(&p.name) {
            names.push(p.name.clone());
        }
    }
    for (reason, names) in left {
        check = check.note(format!("Not counted ({reason}): {}.", listed(&names)));
    }
    all.limits(check)
}

/// Every update leaves programs running whose file was replaced, so they are one line and never a finding by themselves.
pub(super) fn restart(m: &Machine, all: &Programs) -> Check {
    let new = |state, found: String| Check::new(Kind::Restart, state, found);
    let mut old: Vec<String> = all
        .seen
        .iter()
        .filter(|p| p.deleted && !p.temporary())
        .map(|p| {
            Path::new(&p.path)
                .file_name()
                .map_or(p.name.clone(), |n| clean(&n.to_string_lossy()))
        })
        .collect();
    old.sort();
    old.dedup();
    let running = match old.len() {
        0 => None,
        1 => Some(format!("{} still runs an older version", old[0])),
        n => Some(format!("{n} programs still run an older version")),
    };
    let mut check = match (restart_needed(m.root), running) {
        (Ok(Some(packages)), _) => {
            let what = match listed(&packages) {
                names if names.is_empty() => "an update".to_owned(),
                names => format!("updating {names}"),
            };
            new(State::Look, format!("A restart is needed to finish {what}"))
                .say("Restart the computer when it suits you.")
        }
        (Ok(None), None) => new(State::Fine, "Nothing waits for a restart".into()),
        (Ok(None), Some(running)) => {
            new(State::Fine, running).say("Close and open them, or sign out and in again, when it suits you.")
        }
        (Err(why), None) => new(
            State::Unknown,
            "Whether an update waits for a restart is not known".into(),
        )
        .fact("Restart", why),
        (Err(why), Some(running)) => new(State::Unknown, running)
            .fact("Restart", why)
            .say("Restarting them, or the computer, brings in the new versions."),
    };
    // which programs it is changes all the time
    if check.state == State::Unknown {
        check.print = "unknown".into();
    }
    if !old.is_empty() {
        check = check.fact("Older version", listed(&old));
    }
    all.limits(check)
}
