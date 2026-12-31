use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::{Context, Result, bail, ensure};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use schema::quiet::{self, Source, Span};
use serde::{Deserialize, Serialize};

use crate::alerts::Severity;
use crate::config::Alerts as Rules;
use crate::db::Shared;
use crate::events::Event;
use crate::notify::WENT_OFF;

const MOST: usize = 200;
const ENTITY_MAX: usize = 1024;
const LEAST_S: i64 = 6 * 3600;
const RULES: [&str; 8] = [
    "disk_space",
    "memory",
    "oom",
    "drive_health",
    "drive_temp",
    "new_port",
    "app_crash",
    "power_loss",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    id: u64,
    rule: String,
    entity: Option<String>,
    title: String,
    since: f64,
    until: Option<i64>,
    /// What was critical already when this was made; anything else that becomes so is told all the same.
    critical: BTreeSet<String>,
}

impl Entry {
    fn about(&self, rule: &str, entity: &str) -> bool {
        self.rule == rule && self.entity.as_ref().is_none_or(|e| e == entity)
    }

    fn lasts(&self, now: f64) -> bool {
        self.until.is_none_or(|until| now < until as f64)
    }

    fn covers(&self, entity: &str, severity: Severity) -> bool {
        severity == Severity::Normal || self.until.is_none() || self.critical.contains(entity)
    }

    fn shown(&self) -> quiet::Entry {
        quiet::Entry {
            id: Some(self.id),
            source: Source::User,
            rule: Some(self.rule.clone()),
            entity: self.entity.clone(),
            title: self.title.clone(),
            since: Some(self.since as i64),
            until: self.until,
            until_restart: self.entity.as_ref().is_some_and(|e| nameless(&self.rule, e)),
            critical: match self.until {
                None => matches!(self.rule.as_str(), "disk_space" | "drive_health"),
                Some(_) => !self.critical.is_empty(),
            },
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct List {
    /// Never given out twice, so that an undo from an old list cannot meet another entry.
    last_id: u64,
    entries: Vec<Entry>,
}

#[derive(Default)]
struct Now {
    list: List,
    /// The (rule, entity) that are critical now, and the counters that rose in this run.
    critical: BTreeSet<(String, String)>,
}

/// What the user does not want to be told of. The scheduler asks it, so `now` is never held over any I/O.
#[derive(Default)]
pub struct Quiet {
    rules: Rules,
    db: Option<Shared>,
    /// Held from reading the list until its change is on the disk; taken before the database and `now`.
    changing: Mutex<()>,
    now: Mutex<Now>,
    /// Something may be on the screen that is quiet now.
    changed: AtomicBool,
}

/// Whether an entity is a drive that has no serial number, so another can have its name after a restart.
fn nameless(rule: &str, entity: &str) -> bool {
    rule.starts_with("drive_") && (entity.starts_with("dev:") || entity.starts_with("drivetemp/"))
}

/// Whether an entity is a count of errors, which is critical whenever it is heard of.
fn counted(rule: &str, entity: &str) -> bool {
    rule == "drive_health"
        && (entity.ends_with("/media_errors") || (entity.starts_with("btrfs/") && entity.ends_with("/errors")))
}

/// The rule and entity an event is about, when there is a rule for it.
pub fn about(e: &Event) -> Option<(&str, &str)> {
    let text = |k: &str| e.data[k].as_str().filter(|s| !s.is_empty());
    match e.kind.as_str() {
        "alert" => Some((text("rule")?, e.data["entity"].as_str()?)),
        "oom" => Some(("oom", text("comm").or(text("unit")).unwrap_or_default())),
        "port" => Some(("new_port", &e.key)),
        "crash" => Some(("app_crash", text("program")?)),
        "boot_end" if e.data["last_on"].is_i64() => Some(("power_loss", "")),
        _ => None,
    }
}

/// The next local midnight, but at least six hours on, so that "today" said late in the evening is not over at once.
pub fn day_end(now: f64, zone: TimeZone) -> i64 {
    let now = now as i64;
    let midnight = Timestamp::from_second(now)
        .and_then(|t| t.to_zoned(zone).tomorrow())
        .and_then(|t| t.start_of_day())
        .map_or(now, |t| t.timestamp().as_second());
    midnight.max(now + LEAST_S)
}

impl Quiet {
    /// Entries for a custom rule that is gone or watches another series now are dropped with it.
    pub fn open(saved: Option<&str>, rules: &Rules, now: f64, db: Shared) -> Self {
        let mut list: List = saved.map_or_else(List::default, |text| {
            serde_json::from_str(text).unwrap_or_else(|e| {
                eprintln!("alerts: the list of what is quiet cannot be read, so nothing is: {e}");
                List::default()
            })
        });
        let had = list.entries.len();
        list.entries.retain(|e| match e.rule.strip_prefix("custom.") {
            Some(name) => rules
                .custom
                .get(name)
                .is_some_and(|rule| e.entity.as_ref().is_none_or(|series| *series == rule.series)),
            None => true,
        });
        let dropped = list.entries.len() < had;
        let quiet = Self {
            rules: rules.clone(),
            db: Some(db),
            now: Mutex::new(Now { list, ..Now::default() }),
            ..Self::default()
        };
        if quiet.rewind(now) || dropped {
            quiet.save();
        }
        quiet
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a change of an alert is held back, noting what is critical so that a later click knows it.
    pub fn decide(&self, key: &(String, String), severity: Severity, t: f64) -> bool {
        let mut now = self.now();
        if severity == Severity::Critical && !now.critical.contains(key) {
            now.critical.insert(key.clone());
        }
        now.list.hides(&key.0, &key.1, severity, t)
    }

    pub fn hides(&self, rule: &str, entity: &str, severity: Severity, now: f64) -> bool {
        self.now().list.hides(rule, entity, severity, now)
    }

    /// Whether what was shown at `at` is to be taken off the screen: not what broke through since the click.
    pub fn closes(&self, rule: &str, entity: &str, severity: Severity, at: f64, now: f64) -> bool {
        let quiet = self.now();
        let mut entries = quiet.list.entries.iter();
        entries.any(|e| e.about(rule, entity) && e.lasts(now) && (e.covers(entity, severity) || at <= e.since))
    }

    /// Whether an event that is not an alert is held back; one from the past, by an entry there was then.
    pub fn held(&self, e: &Event, fresh: bool, now: f64) -> bool {
        let Some((rule, entity)) = about(e) else {
            return false;
        };
        let at = if fresh { now } else { e.t as f64 };
        let quiet = self.now();
        let mut entries = quiet.list.entries.iter();
        entries.any(|q| q.about(rule, entity) && q.lasts(at) && (fresh || q.since <= at))
    }

    /// An alert that was open when the last run ended.
    pub fn known(&self, key: &(String, String), severity: Severity) {
        if severity == Severity::Critical {
            self.now().critical.insert(key.clone());
        }
    }

    pub fn over(&self, key: &(String, String)) {
        self.now().critical.remove(key);
    }

    /// Forgets the drives without a serial number that `there` no longer finds.
    pub fn unplugged(&self, there: impl Fn(&str) -> bool) {
        let stays = |rule: &str, entity: &str| !nameless(rule, entity) || there(entity);
        let mut now = self.now();
        now.critical.retain(|(rule, entity)| stays(rule, entity));
        now.list.entries.retain_mut(|e| {
            e.critical.retain(|entity| stays(&e.rule, entity));
            e.entity.as_ref().is_none_or(|entity| stays(&e.rule, entity))
        });
    }

    /// After the clock was set back, "today" ends as if said now, not when the wrong clock would have had it.
    pub fn rewind(&self, now: f64) -> bool {
        let mut changed = false;
        for e in &mut self.now().list.entries {
            if e.until.is_some() && now < e.since {
                (e.since, e.until) = (now, Some(day_end(now, TimeZone::system())));
                changed = true;
            }
        }
        changed
    }

    /// Whether an entry was added since this was last asked.
    pub fn take_changed(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }

    pub fn list(&self, now: f64) -> Vec<quiet::Entry> {
        let config = self.rules.mute.iter().map(|name| quiet::Entry {
            id: None,
            source: Source::Config,
            rule: None,
            entity: Some(name.clone()),
            title: format!("Everything about {name}"),
            since: None,
            until: None,
            until_restart: false,
            critical: true,
        });
        let quiet = self.now();
        let user = quiet.list.entries.iter().filter(|e| e.lasts(now)).map(Entry::shown);
        config.chain(user).collect()
    }

    pub fn add(&self, ask: quiet::Quiet, now: f64) -> Result<quiet::Entry> {
        let (rule, entity) = self.checked(ask.rule, ask.entity)?;
        if let Some(entity) = &entity {
            ensure!(
                ask.span == Span::Today || !nameless(&rule, entity),
                "this drive has no serial number that sysman knows, so after a restart it could be taken for another; it can only be quiet for today"
            );
        }
        let _changing = self.changing.lock().unwrap_or_else(PoisonError::into_inner);
        let title = self.title(&rule, entity.as_deref())?;
        let (list, new) = {
            let quiet = self.now();
            let mut list = quiet.list.clone();
            list.entries.retain(|e| e.lasts(now));
            let old = list.entries.iter().position(|e| e.rule == rule && e.entity == entity);
            let id = match old {
                Some(at) => list.entries.remove(at).id,
                None => list.last_id + 1,
            };
            ensure!(
                list.entries.len() < MOST,
                "{MOST} things are quiet already; undo one of them first"
            );
            list.last_id = list.last_id.max(id);
            let mut critical: BTreeSet<String> = quiet
                .critical
                .iter()
                .filter(|(r, e)| *r == rule && entity.as_ref().is_none_or(|entity| entity == e))
                .map(|(_, e)| e.clone())
                .collect();
            critical.extend(entity.iter().filter(|e| counted(&rule, e)).cloned());
            let new = Entry {
                id,
                rule,
                entity,
                title,
                since: now,
                until: (ask.span == Span::Today).then(|| day_end(now, TimeZone::system())),
                critical,
            };
            list.entries.push(new.clone());
            (list, new)
        };
        self.keep(&list)?;
        let shown = new.shown();
        let mut quiet = self.now();
        quiet.list.last_id = list.last_id;
        quiet.list.entries.retain(|e| e.lasts(now) && e.id != new.id);
        quiet.list.entries.push(new);
        drop(quiet);
        self.changed.store(true, Ordering::Release);
        Ok(shown)
    }

    pub fn remove(&self, id: u64, now: f64) -> Result<()> {
        let _changing = self.changing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut list = self.now().list.clone();
        list.entries.retain(|e| e.lasts(now));
        let had = list.entries.len();
        list.entries.retain(|e| e.id != id);
        ensure!(
            list.entries.len() < had,
            "nothing with the id {id} is quiet; it has ended or was undone before"
        );
        self.keep(&list)?;
        self.now().list.entries.retain(|e| e.id != id);
        Ok(())
    }

    /// Writes the list as it is, after a change that no request asked for.
    pub fn save(&self) {
        let _changing = self.changing.lock().unwrap_or_else(PoisonError::into_inner);
        let list = self.now().list.clone();
        if let Err(e) = self.keep(&list) {
            eprintln!("alerts: {e:#}");
        }
    }

    fn keep(&self, list: &List) -> Result<()> {
        let Some(db) = &self.db else {
            return Ok(());
        };
        let mut list = list.clone();
        list.entries.retain_mut(|e| {
            e.critical.retain(|entity| !nameless(&e.rule, entity));
            e.entity.as_ref().is_none_or(|entity| !nameless(&e.rule, entity))
        });
        let db = db.soon().context(BUSY)?;
        db.keep_quiet(&list)
            .context("the list of what is quiet could not be saved, so it was not changed")
    }

    fn checked(&self, rule: String, entity: Option<String>) -> Result<(String, Option<String>)> {
        let series = match rule.strip_prefix("custom.") {
            Some(name) => self.rules.custom.get(name).map(|r| r.series.as_str()),
            None => RULES.contains(&rule.as_str()).then_some(""),
        };
        let Some(series) = series else {
            let custom = self.rules.custom.keys().map(|name| format!("custom.{name}"));
            let known: Vec<String> = RULES.iter().map(|r| (*r).to_owned()).chain(custom).collect();
            bail!("unknown rule {rule:?}; known: {}", known.join(", "));
        };
        let Some(entity) = entity else {
            return Ok((rule, None));
        };
        ensure!(entity.len() <= ENTITY_MAX, "`entity` is longer than {ENTITY_MAX} bytes");
        if rule == "memory" || rule == "power_loss" {
            ensure!(
                entity.is_empty(),
                "the {rule} rule is about the whole computer; leave `entity` out"
            );
            return Ok((rule, None));
        }
        ensure!(!entity.is_empty(), "`entity` is empty; leave it out for the whole rule");
        ensure!(
            series.is_empty() || entity == series,
            "the rule {rule} watches {series}, not {entity}"
        );
        Ok((rule, Some(entity)))
    }

    fn title(&self, rule: &str, entity: Option<&str>) -> Result<String> {
        if let (Some(entity), Some(db)) = (entity, &self.db) {
            let kind = match rule {
                "oom" => "oom",
                "new_port" => "port",
                "app_crash" => "crash",
                _ => "alert",
            };
            let past = db.soon().context(BUSY)?.events(kind, 0)?;
            if let Some(last) = past.iter().rev().find(|e| about(e) == Some((rule, entity))) {
                return Ok(match last.data["app"].as_str() {
                    Some(app) => format!("{app} crashed"),
                    None => last.summary.clone(),
                });
            }
        }
        Ok(match (rule, entity) {
            ("disk_space", Some(mount)) => format!("{mount} is almost full"),
            ("disk_space", None) => "Any disk is almost full".into(),
            ("memory", _) => "Memory is running low".into(),
            ("oom", Some(program)) => format!("{program} was killed by the OOM killer"),
            ("oom", None) => "Any program was killed by the OOM killer".into(),
            ("drive_health", Some(drive)) => format!("Drive {drive} is failing"),
            ("drive_health", None) => "Any drive is failing".into(),
            ("drive_temp", Some(drive)) => format!("Drive {drive} is too hot"),
            ("drive_temp", None) => "Any drive is too hot".into(),
            ("new_port", Some(port)) => format!("A port was opened to the network: {port}"),
            ("new_port", None) => "Any port was opened to the network".into(),
            ("app_crash", Some(program)) => format!("{} crashed", program.rsplit('/').next().unwrap_or(program)),
            ("app_crash", None) => "Any app crashed".into(),
            ("power_loss", _) => WENT_OFF.into(),
            _ => format!("Your rule {}", rule.trim_start_matches("custom.")),
        })
    }
}

const BUSY: &str = "the history is busy just now, so nothing was changed; try again in a minute";

impl List {
    fn hides(&self, rule: &str, entity: &str, severity: Severity, now: f64) -> bool {
        self.entries
            .iter()
            .any(|e| e.about(rule, entity) && e.lasts(now) && e.covers(entity, severity))
    }
}

#[cfg(test)]
pub mod tests {
    use serde_json::json;

    use super::*;
    use crate::config::{Config, Retention};
    use crate::db::{Db, QUIET, Writer};

    const HOUR: f64 = 3600.0;
    const CPU_HOT: &str = "[alerts.custom.cpu-hot]\nseries = \"/cpu/temp_c\"\nabove = 92\nfor = 60";

    pub fn ask(rule: &str, entity: Option<&str>, span: Span) -> quiet::Quiet {
        quiet::Quiet {
            rule: rule.into(),
            entity: entity.map(String::from),
            span,
        }
    }

    pub fn list_of(asks: &[quiet::Quiet], now: f64) -> Quiet {
        let quiet = Quiet::default();
        for ask in asks {
            quiet.add(ask.clone(), now).unwrap();
        }
        quiet
    }

    /// One run of the collector over the database of `dir`.
    fn run(dir: &tempfile::TempDir, config: &str, now: f64) -> (Writer, Quiet) {
        let db = Db::open(&dir.path().join("h.db"), Retention::default(), Default::default()).unwrap();
        let saved = db.events_state().unwrap();
        let writer = Writer::spawn(db);
        let rules = Config::parse(config).unwrap().alerts;
        let quiet = Quiet::open(saved.get(QUIET).map(String::as_str), &rules, now, writer.shared());
        (writer, quiet)
    }

    fn refusal(quiet: &Quiet, ask: quiet::Quiet) -> String {
        quiet.add(ask, 1000.0).unwrap_err().to_string()
    }

    fn at(zone: &TimeZone, y: i16, m: i8, d: i8, h: i8, min: i8) -> i64 {
        let local = jiff::civil::date(y, m, d).at(h, min, 0, 0);
        local.to_zoned(zone.clone()).unwrap().timestamp().as_second()
    }

    #[test]
    fn today_ends_at_midnight_or_after_six_hours_also_when_the_clocks_change() {
        let berlin = TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        let end = |zone: &TimeZone, now: i64| day_end(now as f64, zone.clone());
        let from = |m, d, h, min| at(&berlin, 2027, m, d, h, min);
        assert_eq!(end(&berlin, from(6, 10, 9, 0)), from(6, 11, 0, 0));
        assert_eq!(
            end(&berlin, from(6, 10, 0, 0)),
            from(6, 11, 0, 0),
            "a whole day, not none"
        );
        // said at 23:00, an hour of quiet is not what anyone means
        assert_eq!(end(&berlin, from(6, 10, 23, 0)), from(6, 11, 5, 0));
        // days of 23 and 25 hours: a fixed 24 would end at 01:00 or speak at 23:00
        for (day, hours) in [((3, 28), 23), ((10, 31), 25)] {
            let start = from(day.0, day.1, 0, 0);
            assert_eq!(end(&berlin, start) - start, hours * 3600, "{day:?}");
        }
        // six hours are six hours, whatever the clock on the wall does meanwhile
        assert_eq!(end(&berlin, from(3, 27, 23, 0)) - from(3, 27, 23, 0), 6 * 3600);
        // where the clocks change at midnight, that day has no 00:00
        let havana = TimeZone::posix("CST5CDT,M3.2.0/0,M11.1.0/1").unwrap();
        let before = at(&havana, 2027, 3, 13, 12, 0);
        assert_eq!(end(&havana, before), at(&havana, 2027, 3, 14, 1, 0));
    }

    #[test]
    fn a_clock_set_back_does_not_make_today_last_for_a_year() {
        let year = 365.0 * 24.0 * HOUR;
        let now = 1_800_000_000.0;
        let quiet = list_of(
            &[
                ask("disk_space", Some("/"), Span::Today),
                ask("oom", Some("chrome"), Span::Good),
            ],
            now + year,
        );
        assert!(quiet.rewind(now));
        assert!(
            quiet.hides("disk_space", "/", Severity::Normal, now + HOUR),
            "still the same day"
        );
        assert!(!quiet.hides("disk_space", "/", Severity::Normal, now + 26.0 * HOUR));
        assert!(quiet.hides("oom", "chrome", Severity::Normal, now + 26.0 * HOUR));
        assert!(!quiet.rewind(now + 1.0), "once");
    }

    #[test]
    fn today_gives_way_to_what_becomes_critical_and_good_never_does() {
        let now = 1_800_000_000.0;
        let quiet = Quiet::default();
        let root = ("disk_space".to_string(), "/".to_string());
        let today = quiet.add(ask("disk_space", Some("/"), Span::Today), now).unwrap();
        assert!(quiet.decide(&root, Severity::Normal, now));
        assert!(
            !quiet.decide(&root, Severity::Critical, now),
            "4 GB left is not what was silenced"
        );
        assert!(!today.critical);

        // said again, of the critical one
        let today = quiet.add(ask("disk_space", Some("/"), Span::Today), now).unwrap();
        assert!(today.critical && quiet.decide(&root, Severity::Critical, now + 1.0));
        quiet.over(&root);
        assert!(
            quiet.decide(&root, Severity::Critical, now + 2.0),
            "until the day is over"
        );
        assert!(!quiet.decide(&root, Severity::Critical, now + 26.0 * HOUR));

        let good = quiet.add(ask("drive_health", Some("WD-A"), Span::Good), now).unwrap();
        assert!(
            good.critical && good.until.is_none(),
            "the list must say that it hides a dying drive"
        );
        assert!(quiet.hides("drive_health", "WD-A", Severity::Critical, now + 1e9));
        let good = quiet.add(ask("memory", None, Span::Good), now).unwrap();
        assert!(!good.critical, "it never is");
    }

    #[test]
    fn a_whole_rule_for_today_still_tells_of_another_drive() {
        let now = 1_800_000_000.0;
        let quiet = Quiet::default();
        let drive = |id: &str| ("drive_health".to_string(), id.to_string());
        assert!(!quiet.decide(&drive("WD-A"), Severity::Critical, now));
        assert!(!quiet.decide(&drive("WD-A/media_errors"), Severity::Critical, now));
        quiet.add(ask("drive_health", None, Span::Today), now).unwrap();
        assert!(quiet.decide(&drive("WD-A"), Severity::Critical, now));
        assert!(quiet.decide(&drive("WD-A/media_errors"), Severity::Critical, now));
        assert!(
            !quiet.decide(&drive("WD-B"), Severity::Critical, now),
            "it was well when that was said"
        );
    }

    #[test]
    fn a_counter_named_after_a_restart_is_quiet_today() {
        // nothing in memory says that it was critical, but a rise of errors is never anything else
        let quiet = list_of(
            &[
                ask("drive_health", Some("WD-A/media_errors"), Span::Today),
                ask("drive_health", Some("btrfs/37f6/2/errors"), Span::Today),
            ],
            1000.0,
        );
        for counter in ["WD-A/media_errors", "btrfs/37f6/2/errors"] {
            assert!(
                quiet.hides("drive_health", counter, Severity::Critical, 1001.0),
                "{counter}"
            );
        }
    }

    #[test]
    fn what_was_answered_is_on_the_disk_and_there_again_after_a_kill() {
        let dir = tempfile::tempdir().unwrap();
        let now = 1_800_000_000.0;
        let (writer, quiet) = run(&dir, "", now);
        let good = quiet.add(ask("oom", Some("chrome"), Span::Good), now).unwrap();
        let today = quiet.add(ask("disk_space", Some("/"), Span::Today), now).unwrap();
        // a killed process runs no destructor; what the file holds now is all there is
        let copy = tempfile::tempdir().unwrap();
        for file in ["h.db", "h.db-wal"] {
            std::fs::copy(dir.path().join(file), copy.path().join(file)).unwrap();
        }
        let (_after, again) = run(&copy, "", now + 10.0);
        assert_eq!(again.list(now + 10.0), [good.clone(), today]);
        assert_eq!(
            again.list(now + 26.0 * HOUR),
            std::slice::from_ref(&good),
            "today is over"
        );

        quiet.remove(good.id.unwrap(), now).unwrap();
        drop((writer, quiet));
        let (_writer, quiet) = run(&dir, "", now + 26.0 * HOUR);
        assert_eq!(quiet.list(now + 26.0 * HOUR), [], "an undo lasts as well");
        let next = quiet.add(ask("memory", None, Span::Good), now).unwrap();
        assert_eq!(next.id, Some(3), "an old list must not undo another entry");
    }

    #[test]
    fn a_change_that_cannot_be_saved_is_refused_and_not_made() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, quiet) = run(&dir, "", 1000.0);
        let kept = quiet.add(ask("oom", None, Span::Good), 1000.0).unwrap();
        let shared = writer.shared();
        let held = shared.soon().unwrap();
        assert_eq!(refusal(&quiet, ask("memory", None, Span::Good)), BUSY);
        assert_eq!(quiet.remove(kept.id.unwrap(), 1000.0).unwrap_err().to_string(), BUSY);
        drop(held);
        assert_eq!(quiet.list(1000.0), [kept]);
    }

    #[test]
    fn a_drive_without_a_serial_number_is_quiet_for_this_run_only() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, quiet) = run(&dir, "", 1000.0);
        let sensors = [
            ("drive_health", "dev:sda"),
            ("drive_health", "dev:sda/media_errors"),
            ("drive_temp", "dev:nvme/nvme0/Composite"),
            ("drive_temp", "drivetemp/0:0:0:0/temp1"),
        ];
        for (rule, entity) in sensors {
            let e = refusal(&quiet, ask(rule, Some(entity), Span::Good));
            assert!(e.contains("no serial number"), "{e}");
            assert!(
                quiet
                    .add(ask(rule, Some(entity), Span::Today), 1000.0)
                    .unwrap()
                    .until_restart
            );
        }
        let sda = ("drive_health".to_string(), "dev:sda".to_string());
        quiet.decide(&sda, Severity::Critical, 1000.0);
        quiet.add(ask("drive_health", None, Span::Today), 1000.0).unwrap();
        drop((writer, quiet));
        let (_writer, quiet) = run(&dir, "", 1001.0);
        assert_eq!(quiet.list(1001.0).len(), 1, "the whole rule");
        for (rule, entity) in sensors {
            assert!(
                !quiet.hides(rule, entity, Severity::Critical, 1001.0),
                "{entity} may be another drive"
            );
        }
    }

    #[test]
    fn an_entry_goes_with_its_custom_rule() {
        let dir = tempfile::tempdir().unwrap();
        let fill = |config: &str| {
            let (_writer, quiet) = run(&dir, config, 1000.0);
            quiet
                .add(ask("custom.cpu-hot", Some("/cpu/temp_c"), Span::Good), 1000.0)
                .unwrap();
        };
        fill(CPU_HOT);
        assert_eq!(run(&dir, CPU_HOT, 1001.0).1.list(1001.0).len(), 1);
        for changed in [
            "",
            &CPU_HOT.replace("cpu-hot", "warm"),
            &CPU_HOT.replace("temp_c", "power_w"),
        ] {
            fill(CPU_HOT);
            assert_eq!(run(&dir, changed, 1001.0).1.list(1001.0), [], "{changed}");
            // a new rule that is given the old name was never silenced
            assert_eq!(run(&dir, CPU_HOT, 1002.0).1.list(1002.0), [], "{changed}");
        }
    }

    #[test]
    fn a_full_list_refuses_one_more_but_not_a_change_of_what_it_has() {
        let now = 1_800_000_000.0;
        let quiet = Quiet::default();
        for n in 0..MOST {
            let span = if n == 0 { Span::Today } else { Span::Good };
            quiet.add(ask("oom", Some(&format!("p{n}")), span), now).unwrap();
        }
        let more = || ask("oom", Some("more"), Span::Good);
        let e = quiet.add(more(), now).unwrap_err().to_string();
        assert_eq!(e, "200 things are quiet already; undo one of them first");
        assert_eq!(quiet.list(now).len(), MOST);
        let again = quiet.add(ask("oom", Some("p1"), Span::Today), now).unwrap();
        assert_eq!((again.id, quiet.list(now).len()), (Some(2), MOST));
        quiet.add(more(), now + 26.0 * HOUR).expect("two have ended");
    }

    #[test]
    fn what_makes_no_sense_is_refused_with_the_reason() {
        let rules = Config::parse(CPU_HOT).unwrap().alerts;
        let quiet = Quiet {
            rules,
            ..Quiet::default()
        };
        let long = "x".repeat(ENTITY_MAX + 1);
        for (rule, entity, says) in [
            (
                "disk",
                None,
                "unknown rule \"disk\"; known: disk_space, memory, oom, drive_health, drive_temp, new_port, app_crash, power_loss, custom.cpu-hot",
            ),
            ("custom.gone", None, "unknown rule"),
            ("disk_space", Some(long.as_str()), "longer than 1024 bytes"),
            // a client that forgot the mount point must not silence every disk
            ("disk_space", Some(""), "is empty"),
            ("memory", Some("/"), "whole computer"),
            ("power_loss", Some("/"), "whole computer"),
            ("custom.cpu-hot", Some("/cpu/power_w"), "watches /cpu/temp_c"),
        ] {
            let e = refusal(&quiet, ask(rule, entity, Span::Good));
            assert!(e.contains(says), "{e}");
        }
        assert_eq!(quiet.list(1000.0), []);
        assert_eq!(
            quiet.add(ask("memory", Some(""), Span::Good), 1000.0).unwrap().entity,
            None
        );
        let e = quiet.remove(9, 1000.0).unwrap_err().to_string();
        assert_eq!(e, "nothing with the id 9 is quiet; it has ended or was undone before");
    }

    #[test]
    fn the_list_has_the_words_of_the_alert_and_what_the_config_mutes() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, quiet) = run(&dir, "[alerts]\nmute = [\"/mnt/archive\"]", 1000.0);
        let row = |kind: &str, key: &str, summary: &str, data: serde_json::Value| json!({"t": 900, "kind": kind, "key": key, "boot_id": null, "summary": summary, "data": data});
        writer
            .sender()
            .send(json!({"type": "events", "t": 900.0, "events": [
                row("alert", "a", "Alpha 2TB is failing", json!({"rule": "drive_health", "entity": "WD-A"})),
                row("crash", "gecko", "gecko crashed (SIGSEGV)", json!({"app": "Firefox", "program": "/usr/lib/firefox/firefox"})),
                row("port", "tcp:80:/usr/bin/web", "web opened TCP port 80 to the network", json!({"port": 80})),
            ]}))
            .unwrap();
        while writer.shared().soon().unwrap().events("port", 0).unwrap().is_empty() {
            std::thread::yield_now();
        }
        for (rule, entity) in [
            ("drive_health", "WD-A"),
            ("new_port", "tcp:80:/usr/bin/web"),
            ("disk_space", "/"),
            ("app_crash", "/usr/lib/firefox/firefox"),
            ("app_crash", "/usr/bin/web"),
        ] {
            quiet.add(ask(rule, Some(entity), Span::Good), 1000.0).unwrap();
        }
        quiet.add(ask("power_loss", None, Span::Good), 1000.0).unwrap();
        let list = quiet.list(1000.0);
        let titles: Vec<&str> = list.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Everything about /mnt/archive",
                "Alpha 2TB is failing",
                "web opened TCP port 80 to the network",
                "/ is almost full",
                "Firefox crashed",
                "web crashed",
                "The computer went off without shutting down"
            ]
        );
        assert_eq!(
            (list[0].id, list[0].source, list[0].critical),
            (None, Source::Config, true)
        );
    }
}
