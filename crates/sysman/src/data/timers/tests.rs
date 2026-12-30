use std::collections::HashMap;

use zbus::zvariant::{OwnedValue, Value};

use super::*;
use crate::data::units::{Listed, Signal};

const S: u64 = 1_000_000;
const NOW: Clock = Clock {
    real_us: 1_000_000 * S,
    monotonic_us: 5000 * S,
};

#[derive(Default)]
struct Fake {
    units: Vec<Listed>,
    files: Vec<(String, String)>,
    props: HashMap<String, Props>,
}

impl Manager for Fake {
    fn watch(&self, _: Box<dyn Fn(Signal) -> bool + Send + Sync>) -> Result<(), String> {
        Ok(())
    }

    fn list_units(&self) -> Result<Vec<Listed>, String> {
        Ok(self.units.clone())
    }

    fn list_unit_files(&self) -> Result<Vec<(String, String)>, String> {
        Ok(self.files.clone())
    }

    fn properties(&self, name: &str) -> Result<Props, ReadError> {
        let props = self.props.get(name).ok_or(ReadError::Gone)?;
        Ok(props.iter().map(|(k, v)| (k.clone(), v.try_clone().unwrap())).collect())
    }

    fn holds_session(&self, _: &str) -> Result<bool, String> {
        Ok(false)
    }
}

fn props<const N: usize>(values: [(&str, Value<'_>); N]) -> Props {
    values
        .into_iter()
        .map(|(k, v)| (k.to_string(), OwnedValue::try_from(v).unwrap()))
        .collect()
}

impl Fake {
    /// A waiting timer and the service it starts.
    fn timer<const N: usize, const M: usize>(
        &mut self,
        stem: &str,
        timer: [(&str, Value<'_>); N],
        service: [(&str, Value<'_>); M],
    ) {
        let name = format!("{stem}.timer");
        self.units.push(Listed {
            name: name.clone(),
            load: "loaded".into(),
            active: "active".into(),
            sub: "waiting".into(),
            ..Listed::default()
        });
        let mut p = props(timer);
        p.extend(props([
            ("Unit", format!("{stem}.service").into()),
            ("SubState", "waiting".into()),
        ]));
        self.props.insert(name, p);
        self.props.insert(format!("{stem}.service"), props(service));
    }

    fn read(&self) -> Vec<Timer> {
        read(self, false, NOW).unwrap()
    }
}

fn next(at: u64) -> [(&'static str, Value<'static>); 1] {
    [("NextElapseUSecRealtime", at.into())]
}

fn named<'a>(timers: &'a [Timer], name: &str) -> &'a Timer {
    timers.iter().find(|t| t.name == name).unwrap()
}

#[test]
fn failed_then_overdue_then_soonest() {
    let mut f = Fake::default();
    f.timer("later", next(NOW.real_us + 900 * S), []);
    f.timer("soon", next(NOW.real_us + 60 * S), []);
    f.timer("late", next(NOW.real_us - 61 * S), []);
    f.timer("bad", next(NOW.real_us + 990 * S), [("Result", "exit-code".into())]);
    let got = f.read();
    let names: Vec<&str> = got.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["bad.timer", "late.timer", "soon.timer", "later.timer"]);
    assert!(got[0].failed && got[1].overdue && !got[2].overdue);
}

#[test]
fn a_timer_within_its_accuracy_or_running_is_not_overdue() {
    let mut f = Fake::default();
    let mut lax = props(next(NOW.real_us - 1800 * S));
    lax.extend(props([("AccuracyUSec", (3600 * S).into())]));
    f.timer("lax", [], []);
    f.props.get_mut("lax.timer").unwrap().extend(lax);
    f.timer("busy", next(NOW.real_us - 1800 * S), []);
    f.props
        .get_mut("busy.timer")
        .unwrap()
        .extend(props([("SubState", "running".into())]));
    assert!(f.read().iter().all(|t| !t.overdue));
}

#[test]
fn a_monotonic_timer_is_placed_on_the_wall_clock_and_judged_by_time_awake() {
    let mut f = Fake::default();
    let none = u64::MAX;
    f.timer(
        "due",
        [
            ("NextElapseUSecRealtime", none.into()),
            ("NextElapseUSecMonotonic", (NOW.monotonic_us + 300 * S).into()),
            ("TimersMonotonic", vec![("OnUnitActiveUSec", 5400 * S, 0u64)].into()),
        ],
        [],
    );
    f.timer(
        "stuck",
        [("NextElapseUSecMonotonic", (NOW.monotonic_us - 300 * S).into())],
        [],
    );
    let got = f.read();
    let due = named(&got, "due.timer");
    assert_eq!((due.next_us, due.overdue), (Some(NOW.real_us + 300 * S), false));
    assert_eq!(
        due.schedule[0].words.as_deref(),
        Some("1 hour and 30 minutes after it last started")
    );
    assert_eq!(due.schedule[0].original, "OnUnitActiveSec=1h 30min");
    assert!(named(&got, "stuck.timer").overdue);
}

#[test]
fn the_last_run_comes_from_the_unit_and_never_run_is_not_success() {
    let mut f = Fake::default();
    f.timer(
        "done",
        [("LastTriggerUSec", (7 * S).into())],
        [
            ("ActiveState", "inactive".into()),
            ("Result", "success".into()),
            ("InactiveExitTimestamp", (7 * S).into()),
            ("InactiveExitTimestampMonotonic", (100 * S).into()),
            ("InactiveEnterTimestampMonotonic", (142 * S).into()),
        ],
    );
    f.timer(
        "kept",
        [],
        [
            ("ActiveState", "active".into()),
            ("SubState", "exited".into()),
            ("InactiveExitTimestamp", (7 * S).into()),
            ("InactiveExitTimestampMonotonic", (100 * S).into()),
            ("InactiveEnterTimestampMonotonic", (50 * S).into()),
            ("ExecMainExitTimestampMonotonic", (103 * S).into()),
        ],
    );
    f.timer(
        "never",
        [],
        [("ActiveState", "inactive".into()), ("Result", "success".into())],
    );
    f.timer(
        "now",
        [],
        [
            ("ActiveState", "activating".into()),
            ("InactiveExitTimestamp", (9 * S).into()),
        ],
    );
    let got = f.read();
    let run = |name: &str| named(&got, name).run.clone();
    assert_eq!(
        run("done.timer"),
        Some(Run {
            start_us: Some(7 * S),
            took_us: Some(42 * S),
            outcome: Outcome::Succeeded,
        })
    );
    assert_eq!(run("kept.timer").unwrap().took_us, Some(3 * S));
    assert_eq!(run("never.timer"), None);
    assert_eq!(run("now.timer").unwrap().outcome, Outcome::Running);
}

#[test]
fn disabled_timers_that_are_not_loaded_are_listed_but_not_templates_or_aliases() {
    let files = [
        ("off", "disabled"),
        ("gone", "masked"),
        ("per@", "disabled"),
        ("other", "alias"),
    ];
    let mut f = Fake {
        files: files
            .map(|(n, s)| (format!("/usr/lib/systemd/system/{n}.timer"), s.to_owned()))
            .to_vec(),
        ..Fake::default()
    };
    f.props.insert(
        "off.timer".into(),
        props([("TimersCalendar", vec![("OnCalendar", "*-*-* 00:00:00", 0u64)].into())]),
    );
    let got = f.read();
    let names: Vec<&str> = got.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["gone.timer", "off.timer"]);
    assert!(!got[1].enabled() && !got[1].active && !got[1].overdue);
    assert_eq!(got[1].schedule[0].words.as_deref(), Some("every day at 00:00"));
}

#[test]
fn calendar_schedules_are_put_in_words_only_when_understood() {
    let said = |spec: &str| on_calendar("OnCalendar", spec).words;
    let cases = [
        ("*-*-* 00/6:00:00", "every 6 hours from 00:00"),
        ("Mon..Fri *-*-* 09:00", "Monday to Friday at 09:00"),
        ("daily", "every day at 00:00"),
        ("Mon *-*-* 00:00:00", "every Monday at 00:00"),
        ("*-*-* *:00/15:00", "every 15 minutes"),
        ("*-01,07-01 00:00:00", "on day 1 of January and July at 00:00"),
        (
            "Sat *-*-1..7 03:00:00",
            "every Saturday, only on days 1, 2, 3, 4, 5, 6 and 7 of each month at 03:00",
        ),
        ("*-*-* 04:00:00 UTC", "every day at 04:00 (UTC time)"),
    ];
    for (spec, words) in cases {
        assert_eq!(said(spec).as_deref(), Some(words), "{spec}");
    }
    for spec in [
        "2027-*-* 00:00:00",
        "*-*~01 00:00:00",
        "*-*-* *:*:0/10",
        "*-*-* 00:00:30",
    ] {
        assert_eq!(said(spec), None, "{spec}");
    }
}

#[test]
fn a_day_holds_what_happened_and_what_is_still_named() {
    let at = |s: &str| u64::try_from(s.parse::<Timestamp>().unwrap().as_microsecond()).unwrap();
    let from = at("2027-01-04T00:00:00Z");
    let now = at("2027-01-04T10:00:00Z");
    let timer = Timer {
        name: "six.timer".into(),
        active: true,
        last_us: Some(at("2027-01-04T06:00:02Z")),
        next_us: Some(at("2027-01-04T12:00:07Z")),
        run: Some(Run {
            start_us: Some(at("2027-01-04T06:00:02Z")),
            took_us: Some(3 * S),
            outcome: Outcome::Succeeded,
        }),
        schedule: vec![on_calendar("OnCalendar", "*-*-* 00/6:00:00")],
        ..Timer::default()
    };
    let jobs = cron::parse("0 9,23 * * * root x\n@reboot root y\n", "/etc/crontab".as_ref(), None).jobs;
    let started = [Started {
        t_us: at("2027-01-04T09:00:01Z"),
        user: "root".into(),
        command: "x".into(),
    }];
    let got: Vec<(u64, bool, Option<u64>)> = day(&[timer], &jobs, &started, from, now, &TimeZone::UTC)
        .into_iter()
        .map(|r| (r.start_us, r.planned, r.took_us))
        .collect();
    assert_eq!(
        got,
        [
            (at("2027-01-04T06:00:02Z"), false, Some(3 * S)),
            (at("2027-01-04T09:00:01Z"), false, None),
            (at("2027-01-04T12:00:07Z"), true, Some(3 * S)),
            (at("2027-01-04T18:00:00Z"), true, Some(3 * S)),
            (at("2027-01-04T23:00:00Z"), true, None),
        ]
    );
}
