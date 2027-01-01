mod ends;
mod files;
pub(super) mod kernel;
mod packages;
#[cfg(test)]
pub(crate) use packages::tests as packages_tests;
mod run;
pub(super) mod units;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use journal::reader::Access;

use super::events::{self, Kind as EventKind};
use super::history::{History, db_path};
use super::logs;
use super::startup::clean;
use super::systemd::{Ran, Runner};

const SOURCE_BUDGET: Duration = Duration::from_secs(8);
const MAX_PER_SOURCE: usize = 5_000;
const NOT_REACHED: &str = "Stopped before it was read";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct When {
    pub from_us: u64,
    pub to_us: u64,
    pub earlier_lost: bool,
}

impl When {
    pub fn at(us: u64) -> Self {
        Self::between(us, us)
    }

    pub fn between(from_us: u64, to_us: u64) -> Self {
        Self {
            from_us,
            // a clock that was wrong at start can put a boot before the end of the last one
            to_us: to_us.max(from_us),
            earlier_lost: false,
        }
    }

    fn last(from_us: u64, to_us: u64) -> Self {
        Self {
            earlier_lost: true,
            ..Self::between(from_us, to_us)
        }
    }

    pub fn touches(&self, from_us: u64, to_us: u64) -> bool {
        self.from_us <= to_us && self.to_us >= from_us
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PackageChange {
    Installed,
    Removed,
    Upgraded,
    Downgraded,
    Reinstalled,
    InstalledOrUpgraded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Package(PackageChange),
    Kernel,
    Firmware,
    FileWritten,
    FileMovedOrPermissions,
    UnitEnabled,
    UnitMasked,
    UnitLinkRemoved,
    BeganFailing,
    StoppedFailing,
    DeviceAdded,
    DeviceLost,
    LinkSpeed,
    LinkLost,
    Event(EventKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Kernel,
    Firmware,
    Graphics,
    Sound,
    Bluetooth,
    Network,
    Desktop,
    Storage,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Thing {
    Package(String),
    Unit { name: String, user: bool },
    Path(PathBuf),
    Device(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    PacmanLog,
    DpkgLog,
    AptLog,
    DnfHistory,
    RpmDatabase,
    ZyppLog,
    NixProfiles,
    SnapLinks,
    Journal,
    FileTimes,
    History,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub when: When,
    pub kind: Kind,
    pub name: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub role: Option<Role>,
    pub touches: Vec<Thing>,
    pub more: usize,
    pub with_packages: bool,
    pub source: Source,
}

impl Change {
    fn new(when: When, kind: Kind, name: &str, source: Source) -> Self {
        Self {
            when,
            kind,
            name: clean(name),
            before: None,
            after: None,
            role: None,
            touches: Vec::new(),
            more: 0,
            with_packages: false,
            source,
        }
    }

    fn versions(mut self, before: Option<&str>, after: Option<&str>) -> Self {
        self.before = before.map(clean);
        self.after = after.map(clean);
        self
    }

    /// What happened to it, to follow its name.
    pub fn what(&self) -> String {
        let versions = match (&self.before, &self.after) {
            (Some(b), Some(a)) if a == b => format!(" ({a})"),
            (Some(b), Some(a)) => format!(" from {b} to {a}"),
            (None, Some(a)) => format!(" ({a})"),
            _ => String::new(),
        };
        let what = match self.kind {
            Kind::Package(PackageChange::Installed) => "was installed",
            Kind::Package(PackageChange::Removed) => "was removed",
            Kind::Package(PackageChange::Downgraded) => "went back to an older version",
            Kind::Package(PackageChange::Reinstalled) => "was installed again",
            Kind::Package(PackageChange::InstalledOrUpgraded) if self.before.is_none() => "was installed or updated",
            Kind::Package(_) => "was updated",
            Kind::Kernel | Kind::Firmware => "changed",
            Kind::FileWritten => "was changed",
            Kind::FileMovedOrPermissions => "was moved, or its permissions changed",
            Kind::UnitEnabled => "was set to start by itself",
            Kind::UnitMasked => "was forbidden to start",
            Kind::UnitLinkRemoved => "no longer starts everything it did",
            Kind::BeganFailing => "began to fail",
            Kind::StoppedFailing => "works again",
            Kind::DeviceAdded => "was connected",
            Kind::DeviceLost => "was disconnected",
            Kind::LinkSpeed => "changed its link speed",
            Kind::LinkLost => "lost its link",
            Kind::Event(_) => "",
        };
        format!("{what}{versions}")
    }

    pub fn says(&self) -> String {
        match self.kind {
            Kind::Event(EventKind::UncleanEnd) => "The computer went off without shutting down".into(),
            Kind::Event(_) => self.name.clone(),
            _ => format!("{} {}", self.name, self.what()),
        }
    }

    fn touching(mut self, thing: Thing) -> Self {
        self.touches.push(thing);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Subject {
    Packages,
    Flatpak,
    Snap,
    Kernel,
    Devices,
    Bluetooth,
    Displays,
    SystemFiles,
    UserFiles,
    UnitLinks,
    SystemUnits,
    UserUnits,
    Events,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub subject: Subject,
    pub unread: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    pub path: PathBuf,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    pub changes: Vec<Change>,
    pub checked: Vec<Check>,
    pub left_out: Vec<LeftOut>,
    pub cut: bool,
}

impl Changes {
    fn check(&mut self, subject: Subject, unread: Vec<String>) {
        let unread = (!unread.is_empty()).then(|| unread.join("; "));
        self.checked.push(Check { subject, unread });
    }

    fn add(&mut self, mut found: Vec<Change>) {
        if found.len() > MAX_PER_SOURCE {
            found.sort_by_key(|c| std::cmp::Reverse(c.when.to_us));
            found.truncate(MAX_PER_SOURCE);
            self.cut = true;
        }
        self.changes.append(&mut found);
    }
}

#[derive(Debug, Clone, Copy)]
struct Range {
    from: u64,
    to: u64,
}

impl Range {
    fn holds(self, us: u64) -> bool {
        (self.from..=self.to).contains(&us)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Stop<'a> {
    cancel: &'a AtomicBool,
    deadline: Instant,
}

impl<'a> Stop<'a> {
    pub(super) fn new(cancel: &'a AtomicBool) -> Self {
        Self {
            cancel,
            deadline: Instant::now() + SOURCE_BUDGET,
        }
    }

    pub(super) fn now(&self) -> bool {
        self.cancel.load(Ordering::Relaxed) || Instant::now() >= self.deadline
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct JournalState {
    missing: bool,
    own_only: bool,
}

impl JournalState {
    fn read() -> Self {
        Self {
            missing: !["/var/log/journal", "/run/log/journal"]
                .iter()
                .any(|d| Path::new(d).is_dir()),
            own_only: logs::access() == Access::OwnOnly,
        }
    }

    fn unread(self) -> Option<String> {
        if self.missing {
            Some("This system keeps no journal".into())
        } else if self.own_only {
            Some("Only your own journal can be read".into())
        } else {
            None
        }
    }
}

/// `nix-store` as Nix history asks for it, bounded like every other program.
pub(super) fn nix_store(cancel: &AtomicBool) -> impl Fn(&[&str]) -> Option<String> {
    |args| {
        let ran = run_within(SOURCE_BUDGET, cancel, "nix-store", args).ok()?;
        ran.ok.then_some(ran.stdout)
    }
}

pub(super) fn run_within(limit: Duration, cancel: &AtomicBool, program: &str, args: &[&str]) -> std::io::Result<Ran> {
    let deadline = Instant::now() + limit;
    run::Limited(Stop { cancel, deadline }).run(program, args)
}

type Step = fn(&mut Changes, Range, &Stop);

const STEPS: [(&str, &[Subject], Step); 7] = [
    ("packages", &[Subject::Packages], packages::load),
    ("flatpak", &[], packages::load_flatpak),
    ("files", &[Subject::SystemFiles, Subject::UserFiles], files::load),
    ("unit links", &[Subject::UnitLinks], units::load_links),
    (
        "kernel",
        &[Subject::Kernel, Subject::Devices, Subject::Bluetooth, Subject::Displays],
        kernel::load,
    ),
    ("units", &[Subject::SystemUnits, Subject::UserUnits], units::load),
    ("events", &[Subject::Events], load_events),
];
const MADE: usize = 4;

// Blocks, for up to tens of seconds on a slow machine: call it off the UI thread.
pub fn load(from_us: u64, to_us: u64, cancel: &AtomicBool) -> Changes {
    load_steps(&STEPS, from_us, to_us, cancel)
}

pub fn made(from_us: u64, to_us: u64, cancel: &AtomicBool) -> Changes {
    load_steps(&STEPS[..MADE], from_us, to_us, cancel)
}

pub(super) fn happened(from_us: u64, to_us: u64, cancel: &AtomicBool) -> Changes {
    load_steps(&STEPS[MADE..], from_us, to_us, cancel)
}

fn load_steps(steps: &[(&str, &[Subject], Step)], from_us: u64, to_us: u64, cancel: &AtomicBool) -> Changes {
    let range = Range {
        from: from_us.min(to_us),
        to: from_us.max(to_us),
    };
    let mut out = Changes::default();
    for (_, subjects, step) in steps {
        if cancel.load(Ordering::Relaxed) {
            for &subject in *subjects {
                out.check(subject, vec![NOT_REACHED.into()]);
            }
            continue;
        }
        step(&mut out, range, &Stop::new(cancel));
    }
    packages::explain(&mut out.changes, Path::new("/"), &Stop::new(cancel));
    files::group(&mut out.changes);
    out.changes
        .sort_by(|a, b| (a.when.to_us, a.when.from_us, &a.name).cmp(&(b.when.to_us, b.when.from_us, &b.name)));
    out
}

/// The packages alone. Blocks for up to the budget of one source.
pub fn load_packages(from_us: u64, to_us: u64, cancel: &AtomicBool) -> Changes {
    let mut out = Changes::default();
    let range = Range {
        from: from_us,
        to: to_us,
    };
    packages::load(&mut out, range, &Stop::new(cancel));
    out
}

fn load_events(out: &mut Changes, range: Range, stop: &Stop) {
    let path = db_path();
    if !path.exists() {
        // the alerts stay unread either way
        if JournalState::read().unread().is_none() {
            out.add(ends::unclean(range, stop).unwrap_or_default());
        }
        return out.check(Subject::Events, vec!["sysmand has not recorded any history yet".into()]);
    }
    let read = History::open(&path)
        .and_then(|h| events::between(&h, (range.from / 1_000_000) as i64, (range.to / 1_000_000) as i64 + 1));
    let unread = match read {
        Ok(Some(events)) => {
            out.add(from_events(events));
            Vec::new()
        }
        Ok(None) => vec!["this sysmand is too old to record alerts".into()],
        Err(e) => vec![format!("History unavailable: {e}")],
    };
    out.check(Subject::Events, unread);
}

fn from_events(events: Vec<events::Event>) -> Vec<Change> {
    events
        .into_iter()
        .filter(|e| {
            matches!(
                e.kind,
                EventKind::CriticalAlert | EventKind::Alert | EventKind::Crash | EventKind::Oom | EventKind::UncleanEnd
            )
        })
        .map(|e| Change::new(When::at(e.t_us()), Kind::Event(e.kind), &e.summary, Source::History))
        .collect()
}

#[cfg(test)]
mod tests;
