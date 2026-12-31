//! How often a sample is taken: less often while the machine runs on its own battery and nobody looks.

use std::sync::OnceLock;
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use crate::config::General;
use crate::daemon::{unix_now, wake_with_samples};
use crate::sys::Sys;

const SETTLED: Duration = Duration::from_secs(30);
const SUPPLIES: &str = "/sys/class/power_supply";

static SAMPLER: OnceLock<Thread> = OnceLock::new();

/// Has a slow pause look again whether it should end. What it looks at must be set before.
pub fn wake() {
    if let Some(sampler) = SAMPLER.get() {
        sampler.unpark();
    }
}

pub struct Pace {
    sys: Sys,
    usual: u64,
    /// `None` where there is no battery, so that nothing is read there.
    slow: Option<u64>,
    every: u64,
    calm_since: Option<Instant>,
}

impl Pace {
    pub fn new(general: &General, sys: Sys) -> Self {
        let slower = general.battery_interval > general.interval;
        let slow = slower && supplies(&sys).iter().any(|(_, kind)| kind == "Battery");
        Self {
            sys,
            usual: general.interval,
            slow: slow.then_some(general.battery_interval),
            every: general.interval,
            calm_since: None,
        }
    }

    /// Seconds from one sample to the next.
    pub fn every(&self) -> u64 {
        self.every
    }

    /// The longest between two readings of a module that is read every `period` seconds, where that is longer.
    pub fn longest(&self, period: u64) -> Option<u64> {
        let slow = self.slow?;
        Some(period.div_ceil(slow) * slow).filter(|s| *s > period)
    }

    /// After each sample: `needed` says whether someone or something needs the usual pace.
    pub fn decide(&mut self, now: Instant, needed: impl FnOnce() -> bool) {
        let Some(slow) = self.slow else {
            return;
        };
        self.calm_since = match needed() || !on_battery(&self.sys) {
            true => None,
            false => self.calm_since.or(Some(now)),
        };
        let settled = self.calm_since.is_some_and(|since| now - since >= SETTLED);
        self.every = if settled { slow } else { self.usual };
        wake_with_samples(settled.then_some(slow));
    }

    /// Waits for the time of the next sample, or when slow until `early`.
    pub fn sleep(&self, early: impl Fn() -> bool) {
        if self.every == self.usual {
            return thread::sleep(until(self.every));
        }
        SAMPLER.get_or_init(thread::current);
        let end = Instant::now() + until(self.every);
        while !early() {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            thread::park_timeout(left);
        }
        // readings are stored by the second, and a rate over less than one is coarse
        thread::sleep(until(1));
    }
}

fn until(every: u64) -> Duration {
    let every = every as f64;
    Duration::from_secs_f64(every - unix_now() % every)
}

/// Name and type of each supply, without those of a mouse or headset.
fn supplies(sys: &Sys) -> Vec<(String, String)> {
    let own = |name: &String| sys.read_opt(format!("{SUPPLIES}/{name}/scope")).as_deref() != Some("Device");
    let names = sys.list(SUPPLIES).into_iter().filter(own);
    names
        .filter_map(|name| Some((sys.read_opt(format!("{SUPPLIES}/{name}/type"))?, name)))
        .map(|(kind, name)| (name, kind))
        .collect()
}

fn on_battery(sys: &Sys) -> bool {
    let all = supplies(sys);
    // a charger on a USB port has a type of its own
    let mains = all.iter().filter(|(_, kind)| kind != "Battery" && kind != "UPS");
    let online = |name: &str| sys.int_opt(format!("{SUPPLIES}/{name}/online")).is_some_and(|v| v != 0);
    let discharging = |name: &str| sys.read_opt(format!("{SUPPLIES}/{name}/status")).as_deref() == Some("Discharging");
    !mains.into_iter().any(|(name, _)| online(name))
        && all.iter().any(|(name, kind)| kind == "Battery" && discharging(name))
}

#[cfg(test)]
pub mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::config::Config;
    use crate::socket::Hub;
    use crate::testutil::Fixture;

    fn set(f: &Fixture, what: &str, value: &str) {
        std::fs::write(f.path().join("sys/class/power_supply").join(what), value).unwrap();
    }

    /// Unplugged, with a mouse.
    pub fn laptop() -> Fixture {
        let supply = |f: Fixture, name: &str, of: &[(&str, &str)]| {
            of.iter()
                .fold(f, |f, (k, v)| f.file(&format!("sys/class/power_supply/{name}/{k}"), v))
        };
        let f = supply(Fixture::new(), "AC", &[("type", "Mains\n"), ("online", "0\n")]);
        let f = supply(f, "BAT0", &[("type", "Battery\n"), ("status", "Discharging\n")]);
        supply(
            f,
            "mouse",
            &[
                ("type", "Battery\n"),
                ("status", "Discharging\n"),
                ("scope", "Device\n"),
            ],
        )
    }

    fn pace(f: &Fixture, general: &str) -> Pace {
        let config = Config::parse(&format!("[general]\n{general}")).unwrap();
        Pace::new(&config.general, f.sys())
    }

    fn after(p: &mut Pace, t0: Instant, seconds: u64, needed: bool) -> u64 {
        p.decide(t0 + Duration::from_secs(seconds), || needed);
        p.every()
    }

    #[test]
    fn slow_only_on_the_machine_s_own_battery() {
        // two ways to be wrong: a desktop that misses half its readings, a laptop that saves nothing
        let settled = |change: &[(&str, &str)]| {
            let f = laptop();
            change.iter().for_each(|(what, value)| set(&f, what, value));
            let (mut p, t0) = (pace(&f, ""), Instant::now());
            after(&mut p, t0, 0, false);
            after(&mut p, t0, 30, false)
        };
        assert_eq!(settled(&[]), 5);
        assert_eq!(
            settled(&[("AC/online", "1")]),
            2,
            "a weak charger while the battery still drains"
        );
        assert_eq!(
            settled(&[("AC/type", "USB"), ("AC/online", "2")]),
            2,
            "a charger on a USB port"
        );
        assert_eq!(settled(&[("AC/type", "UPS"), ("AC/online", "1")]), 5);
        assert_eq!(settled(&[("BAT0/status", "Full")]), 2);
        assert_eq!(settled(&[("BAT0/scope", "Device")]), 2, "a headset");
        assert_eq!(settled(&[("BAT0/type", "UPS")]), 2, "a desktop on its UPS");
    }

    #[test]
    fn a_machine_without_a_battery_never_looks_for_one_again() {
        let f = laptop();
        set(&f, "BAT0/type", "UPS");
        let (mut p, t0) = (pace(&f, ""), Instant::now());
        set(&f, "BAT0/type", "Battery");
        p.decide(t0, || panic!("nothing is worked out for a pace that cannot change"));
        assert_eq!(after(&mut p, t0, 60, false), 2);
        assert_eq!(p.longest(2), None);
    }

    #[test]
    fn a_short_look_or_a_loose_plug_does_not_make_it_swing() {
        let (f, t0) = (laptop(), Instant::now());
        let mut p = pace(&f, "");
        assert_eq!(after(&mut p, t0, 0, false), 2);
        assert_eq!(after(&mut p, t0, 29, false), 2);
        assert_eq!(after(&mut p, t0, 30, false), 5);
        assert_eq!(
            after(&mut p, t0, 35, true),
            2,
            "a client, danger or a rule needs it now"
        );
        assert_eq!(after(&mut p, t0, 37, false), 2);
        assert_eq!(after(&mut p, t0, 66, false), 2);
        assert_eq!(after(&mut p, t0, 67, false), 5, "30 s from when all was calm again");
        set(&f, "AC/online", "1");
        assert_eq!(after(&mut p, t0, 72, false), 2, "plugged in");
        set(&f, "AC/online", "0");
        assert_eq!(after(&mut p, t0, 74, false), 2);
        assert_eq!(after(&mut p, t0, 103, false), 2);
        assert_eq!(after(&mut p, t0, 104, false), 5);
    }

    #[test]
    fn the_user_s_own_interval_is_never_made_shorter() {
        for (general, slow) in [
            ("interval = 3", 5),
            ("interval = 5", 5),
            ("interval = 10", 10),
            ("battery_interval = 2", 2),
            ("battery_interval = 1", 2),
            ("battery_interval = 20", 20),
        ] {
            let f = laptop();
            let (mut p, t0) = (pace(&f, general), Instant::now());
            after(&mut p, t0, 0, false);
            assert_eq!(after(&mut p, t0, 30, false), slow, "{general}");
        }
    }

    #[test]
    fn a_new_client_does_not_wait_for_the_end_of_a_slow_pause() {
        let (hub, f) = (Arc::new(Hub::default()), laptop());
        let (mut p, t0) = (pace(&f, "battery_interval = 86400"), Instant::now());
        after(&mut p, t0, 0, false);
        assert_eq!(after(&mut p, t0, 30, false), 86400);
        let client = thread::spawn({
            let hub = hub.clone();
            move || {
                thread::sleep(Duration::from_millis(1200));
                wake();
                thread::sleep(Duration::from_millis(100));
                let since = Instant::now();
                (since, hub.subscribe())
            }
        });
        p.sleep(|| hub.watched());
        let (woken, second) = (Instant::now(), unix_now().fract());
        let (since, _rx) = client.join().unwrap();
        assert!(woken > since, "being woken for nothing ends no pause");
        assert!(woken - since < Duration::from_millis(1300), "{:?}", woken - since);
        assert!(
            second < 0.3,
            "on a whole second, as two readings in one would be stored as one"
        );
        assert_eq!(after(&mut p, t0, 31, hub.watched()), 2);
    }
}
