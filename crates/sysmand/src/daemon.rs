use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde_json::{Map, Value, json};

use crate::collector::Spec;
use crate::config::Config;
use crate::pace::Pace;
use crate::pool::{Outcome, Pool, Reply, Req};
use crate::sys::Sys;

struct Module {
    spec: &'static Spec,
    /// Seconds between two readings, unless the pace is slower.
    period: u64,
    /// Which period of the wall clock it was last read in.
    read_in: u64,
    last_error: Option<String>,
}

pub struct Daemon {
    config: Config,
    base: u64,
    pub pace: Pace,
    modules: Vec<Module>,
    failed: BTreeMap<String, String>,
    pool: Pool,
}

impl Daemon {
    pub fn new(config: Config, sys: Sys, specs: &'static [Spec]) -> Result<Self> {
        let unknown: Vec<_> = config
            .modules
            .keys()
            .filter(|n| !specs.iter().any(|s| s.name == *n))
            .collect();
        if !unknown.is_empty() {
            let known: Vec<_> = specs.iter().map(|s| s.name).collect();
            bail!("config names unknown modules: {unknown:?}; available: {known:?}");
        }
        let base = config.general.interval;
        let (mut modules, mut collectors, mut failed) = (Vec::new(), Vec::new(), BTreeMap::new());
        for spec in specs {
            let mc = config.modules.get(spec.name);
            if mc.is_some_and(|m| !m.enabled) {
                continue;
            }
            let interval = mc.and_then(|m| m.interval).unwrap_or(spec.default_interval);
            let options = mc.map(|m| m.options.clone()).unwrap_or_default();
            match (spec.build)(options, sys.clone()) {
                Ok(collector) => {
                    // a module cannot run more often than the base tick
                    let every = ((interval as f64 / base as f64).round() as u64).max(1);
                    modules.push(Module {
                        spec,
                        period: every * base,
                        read_in: 0,
                        last_error: None,
                    });
                    collectors.push((spec.name, collector));
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    eprintln!("{}: disabled, failed to start: {msg}", spec.name);
                    failed.insert(spec.name.to_string(), msg);
                }
            }
        }
        Ok(Self {
            pace: Pace::new(&config.general, sys),
            config,
            base,
            modules,
            failed,
            pool: Pool::start(collectors),
        })
    }

    pub fn base(&self) -> u64 {
        self.base
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    fn deadline(&self) -> Instant {
        Instant::now() + Duration::from_secs_f64(self.base as f64 * 0.75)
    }

    pub fn meta_record(&mut self) -> Value {
        let now = unix_now();
        let all: Vec<usize> = (0..self.modules.len()).collect();
        let outcomes = self.pool.call(&all, Req::Meta, self.deadline(), now);
        let mut modules = Map::new();
        for (idx, outcome) in outcomes {
            let m = &self.modules[idx];
            let info = match outcome {
                Outcome::Done(Reply::Meta(info)) => info,
                _ => None,
            };
            let mut module = json!({"interval_s": m.period, "info": info});
            if let Some(longest) = self.pace.longest(m.period) {
                module["battery_interval_s"] = longest.into();
            }
            modules.insert(m.spec.name.into(), module);
        }
        let mut record = stamp("meta", now);
        record.insert(
            "config".into(),
            json!({"general": self.config.general, "retention": self.config.retention}),
        );
        record.insert("modules".into(), modules.into());
        record.insert("failed_modules".into(), json!(self.failed));
        record.into()
    }

    /// Samples the modules due at unix second `at`, or every module when it is `None`.
    /// Returns `None` when nothing produced data or an error.
    pub fn sample_record(&mut self, at: Option<u64>) -> Option<Value> {
        let now = unix_now();
        let second = at.unwrap_or(now.round() as u64);
        let mut due = Vec::new();
        for (i, m) in self.modules.iter_mut().enumerate() {
            let before = std::mem::replace(&mut m.read_in, second / m.period);
            if at.is_none() || before != m.read_in {
                due.push(i);
            }
        }
        let outcomes = self.pool.call(&due, Req::Sample, self.deadline(), now);

        let mut record = stamp("sample", now);
        let mut errors = Map::new();
        for (idx, outcome) in outcomes {
            let m = &mut self.modules[idx];
            let result = match outcome {
                Outcome::Done(Reply::Sample(r)) => r,
                Outcome::Done(Reply::Meta(_)) => unreachable!("sample request answered with meta"),
                Outcome::Timeout => Err(format!("timeout: no reply within {:.1} s", self.base as f64 * 0.75)),
                Outcome::Busy { since } => Err(format!("busy: still running since {}", local_time(since))),
            };
            match result {
                Ok(data) => {
                    m.last_error = None;
                    if let Some(data) = data {
                        record.insert(m.spec.name.into(), data);
                    }
                }
                Err(msg) => {
                    if m.last_error.as_ref() != Some(&msg) {
                        eprintln!("{}: {msg}", m.spec.name);
                        m.last_error = Some(msg.clone());
                    }
                    errors.insert(m.spec.name.into(), msg.into());
                }
            }
        }
        if record.len() == 4 && errors.is_empty() {
            return None;
        }
        if !errors.is_empty() {
            record.insert("errors".into(), errors.into());
        }
        Some(record.into())
    }
}

pub fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock before 1970")
        .as_secs_f64()
}

const TICK_S: u64 = 2;
static TICK: AtomicU64 = AtomicU64::new(TICK_S);

/// How far apart the wake-ups of the other threads are: those of the samples while these are slow.
pub fn tick() -> Duration {
    Duration::from_secs(TICK.load(Ordering::Relaxed))
}

pub fn wake_with_samples(slow: Option<u64>) {
    TICK.store(slow.unwrap_or(TICK_S), Ordering::Relaxed);
}

/// `pause`, cut to end when a sample is taken anyway: an idle processor is then woken once for both. It is at least as
/// long as a slow pause between samples.
pub fn until_tick(pause: Duration) -> Duration {
    cut_to_tick(unix_now(), pause.max(tick()), tick().as_secs_f64())
}

fn cut_to_tick(now: f64, pause: Duration, tick: f64) -> Duration {
    let left = ((now + pause.as_secs_f64()) / tick).floor() * tick - now;
    if left > 0.0 {
        Duration::from_secs_f64(left)
    } else {
        pause
    }
}

fn zoned(t: f64) -> jiff::Zoned {
    Timestamp::from_millisecond((t * 1000.0) as i64)
        .expect("time in range")
        .to_zoned(TimeZone::system())
}

pub fn local_time(t: f64) -> String {
    zoned(t).strftime("%Y-%m-%dT%H:%M:%S%z").to_string()
}

pub fn local_date(t: f64) -> Date {
    zoned(t).date()
}

fn stamp(kind: &str, t: f64) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("type".into(), kind.into());
    m.insert("schema".into(), schema::SCHEMA.into());
    m.insert("t".into(), json!((t * 1000.0).round() / 1000.0));
    m.insert("time".into(), local_time(t).into());
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Fixture;

    const ONLY_PSI: &[Spec] = &[Spec {
        name: "pressure",
        default_interval: 2,
        snapshot: false,
        unlogged: &[],
        build: |o, sys| {
            Ok(Box::new(crate::collectors::pressure::Pressure::new(
                crate::collector::options(o)?,
                sys,
            )?))
        },
    }];

    fn psi() -> Fixture {
        Fixture::new().file("proc/pressure/cpu", "some avg10=1.00 avg60=2.00 avg300=0 total=0\n")
    }

    #[test]
    fn unknown_module_stops_startup() {
        let config = Config::parse("[modules.presure]\nenabled = true").unwrap();
        let err = Daemon::new(config, psi().sys(), ONLY_PSI).err().unwrap().to_string();
        assert!(err.contains("presure"), "{err}");
    }

    #[test]
    fn module_that_cannot_start_is_listed_not_fatal() {
        let mut d = Daemon::new(Config::parse("").unwrap(), Fixture::new().sys(), ONLY_PSI).unwrap();
        let meta = d.meta_record();
        assert!(meta["failed_modules"]["pressure"].as_str().unwrap().contains("PSI"));
    }

    #[test]
    fn output_round_trips_through_the_schema_crate() {
        // the app reads these records with the schema types; a field the types drop would be lost to it
        let f = psi();
        let mut d = Daemon::new(Config::parse("").unwrap(), f.sys(), ONLY_PSI).unwrap();
        for record in [d.meta_record(), d.sample_record(None).unwrap()] {
            let typed: schema::Record = serde_json::from_value(record.clone()).unwrap();
            assert_eq!(serde_json::to_value(typed).unwrap(), record);
        }
    }

    #[test]
    fn a_pause_ends_with_a_sample_and_never_later_than_asked() {
        let left = |now, s| cut_to_tick(now, Duration::from_secs(s), 2.0).as_secs_f64();
        for (now, pause, end) in [
            (100.0, 2, 102.0),
            (100.01, 2, 102.0),
            (101.75, 2, 102.0),
            (101.75, 10, 110.0),
            (110.01, 10, 120.0),
        ] {
            assert!((now + left(now, pause) - end).abs() < 1e-6, "{pause} s from {now}");
        }
        assert_eq!(left(100.5, 1), 1.0, "too short to reach the next one");
        for (now, pause, end) in [
            (100.2, 5, 105.0),
            (103.0, 5, 105.0),
            (100.2, 10, 110.0),
            (101.0, 6, 105.0),
        ] {
            let left = cut_to_tick(now, Duration::from_secs(pause), 5.0).as_secs_f64();
            assert!(
                (now + left - end).abs() < 1e-6,
                "{pause} s from {now} while samples are slow"
            );
        }
    }

    #[test]
    fn slow_modules_run_only_on_their_ticks() {
        let config = Config::parse("[general]\ninterval = 2\n[modules.pressure]\ninterval = 10").unwrap();
        let f = psi();
        let mut d = Daemon::new(config, f.sys(), ONLY_PSI).unwrap();
        assert!(d.sample_record(Some(6)).is_none(), "nothing due, so no line is written");
        assert!(d.sample_record(Some(10)).unwrap().get("pressure").is_some());
        assert!(d.sample_record(Some(12)).is_none());
        assert!(d.sample_record(Some(26)).is_some(), "a sleep went over its time");
    }

    struct One;

    impl crate::collector::Collector for One {
        fn sample(&mut self) -> Result<Option<Value>> {
            Ok(Some(json!(1)))
        }
    }

    const fn every(name: &'static str, default_interval: u64) -> Spec {
        Spec {
            name,
            default_interval,
            snapshot: false,
            unlogged: &[],
            build: |_, _| Ok(Box::new(One)),
        }
    }

    const MIXED: &[Spec] = &[
        every("s2", 2),
        every("s6", 6),
        every("s10", 10),
        every("s30", 30),
        every("s60", 60),
    ];

    fn readings(d: &mut Daemon, times: impl Iterator<Item = u64>) -> BTreeMap<&'static str, Vec<u64>> {
        let mut out: BTreeMap<_, Vec<u64>> = BTreeMap::new();
        for t in times {
            let Some(record) = d.sample_record(Some(t)) else {
                continue;
            };
            for spec in MIXED.iter().filter(|s| record.get(s.name).is_some()) {
                out.entry(spec.name).or_default().push(t);
            }
        }
        out
    }

    #[test]
    fn a_module_keeps_its_own_interval_at_every_pace() {
        // a sensor chip that costs milliseconds to read is set to 10 s, which a slow pace must neither halve nor double
        let laptop = crate::pace::tests::laptop();
        let mut counts = Vec::new();
        for pace in [2, 5, 7] {
            let config = format!("[general]\nbattery_interval = {}", pace.max(3));
            let mut d = Daemon::new(Config::parse(&config).unwrap(), laptop.sys(), MIXED).unwrap();
            let read = readings(
                &mut d,
                (6000u64..6600)
                    .step_by(pace)
                    .map(|t| t.div_ceil(pace as u64) * pace as u64),
            );
            for (name, times) in &read {
                let of = MIXED.iter().find(|s| s.name == *name).unwrap().default_interval;
                let longest = d.pace.longest(of).filter(|_| pace > 2).unwrap_or(of);
                let widest = times.windows(2).map(|w| w[1] - w[0]).max().unwrap();
                assert!(
                    widest <= longest,
                    "{name} at {pace} s: {widest} s apart, {longest} s promised"
                );
                assert!(
                    times.len() as u64 <= 600 / of + 1,
                    "{name} at {pace} s: more often than it is set to"
                );
            }
            counts.push(read.values().map(Vec::len).collect::<Vec<_>>());
        }
        assert_eq!(counts[0], [60, 300, 20, 100, 10]);
        assert_eq!(counts[1], [60, 120, 20, 100, 10]);
    }

    #[test]
    fn a_change_of_pace_reads_no_module_twice_in_its_interval() {
        let mut d = Daemon::new(Config::parse("").unwrap(), Fixture::new().sys(), MIXED).unwrap();
        // slow, a client at 28, then every 2 s
        let times = [
            6000, 6005, 6010, 6015, 6020, 6025, 6027, 6028, 6030, 6032, 6034, 6036, 6038, 6040,
        ];
        let read = readings(&mut d, times.into_iter());
        assert_eq!(read["s10"], [6000, 6010, 6020, 6030, 6040]);
        assert_eq!(read["s30"], [6000, 6030]);
        assert_eq!(read["s60"], [6000]);
    }

    #[test]
    fn the_app_is_told_how_far_apart_readings_can_be_only_where_a_battery_makes_them() {
        // it draws a gap where readings are further apart than it was told
        let told = |f: &Fixture, config: &str| {
            let mut d = Daemon::new(Config::parse(config).unwrap(), f.sys(), MIXED).unwrap();
            let meta = d.meta_record();
            let typed: schema::Record = serde_json::from_value(meta.clone()).unwrap();
            assert_eq!(serde_json::to_value(typed).unwrap(), meta);
            ["s2", "s6", "s10"].map(|m| meta["modules"][m]["battery_interval_s"].as_u64())
        };
        let laptop = crate::pace::tests::laptop();
        assert_eq!(told(&laptop, ""), [Some(5), Some(10), None]);
        assert_eq!(
            told(&laptop, "[general]\nbattery_interval = 7"),
            [Some(7), Some(7), Some(14)]
        );
        assert_eq!(told(&laptop, "[general]\nbattery_interval = 2"), [None; 3]);
        assert_eq!(told(&Fixture::new(), ""), [None; 3]);
    }
}
