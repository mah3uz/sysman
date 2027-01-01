use super::super::list::Kind;
use super::list::kind;
use crate::charts::format::span;
pub use crate::data::boot::said::{
    compared, display_name, headline, is_last, missing, names, parts, phase, time, total, usual,
};
use crate::data::boot::{Activation, Boot, Recorded};

pub fn tick(seconds: f64) -> String {
    match seconds {
        s if s < 60. && s.fract() == 0. => format!("{s:.0} s"),
        s => span(s),
    }
}

fn is_service(u: &&Activation) -> bool {
    u.name.ends_with(".service")
}

pub fn slowest(boot: &Boot) -> Option<String> {
    if boot.starting {
        let left: Vec<String> = boot
            .units
            .iter()
            .filter(|u| u.length_us.is_none())
            .map(|u| display_name(&u.name))
            .collect();
        return Some(match left.len() {
            0 => "No unit is being started right now. Read it again to see what came next.".into(),
            _ => format!("Not finished yet: {}.", names(left.into_iter())),
        });
    }
    let end = boot
        .phases
        .last()
        .map(|p| p.start_us + p.length_us.unwrap_or(0) as i64)?;
    let longest = boot.longest().into_iter().filter(is_service).find(|u| {
        u.length_us
            .is_some_and(|us| us > 0 && u.start_us.saturating_add(us as i64) <= end)
    })?;
    let chain = match boot.chain.iter().any(|l| l.name == longest.name) {
        true => ", in the critical chain",
        false => "",
    };
    Some(format!(
        "Of the services, {} took longest: {}{chain}.",
        display_name(&longest.name),
        time(longest.length_us?)
    ))
}

pub fn changed(r: &Recorded) -> Option<String> {
    let mut seen: Vec<String> = Vec::new();
    for c in &r.changes {
        let name = crate::data::startup::clean(&c.name);
        if !seen.contains(&name) {
            seen.push(name);
        }
    }
    let n = seen.len();
    let packages = if n == 1 { "package" } else { "packages" };
    (n > 0).then(|| format!("{n} {packages} changed before this start: {}", names(seen.into_iter())))
}

pub fn trend(read: Option<&Result<Vec<Recorded>, String>>, unread: Option<&str>) -> String {
    let boots = match read {
        None => return "Reading earlier starts from the system's log…".into(),
        Some(Err(e)) => return e.clone(),
        Some(Ok(boots)) => boots,
    };
    match boots.as_slice() {
        [] => "No finished start is in the system's log.".into(),
        [_] => "Only one start is in the system's log, so there is nothing to compare yet. \
                Some systems do not keep their log over a restart."
            .into(),
        all => {
            let after = all.iter().filter(|r| !r.changes.is_empty()).count();
            let starts = format!("{} recorded starts", all.len());
            match (after, unread) {
                (0, Some(why)) => format!("{starts}. {why}"),
                (0, None) => format!("{starts}, no package change was recorded between them."),
                (n, why) => {
                    let why = why.map(|w| format!(" {w}")).unwrap_or_default();
                    format!("{starts}, packages changed before {n} of them.{why}")
                }
            }
        }
    }
}

pub fn noun(name: &str) -> String {
    let word = match kind(name) {
        Kind::Services => "service",
        Kind::Timers => "timer",
        Kind::Sockets => "socket",
        Kind::Paths => "watched path",
        Kind::Mounts => "mount",
        Kind::Targets => "target",
        Kind::Groups => "process group",
        Kind::Devices => "device",
    };
    format!("system {word}")
}
