mod kernel_log;
#[cfg(any(test, debug_assertions, feature = "test-support"))]
pub mod made_up;
mod read;
pub mod said;
#[cfg(test)]
mod tests;

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use journal::categories::{self, ids};
use journal::patterns::{Patterns, TemplateId, new_since};
use journal::{Entry, MONOTONIC};

use super::{Recorded, STARTUP_FINISHED, clearly_longer, recorded};
use crate::changes::kernel::Lines;
use crate::changes::units::{Key, key};
use crate::changes::{Change, Changes, Kind, Role, Thing, When};
use crate::startup::clean;
use crate::units::log::{START_FAILED, STARTED, STARTING, why};

pub use read::{Reading, Unfinished, With, before, failed_at_start, read_unfinished, unfinished, with};

const SECOND: u64 = 1_000_000;
pub const WITHIN_US: u64 = 10 * 60 * SECOND;
const COMES_LATER_US: u64 = 60 * SECOND;
const USER_FINISHED: &str = "eed00a68ffd84e31882105fd973abdd1";
const WARNING: u8 = 4;
const LONGEST: usize = 400;
const START_FILES: &[&str] = &[
    "X11",
    "alsa",
    "bluetooth",
    "conf.d",
    "crypttab",
    "default",
    "dracut",
    "environment",
    "fstab",
    "init",
    "ld.so.preload",
    "mkinitcpio",
    "modprobe.d",
    "modules",
    "network",
    "NetworkManager",
    "pipewire",
    "profile",
    "rc",
    "runit",
    "sysctl",
    "systemd",
    "tmpfiles.d",
    "udev",
    "wireplumber",
    "xdg/autostart",
];
const OWN_START_FILES: [&str; 3] = ["/autostart/", "/systemd/", "/environment.d/"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    This,
    Earlier,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Start {
    pub at_us: u64,
    pub timed: Option<Recorded>,
    pub kernel: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum How {
    Longer,
    New,
    Missing,
    Shorter,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitTime {
    pub name: String,
    pub how: How,
    pub this_us: Option<u64>,
    pub earlier_us: Option<u64>,
    pub at_us: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub name: String,
    pub which: Which,
    pub why: String,
    pub recovered: bool,
    pub at_us: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub which: Which,
    pub passing: bool,
    pub source: String,
    pub text: String,
    pub times: u64,
    pub priority: u8,
    pub at_us: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub this: Start,
    pub earlier: Start,
    pub changes: Vec<Change>,
    pub near: usize,
    pub units: Vec<UnitTime>,
    pub minor: Vec<UnitTime>,
    pub alike: usize,
    pub failed: Vec<Failed>,
    pub said: Vec<Said>,
    pub devices: Vec<Change>,
    pub not_compared: Vec<String>,
    pub changes_unread: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct Ran {
    name: String,
    began_us: Option<u64>,
    took_us: Option<u64>,
    ran: Option<(u64, u64)>,
    failed: Option<(u64, u64, String)>,
    recovered: bool,
}

#[derive(Debug, Clone)]
struct Line {
    source: String,
    text: String,
    priority: u8,
    at_us: u64,
    since_us: u64,
}

/// Times are since the kernel began, because the clock of day may be set in the middle of a start.
#[derive(Default)]
pub struct Side {
    pub at_us: u64,
    timed: Option<Recorded>,
    pub(crate) kernel: Lines,
    units: BTreeMap<Key, Ran>,
    finished: Option<u64>,
    user_finished: Option<u64>,
    patterns: Patterns,
    lines: HashMap<TemplateId, Line>,
    dump_us: Option<u64>,
    pub(crate) from_us: u64,
    pub(crate) to_us: u64,
    kernel_only: bool,
    cut: bool,
}

#[derive(Default)]
pub struct Habit {
    pub starts: usize,
    pub seen: Side,
}

impl Habit {
    fn notable(&self, which: Which, had: bool) -> bool {
        self.starts == 0 || had == (which == Which::Earlier)
    }
}

impl Side {
    fn note_unit(&mut self, e: &Entry) {
        let Some(since) = e.monotonic_us() else { return };
        match e.get("MESSAGE_ID") {
            Some(STARTUP_FINISHED) if self.finished.is_none() => {
                self.timed = recorded(std::slice::from_ref(e)).pop();
                self.finished = self.timed.as_ref().map(|_| since);
                return;
            }
            Some(USER_FINISHED) => {
                self.user_finished.get_or_insert(since);
                return;
            }
            _ => {}
        }
        let Some((key, name)) = key(e).filter(|(k, _)| !passing(&k.name)) else {
            return;
        };
        let ran = self.units.entry(key).or_insert_with(|| Ran {
            name: clean(&name),
            ..Ran::default()
        });
        match e.get("MESSAGE_ID") {
            Some(STARTING) => ran.began_us = Some(since),
            Some(STARTED) if e.message().contains(" skipped, ") => {}
            Some(STARTED) if e.get("JOB_RESULT").is_none_or(|r| r == "done") => {
                if ran.ran.is_none() {
                    ran.took_us = ran.began_us.map(|began| since.saturating_sub(began));
                    ran.ran = Some((since, e.t_us));
                }
                ran.recovered = ran.failed.is_some();
            }
            Some(START_FAILED | ids::UNIT_FAILURE) => {
                let result = e.get("UNIT_RESULT").or(e.get("JOB_RESULT")).unwrap_or_default();
                // systemd tells of a failed start twice, and only one of them has the reason
                let known = ran.failed.as_ref().is_some_and(|f| !f.2.is_empty());
                if !known {
                    let words = match result {
                        "failed" => String::new(),
                        "dependency" => "something it needs did not start".into(),
                        result => why(result, None),
                    };
                    let (first, at) = ran.failed.as_ref().map_or((since, e.t_us), |f| (f.0, f.1));
                    ran.failed = Some((first, at, words));
                }
                ran.recovered = false;
            }
            _ => {}
        }
    }

    fn note_line(&mut self, e: &Entry, since_us: u64) {
        if e.priority() > WARNING || !of_the_system(e) {
            return;
        }
        let kernel = e.get("_TRANSPORT") == Some("kernel");
        if kernel && self.within_dump(e.message(), since_us) {
            return;
        }
        let source = categories::source(e);
        let id = self.patterns.add(source, None, e.message(), e.priority(), e.t_us);
        if id == TemplateId::EVERYTHING_ELSE {
            return;
        }
        self.lines.entry(id).or_insert_with(|| Line {
            source: if kernel { "kernel".into() } else { clean(source) },
            text: clean(e.message().trim().lines().next().unwrap_or_default())
                .chars()
                .take(LONGEST)
                .collect(),
            priority: e.priority(),
            at_us: e.t_us,
            since_us,
        });
    }

    /// The registers and calls that follow a kernel warning are other ones each time; its first line says what it was.
    fn within_dump(&mut self, line: &str, since_us: u64) -> bool {
        let within = self.dump_us.is_some_and(|began| since_us < began + SECOND);
        if line.contains("[ cut here ]") || line.contains("[ end trace") {
            self.dump_us = None;
            return true;
        }
        if !within && ["WARNING: ", "BUG: ", "Oops: "].iter().any(|word| line.contains(word)) {
            self.dump_us = Some(since_us);
        }
        within
    }

    fn would_tell(&self, since: u64, other: &Side) -> bool {
        let ended = |s: &Side| s.finished.filter(|f| *f <= s.to_us);
        let both_ended = ended(self).is_some() && ended(other).is_some_and(|f| since <= f);
        since >= self.from_us && (since + COMES_LATER_US <= self.to_us || both_ended)
    }

    /// systemd writes to the kernel's log until the journal takes its lines, and which come before that is chance.
    fn unheard(&self, key: &Key, since: u64) -> bool {
        let journal = Key {
            name: "systemd-journal-flush.service".into(),
            user: false,
        };
        let taken = self.units.get(&journal).and_then(|r| r.ran);
        !key.user && taken.is_some_and(|(taken, _)| since <= taken)
    }

    fn at_start(&self, key: &Key, since: u64) -> bool {
        let end = if key.user { self.user_finished } else { self.finished };
        end.is_some_and(|end| since <= end)
    }
}

fn passing(name: &str) -> bool {
    name.ends_with(".device") || name.ends_with(".slice") || name.starts_with("dbus-:")
}

fn firewall(line: &str) -> bool {
    [" OUT=", " SRC=", " DST="].iter().all(|part| line.contains(part))
}

/// Programs somebody opened say something else at every start.
fn of_the_system(e: &Entry) -> bool {
    let service = |unit: &str, not: &str| unit.ends_with(".service") && !unit.starts_with(not);
    match (e.get("_TRANSPORT"), e.get("_SYSTEMD_USER_UNIT"), e.get("_SYSTEMD_UNIT")) {
        (Some("kernel"), ..) => !firewall(e.message()),
        (_, Some(own), _) => service(own, "app-") && !passing(own),
        (_, None, Some(unit)) => service(unit, "user@"),
        _ => false,
    }
}

pub fn compare(this: &Side, earlier: &Side, habit: &Habit, changes: Changes) -> Comparison {
    let mut out = Comparison {
        this: start(this),
        earlier: start(earlier),
        changes: Vec::new(),
        near: 0,
        units: Vec::new(),
        minor: Vec::new(),
        alike: 0,
        failed: Vec::new(),
        said: Vec::new(),
        devices: Vec::new(),
        not_compared: not_compared(this, earlier),
        changes_unread: unread(&changes),
    };
    units(this, earlier, habit, &mut out);
    failed(this, earlier, &mut out);
    for (which, has, lacks) in [(Which::This, this, earlier), (Which::Earlier, earlier, this)] {
        let unheard: HashSet<TemplateId> = new_since(&has.patterns, &habit.seen.patterns).into_iter().collect();
        let new = new_since(&has.patterns, &lacks.patterns).into_iter();
        out.said.extend(new.filter_map(|id| {
            let line = has.lines.get(&id).filter(|l| lacks.would_tell(l.since_us, has))?;
            Some(Said {
                which,
                passing: !habit.notable(which, !unheard.contains(&id)),
                source: line.source.clone(),
                text: line.text.clone(),
                times: has.patterns.get(id).count,
                priority: line.priority,
                at_us: line.at_us,
            })
        }));
    }
    out.said
        .sort_by_key(|s| (s.passing, s.which == Which::Earlier, s.priority, s.at_us));
    if this.kernel.whole() && earlier.kernel.whole() {
        out.devices = this.kernel.devices_since(&earlier.kernel, |kind, since| match kind {
            Kind::DeviceLost => this.would_tell(since, earlier),
            _ => earlier.would_tell(since, this),
        });
    }
    let versions = this.kernel.versions_since(&earlier.kernel, When::at(this.at_us));
    order(versions, changes.changes, &mut out);
    out
}

fn start(side: &Side) -> Start {
    Start {
        at_us: side.at_us,
        timed: side.timed.clone(),
        kernel: side.kernel.version().map(str::to_owned),
    }
}

fn units(this: &Side, earlier: &Side, habit: &Habit, out: &mut Comparison) {
    let mut keys: Vec<&Key> = this.units.keys().chain(earlier.units.keys()).collect();
    keys.sort();
    keys.dedup();
    let asked_for = |name: &str| {
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        let plain = stem.split_once('@').map_or(stem, |(plain, _)| plain);
        [this, earlier].iter().any(|s| {
            ["timer", "socket", "path"].iter().any(|kind| {
                [stem, plain].iter().any(|stem| {
                    let name = format!("{stem}.{kind}");
                    [false, true].into_iter().any(|user| {
                        s.units.contains_key(&Key {
                            name: name.clone(),
                            user,
                        })
                    })
                })
            })
        })
    };
    for key in keys {
        let of = |side: &Side| side.units.get(key).cloned();
        let ran = |side: &Side, r: &Option<Ran>| {
            let ran = r.as_ref().and_then(|r| r.ran);
            ran.filter(|(since, _)| side.at_start(key, *since))
        };
        let (now, then) = (of(this), of(earlier));
        let (now_ran, then_ran) = (ran(this, &now), ran(earlier, &then));
        let took = |r: &Option<Ran>| r.as_ref().and_then(|r| r.took_us);
        let mut unit = UnitTime {
            name: now
                .as_ref()
                .or(then.as_ref())
                .map(|r| r.name.clone())
                .unwrap_or_default(),
            how: How::New,
            this_us: took(&now),
            earlier_us: took(&then),
            at_us: 0,
        };
        let one_only = |has: Option<(u64, u64)>, from: &Side, lacks: &Side| {
            let signed_in = !key.user || lacks.user_finished.is_some();
            has.filter(|(since, _)| {
                signed_in && lacks.finished.is_some() && lacks.would_tell(*since, from) && !from.unheard(key, *since)
            })
        };
        let (how, at_us) = match (now_ran, then_ran) {
            (Some((_, now_at)), Some((_, then_at))) => {
                let (Some(a), Some(b)) = (unit.this_us, unit.earlier_us) else {
                    continue;
                };
                if clearly_longer(a, b) {
                    (How::Longer, now_at)
                } else if clearly_longer(b, a) {
                    (How::Shorter, then_at)
                } else {
                    out.alike += 1;
                    continue;
                }
            }
            (Some(_), None) if then.is_none() => match one_only(now_ran, this, earlier) {
                Some((_, at)) => (How::New, at),
                None => continue,
            },
            (None, Some(_)) if now.is_none() => match one_only(then_ran, earlier, this) {
                Some((_, at)) => (How::Missing, at),
                None => continue,
            },
            _ => continue,
        };
        (unit.how, unit.at_us) = (how, at_us);
        let had = habit.seen.units.contains_key(key);
        let matters = match how {
            How::Longer | How::Shorter => true,
            How::New => habit.notable(Which::This, had),
            How::Missing => habit.notable(Which::Earlier, had),
        };
        let kind = [".service", ".mount", ".swap"]
            .iter()
            .any(|kind| key.name.ends_with(kind));
        if matters && (!matches!(how, How::New | How::Missing) || (kind && !asked_for(&key.name))) {
            out.units.push(unit);
        } else {
            out.minor.push(unit);
        }
    }
    let by = |u: &UnitTime| {
        let (now, then) = (u.this_us.unwrap_or(0), u.earlier_us.unwrap_or(0));
        (u.how, Reverse(now.abs_diff(then)))
    };
    out.units.sort_by_key(by);
    out.minor.sort_by_key(by);
}

fn failed(this: &Side, earlier: &Side, out: &mut Comparison) {
    for (which, has, lacks) in [(Which::This, this, earlier), (Which::Earlier, earlier, this)] {
        for (key, ran) in &has.units {
            let Some((since, at_us, why)) = &ran.failed else {
                continue;
            };
            let also = lacks.units.get(key).is_some_and(|r| r.failed.is_some());
            if also || !lacks.would_tell(*since, has) || (key.user && lacks.user_finished.is_none()) {
                continue;
            }
            out.failed.push(Failed {
                name: ran.name.clone(),
                which,
                why: why.clone(),
                recovered: ran.recovered,
                at_us: *at_us,
            });
        }
    }
    out.failed
        .sort_by_key(|f| (f.which == Which::Earlier, f.recovered, f.at_us));
}

fn order(versions: Vec<Change>, changes: Vec<Change>, out: &mut Comparison) {
    let roles: Vec<Role> = out.devices.iter().filter_map(|d| d.role).collect();
    let bad = out
        .units
        .iter()
        .map(|u| &u.name)
        .chain(out.failed.iter().map(|f| &f.name));
    let bad: Vec<String> = bad.map(|name| stem(name)).collect();
    let near = |c: &Change| -> Option<u8> {
        let package = matches!(c.kind, Kind::Package(_));
        let named = |name: &str| {
            let name = name.to_lowercase();
            bad.iter().any(|b| name == *b || begins(&name, b) || begins(b, &name))
        };
        let touches = c.touches.iter().any(|t| match t {
            Thing::Unit { name, .. } => bad.contains(&stem(name)),
            Thing::Path(path) => path
                .components()
                .map(|p| p.as_os_str().to_string_lossy())
                .any(|p| p != "systemd" && named(&p)),
            _ => false,
        });
        if touches || (package && named(&c.name)) || (package && c.role.is_some_and(|r| roles.contains(&r))) {
            return Some(0);
        }
        match c.kind {
            Kind::Kernel | Kind::Firmware => Some(1),
            Kind::UnitEnabled | Kind::UnitMasked | Kind::UnitLinkRemoved => Some(2),
            Kind::FileWritten | Kind::FileMovedOrPermissions => starts_something(c).then_some(3),
            Kind::Package(_) => match c.role {
                Some(Role::Kernel | Role::Graphics) => Some(4),
                Some(_) => Some(5),
                None => None,
            },
            _ => None,
        }
    };
    let ranked = versions.into_iter().chain(changes).map(|c| (near(&c), c));
    let (mut close, mut rest): (Vec<_>, Vec<_>) = ranked.partition(|(rank, _)| rank.is_some());
    close.sort_by_key(|(rank, c)| (*rank, Reverse(c.when.to_us)));
    // programs write their own settings all day, so those come last
    rest.sort_by_key(|(_, c)| (!matches!(c.kind, Kind::Package(_)), Reverse(c.when.to_us)));
    out.near = close.len();
    out.changes = close.into_iter().chain(rest).map(|(_, c)| c).collect();
}

fn stem(unit: &str) -> String {
    let stem = unit.rsplit_once('.').map_or(unit, |(stem, _)| stem);
    stem.split_once('@').map_or(stem, |(plain, _)| plain).to_lowercase()
}

fn begins(long: &str, short: &str) -> bool {
    long.strip_prefix(short)
        .is_some_and(|rest| rest.starts_with(['-', '.']))
}

fn starts_something(c: &Change) -> bool {
    let paths = c.touches.iter().filter_map(|t| match t {
        Thing::Path(path) => Some(path.as_path()),
        _ => None,
    });
    !c.with_packages
        && paths.chain([Path::new(&c.name)]).any(|path| {
            let text = path.to_string_lossy();
            match text.strip_prefix("/etc/") {
                Some(rest) => START_FILES.iter().any(|s| rest.starts_with(s)),
                None => OWN_START_FILES.iter().any(|s| text.contains(s)),
            }
        })
}

fn not_compared(this: &Side, earlier: &Side) -> Vec<String> {
    let mut out = Vec::new();
    let seconds = |us: u64| crate::format::span(us as f64 / 1e6);
    for (side, name) in [(earlier, "The earlier start"), (this, "This start")] {
        let of = name.to_lowercase();
        if side.kernel_only {
            continue;
        }
        if !side.kernel.whole() {
            out.push(match side.from_us {
                0 => format!("The kernel's messages of {of} are not in the log, so devices can't be compared."),
                from => format!(
                    "The first {} of {of} are no longer in the log, so what came then, devices included, can't be compared.",
                    seconds(from)
                ),
            });
        }
        if side.timed.is_none() {
            out.push(match std::ptr::eq(side, this) {
                true => "This start is not finished yet, so it has no times.".into(),
                false => format!("{name} did not finish, so it has no times."),
            });
        }
        if side.cut {
            out.push(format!(
                "The log of {of} was too long to read whole: only the first {} are compared.",
                seconds(side.to_us)
            ));
        } else if std::ptr::eq(side, this) && side.to_us < WITHIN_US {
            out.push(format!(
                "This start is only {} old, so what came later at the earlier one can't be compared yet.",
                seconds(side.to_us)
            ));
        } else if side.to_us < WITHIN_US {
            out.push(format!(
                "The log of {of} ends after {}, so what usually comes later can't be compared.",
                seconds(side.to_us)
            ));
        }
    }
    if this.kernel_only || earlier.kernel_only {
        out.push(
            "Only the kernel's messages are compared: times and services come from systemd, whose log does not hold both starts. \
             The kernel's log file does not keep how serious a message is, so only those that say it themselves are shown."
                .into(),
        );
    } else if this.user_finished.is_some() != earlier.user_finished.is_some() {
        out.push("You were signed in at only one of them, so your own services are not compared.".into());
    }
    out
}

fn unread(changes: &Changes) -> Option<String> {
    let mut out: Vec<&str> = changes.checked.iter().filter_map(|c| c.unread.as_deref()).collect();
    out.dedup();
    (!out.is_empty()).then(|| format!("Not all changes could be read. {}.", out.join(". ")))
}
