use super::{Boot, PhaseKind, Recorded, clearly_longer};
use crate::format::span;
use crate::why::unescape;

/// What is usual is judged by the latest starts, or a change of months ago would hide one of today.
const RECENT: usize = 30;
const ENOUGH: usize = 3;
const NAMES: usize = 3;
/// The log keeps milliseconds, so the same start read from both may differ by as much.
const SAME_US: u64 = 100_000;

pub fn display_name(name: &str) -> String {
    unescape(name.strip_suffix(".service").unwrap_or(name))
}

pub fn time(us: u64) -> String {
    span(us as f64 / 1e6)
}

pub fn phase(kind: PhaseKind) -> &'static str {
    match kind {
        PhaseKind::Firmware => "Firmware",
        PhaseKind::Loader => "Boot loader",
        PhaseKind::Kernel => "Linux kernel",
        PhaseKind::Initrd => "Early start (initrd)",
        PhaseKind::Userspace => "Services",
    }
}

pub fn names(of: impl ExactSizeIterator<Item = String>) -> String {
    let more = of.len().saturating_sub(NAMES);
    let shown: Vec<String> = of.take(NAMES).collect();
    match (more, shown.split_last()) {
        (0, Some((last, rest))) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        (0, _) => shown.join(", "),
        (n, _) => format!("{} and {n} more", shown.join(", ")),
    }
}

pub fn total(boot: &Boot) -> Option<u64> {
    let lengths: Option<Vec<u64>> = boot.phases.iter().map(|p| p.length_us).collect();
    lengths
        .filter(|l| !l.is_empty() && !boot.starting)
        .map(|l| l.iter().sum())
}

pub fn headline(boot: &Boot) -> String {
    let Some(total) = total(boot) else {
        return match boot.starting {
            true => "This computer is still starting, so there is no total yet.".into(),
            false => "How long this computer took to start is not known.".into(),
        };
    };
    let took = format!("This computer took {} to start.", time(total));
    let longest = boot.phases.iter().max_by_key(|p| p.length_us);
    let Some(longest) = longest.filter(|_| boot.phases.len() > 1) else {
        return format!("Starting the services took {}.", time(total));
    };
    let length = time(longest.length_us.unwrap_or(0));
    let what = match longest.kind {
        PhaseKind::Firmware => format!("The firmware took longest: {length}, before Linux was loaded."),
        PhaseKind::Loader => {
            format!("The boot loader took longest: {length}, which includes any time its menu was waiting.")
        }
        PhaseKind::Kernel => format!("The Linux kernel took longest: {length}, before any service was started."),
        PhaseKind::Initrd => {
            format!("The early start (initrd) took longest: {length}, which includes any wait for a disk password.")
        }
        PhaseKind::Userspace => format!("Starting the services took longest: {length}."),
    };
    format!("{took} {what}")
}

/// Times of an earlier start that no longer apply are left out, which is no fault of this one.
pub fn missing(boot: &Boot) -> Option<&'static str> {
    let has = |kind| boot.phases.iter().any(|p| p.kind == kind);
    if boot.phases.is_empty() {
        return None;
    }
    if !has(PhaseKind::Kernel) {
        return Some(
            "Only the services are timed: in a container, or after a restart of the services alone, \
             the firmware and the kernel did not start with them.",
        );
    }
    let told = (has(PhaseKind::Firmware), has(PhaseKind::Loader));
    match told {
        (true, true) => None,
        (true, false) => Some("The boot loader did not report its time."),
        (false, true) => Some("The firmware did not report its time, so the start took longer than shown."),
        (false, false) => {
            Some("The firmware and the boot loader did not report their times, so the start took longer than shown.")
        }
    }
}

pub fn parts(r: &Recorded) -> [(PhaseKind, Option<u64>); 5] {
    [
        (PhaseKind::Firmware, r.firmware_us),
        (PhaseKind::Loader, r.loader_us),
        (PhaseKind::Kernel, r.kernel_us),
        (PhaseKind::Initrd, r.initrd_us),
        (PhaseKind::Userspace, Some(r.userspace_us)),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usual {
    pub total_us: u64,
    pub of: usize,
    /// The part that grew most, now and usually, when this start took clearly longer.
    pub grew: Option<(PhaseKind, u64, u64)>,
}

fn middle(mut all: Vec<u64>) -> u64 {
    all.sort_unstable();
    all.get(all.len() / 2).copied().unwrap_or(0)
}

/// The latest starts timed in the same parts as `like`, newest first, and what they usually took.
fn typical<'a>(like: &Recorded, before: &'a [Recorded]) -> Option<(Vec<&'a Recorded>, u64)> {
    let timed = |r: &Recorded| parts(r).map(|(_, us)| us.is_some());
    let same = before.iter().rev().filter(|r| timed(r) == timed(like));
    let same: Vec<&Recorded> = same.take(RECENT).collect();
    let total_us = middle(same.iter().map(|r| r.total_us()).collect());
    (same.len() >= ENOUGH).then_some((same, total_us))
}

/// What the starts before the last one took. One that was timed in other parts can't be compared with it.
pub fn usual(boots: &[Recorded]) -> Option<Usual> {
    let (last, before) = boots.split_last()?;
    let (before, total_us) = typical(last, before)?;
    let longer = clearly_longer(last.total_us(), total_us);
    let grew = parts(last).into_iter().enumerate().filter_map(|(i, (kind, us))| {
        let usually = middle(before.iter().filter_map(|r| parts(r)[i].1).collect());
        Some((kind, us?, usually))
    });
    Some(Usual {
        total_us,
        of: before.len(),
        grew: grew
            .max_by_key(|(_, now, usually)| now.saturating_sub(*usually))
            .filter(|_| longer),
    })
}

/// Newest first, those of the starts before this one that took about as long as is usual.
pub fn usual_ones(before: &[Recorded]) -> Vec<String> {
    let typical = before.last().and_then(|last| typical(last, before));
    let Some((same, usual)) = typical else {
        return Vec::new();
    };
    let close = |r: &&&Recorded| !clearly_longer(r.total_us(), usual) && !clearly_longer(usual, r.total_us());
    same.iter().filter(close).map(|r| r.id.clone()).collect()
}

/// The log's last start is this one only when both took as long: it may have been cleared, or this is a soft restart.
pub fn is_last(boots: &[Recorded], boot: &Boot) -> bool {
    let recorded = boots.last().map(Recorded::total_us);
    recorded.zip(total(boot)).is_some_and(|(a, b)| a.abs_diff(b) <= SAME_US)
}

pub fn compared(boots: &[Recorded], boot: &Boot) -> Option<String> {
    let usual = usual(boots).filter(|_| is_last(boots, boot))?;
    let mut out = format!(
        "The {} starts before it usually took {}.",
        usual.of,
        time(usual.total_us)
    );
    if let Some((kind, now, usually)) = usual.grew {
        let what = phase(kind);
        out.push_str(&format!(
            " Most of the difference is in \u{201c}{what}\u{201d}: {} instead of {}.",
            time(now),
            time(usually)
        ));
    }
    Some(out)
}
