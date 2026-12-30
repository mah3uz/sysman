#[cfg(all(debug_assertions, not(test)))]
mod dev;
mod watch;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui_kit_assets::IconName;
use journal::Entry;
use journal::auth::auth_event;
use journal::categories::{Category, ids};
use journal::findings::{Detector, FindingKind};
use journal::reader::{Access, Fields, Filter, Seek};
use schema::series::escape;

use super::events::{self, Event, Kind as EventKind};
use super::history::{Bucket, History, bucket_width, db_path};
use super::insights::{self, Severity};
use super::logs;
use super::pressure::Band;
use super::units::{self, Listed};
use super::why::{bus_within, get_all};
use crate::ui::context::{self, Link};
use crate::ui::shell::Tab;

#[cfg(test)]
pub use watch::fake;
pub use watch::{Watch, follow};

const DAY_S: f64 = 86400.;
const JOURNAL_WINDOW_S: u64 = 86400;
// Newest entries are read first, so a bound that is hit loses only the oldest.
const JOURNAL_MAX_KEPT: usize = 20_000;
const JOURNAL_BUDGET: Duration = Duration::from_secs(10);
// Only the daemon ends an alert, so a silent one leaves them out of date.
const RECORDING_STALE_S: i64 = 300;
const FORECAST_WINDOW_S: i64 = 14 * 86400;
const FORECAST_MIN_S: f64 = 3. * DAY_S;
const FORECAST_MAX_DAYS: f64 = 14.;
const FORECAST_STALE_S: f64 = 3600.;
const BUCKET_S: f64 = 900.;
const PRESSURE_RECENT_S: i64 = 900;
const PRESSURE_BUCKETS: u32 = 90;
// Any burst of swapping in counts as Warning, even with most of the memory free.
const PRESSURE_LASTS_S: f64 = 60.;
// The kernel's two wordings, the summary line, the managers' report and systemd-oomd's.
const KILL_QUERY: &str = "/out of memory.*kill|oom-kill:|killed by the oom killer|^killed .* due to memory/i";
// Two equal jumps fit a line with R² near 0.9, hence the jump rule beside the fit.
const FIT_R2: f64 = 0.8;
const JUMP_WINDOW_S: f64 = 6. * 3600.;
const JUMP_SHARE: f64 = 0.4;
const LAST_THIRD_SHARE: f64 = 0.25;
const RESIZE_TOLERANCE: f64 = 0.01;
const CLOCK_TIMEOUT: Duration = Duration::from_secs(5);
const TEXT_CHARS: usize = 200;
const NAMES: usize = 3;
const TIME_SERVICES: &str = "unit:systemd-timesyncd unit:chronyd unit:chrony unit:ntpd unit:ntpsec unit:openntpd";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    FailedUnit,
    Alert,
    MemoryPressure,
    MemoryKills,
    Crashes,
    FailedSignIns,
    DiskFilling,
    Restart,
    Clock,
}

impl Kind {
    pub fn icon(self) -> IconName {
        match self {
            Self::FailedUnit => IconName::CircleX,
            Self::Alert => IconName::Bell,
            Self::MemoryPressure => IconName::Activity,
            Self::MemoryKills => IconName::MemoryStick,
            Self::Crashes => IconName::Skull,
            Self::FailedSignIns => IconName::Lock,
            Self::DiskFilling => IconName::HardDrive,
            Self::Restart => IconName::RotateCw,
            Self::Clock => IconName::Clock,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    None,
    Unit { name: String, user: bool },
    Alert(Event),
    Times { from_us: u64, to_us: u64 },
    Mount(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: Kind,
    pub severity: Severity,
    pub text: String,
    pub target: Target,
}

impl Item {
    /// What Help can look for the cause of; the rest is best seen where it is recorded.
    pub fn question(&self) -> Option<Link> {
        match &self.target {
            Target::Unit { name, user } => {
                let (name, user) = (name.clone(), *user);
                Some(context::Subject::Unit { name, user }.into())
            }
            Target::Mount(mount) => Some(context::Subject::Mount(mount.clone()).into()),
            Target::Alert(event) if event.alert.as_ref().is_some_and(|a| a.rule == "memory") => {
                Some(context::Subject::Computer.into())
            }
            Target::Alert(event) => Some(Link::at(event.t_us())),
            Target::Times { to_us, .. } => match self.kind {
                Kind::MemoryKills | Kind::Crashes => Some(Link::at(*to_us)),
                _ => None,
            },
            Target::None => (self.kind == Kind::MemoryPressure).then(|| context::Subject::Computer.into()),
        }
    }

    pub fn means(&self) -> &'static str {
        match self.kind {
            Kind::FailedUnit => "A program that works in the background stopped with an error.",
            Kind::Alert => "A limit you set, or one sysman keeps, was passed.",
            Kind::MemoryPressure => "Programs wait for memory, so everything can feel slow.",
            Kind::MemoryKills => "When memory runs out, the system ends programs to save the rest.",
            Kind::Crashes => "A program that crashes closes by itself.",
            Kind::FailedSignIns => "Often this is a mistyped password.",
            Kind::DiskFilling => "On a full disk programs can no longer save.",
            Kind::Restart => "Until then some programs still use the old parts.",
            Kind::Clock => "With a wrong clock, websites and sign-ins can fail.",
        }
    }

    pub fn screen(&self) -> (Tab, Link) {
        let logs = |query: String, at_us| {
            let subject = Some(context::Subject::LogQuery(query));
            let link = Link {
                at_us,
                subject,
                ..Link::default()
            };
            (Tab::Logs, link)
        };
        let of = |category: Category| format!("cat:{}", category.key());
        match &self.target {
            Target::Unit { name, user } => {
                let (name, user) = (name.clone(), *user);
                (Tab::Services, context::Subject::Unit { name, user }.into())
            }
            Target::Alert(event) => event.screen(),
            Target::Mount(mount) => (Tab::Disk, context::Subject::Mount(mount.clone()).into()),
            Target::Times { to_us, .. } if self.kind == Kind::MemoryKills => logs(KILL_QUERY.into(), Some(*to_us)),
            Target::Times { to_us, .. } if self.kind == Kind::Crashes => logs(of(Category::Crashes), Some(*to_us)),
            Target::Times { to_us, .. } => logs(of(Category::SignIns), Some(*to_us)),
            Target::None if self.kind == Kind::MemoryPressure => (Tab::Processes, Link::default()),
            Target::None if self.kind == Kind::Clock => logs(TIME_SERVICES.into(), None),
            Target::None => logs(of(Category::Packages), None),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    SystemUnits,
    UserUnits,
    Alerts,
    Pressure,
    Kills,
    Crashes,
    SignIns,
    Disks,
    Restart,
    Clock,
}

impl Subject {
    fn label(self) -> &'static str {
        match self {
            Self::SystemUnits => "system services",
            Self::UserUnits => "your own services",
            Self::Alerts => "alerts",
            Self::Pressure => "memory pressure",
            Self::Kills => "programs killed for lack of memory in the last 24 hours",
            Self::Crashes => "crashes in the last 24 hours",
            Self::SignIns => "failed sign-ins in the last 24 hours",
            Self::Disks => "disks filling up",
            Self::Restart => "restart needed",
            Self::Clock => "clock",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Attention,
    Fine,
    Partly,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub subject: Subject,
    pub unread: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Now {
    pub items: Vec<Item>,
    pub checked: Vec<Check>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Alerts {
    pub active: Vec<Event>,
    pub recording: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JournalRead {
    pub entries: Vec<Entry>,
    pub own_only: bool,
    pub cut: bool,
    pub crash_reports: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Volume {
    pub mount: String,
    pub used: Vec<(f64, f64)>,
    pub total: Vec<(f64, f64)>,
    pub avail: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Disks {
    pub volumes: Vec<Volume>,
    pub zfs: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    pub ntp: bool,
    pub synced: bool,
}

pub struct Inputs {
    pub now: f64,
    pub system_units: Result<Vec<Listed>, String>,
    pub user_units: Result<Vec<Listed>, String>,
    pub alerts: Result<Alerts, String>,
    pub pressure: Result<Vec<Bucket>, String>,
    pub journal: Result<JournalRead, String>,
    pub disks: Result<Disks, String>,
    pub restart: Result<Option<Vec<String>>, String>,
    pub clock: Result<Clock, String>,
}

pub fn assess(inputs: Inputs) -> Now {
    let mut out = Now::default();
    units_items(&mut out, Subject::SystemUnits, inputs.system_units);
    units_items(&mut out, Subject::UserUnits, inputs.user_units);
    alert_items(&mut out, inputs.alerts);
    pressure_items(&mut out, inputs.pressure, inputs.now);
    journal_items(&mut out, inputs.journal);
    disk_items(&mut out, inputs.disks, inputs.now);
    let restart = inputs.restart.map(|needed| {
        if let Some(packages) = needed {
            let what = if packages.is_empty() {
                "an update".into()
            } else {
                format!("updating {}", listed(&packages))
            };
            let text = format!("A restart is needed to finish {what}");
            out.item(Kind::Restart, Severity::Advisory, text, Target::None);
        }
    });
    out.check(Subject::Restart, restart.err());
    let clock = inputs.clock.and_then(|c| {
        if !c.synced {
            // timedated knows only the services listed for it, so this is not proof that none runs
            if !c.ntp {
                return Err("timedatectl reports no time service turned on".into());
            }
            out.item(
                Kind::Clock,
                Severity::Warning,
                "The clock is not synchronised".into(),
                Target::None,
            );
        }
        Ok(())
    });
    out.check(Subject::Clock, clock.err());
    out.items.sort_by_key(|i| i.severity);
    out
}

impl Now {
    pub fn verdict(&self) -> Verdict {
        match self.checked.iter().filter(|c| c.unread.is_some()).count() {
            _ if !self.items.is_empty() => Verdict::Attention,
            n if n == self.checked.len() => Verdict::Unknown,
            0 => Verdict::Fine,
            _ => Verdict::Partly,
        }
    }

    pub fn read(&self) -> Option<String> {
        let read = self.checked.iter().filter(|c| c.unread.is_none());
        let labels: Vec<&str> = read.map(|c| c.subject.label()).collect();
        (!labels.is_empty()).then(|| format!("Checked: {}.", labels.join(", ")))
    }

    pub fn unread(&self) -> Vec<String> {
        let line = |c: &Check| {
            let (first, rest) = c.subject.label().split_at(1);
            Some(format!("{}{rest}: {}", first.to_uppercase(), c.unread.as_ref()?))
        };
        self.checked.iter().filter_map(line).collect()
    }

    fn item(&mut self, kind: Kind, severity: Severity, text: String, target: Target) {
        self.items.push(Item {
            kind,
            severity,
            text,
            target,
        });
    }

    fn check(&mut self, subject: Subject, unread: Option<String>) {
        self.checked.push(Check { subject, unread });
    }
}

fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(TEXT_CHARS).collect()
}

fn names<'a>(all: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in all.map(clean) {
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

fn listed(names: &[String]) -> String {
    let shown: Vec<String> = names.iter().take(NAMES).map(|n| clean(n)).collect();
    let more = if names.len() > NAMES { " and others" } else { "" };
    format!("{}{more}", shown.join(", "))
}

fn units_items(out: &mut Now, subject: Subject, units: Result<Vec<Listed>, String>) {
    let user = subject == Subject::UserUnits;
    let read = units.map(|units| {
        for u in units.iter().filter(|u| u.active == "failed") {
            let of = if user { " (user)" } else { "" };
            out.item(
                Kind::FailedUnit,
                Severity::Warning,
                format!("{}{of} has failed", clean(&u.name)),
                Target::Unit {
                    name: u.name.clone(),
                    user,
                },
            );
        }
    });
    out.check(subject, read.err());
}

fn alert_items(out: &mut Now, alerts: Result<Alerts, String>) {
    let unread = match alerts {
        Ok(alerts) => {
            for e in alerts.active {
                let severity = if e.kind == EventKind::CriticalAlert {
                    Severity::Critical
                } else {
                    Severity::Warning
                };
                out.item(Kind::Alert, severity, clean(&e.summary), Target::Alert(e));
            }
            (!alerts.recording).then(|| "sysmand has recorded nothing for 5 minutes; alerts may be out of date".into())
        }
        Err(e) => Some(e),
    };
    out.check(Subject::Alerts, unread);
}

fn pressure_items(out: &mut Now, pressure: Result<Vec<Bucket>, String>, now: f64) {
    let unread = pressure.and_then(|buckets| {
        let width = bucket_width(now as i64 - PRESSURE_RECENT_S, now as i64 + 1, PRESSURE_BUCKETS) as f64;
        let spells: Vec<_> = insights::pressure_events(&buckets, width)
            .into_iter()
            .filter(|e| e.end >= now - PRESSURE_RECENT_S as f64)
            .filter(|e| e.band == Band::Critical || e.end - e.start >= PRESSURE_LASTS_S)
            .collect();
        if let Some(latest) = spells.last() {
            let (severity, band) = if spells.iter().any(|e| e.band == Band::Critical) {
                (Severity::Critical, Band::Critical)
            } else {
                (Severity::Warning, Band::Warning)
            };
            let ago = now - latest.end;
            let when = if ago < 60. {
                "just now".into()
            } else {
                format!("{} ago", insights::short_duration(ago))
            };
            let band = insights::band_label(band);
            let text = format!("Memory pressure reached {band} {when}");
            out.item(Kind::MemoryPressure, severity, text, Target::None);
        }
        let recent = buckets
            .last()
            .is_some_and(|b| b.t as f64 >= now - RECORDING_STALE_S as f64);
        recent.then_some(()).ok_or_else(|| {
            "No reading in the last 5 minutes: sysmand is not recording, or the kernel does not report it".into()
        })
    });
    out.check(Subject::Pressure, unread.err());
}

fn journal_items(out: &mut Now, journal: Result<JournalRead, String>) {
    let read = match journal {
        Ok(read) => read,
        Err(e) => {
            out.check(Subject::Kills, Some(e.clone()));
            out.check(Subject::Crashes, Some(e.clone()));
            out.check(Subject::SignIns, Some(e));
            return;
        }
    };
    let at_least = if read.cut { "At least " } else { "" };
    let mut detector = Detector::new();
    let (mut wrong, mut first, mut last) = (0u64, u64::MAX, 0);
    for (i, e) in read.entries.iter().enumerate() {
        detector.push(i, e);
        if let Some(a) = auth_event(e).filter(|a| a.trusted && a.wrong_password()) {
            wrong += u64::from(a.count);
            (first, last) = (first.min(e.t_us), last.max(e.t_us));
        }
    }
    let findings = detector.finish(None);
    // The detector has already folded the kernel's, systemd's and systemd-oomd's reports of one kill into one.
    let kills: Vec<_> = findings.iter().filter(|f| f.kind == FindingKind::OomKill).collect();
    if let (Some(from), Some(to)) = (kills.first(), kills.iter().map(|f| f.last_us).max()) {
        let names = names(kills.iter().map(|f| {
            let name = f.data.get("comm").or_else(|| f.data.get("unit"));
            name.map_or("a process", String::as_str)
        }));
        let count = match kills.len() {
            1 if !read.cut => "A program was".into(),
            1 => "At least 1 program was".into(),
            n => format!("{at_least}{n} programs were"),
        };
        out.item(
            Kind::MemoryKills,
            Severity::Warning,
            format!(
                "{count} killed for lack of memory in the last 24 hours: {}",
                listed(&names)
            ),
            Target::Times {
                from_us: from.first_us,
                to_us: to,
            },
        );
    }
    let crashes: Vec<_> = findings.iter().filter(|f| f.kind == FindingKind::Crash).collect();
    if let (Some(from), Some(to)) = (crashes.first(), crashes.iter().map(|f| f.last_us).max()) {
        let names = names(
            crashes
                .iter()
                .map(|f| f.data.get("comm").map_or("a process", String::as_str)),
        );
        let count = match crashes.len() {
            1 => format!("{at_least}1 crash"),
            n => format!("{at_least}{n} crashes"),
        };
        out.item(
            Kind::Crashes,
            Severity::Warning,
            format!("{count} in the last 24 hours: {}", listed(&names)),
            Target::Times {
                from_us: from.first_us,
                to_us: to,
            },
        );
    }
    if wrong > 0 {
        let count = match wrong {
            1 => format!("{at_least}1 failed sign-in"),
            n => format!("{at_least}{n} failed sign-ins"),
        };
        out.item(
            Kind::FailedSignIns,
            Severity::Advisory,
            format!("{count} with a wrong password in the last 24 hours"),
            Target::Times {
                from_us: first,
                to_us: last,
            },
        );
    }
    let partial = if read.own_only {
        Some("Only your own journal can be read")
    } else if read.cut {
        Some("The journal was too large or slow to read the whole day")
    } else {
        None
    };
    let no_dumps = (!read.crash_reports).then_some("Without systemd-coredump only crashes the kernel logs are seen");
    out.check(Subject::Kills, partial.map(Into::into));
    out.check(Subject::Crashes, partial.or(no_dumps).map(Into::into));
    out.check(Subject::SignIns, partial.map(Into::into));
}

fn fit(points: &[(f64, f64)]) -> Option<(f64, f64)> {
    let n = points.len() as f64;
    let t0 = points.first()?.0;
    let mx = points.iter().map(|p| p.0 - t0).sum::<f64>() / n;
    let my = points.iter().map(|p| p.1).sum::<f64>() / n;
    let (mut sxx, mut sxy, mut syy) = (0., 0., 0.);
    for &(t, y) in points {
        let (dx, dy) = (t - t0 - mx, y - my);
        sxx += dx * dx;
        sxy += dx * dy;
        syy += dy * dy;
    }
    (sxx > 0.).then(|| (sxy / sxx, if syy > 0. { sxy * sxy / (sxx * syy) } else { 0. }))
}

pub fn days_until_full(v: &Volume, now: f64) -> Result<Option<f64>, &'static str> {
    let Some(&(t_last, size)) = v.total.last() else {
        return Err("no history");
    };
    if t_last < now - FORECAST_STALE_S {
        return Err("no recent history");
    }
    // readings from before a resize describe another filesystem
    let since = v
        .total
        .iter()
        .rev()
        .take_while(|p| (p.1 - size).abs() <= size * RESIZE_TOLERANCE)
        .last()
        .map_or(t_last, |p| p.0);
    let used: Vec<(f64, f64)> = v.used.iter().copied().filter(|p| p.0 >= since).collect();
    let (Some(&(first, _)), Some(&(last, _))) = (used.first(), used.last()) else {
        return Err("no history");
    };
    let span = last - first;
    let mut days: Vec<u64> = used.iter().map(|p| ((p.0 - first) / DAY_S) as u64).collect();
    days.dedup();
    if span < FORECAST_MIN_S - BUCKET_S || days.len() < 3 {
        return Err("less than 3 days of history");
    }
    let Some((slope, r2)) = fit(&used) else {
        return Ok(None);
    };
    if slope <= 0. || r2 < FIT_R2 {
        return Ok(None);
    }
    let jumped = used.iter().enumerate().any(|(i, a)| {
        used[i + 1..]
            .iter()
            .enumerate()
            .take_while(|(j, b)| *j == 0 || b.0 - a.0 <= JUMP_WINDOW_S)
            .any(|(_, b)| b.1 - a.1 > JUMP_SHARE * slope * span)
    });
    let third = used.partition_point(|p| p.0 < last - span / 3.);
    let still_rising = fit(&used[third..]).is_some_and(|(s, _)| s >= slope * LAST_THIRD_SHARE);
    if jumped || !still_rising || v.avail <= 0. {
        return Ok(None);
    }
    Ok(Some(v.avail / slope / DAY_S).filter(|d| *d <= FORECAST_MAX_DAYS))
}

fn disk_items(out: &mut Now, disks: Result<Disks, String>, now: f64) {
    let unread = match disks {
        Ok(disks) => {
            let mut unknown = Vec::new();
            if disks.zfs {
                unknown.push("ZFS datasets are not forecast".to_string());
            } else if disks.volumes.is_empty() {
                unknown.push("No writable fixed disk to watch".to_string());
            }
            for v in &disks.volumes {
                match days_until_full(v, now) {
                    Ok(Some(days)) => {
                        let when = match days.round() {
                            _ if days < 1. => "less than a day".into(),
                            d if d <= 1. => "about 1 day".into(),
                            d => format!("about {d:.0} days"),
                        };
                        out.item(
                            Kind::DiskFilling,
                            if days <= 2. {
                                Severity::Critical
                            } else {
                                Severity::Warning
                            },
                            format!("{}: full in {when} at this rate", clean(&v.mount)),
                            Target::Mount(v.mount.clone()),
                        );
                    }
                    Ok(None) => {}
                    Err(why) => unknown.push(format!("{}: {why}", clean(&v.mount))),
                }
            }
            (!unknown.is_empty()).then(|| unknown.join("; "))
        }
        Err(e) => Some(e),
    };
    out.check(Subject::Disks, unread);
}

pub(super) fn in_container(root: &Path) -> bool {
    ["run/systemd/container", "run/.containerenv", ".dockerenv"]
        .iter()
        .any(|p| root.join(p).exists())
}

pub fn restart_needed(root: &Path) -> Result<Option<Vec<String>>, String> {
    let exists = |p: &str| root.join(p).exists();
    if in_container(root) {
        return Err("Not checked in a container".into());
    }
    if exists("run/reboot-required") {
        let list = std::fs::read_to_string(root.join("run/reboot-required.pkgs")).unwrap_or_default();
        let mut packages: Vec<String> = list
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(clean)
            .collect();
        packages.sort();
        packages.dedup();
        return Ok(Some(packages));
    }
    let release = std::fs::read_to_string(root.join("proc/sys/kernel/osrelease"))
        .map_err(|e| format!("The kernel's version could not be read ({e})"))?;
    let dirs = ["usr/lib/modules", "lib/modules"].map(|d| root.join(d));
    let installed: Vec<_> = dirs
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flatten()
        .filter_map(|e| e.ok().filter(|e| e.path().is_dir()).map(|e| e.file_name()))
        .collect();
    if dirs.iter().any(|d| d.join(release.trim()).is_dir()) {
        if exists("run/ostree-booted") {
            return Err("Updates waiting for the next boot are not checked on this system".into());
        }
        // pacman replaces the folder, and Debian's notifier writes the flag; elsewhere old kernels stay beside new ones
        let told = exists("var/lib/pacman") || exists("usr/share/update-notifier/notify-reboot-required");
        return if told || installed.iter().all(|k| k.as_os_str() == release.trim()) {
            Ok(None)
        } else {
            Err("Several kernels are installed, so a waiting one cannot be seen".into())
        };
    }
    // a kernel built without modules never had a folder, and neither has one supplied from outside the system
    let loaded = std::fs::read_to_string(root.join("proc/modules")).is_ok_and(|m| !m.trim().is_empty());
    if loaded && !installed.is_empty() {
        Ok(Some(Vec::new()))
    } else {
        Err("This kernel has no module folder to check".into())
    }
}

pub(super) fn watched(mountinfo: &str, removable: impl Fn(&str) -> bool) -> Vec<String> {
    let mut devices: BTreeMap<&str, Vec<(String, bool, bool)>> = BTreeMap::new();
    for line in mountinfo.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        let Some(sep) = f.iter().position(|w| *w == "-").filter(|s| *s >= 6 && f.len() > s + 3) else {
            continue;
        };
        let (fstype, source) = (f[sep + 1], f[sep + 2]);
        if !source.starts_with("/dev/") || ["tmpfs", "squashfs", "iso9660", "udf", "erofs"].contains(&fstype) {
            continue;
        }
        let mount = unescape(f[4]);
        let read_only = [f[5], f[sep + 3]].iter().any(|o| o.split(',').any(|o| o == "ro"));
        let outside = below_media(&mount) || removable(source);
        devices.entry(f[2]).or_default().push((mount, read_only, outside));
    }
    devices
        .into_values()
        .filter(|g| !g.iter().all(|m| m.1) && !g.iter().any(|m| m.2))
        .filter_map(|g| g.into_iter().map(|m| m.0).min_by_key(|m| (m.len(), m.clone())))
        .collect()
}

fn below_media(mount: &str) -> bool {
    ["/media", "/run/media"].iter().any(|p| Path::new(mount).starts_with(p))
}

/// A drive that is unplugged after use. USB disks count although only sticks call themselves removable.
pub fn ejectable(mount: &str, source: &str) -> bool {
    below_media(mount) || removable(source) || on_usb(source)
}

pub(super) fn unescape(s: &str) -> String {
    s.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

fn in_sysfs(source: &str) -> Option<PathBuf> {
    let device = std::fs::canonicalize(source).ok()?;
    std::fs::canonicalize(Path::new("/sys/class/block").join(device.file_name()?)).ok()
}

fn on_usb(source: &str) -> bool {
    in_sysfs(source).is_some_and(|sys| sys.iter().any(|part| part.to_string_lossy().starts_with("usb")))
}

pub(super) fn removable(source: &str) -> bool {
    let Some(sys) = in_sysfs(source) else {
        return false;
    };
    [sys.join("removable"), sys.join("../removable")]
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
        .is_some_and(|v| v.trim() == "1")
}

// Blocks, for up to tens of seconds on a slow machine: call it off the UI thread.
pub fn load() -> Now {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0., |d| d.as_secs_f64());
    let path = db_path();
    let history = if path.exists() {
        History::open(&path).map_err(|e| format!("History unavailable: {e}"))
    } else {
        Err("sysmand has not recorded any history yet".into())
    };
    let failed = |e: anyhow::Error| format!("History unavailable: {e}");
    assess(Inputs {
        now,
        system_units: units::connect(false).and_then(|m| m.list_units()),
        user_units: units::connect(true).and_then(|m| m.list_units()),
        alerts: history
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|h| load_alerts(h, now as i64).map_err(failed)),
        pressure: history
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|_| load_pressure(&path, now as i64).map_err(failed)),
        journal: load_journal(),
        disks: history
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|h| load_disks(h, now as i64)),
        restart: restart_needed(Path::new("/")),
        clock: load_clock(),
    })
}

fn points(h: &History, path: &str, from: i64, to: i64, buckets: u32) -> anyhow::Result<Vec<(f64, f64)>> {
    let series = h.series(path, from, to, buckets)?;
    Ok(series.iter().map(|b| (b.t as f64, b.avg)).collect())
}

fn load_pressure(path: &Path, now: i64) -> anyhow::Result<Vec<Bucket>> {
    // Joined, so the newest seconds are there before the database has them.
    let history = History::joined(path)?;
    insights::pressure_source().query(&history, now - PRESSURE_RECENT_S, now + 1, PRESSURE_BUCKETS)
}

fn load_alerts(h: &History, now: i64) -> anyhow::Result<Alerts> {
    let known = events::between(h, now, now)?.is_some();
    anyhow::ensure!(known, "this sysmand is too old to record alerts");
    let recent = points(h, "/memory/available_bytes", now - RECORDING_STALE_S, now + 1, 300)?;
    Ok(Alerts {
        active: events::active_alerts(h)?,
        recording: !recent.is_empty(),
    })
}

pub(super) fn load_disks(h: &History, now: i64) -> Result<Disks, String> {
    let mountinfo =
        std::fs::read_to_string("/proc/self/mountinfo").map_err(|e| format!("Mounts could not be read ({e})"))?;
    let (from, to) = (now - FORECAST_WINDOW_S, now + 1);
    let buckets = (FORECAST_WINDOW_S as f64 / BUCKET_S) as u32 + 1;
    let mut out = Vec::new();
    for mount in watched(&mountinfo, removable) {
        let series = |field: &str, from: i64, buckets: u32| {
            let path = format!("/fs/{}/{field}", escape(&mount));
            points(h, &path, from, to, buckets).map_err(|e| format!("History unavailable: {e}"))
        };
        let total = series("total_bytes", from, buckets)?;
        // a filesystem of no size, as a pseudo or zero-quota one reports, can never fill
        if total.last().is_some_and(|p| p.1 <= 0.) {
            continue;
        }
        let used = series("used_bytes", from, buckets)?;
        let avail = series("avail_bytes", now - FORECAST_STALE_S as i64, 60)?;
        out.push(Volume {
            avail: avail.last().map_or(0., |p| p.1),
            mount,
            used,
            total,
        });
    }
    let zfs = mountinfo.lines().any(|l| l.contains(" - zfs "));
    Ok(Disks { volumes: out, zfs })
}

fn relevant(e: &Entry) -> bool {
    matches!(
        e.get("MESSAGE_ID"),
        Some(ids::COREDUMP | ids::UNIT_OOM | ids::OOMD_KILL)
    ) || (e.get("_TRANSPORT") == Some("kernel") && {
        let m = e.message();
        m.contains(": segfault at ")
            || m.starts_with("traps: ")
            || m.contains("ut of memory")
            || m.starts_with("oom-kill:")
    }) || auth_event(e).is_some_and(|a| a.trusted && a.wrong_password())
}

fn load_journal() -> Result<JournalRead, String> {
    let status = logs::status();
    if status.no_journal {
        return Err("This system keeps no journal".into());
    }
    let read = || -> anyhow::Result<(Vec<Entry>, bool)> {
        let mut journal = logs::open_journal()?;
        journal.set_data_threshold(16 * 1024)?;
        // PAM, sshd and sudo log under the auth and authpriv facilities
        journal.set_filter(&Filter::default().any([
            ("MESSAGE_ID", ids::COREDUMP),
            ("MESSAGE_ID", ids::UNIT_OOM),
            ("MESSAGE_ID", ids::OOMD_KILL),
            ("_TRANSPORT", "kernel"),
            ("SYSLOG_FACILITY", "4"),
            ("SYSLOG_FACILITY", "10"),
        ]))?;
        journal.seek(Seek::Tail)?;
        let from = logs::now_us().saturating_sub(JOURNAL_WINDOW_S * 1_000_000);
        let started = Instant::now();
        let (mut kept, mut cut) = (Vec::new(), false);
        while let Some(e) = journal.previous(Fields::All)? {
            if e.t_us < from {
                break;
            }
            if relevant(&e) {
                kept.push(e);
            }
            if kept.len() == JOURNAL_MAX_KEPT || started.elapsed() > JOURNAL_BUDGET {
                cut = true;
                break;
            }
        }
        kept.reverse();
        Ok((kept, cut))
    };
    let (entries, cut) = read().map_err(|e| format!("The journal could not be read ({e})"))?;
    Ok(JournalRead {
        entries,
        cut,
        own_only: status.access == Access::OwnOnly,
        crash_reports: status.crash_reports,
    })
}

fn load_clock() -> Result<Clock, String> {
    const NAME: &str = "org.freedesktop.timedate1";
    let bus = bus_within(true, CLOCK_TIMEOUT)?;
    let props = get_all(&bus, NAME, "/org/freedesktop/timedate1", NAME)
        .map_err(|e| format!("The time service did not answer ({e})"))?;
    let flag = |key: &str| {
        props
            .get(key)
            .and_then(|v| v.downcast_ref::<bool>().ok())
            .ok_or_else(|| format!("The time service does not report {key}"))
    };
    Ok(Clock {
        ntp: flag("NTP")?,
        synced: flag("NTPSynchronized")?,
    })
}

#[cfg(test)]
mod tests;
