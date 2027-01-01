#[cfg(all(debug_assertions, not(test)))]
pub mod dev;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use journal::Entry;
use journal::auth::auth_event;
use journal::categories::ids;
use journal::findings::{Detector, Finding, FindingKind};
use journal::reader::{Access, Fields, Filter, Seek};
use schema::series::escape;

use super::changes::run_within;
use super::desktop::{Behind, Program, Who};
use super::dismissed::{Dismissed, Until, failed_unit_key, finding_key};
use super::events::{self, Event, Kind as EventKind};
use super::history::{Bucket, History, bucket_width, db_path};
use super::insights::{self, Severity};
use super::logs;
use super::pressure::Band;
use super::units::{self, Id, Listed};

const DAY_S: f64 = 86400.;
const JOURNAL_WINDOW_S: u64 = 86400;
// Newest entries are read first, so a bound that is hit loses only the oldest.
const JOURNAL_MAX_KEPT: usize = 20_000;
const JOURNAL_BUDGET: Duration = Duration::from_secs(10);
// Only the daemon ends an alert, so a silent one leaves them out of date.
const RECORDING_STALE_S: i64 = 300;
const FORECAST_WINDOW_S: i64 = 14 * 86400;
const FORECAST_MAX_DAYS: f64 = 14.;
const FORECAST_STALE_S: f64 = 3600.;
const BUCKET_S: f64 = 900.;
const PRESSURE_RECENT_S: i64 = 900;
const PRESSURE_BUCKETS: u32 = 90;
// Any burst of swapping in counts as Warning, even with most of the memory free.
const PRESSURE_LASTS_S: f64 = 60.;
// The kernel's two wordings, the summary line, the managers' report and systemd-oomd's.
pub const KILL_QUERY: &str = "/out of memory.*kill|oom-kill:|killed by the oom killer|^killed .* due to memory/i";
// Seven changes from day to day hold every weekly habit once, so a weekly clean-up cancels out.
const RATE_DAYS: usize = 7;
// Work that ends within two days, as a build, a restore or a first sync, shows in at most three changes.
const FILLING_DAYS: usize = 4;
const RECENT_DAYS: usize = 3;
const RESIZE_TOLERANCE: f64 = 0.01;
const DISK_TIMEOUT: Duration = Duration::from_secs(2);
/// The services that count as setting the clock, one list from each package that brings one.
const TIME_SERVICE_LISTS: [&str; 4] = [
    "/etc/systemd/ntp-units.d",
    "/run/systemd/ntp-units.d",
    "/usr/local/lib/systemd/ntp-units.d",
    "/usr/lib/systemd/ntp-units.d",
];
/// The kernel's bound on the error of a clock that nothing has set for a long time.
const CLOCK_ADRIFT_US: libc::c_long = 16_000_000;
const TEXT_CHARS: usize = 200;
const NAMES: usize = 3;
pub const TIME_SERVICES: &str = "unit:systemd-timesyncd unit:chronyd unit:chrony unit:ntpd unit:ntpsec unit:openntpd";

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

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    None,
    Unit {
        name: String,
        user: bool,
    },
    Alert(Event),
    Times {
        from_us: u64,
        to_us: u64,
        /// What all of them happened to.
        behind: Option<Behind>,
    },
    Mount(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: Kind,
    pub severity: Severity,
    pub text: String,
    pub target: Target,
    pub keys: Vec<String>,
    /// Of what lasts, how it is now; `None` for what happened.
    pub state: Option<String>,
}

impl Item {
    fn new(kind: Kind, severity: Severity, text: String, target: Target, keys: Vec<String>) -> Self {
        Self {
            kind,
            severity,
            text,
            target,
            keys,
            state: None,
        }
    }

    fn lasting(self, state: &str) -> Self {
        Self {
            state: Some(state.into()),
            ..self
        }
    }

    pub fn dismiss(&self, read_us: u64, forever: bool, dismissed: &mut Dismissed) {
        for key in &self.keys {
            let until = match &self.state {
                _ if forever => Until::Never,
                Some(state) => Until::Changed(state.clone()),
                None => Until::After(read_us),
            };
            dismissed.set(key.clone(), until);
        }
    }

    pub fn restore(&self, dismissed: &mut Dismissed) {
        for key in &self.keys {
            dismissed.restore(key);
        }
    }

    /// Whose card stands beside its words.
    pub fn who(&self) -> Option<Who<'_>> {
        match &self.target {
            Target::Unit { name, .. } => Some(Who::Unit(name)),
            Target::Alert(event) => event.behind.as_ref().map(Behind::who),
            Target::Times { behind, .. } => behind.as_ref().map(Behind::who),
            _ => None,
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

    /// Whether clearing something would help.
    pub fn wants_space(&self) -> bool {
        match &self.target {
            Target::Alert(event) => event.alert.as_ref().is_some_and(|a| a.active && a.rule == "disk_space"),
            Target::Mount(_) => self.kind == Kind::DiskFilling,
            _ => false,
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
    pub fn label(self) -> &'static str {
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
    pub dismissed: Vec<Item>,
    pub checked: Vec<Check>,
    pub read_us: u64,
    pub over: Vec<String>,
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
    pub free: Vec<(f64, f64)>,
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
    /// When each failed unit failed, where that could be read.
    pub failed_at: BTreeMap<Id, u64>,
    pub dismissed: Dismissed,
}

pub fn assess(inputs: Inputs) -> Now {
    let mut out = Now {
        read_us: (inputs.now * 1e6) as u64,
        ..Now::default()
    };
    let dismissed = &inputs.dismissed;
    for (subject, units) in [
        (Subject::SystemUnits, inputs.system_units),
        (Subject::UserUnits, inputs.user_units),
    ] {
        units_items(&mut out, subject, units, &inputs.failed_at, dismissed);
    }
    alert_items(&mut out, inputs.alerts, dismissed);
    pressure_items(&mut out, inputs.pressure, inputs.now, dismissed);
    journal_items(&mut out, inputs.journal, dismissed);
    disk_items(&mut out, inputs.disks, inputs.now, dismissed);
    let restart = inputs.restart.map(|needed| {
        let key = "restart/";
        let Some(mut packages) = needed else {
            return out.over(key, dismissed);
        };
        packages.sort();
        let what = if packages.is_empty() {
            "an update".into()
        } else {
            format!("updating {}", listed(&packages))
        };
        let text = format!("A restart is needed to finish {what}");
        let state = packages.join(", ");
        let item = Item::new(Kind::Restart, Severity::Advisory, text, Target::None, vec![key.into()]);
        out.put(dismissed.hides_state(key, &state), item.lasting(&state));
    });
    out.check(Subject::Restart, restart.err());
    let clock = inputs.clock.and_then(|c| {
        let key = "clock/";
        if c.synced {
            out.over(key, dismissed);
        } else {
            // timedated knows only the services listed for it, so this is not proof that none runs
            if !c.ntp {
                return Err("timedatectl reports no time service turned on".into());
            }
            let text = "The clock is not synchronised".into();
            let state = "unsynchronised";
            let item = Item::new(Kind::Clock, Severity::Warning, text, Target::None, vec![key.into()]);
            out.put(dismissed.hides_state(key, state), item.lasting(state));
        }
        Ok(())
    });
    out.check(Subject::Clock, clock.err());
    out.items.sort_by_key(|i| i.severity);
    out.dismissed.sort_by_key(|i| i.severity);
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

    fn put(&mut self, dismissed: bool, item: Item) {
        let list = if dismissed {
            &mut self.dismissed
        } else {
            &mut self.items
        };
        list.push(item);
    }

    fn over(&mut self, key: &str, dismissed: &Dismissed) {
        if dismissed.is_over(key) {
            self.over.push(key.into());
        }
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

/// The one program or service that all of these are about.
fn behind(findings: &[&Finding]) -> Option<Behind> {
    let of = |f: &Finding| {
        let text = |name: &str| f.data.get(name).filter(|text| !text.is_empty()).cloned();
        let program = text("comm").map(|name| Behind::program(Program::new(&name, "")));
        program.or_else(|| text("unit").map(Behind::Unit))
    };
    let first = of(findings.first()?)?;
    findings.iter().all(|f| of(f).as_ref() == Some(&first)).then_some(first)
}

fn listed(names: &[String]) -> String {
    let shown: Vec<String> = names.iter().take(NAMES).map(|n| clean(n)).collect();
    let more = if names.len() > NAMES { " and others" } else { "" };
    format!("{}{more}", shown.join(", "))
}

fn keys(findings: &[&Finding]) -> Vec<String> {
    let mut keys: Vec<String> = findings.iter().map(|f| finding_key(f)).collect();
    keys.sort();
    keys.dedup();
    keys
}

fn units_items(
    out: &mut Now,
    subject: Subject,
    units: Result<Vec<Listed>, String>,
    failed_at: &BTreeMap<Id, u64>,
    dismissed: &Dismissed,
) {
    let user = subject == Subject::UserUnits;
    let read = units.map(|units| {
        for u in units.iter().filter(|u| u.active == "failed") {
            let of = if user { " (user)" } else { "" };
            let id = Id {
                name: u.name.clone(),
                user,
            };
            let key = failed_unit_key(&u.name);
            // without its time only a dismissal for good can be meant
            let hidden = dismissed.hides_event(&key, failed_at.get(&id).copied().unwrap_or(u64::MAX));
            let text = format!("{}{of} has failed", clean(&u.name));
            let target = Target::Unit { name: id.name, user };
            out.put(
                hidden,
                Item::new(Kind::FailedUnit, Severity::Warning, text, target, vec![key]),
            );
        }
    });
    out.check(subject, read.err());
}

fn alert_items(out: &mut Now, alerts: Result<Alerts, String>, dismissed: &Dismissed) {
    let unread = match alerts {
        Ok(alerts) => {
            for e in alerts.active {
                let severity = if e.kind == EventKind::CriticalAlert {
                    Severity::Critical
                } else {
                    Severity::Warning
                };
                let of = e
                    .alert
                    .as_ref()
                    .map_or_else(String::new, |a| format!("{}/{}", a.rule, a.entity));
                let key = format!("alert/{of}");
                let hidden = dismissed.hides_event(&key, e.t_us());
                let text = clean(&e.summary);
                out.put(
                    hidden,
                    Item::new(Kind::Alert, severity, text, Target::Alert(e), vec![key]),
                );
            }
            (!alerts.recording).then(|| "sysmand has recorded nothing for 5 minutes; alerts may be out of date".into())
        }
        Err(e) => Some(e),
    };
    out.check(Subject::Alerts, unread);
}

fn level(severity: Severity) -> &'static str {
    if severity == Severity::Critical {
        "critical"
    } else {
        "warning"
    }
}

/// Getting better is no reason to show it again.
fn hides_level(dismissed: &Dismissed, key: &str, state: &str) -> bool {
    dismissed.hides_state(key, state) || dismissed.hides_state(key, "critical")
}

fn pressure_items(out: &mut Now, pressure: Result<Vec<Bucket>, String>, now: f64, dismissed: &Dismissed) {
    let unread = pressure.and_then(|buckets| {
        let width = bucket_width(now as i64 - PRESSURE_RECENT_S, now as i64 + 1, PRESSURE_BUCKETS) as f64;
        let key = "memory-pressure/";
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
            let item = Item::new(Kind::MemoryPressure, severity, text, Target::None, vec![key.into()]);
            let state = level(severity);
            out.put(hides_level(dismissed, key, state), item.lasting(state));
        }
        let recent = buckets
            .last()
            .is_some_and(|b| b.t as f64 >= now - RECORDING_STALE_S as f64);
        if recent && spells.is_empty() {
            out.over(key, dismissed);
        }
        recent.then_some(()).ok_or_else(|| {
            "No reading in the last 5 minutes: sysmand is not recording, or the kernel does not report it".into()
        })
    });
    out.check(Subject::Pressure, unread.err());
}

fn journal_items(out: &mut Now, journal: Result<JournalRead, String>, dismissed: &Dismissed) {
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
    let sign_ins = format!("{}/", FindingKind::FailedSignIns.key());
    let mut detector = Detector::new();
    let mut wrong = [(0u64, u64::MAX, 0); 2];
    for (i, e) in read.entries.iter().enumerate() {
        detector.push(i, e);
        if let Some(a) = auth_event(e).filter(|a| a.trusted && a.wrong_password()) {
            let (count, first, last) = &mut wrong[usize::from(dismissed.hides_event(&sign_ins, e.t_us))];
            *count += u64::from(a.count);
            (*first, *last) = ((*first).min(e.t_us), (*last).max(e.t_us));
        }
    }
    let findings = detector.finish(None);
    let split = |kind: FindingKind| {
        let (old, new): (Vec<&Finding>, Vec<&Finding>) = findings
            .iter()
            .filter(|f| f.kind == kind)
            .partition(|f| dismissed.hides_event(&finding_key(f), f.last_us));
        [(false, new), (true, old)]
    };
    // The detector has already folded the kernel's, systemd's and systemd-oomd's reports of one kill into one.
    for (hidden, kills) in split(FindingKind::OomKill) {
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
            let text = format!(
                "{count} killed for lack of memory in the last 24 hours: {}",
                listed(&names)
            );
            let target = Target::Times {
                from_us: from.first_us,
                to_us: to,
                behind: behind(&kills),
            };
            let item = Item::new(Kind::MemoryKills, Severity::Warning, text, target, keys(&kills));
            out.put(hidden, item);
        }
    }
    for (hidden, crashes) in split(FindingKind::Crash) {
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
            let text = format!("{count} in the last 24 hours: {}", listed(&names));
            let target = Target::Times {
                from_us: from.first_us,
                to_us: to,
                behind: behind(&crashes),
            };
            let item = Item::new(Kind::Crashes, Severity::Warning, text, target, keys(&crashes));
            out.put(hidden, item);
        }
    }
    for (hidden, (wrong, first, last)) in [false, true].into_iter().zip(wrong) {
        if wrong > 0 {
            let count = match wrong {
                1 => format!("{at_least}1 failed sign-in"),
                n => format!("{at_least}{n} failed sign-ins"),
            };
            let text = format!("{count} with a wrong password in the last 24 hours");
            let target = Target::Times {
                from_us: first,
                to_us: last,
                behind: None,
            };
            let keys = vec![sign_ins.clone()];
            let item = Item::new(Kind::FailedSignIns, Severity::Advisory, text, target, keys);
            out.put(hidden, item);
        }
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

/// At the slowest of three rates: the one that four days reached, the week's and that of the last days.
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
    let free: Vec<(f64, f64)> = v.free.iter().copied().filter(|p| p.0 >= since).collect();
    let (Some(&(first, _)), Some(&(_, left))) = (free.first(), free.last()) else {
        return Err("no history");
    };
    let whole_days = ((now - first) / DAY_S) as u64;
    // the most a day had free is what stays once its temporary files are gone
    let mut most_free: BTreeMap<u64, f64> = BTreeMap::new();
    for (t, bytes) in free {
        let most = most_free.entry(((now - t) / DAY_S) as u64).or_insert(bytes);
        *most = most.max(bytes);
    }
    let days: Vec<(u64, f64)> = most_free
        .into_iter()
        .take_while(|d| d.0 < whole_days)
        .take(RATE_DAYS + 1)
        .collect();
    if days.len() <= FILLING_DAYS {
        return Err("less than 5 days of history");
    }
    let rate = |newer: (u64, f64), older: (u64, f64)| (older.1 - newer.1) / (older.0 - newer.0) as f64;
    let mut daily: Vec<f64> = days.windows(2).map(|w| rate(w[0], w[1])).collect();
    daily.sort_by(|a, b| b.total_cmp(a));
    let slowest = daily[FILLING_DAYS - 1]
        .min(rate(days[0], days[days.len() - 1]))
        .min(rate(days[0], days[RECENT_DAYS]));
    if slowest <= 0. || left <= 0. {
        return Ok(None);
    }
    Ok(Some(left / slowest).filter(|d| *d <= FORECAST_MAX_DAYS))
}

pub fn full_in(days: f64) -> String {
    match days.round() {
        _ if days < 1. => "less than a day".into(),
        d if d <= 1. => "about 1 day".into(),
        d => format!("about {d:.0} days"),
    }
}

fn disk_items(out: &mut Now, disks: Result<Disks, String>, now: f64, dismissed: &Dismissed) {
    let unread = match disks {
        Ok(disks) => {
            let mut unknown = Vec::new();
            if disks.zfs {
                unknown.push("ZFS datasets are not forecast".to_string());
            } else if disks.volumes.is_empty() {
                unknown.push("No writable fixed disk to watch".to_string());
            }
            for v in &disks.volumes {
                let key = format!("disk/{}", v.mount);
                match days_until_full(v, now) {
                    Ok(Some(days)) => {
                        let severity = if days <= 2. {
                            Severity::Critical
                        } else {
                            Severity::Warning
                        };
                        let state = level(severity);
                        let text = format!("{}: full in {} at this rate", clean(&v.mount), full_in(days));
                        let target = Target::Mount(v.mount.clone());
                        let hidden = hides_level(dismissed, &key, state);
                        let item = Item::new(Kind::DiskFilling, severity, text, target, vec![key]);
                        out.put(hidden, item.lasting(state));
                    }
                    Ok(None) => out.over(&key, dismissed),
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
    if exists("etc/NIXOS") {
        return nixos_restart(root);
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

/// NixOS keeps what it started with beside what it runs now.
fn nixos_restart(root: &Path) -> Result<Option<Vec<String>>, String> {
    let of = |system: &str| {
        ["kernel", "initrd", "kernel-modules"]
            .map(|part| std::fs::read_link(root.join("run").join(system).join(part)).ok())
    };
    let (booted, current) = (of("booted-system"), of("current-system"));
    if booted[0].is_none() || current[0].is_none() {
        return Err("The running system's kernel could not be read".into());
    }
    Ok((booted != current).then(Vec::new))
}

pub fn watched(mountinfo: &str, removable: impl Fn(&str) -> bool) -> Vec<String> {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    pub total: u64,
    pub used: u64,
    pub available: u64,
}

/// Of each mount in turn, or why it is not known.
pub fn spaces(mounts: &[String]) -> Vec<std::io::Result<Space>> {
    spaces_from("stat", mounts)
}

fn spaces_from(stat: &str, mounts: &[String]) -> Vec<std::io::Result<Space>> {
    std::thread::scope(|all| {
        let asked: Vec<_> = mounts.iter().map(|m| all.spawn(move || space(stat, m))).collect();
        let failed = |_| Err(std::io::Error::other("it could not be asked"));
        asked.into_iter().map(|a| a.join().unwrap_or_else(failed)).collect()
    })
}

/// In a program of its own: one that waits for a disk which no longer answers cannot be ended, not even by a kill.
fn space(stat: &str, mount: &str) -> std::io::Result<Space> {
    let never = AtomicBool::new(false);
    let ran = run_within(DISK_TIMEOUT, &never, stat, &["-f", "-c", "%S %b %f %a", "--", mount])?;
    let numbers: Vec<u64> = ran.stdout.split_whitespace().filter_map(|n| n.parse().ok()).collect();
    match numbers[..] {
        [size, blocks, free, available] => Ok(Space {
            total: blocks * size,
            used: blocks.saturating_sub(free) * size,
            available: available * size,
        }),
        _ => Err(std::io::Error::other("it could not be asked")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mounted {
    pub file_system: String,
    /// The mount that is watched for the disk this one is on.
    pub watched: Option<String>,
}

/// `None` where nothing is mounted at `mount`.
pub fn mounted(mount: &str) -> std::io::Result<Option<Mounted>> {
    let bytes = std::fs::read("/proc/self/mountinfo")?;
    Ok(mounted_in(&String::from_utf8_lossy(&bytes), mount, removable))
}

fn mounted_in(mountinfo: &str, mount: &str, removable: impl Fn(&str) -> bool) -> Option<Mounted> {
    let of = |mount: &str| {
        let lines = mountinfo.lines().rev();
        lines.filter_map(|l| l.split_once(" - ")).find_map(|(before, after)| {
            let mut before = before.split_whitespace().skip(2);
            let (device, point) = (before.next()?, before.nth(1)?);
            (unescape(point) == mount).then_some((device, after.split_whitespace().next()?))
        })
    };
    let (device, file_system) = of(mount)?;
    let same_disk = |w: &String| of(w).is_some_and(|w| w.0 == device);
    Some(Mounted {
        file_system: file_system.to_owned(),
        watched: watched(mountinfo, removable).into_iter().find(same_disk),
    })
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
    let system_units = units::connect(false).and_then(|m| m.list_units());
    let user_units = units::connect(true).and_then(|m| m.list_units());
    let mut failed_at = failed_times(false, &system_units);
    failed_at.extend(failed_times(true, &user_units));
    assess(Inputs {
        now,
        clock: load_clock(&system_units),
        system_units,
        user_units,
        failed_at,
        dismissed: Dismissed::load(),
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
    })
}

/// As `load`, and forgets the dismissals of what is over, so that the next time is shown.
pub fn load_and_forget() -> Now {
    let read = load();
    if !read.over.is_empty() {
        Dismissed::change(read.read_us, |dismissed| {
            // another window may have said never in the meantime
            for key in &read.over {
                if dismissed.is_over(key) {
                    dismissed.restore(key);
                }
            }
        });
    }
    read
}

fn failed_times(user: bool, units: &Result<Vec<Listed>, String>) -> BTreeMap<Id, u64> {
    let failed: Vec<&Listed> = units.iter().flatten().filter(|u| u.active == "failed").collect();
    if failed.is_empty() {
        return BTreeMap::new();
    }
    let Ok(manager) = units::connect(user) else {
        return BTreeMap::new();
    };
    let at = |u: &Listed| {
        let props = manager.properties(&u.name).ok()?;
        let us = units::get::<u64>(&props, "InactiveEnterTimestamp").filter(|us| *us > 0)?;
        let id = Id {
            name: u.name.clone(),
            user,
        };
        Some((id, us))
    };
    failed.into_iter().filter_map(at).collect()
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
        let series = |field: &str| {
            let path = format!("/fs/{}/{field}", escape(&mount));
            points(h, &path, from, to, buckets).map_err(|e| format!("History unavailable: {e}"))
        };
        let total = series("total_bytes")?;
        // a filesystem of no size, as a pseudo or zero-quota one reports, can never fill
        if total.last().is_some_and(|p| p.1 <= 0.) {
            continue;
        }
        let used = series("used_bytes")?;
        let free = series("avail_bytes")?;
        out.push(Volume {
            mount,
            used,
            total,
            free,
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

/// Asks the kernel and the service manager: the time service that knows both would be started by the question.
fn load_clock(units: &Result<Vec<Listed>, String>) -> Result<Clock, String> {
    let error_us = clock_error_us().ok_or("The kernel did not tell whether the clock is set")?;
    clock(error_us, units, &time_services(&TIME_SERVICE_LISTS.map(Path::new)))
}

fn clock(error_us: libc::c_long, units: &Result<Vec<Listed>, String>, services: &[String]) -> Result<Clock, String> {
    let synced = error_us < CLOCK_ADRIFT_US;
    let on = |u: &Listed| services.contains(&u.name) && !["inactive", "failed"].contains(&u.active.as_str());
    let ntp = match units {
        Ok(units) => units.iter().any(on),
        Err(_) if synced => false,
        Err(why) => return Err(why.clone()),
    };
    Ok(Clock { ntp, synced })
}

fn time_services(lists: &[&Path]) -> Vec<String> {
    let files = lists
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .flatten();
    let listed: String = files
        .filter_map(|f| Some(std::fs::read_to_string(f.path()).ok()? + "\n"))
        .collect();
    let listed = listed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'));
    let known = TIME_SERVICES.split_whitespace().filter_map(|u| u.strip_prefix("unit:"));
    listed
        .map(str::to_owned)
        .chain(known.map(|u| format!("{u}.service")))
        .collect()
}

fn clock_error_us() -> Option<libc::c_long> {
    let mut t = std::mem::MaybeUninit::<libc::timex>::zeroed();
    // SAFETY: with `modes` zero nothing is set, and `t` is a valid place for the answer.
    let state = unsafe { libc::adjtimex(t.as_mut_ptr()) };
    // SAFETY: all of it is plain numbers, and it was zeroed.
    (state >= 0).then(|| unsafe { t.assume_init() }.maxerror)
}

#[cfg(test)]
mod tests;
