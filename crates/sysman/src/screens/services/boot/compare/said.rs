use gpui_kit_assets::IconName;

use super::super::list::display_name;
use super::super::said::{names, parts, phase, time};
use crate::charts::trend::clock;
use crate::data::boot::clearly_longer;
use crate::data::boot::compare::{Comparison, Failed, How, UnitTime, Which};
use crate::data::changes::{Change, Kind, Role};
use crate::data::startup::clean;
use crate::data::why::tilde;

pub fn moment(us: u64) -> String {
    clock(us as f64 / 1e6, "%b %-d %H:%M")
}

pub fn date(c: &Comparison) -> String {
    moment(c.earlier.at_us)
}

/// Only the parts timed at both, or a firmware that kept its time to itself once would look like a faster start.
fn totals(c: &Comparison) -> Option<(u64, u64, &'static str)> {
    let (this, earlier) = (c.this.timed.as_ref()?, c.earlier.timed.as_ref()?);
    let both: Vec<_> = parts(this)
        .into_iter()
        .zip(parts(earlier))
        .filter_map(|((kind, a), (_, b))| Some((kind, a?, b?)))
        .collect();
    let apart = both.iter().max_by_key(|(_, a, b)| a.abs_diff(*b))?.0;
    let sum = |of: fn(&(_, u64, u64)) -> u64| both.iter().map(of).sum();
    Some((sum(|p| p.1), sum(|p| p.2), phase(apart)))
}

pub fn headline(c: &Comparison) -> String {
    let totals = totals(c);
    if let Some((this, earlier, part)) = totals.filter(|(a, b, _)| clearly_longer(*a, *b)) {
        let longer = time(this - earlier);
        return format!("This start took {longer} longer than the earlier one, most of it in \u{201c}{part}\u{201d}.");
    }
    let lost = c.devices.iter().filter(|d| d.kind == Kind::DeviceLost);
    let lost: Vec<String> = lost.map(|d| clean(&d.name)).collect();
    let failed = c.failed.iter().filter(|f| f.which == Which::This && !f.recovered);
    let failed: Vec<String> = failed.map(|f| display_name(&f.name)).collect();
    let missing = format!("{} did not show up", names(lost.iter().cloned()));
    let broken = format!("{} failed", names(failed.iter().cloned()));
    match (lost.is_empty(), failed.is_empty()) {
        (false, false) => return format!("At this start {missing}, and {broken}."),
        (false, true) => return format!("At this start {missing}."),
        (true, false) => return format!("At this start {broken}, which did not happen at the earlier one."),
        (true, true) => {}
    }
    if let Some((this, earlier, part)) = totals.filter(|(a, b, _)| clearly_longer(*b, *a)) {
        let less = time(earlier - this);
        return format!("This start was {less} faster than the earlier one, most of it in \u{201c}{part}\u{201d}.");
    }
    let slower: Vec<String> = of(c, How::Longer).collect();
    let messages = c.said.iter().filter(|s| s.which == Which::This && !s.passing).count();
    if !slower.is_empty() {
        return format!(
            "Both starts took about as long, but {} took longer at this one.",
            names(slower.into_iter())
        );
    }
    if messages > 0 {
        let what = if messages == 1 { "warning is" } else { "warnings are" };
        return format!("The two starts went much the same, but {messages} {what} new at this one.");
    }
    let small =
        !(c.units.is_empty() && c.failed.is_empty() && c.devices.is_empty()) || c.said.iter().any(|s| !s.passing);
    match (small, c.not_compared.is_empty()) {
        (true, true) => "The two starts went much the same. The small differences are below.",
        (true, false) => "What can be compared went much the same. The small differences are below.",
        (false, true) => "Nothing that matters differs between the two starts.",
        (false, false) => "Nothing that matters differs in what can be compared.",
    }
    .into()
}

fn of(c: &Comparison, how: How) -> impl Iterator<Item = String> {
    c.units
        .iter()
        .filter(move |u| u.how == how)
        .map(|u| display_name(&u.name))
}

pub fn alike(c: &Comparison) -> String {
    let with = format!("Compared with the start of {}.", date(c));
    match (&c.this.kernel, &c.earlier.kernel) {
        (Some(a), Some(b)) if a == b => format!("{with} Both ran Linux {}.", clean(a)),
        (Some(a), Some(b)) => format!("{with} It ran Linux {}, this one runs {}.", clean(b), clean(a)),
        _ => with,
    }
}

pub fn small(c: &Comparison) -> Option<String> {
    match c.alike {
        0 => None,
        n => {
            let other = if c.units.is_empty() { "" } else { "other " };
            let units = if n == 1 { "unit" } else { "units" };
            Some(format!("{n} {other}{units} took about as long at both."))
        }
    }
}

pub fn unit(u: &UnitTime) -> String {
    let took = |us: Option<u64>| us.map(time);
    match (u.how, took(u.this_us), took(u.earlier_us)) {
        (How::Longer | How::Shorter, Some(this), Some(earlier)) => format!("{this} instead of {earlier}"),
        (How::New, Some(this), _) => format!("only at this start, {this}"),
        (How::Missing, _, Some(earlier)) => format!("only at the earlier start, {earlier}"),
        (How::Missing, ..) => "only at the earlier start".into(),
        _ => "only at this start".into(),
    }
}

pub fn failed(f: &Failed) -> String {
    let later = if f.recovered { "; it started later" } else { "" };
    match f.why.is_empty() {
        true => format!("{}{later}", display_name(&f.name)),
        false => format!("{}: {}{later}", display_name(&f.name), clean(&f.why)),
    }
}

pub fn change(c: &Change) -> (IconName, String) {
    let icon = match c.kind {
        Kind::Package(_) => IconName::Blocks,
        Kind::Kernel => IconName::Cpu,
        Kind::Firmware => IconName::CircuitBoard,
        Kind::UnitEnabled | Kind::UnitMasked | Kind::UnitLinkRemoved => IconName::Layers,
        _ => IconName::FileText,
    };
    (icon, clean(&format!("{} {}", tilde(&c.name), c.what())))
}

pub fn device(c: &Change) -> (IconName, String) {
    let icon = match c.role {
        Some(Role::Bluetooth) => IconName::Bluetooth,
        Some(Role::Network) => IconName::EthernetPort,
        Some(Role::Sound) => IconName::Volume2,
        Some(Role::Graphics) => IconName::Gpu,
        Some(Role::Storage) => IconName::HardDrive,
        _ => IconName::Usb,
    };
    (icon, clean(&c.name))
}
