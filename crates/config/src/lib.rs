use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub mod edit;
pub mod modules;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    general: General,
    #[serde(default)]
    retention: Retention,
    #[serde(default)]
    alerts: Alerts,
    #[serde(default)]
    activity: Activity,
    #[serde(default)]
    connections: Connections,
    #[serde(default)]
    modules: BTreeMap<String, toml::Table>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct General {
    pub interval: u64,
    /// Seconds between samples on battery while nobody looks; no more than `interval` switches this off.
    pub battery_interval: u64,
    pub fsync: bool,
    pub fsync_every_sample: bool,
}

impl Default for General {
    fn default() -> Self {
        Self {
            interval: 2,
            battery_interval: 5,
            fsync: true,
            fsync_every_sample: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Retention {
    pub log_days: u32,
    pub raw_hours: u32,
    pub rollup_1m_days: u32,
    pub rollup_15m_days: u32,
    pub proc_rollup_days: u32,
    pub events_days: u32,
    /// For the whole history; `None` leaves it to the size of the disk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_mb: Option<u32>,
}

impl Retention {
    /// A few hours of a large machine at full detail, and the processes and events beside them.
    pub const LEAST_MB: u32 = 50;
    pub const MOST_MB_UNSET: u32 = 500;

    /// The most the history may take on a disk of `disk` bytes, in bytes.
    pub fn limit(&self, disk: u64) -> u64 {
        let mb = |n: u32| u64::from(n) << 20;
        match self.max_mb {
            Some(max) => mb(max),
            None => (disk / 50).clamp(mb(Self::LEAST_MB), mb(Self::MOST_MB_UNSET)),
        }
    }
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            log_days: 2,
            raw_hours: 48,
            rollup_1m_days: 90,
            rollup_15m_days: 730,
            proc_rollup_days: 7,
            events_days: 90,
            max_mb: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Alerts {
    pub enabled: bool,
    pub disk_space: bool,
    pub memory: bool,
    pub oom: bool,
    pub drive_health: bool,
    pub drive_temp: bool,
    pub new_port: bool,
    pub app_crash: AppCrash,
    pub power_loss: bool,
    /// Mount points or block devices.
    pub mute: Vec<String>,
    #[serde(deserialize_with = "rules")]
    pub custom: BTreeMap<String, Rule>,
}

impl Default for Alerts {
    fn default() -> Self {
        Self {
            enabled: true,
            disk_space: true,
            memory: true,
            oom: true,
            drive_health: true,
            drive_temp: true,
            new_port: false,
            app_crash: AppCrash::On,
            power_loss: true,
            mute: Vec::new(),
            custom: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Switch", into = "Switch")]
pub enum AppCrash {
    Off,
    /// Not where another program of the desktop tells of crashes.
    On,
    Always,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Switch {
    Is(bool),
    Named(String),
}

impl TryFrom<Switch> for AppCrash {
    type Error = &'static str;

    fn try_from(switch: Switch) -> Result<Self, Self::Error> {
        match switch {
            Switch::Is(false) => Ok(Self::Off),
            Switch::Is(true) => Ok(Self::On),
            Switch::Named(name) if name == "always" => Ok(Self::Always),
            Switch::Named(_) => Err("app_crash must be true, false or \"always\""),
        }
    }
}

impl From<AppCrash> for Switch {
    fn from(crash: AppCrash) -> Self {
        match crash {
            AppCrash::Off => Self::Is(false),
            AppCrash::On => Self::Is(true),
            AppCrash::Always => Self::Named("always".into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Activity {
    pub enabled: bool,
    pub command_lines: bool,
    pub raw_hours: u32,
    pub days: u32,
    pub max_mb: u32,
}

impl Default for Activity {
    fn default() -> Self {
        Self {
            enabled: true,
            command_lines: true,
            raw_hours: 24,
            days: 7,
            max_mb: 200,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Connections {
    pub enabled: bool,
    pub days: u32,
    pub max_mb: u32,
}

impl Default for Connections {
    fn default() -> Self {
        Self {
            enabled: true,
            days: 7,
            max_mb: 100,
        }
    }
}

/// One threshold on one series; exactly one of `above` and `below` is set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub series: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub above: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub below: Option<f64>,
    /// Seconds the condition must hold.
    #[serde(rename = "for")]
    pub hold: u64,
}

impl Rule {
    /// The first key the daemon would refuse, and why.
    pub fn check(&self) -> Result<(), (&'static str, &'static str)> {
        let (key, limit) = match (self.above, self.below) {
            (Some(limit), None) => ("above", limit),
            (None, Some(limit)) => ("below", limit),
            _ => return Err(("above", "or below must be set, and only one of them")),
        };
        if !limit.is_finite() {
            return Err((key, "must be a finite number"));
        }
        if !self.series.starts_with('/') {
            return Err(("series", "must start with /, as Explorer shows it"));
        }
        if self.hold == 0 {
            return Err(("for", "must be at least 1 second"));
        }
        Ok(())
    }
}

fn rules<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Rule>, D::Error> {
    BTreeMap::<String, toml::Value>::deserialize(d)?
        .into_iter()
        .map(|(name, value)| match rule(value) {
            Ok(rule) => Ok((name, rule)),
            Err(e) => Err(serde::de::Error::custom(format!("[alerts.custom.{name}] {e}"))),
        })
        .collect()
}

fn rule(value: toml::Value) -> Result<Rule> {
    let rule: Rule = value.try_into()?;
    if let Err((key, problem)) = rule.check() {
        bail!("{key} {problem}");
    }
    Ok(rule)
}

#[derive(Debug, Clone)]
pub struct ModuleConfig {
    pub enabled: bool,
    pub interval: Option<u64>,
    /// The module's own options, with `enabled` and `interval` removed.
    pub options: toml::Table,
}

#[derive(Debug)]
pub struct Config {
    pub general: General,
    pub retention: Retention,
    pub alerts: Alerts,
    pub activity: Activity,
    pub connections: Connections,
    pub modules: BTreeMap<String, ModuleConfig>,
}

impl Config {
    /// A missing file means defaults; every other problem is an error.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Self::parse(&text).with_context(|| format!("in {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let file: File = toml::from_str(text)?;
        if file.general.interval == 0 {
            bail!("[general] interval must be at least 1 second");
        }
        if file.general.battery_interval == 0 {
            bail!("[general] battery_interval must be at least 1 second");
        }
        if file.retention.log_days == 0 {
            bail!("[retention] log_days must be at least 1 (today's file)");
        }
        let r = &file.retention;
        if r.raw_hours == 0
            || r.rollup_1m_days == 0
            || r.rollup_15m_days == 0
            || r.proc_rollup_days == 0
            || r.events_days == 0
        {
            bail!(
                "[retention] raw_hours, rollup_1m_days, rollup_15m_days, proc_rollup_days and events_days must be at least 1"
            );
        }
        if r.max_mb.is_some_and(|mb| mb < Retention::LEAST_MB) {
            bail!("[retention] max_mb must be at least {}", Retention::LEAST_MB);
        }
        let a = &file.activity;
        if a.raw_hours == 0 || a.days == 0 || a.max_mb == 0 {
            bail!("[activity] raw_hours, days and max_mb must be at least 1");
        }
        if file.connections.days == 0 || file.connections.max_mb == 0 {
            bail!("[connections] days and max_mb must be at least 1");
        }
        let mut modules = BTreeMap::new();
        for (name, mut table) in file.modules {
            let enabled = match table.remove("enabled") {
                None => true,
                Some(toml::Value::Boolean(b)) => b,
                Some(v) => bail!("[modules.{name}] enabled must be true or false, not {v}"),
            };
            let interval = match table.remove("interval") {
                None => None,
                Some(toml::Value::Integer(i)) if i >= 1 => Some(i as u64),
                Some(v) => bail!("[modules.{name}] interval must be a whole number of seconds >= 1, not {v}"),
            };
            modules.insert(
                name,
                ModuleConfig {
                    enabled,
                    interval,
                    options: table,
                },
            );
        }
        Ok(Self {
            general: file.general,
            retention: file.retention,
            alerts: file.alerts,
            activity: file.activity,
            connections: file.connections,
            modules,
        })
    }

    /// [`Config::parse`] plus what the daemon checks when it starts the modules: every module named exists and
    /// its options parse. The settings form never writes a file that fails this.
    pub fn validate(text: &str) -> Result<Self> {
        let config = Self::parse(text)?;
        for (name, module) in &config.modules {
            let Some(spec) = modules::find(name) else {
                let known: Vec<_> = modules::MODULES.iter().map(|m| m.name).collect();
                bail!("[modules.{name}] is not a module; available: {}", known.join(", "));
            };
            spec.check(module.options.clone())
                .with_context(|| format!("in [modules.{name}]"))?;
        }
        Ok(config)
    }
}

pub fn config_path() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("sysman/config.toml")
}

pub fn data_dir() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share").join("sysman")
}

/// `None` when `XDG_RUNTIME_DIR` is unset or not absolute.
pub fn socket_path() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    dir.is_absolute().then(|| dir.join("sysman.sock"))
}

pub fn xdg(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var) {
        // the spec says relative values are invalid and must be ignored
        Some(dir) if Path::new(&dir).is_absolute() => PathBuf::from(dir),
        _ => std::env::home_dir().unwrap_or_default().join(fallback),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_gives_defaults() {
        let c = Config::parse("").unwrap();
        assert_eq!((c.general.interval, c.general.battery_interval), (2, 5));
        assert!(c.general.fsync, "crash evidence depends on fsync being on by default");
        assert!(
            !c.general.fsync_every_sample,
            "forcing calm samples wears the disk for nothing"
        );
        assert!(c.modules.is_empty());
    }

    #[test]
    fn typos_are_rejected_not_ignored() {
        // a silently ignored key would leave a setting at its default without anyone noticing
        assert!(Config::parse("[general]\nintervall = 5").is_err());
        assert!(Config::parse("[genral]\ninterval = 5").is_err());
        assert!(Config::parse("[retention]\nlog_day = 5").is_err());
    }

    #[test]
    fn events_are_kept_90_days_unless_set_and_never_zero() {
        assert_eq!(Config::parse("").unwrap().retention.events_days, 90);
        assert_eq!(
            Config::parse("[retention]\nevents_days = 30")
                .unwrap()
                .retention
                .events_days,
            30
        );
        // 0 would delete every event the hour it was written
        assert!(Config::parse("[retention]\nevents_days = 0").is_err());
        assert!(Config::parse("[retention]\nevent_days = 30").is_err());
    }

    #[test]
    fn the_history_takes_a_fiftieth_of_a_small_disk_and_never_grows_with_a_large_one() {
        let limit = |text: &str, disk: u64| Config::parse(text).unwrap().retention.limit(disk) >> 20;
        let gb = 1 << 30;
        assert_eq!(limit("", 2000 * gb), 500);
        assert_eq!(limit("", 16 * gb), 327);
        assert_eq!(limit("", gb), 50, "less would not hold a day");
        assert_eq!(limit("[retention]\nmax_mb = 4000", gb), 4000, "what the user set wins");
        // a limit the newest hours alone exceed would remove all the rest and still not be kept
        assert!(Config::parse("[retention]\nmax_mb = 49").is_err());
    }

    #[test]
    fn recording_is_on_with_bounded_keeping_unless_set() {
        let old = Config::parse("[general]\ninterval = 5").unwrap();
        assert_eq!(
            (old.activity, old.connections),
            (Activity::default(), Connections::default())
        );
        let written = "[activity]\nenabled = true\ncommand_lines = true\nraw_hours = 24\ndays = 7\nmax_mb = 200\n\n\
                       [connections]\nenabled = true\ndays = 7\nmax_mb = 100\n";
        let c = Config::parse(written).unwrap();
        assert_eq!(
            (c.activity, c.connections),
            (Activity::default(), Connections::default())
        );
        let c = Config::parse("[activity]\ncommand_lines = false\n[connections]\nenabled = false").unwrap();
        assert!(c.activity.enabled && !c.activity.command_lines && !c.connections.enabled);
    }

    #[test]
    fn recording_limits_of_zero_and_typos_are_rejected() {
        // a zero limit would delete everything recorded; a typo would leave recording on against the user's wish
        for bad in [
            "[activity]\nraw_hours = 0",
            "[activity]\ndays = 0",
            "[activity]\nmax_mb = 0",
            "[connections]\ndays = 0",
            "[connections]\nmax_mb = 0",
            "[activity]\ncommandlines = false",
            "[connections]\nenable = false",
        ] {
            assert!(Config::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn common_module_keys_are_split_from_options() {
        let c = Config::parse("[modules.cpu]\nenabled = false\ninterval = 10\nper_core = true").unwrap();
        let m = &c.modules["cpu"];
        assert!(!m.enabled);
        assert_eq!(m.interval, Some(10));
        assert_eq!(m.options.keys().collect::<Vec<_>>(), ["per_core"]);
    }

    #[test]
    fn validate_also_checks_module_names_and_options() {
        // the daemon refuses unknown modules and disables a module whose options fail; the form rejects both
        assert!(Config::validate("[modules.cpu]\nper_core = false").is_ok());
        assert!(Config::validate("[modules.cpuu]\nenabled = false").is_err());
        assert!(Config::validate("[modules.cpu]\nper_core = 3").is_err());
        assert!(Config::validate("[modules.storage]\nexclude = [\"loop\"]").is_ok());
    }

    #[test]
    fn built_in_alerts_are_on_unless_switched_off() {
        // a user who never writes [alerts] must still hear about a full disk
        let a = Config::parse("").unwrap().alerts;
        assert!(a.enabled && a.disk_space && a.memory && a.oom && a.drive_health && a.drive_temp);
        assert!(!a.new_port, "a file from before the rule must not start sending it");
        assert!(a.power_loss && a.app_crash == AppCrash::On);
        let a = Config::parse("[alerts]\nmemory = false\nmute = [\"/mnt/a\"]")
            .unwrap()
            .alerts;
        assert!(!a.memory && a.disk_space);
        assert_eq!(a.mute, ["/mnt/a"]);
        assert!(Config::parse("[alerts]\ndisk = false").is_err());
    }

    #[test]
    fn crash_notices_are_on_off_or_always_and_nothing_else() {
        // a misspelt "always" read as on would keep someone waiting for notices that never come
        let read = |value: &str| Config::parse(&format!("[alerts]\napp_crash = {value}")).map(|c| c.alerts);
        for (value, means) in [
            ("true", AppCrash::On),
            ("false", AppCrash::Off),
            ("\"always\"", AppCrash::Always),
        ] {
            let alerts = read(value).unwrap();
            assert_eq!(alerts.app_crash, means);
            let written = toml::to_string(&alerts).unwrap();
            assert!(written.contains(&format!("app_crash = {value}\n")), "{written}");
        }
        for bad in ["\"Always\"", "\"true\"", "1"] {
            read(bad).unwrap_err();
        }
        let e = format!("{:#}", read("\"allways\"").unwrap_err());
        assert!(e.contains("true, false or \"always\""), "{e}");
    }

    #[test]
    fn custom_rules_that_could_never_work_are_rejected_by_name() {
        // an accepted but meaningless rule would leave the user believing they are watched
        let parse = |body: &str| Config::parse(&format!("[alerts.custom.cpu-hot]\n{body}"));
        let good = parse("series = \"/cpu/temp_c\"\nabove = 92\nfor = 60").unwrap();
        assert_eq!(good.alerts.custom["cpu-hot"].above, Some(92.0));
        assert_eq!(good.alerts.custom["cpu-hot"].hold, 60);
        for bad in [
            "series = \"/a\"\nfor = 60",
            "series = \"/a\"\nabove = 1\nbelow = 2\nfor = 60",
            "series = \"/a\"\nabove = nan\nfor = 60",
            "series = \"/a\"\nbelow = inf\nfor = 60",
            "series = \"cpu/temp_c\"\nabove = 1\nfor = 60",
            "series = \"/a\"\nabove = 1\nfor = 0",
            "series = \"/a\"\nabove = 1\nfor = 1.5",
            "series = \"/a\"\nabove = 1",
            "series = \"/a\"\nabove = 1\nfor = 1\nmute = true",
        ] {
            let error = format!("{:#}", parse(bad).expect_err(bad));
            assert!(error.contains("[alerts.custom.cpu-hot]"), "{bad}: {error}");
        }
    }

    #[test]
    fn fractional_or_zero_intervals_are_rejected() {
        // the database stores whole seconds
        assert!(Config::parse("[general]\ninterval = 0").is_err());
        assert!(Config::parse("[general]\nbattery_interval = 0").is_err());
        assert!(Config::parse("[general]\nbattery_interval = 2.5").is_err());
        assert!(Config::parse("[modules.cpu]\ninterval = 1.5").is_err());
        assert!(Config::parse("[modules.cpu]\ninterval = 0").is_err());
    }
}
