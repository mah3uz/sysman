use std::fs;

use super::*;

const NOW: f64 = 2_000_000_000.;
const GB: f64 = 1e9;

fn quiet() -> Inputs {
    Inputs {
        now: NOW,
        system_units: Ok(Vec::new()),
        user_units: Ok(Vec::new()),
        alerts: Ok(Alerts {
            active: Vec::new(),
            recording: true,
        }),
        pressure: Ok(pressure(&[(0., 0.)])),
        journal: Ok(journal(Vec::new())),
        disks: disks(volume(5., |_| 10. * GB)),
        restart: Ok(None),
        clock: Ok(Clock {
            ntp: true,
            synced: true,
        }),
        failed_at: BTreeMap::new(),
        dismissed: Dismissed::default(),
    }
}

/// `(seconds before now, index)`.
fn pressure(readings: &[(f64, f64)]) -> Vec<Bucket> {
    let bucket = |&(ago, v): &(f64, f64)| Bucket {
        t: (NOW - ago) as i64,
        min: v,
        avg: v,
        max: v,
    };
    readings.iter().map(bucket).collect()
}

fn journal(entries: Vec<Entry>) -> JournalRead {
    JournalRead {
        entries,
        own_only: false,
        cut: false,
        crash_reports: true,
    }
}

fn disks(v: Volume) -> Result<Disks, String> {
    Ok(Disks {
        volumes: vec![v],
        zfs: false,
    })
}

/// A disk of 100 GB, recorded for `days` up to now.
fn volume(days: f64, used: impl Fn(f64) -> f64) -> Volume {
    let n = (days * DAY_S / BUCKET_S) as usize;
    let each = |f: &dyn Fn(f64) -> f64| {
        let at = |i: usize| NOW - (n - i) as f64 * BUCKET_S;
        (0..=n).map(|i| (at(i), f(i as f64 * BUCKET_S / DAY_S))).collect()
    };
    Volume {
        mount: "/data".into(),
        used: each(&used),
        total: each(&|_| 100. * GB),
        free: each(&|d| 100. * GB - used(d)),
    }
}

fn unread(now: &Now, subject: Subject) -> Option<&str> {
    let check = now.checked.iter().find(|c| c.subject == subject).unwrap();
    check.unread.as_deref()
}

fn texts(now: &Now) -> Vec<&str> {
    now.items.iter().map(|i| i.text.as_str()).collect()
}

#[test]
fn a_quiet_machine_has_no_items_and_every_subject_read() {
    let now = assess(quiet());
    assert_eq!(now.items, []);
    assert_eq!(now.checked.len(), 10);
    assert!(now.checked.iter().all(|c| c.unread.is_none()), "{:?}", now.checked);
}

#[test]
fn nothing_is_called_fine_unless_everything_was_read() {
    assert_eq!(assess(quiet()).verdict(), Verdict::Fine);
    let mut partly = quiet();
    partly.clock = Err("no answer".into());
    let partly = assess(partly);
    assert_eq!(partly.verdict(), Verdict::Partly);
    assert_eq!(partly.unread(), ["Clock: no answer"]);
    assert!(!partly.read().unwrap().contains("clock"), "it was not checked");
    assert_eq!(Now::default().verdict(), Verdict::Unknown);
    let mut found = quiet();
    found.clock = Err("no answer".into());
    found.restart = Ok(Some(Vec::new()));
    assert_eq!(assess(found).verdict(), Verdict::Attention);
}

#[test]
fn a_source_that_cannot_be_read_is_never_reported_as_fine() {
    let now = assess(Inputs {
        system_units: Err("no bus".into()),
        user_units: Err("no user bus".into()),
        alerts: Err("no history".into()),
        pressure: Err("no history".into()),
        journal: Err("no journal".into()),
        disks: Err("no history".into()),
        restart: Err("in a container".into()),
        clock: Err("no timedate service".into()),
        ..quiet()
    });
    assert_eq!(now.items, []);
    assert!(now.checked.iter().all(|c| c.unread.is_some()), "{:?}", now.checked);
}

#[test]
fn failed_units_of_both_managers_say_which_manager_to_ask() {
    let unit = |name: &str, active: &str| Listed {
        name: name.into(),
        active: active.into(),
        ..Listed::default()
    };
    let now = assess(Inputs {
        system_units: Ok(vec![unit("a.service", "failed"), unit("b.service", "active")]),
        user_units: Ok(vec![unit("c\u{1b}.service", "failed")]),
        ..quiet()
    });
    assert_eq!(texts(&now), ["a.service has failed", "c.service (user) has failed"]);
    assert_eq!(
        now.items[1].target,
        Target::Unit {
            name: "c\u{1b}.service".into(),
            user: true
        }
    );
}

#[test]
fn a_critical_alert_leads_and_a_silent_daemon_leaves_alerts_unconfirmed() {
    let alert = |kind| Event {
        t: 1,
        kind,
        summary: "Disk almost full".into(),
        alert: None,
        port: None,
        behind: None,
    };
    let now = assess(Inputs {
        restart: Ok(Some(Vec::new())),
        alerts: Ok(Alerts {
            active: vec![alert(EventKind::CriticalAlert)],
            recording: false,
        }),
        ..quiet()
    });
    assert_eq!(now.items[0].severity, Severity::Critical);
    assert_eq!(now.items[0].target, Target::Alert(alert(EventKind::CriticalAlert)));
    assert_eq!(now.items[1].kind, Kind::Restart);
    assert!(unread(&now, Subject::Alerts).is_some());
}

fn entry(t_us: u64, fields: &[(&str, &str)]) -> Entry {
    Entry {
        t_us,
        fields: fields.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect(),
    }
}

fn sshd(t_us: u64, message: &str) -> Entry {
    entry(
        t_us,
        &[
            ("_UID", "0"),
            ("_EXE", "/usr/bin/sshd"),
            ("_TRANSPORT", "syslog"),
            ("MESSAGE", message),
        ],
    )
}

#[test]
fn crashes_and_wrong_passwords_are_counted_but_offered_keys_are_not() {
    let dump = entry(
        10,
        &[
            ("MESSAGE_ID", ids::COREDUMP),
            ("COREDUMP_COMM", "tool"),
            ("COREDUMP_PID", "7"),
        ],
    );
    let now = assess(Inputs {
        journal: Ok(journal(vec![
            dump,
            sshd(20, "Failed publickey for ann from 10.0.0.1 port 5 ssh2"),
            sshd(30, "Failed password for ann from 10.0.0.1 port 5 ssh2"),
        ])),
        ..quiet()
    });
    assert_eq!(
        texts(&now),
        [
            "1 crash in the last 24 hours: tool",
            "1 failed sign-in with a wrong password in the last 24 hours"
        ]
    );
    assert_eq!(
        now.items[1].target,
        Target::Times {
            from_us: 30,
            to_us: 30,
            behind: None
        }
    );
}

#[test]
fn only_what_all_of_them_happened_to_is_behind_a_count() {
    // the card of one of two programs would blame it for both
    let dump = |t_us, comm| {
        let fields = [
            ("MESSAGE_ID", ids::COREDUMP),
            ("COREDUMP_COMM", comm),
            ("COREDUMP_PID", "7"),
        ];
        entry(t_us, &fields)
    };
    let of = |entries| {
        let now = assess(Inputs {
            journal: Ok(journal(entries)),
            ..quiet()
        });
        let item = &now.items[0];
        assert_eq!((item.kind, now.items.len()), (Kind::Crashes, 1));
        item.who().map(|who| format!("{who:?}"))
    };
    let tool = of(vec![dump(10, "tool"), dump(20, "tool")]).unwrap();
    assert!(tool.contains("\"tool\""), "{tool}");
    assert_eq!(of(vec![dump(10, "tool"), dump(20, "other")]), None);
}

#[test]
fn a_journal_read_in_part_or_without_dumps_does_not_clear_the_day() {
    let own = assess(Inputs {
        journal: Ok(JournalRead {
            own_only: true,
            ..journal(Vec::new())
        }),
        ..quiet()
    });
    assert!(unread(&own, Subject::Crashes).is_some() && unread(&own, Subject::SignIns).is_some());
    let no_dumps = assess(Inputs {
        journal: Ok(JournalRead {
            crash_reports: false,
            ..journal(Vec::new())
        }),
        ..quiet()
    });
    assert!(unread(&no_dumps, Subject::Crashes).is_some());
    assert_eq!(unread(&no_dumps, Subject::SignIns), None);
}

fn days(v: &Volume) -> Result<Option<f64>, &'static str> {
    days_until_full(v, NOW)
}

/// Every forecast made while `used` was recorded, as `(day it was made on, days left)`.
fn forecasts(until: f64, used: impl Fn(f64) -> f64) -> Vec<(f64, f64)> {
    (1..=(until * 8.) as usize)
        .map(|i| i as f64 / 8.)
        .map(|day| (day, volume(day.min(14.), |d| used(d + (day - 14.).max(0.)))))
        .filter_map(|(day, v)| Some((day, days(&v).ok().flatten()?)))
        .collect()
}

/// `gb` more in use, written evenly from day `from` for `hours`.
fn written(d: f64, gb: f64, from: f64, hours: f64) -> f64 {
    gb * GB * ((d - from) * 24. / hours).clamp(0., 1.)
}

#[test]
fn one_large_download_restore_or_first_sync_is_not_a_rate() {
    for hours in [1., 12., 24., 48.] {
        for from in [0., 1., 1.5, 2., 4.3, 9.] {
            let made = forecasts(16., |d| 10. * GB + written(d, 60., from, hours));
            assert_eq!(made, [], "{hours} h from day {from}");
        }
    }
    let mut off = volume(10., |d| if d < 5. { 10. * GB } else { 70. * GB });
    off.free
        .retain(|p| !(NOW - 8. * DAY_S..NOW - 2. * DAY_S).contains(&p.0));
    assert_eq!(days(&off), Ok(None), "copied while sysmand was off");
}

#[test]
fn a_day_of_builds_is_not_a_rate_before_or_after_it_is_deleted() {
    for from in [1.5, 2., 6.] {
        let made = forecasts(14., |d| {
            let builds = if d < from + 2.5 { written(d, 60., from, 24.) } else { 0. };
            10. * GB + builds
        });
        assert_eq!(made, [], "built on day {from}");
    }
}

#[test]
fn weekly_backups_that_replace_the_old_one_are_not_filling() {
    let backup = |d: f64| 50. * GB + if d % 7. < 6. { 40. * GB } else { 0. };
    assert_eq!(forecasts(28., backup), []);
    let grows_all_week = forecasts(28., |d| 50. * GB + (d % 7.) * 6. * GB);
    assert!(
        grows_all_week.iter().all(|(day, _)| *day < 7.),
        "one week has shown the clean-up: {grows_all_week:?}"
    );
}

#[test]
fn snapshots_and_temporary_files_that_go_the_same_day_are_not_filling() {
    assert_eq!(forecasts(20., |d| 60. * GB + (d % 1.) * 35. * GB), []);
}

#[test]
fn a_slow_steady_fill_is_said_in_days() {
    let steady = |d: f64| 10. * GB + d * 5. * GB;
    let made = forecasts(17., steady);
    assert!(made.len() > 90, "{made:?}");
    for (day, left) in made {
        assert!((left - (18. - day)).abs() < 0.3, "day {day}: {left}");
    }
    let now = assess(Inputs {
        disks: disks(volume(9., steady)),
        ..quiet()
    });
    assert_eq!(texts(&now), ["/data: full in about 9 days at this rate"]);
    assert_eq!(now.items[0].target, Target::Mount("/data".into()));
    let nightly = volume(9., |d| 10. * GB + d.floor() * 5. * GB);
    assert!(days(&nightly).unwrap().is_some(), "a nightly backup that grows");
    let download = volume(12., |d| steady(d) + written(d, 15., 10., 2.));
    let left = days(&download).unwrap().unwrap();
    assert!((left - 3.).abs() < 0.3, "a download hides no steady fill: {left}");
}

#[test]
fn a_runaway_log_is_left_to_the_alert_at_first_and_said_from_its_fifth_day() {
    let made = forecasts(16., |d| 10. * GB + (d - 9.).max(0.) * 10. * GB);
    let (first, left) = made[0];
    assert!((13. ..=13.5).contains(&first), "{made:?}");
    assert!(left >= 18. - first, "never sooner than it will be: {made:?}");
    let (last, left) = made[made.len() - 1];
    assert!(last == 16. && (left - 2.).abs() < 0.5, "{made:?}");
}

#[test]
fn a_disk_that_no_longer_fills_is_not_called_filling() {
    assert_eq!(days(&volume(5., |d| 60. * GB - d * GB)), Ok(None));
    let stopped = volume(13., |d| 10. * GB + d.min(9.) * 9. * GB);
    assert_eq!(days(&stopped), Ok(None), "nothing was added in the last days");
}

#[test]
fn use_that_rises_while_the_free_space_does_not_fills_nothing() {
    let mut v = volume(9., |d| 10. * GB + d * 5. * GB);
    v.free.iter_mut().for_each(|p| p.1 = 45. * GB);
    assert_eq!(days(&v), Ok(None));
}

#[test]
fn a_slow_rise_beyond_two_weeks_is_left_out() {
    assert_eq!(days(&volume(9., |d| 10. * GB + d * GB)), Ok(None));
}

#[test]
fn days_the_computer_was_off_do_not_hide_or_hurry_a_steady_fill() {
    let steady = |d: f64| 10. * GB + d * 5. * GB;
    let left = |on: fn(f64) -> bool| {
        let mut v = volume(12., steady);
        v.free.retain(|p| on(12. - (NOW - p.0) / DAY_S));
        days(&v)
    };
    let office_hours = left(|d| (0.6..=1.0).contains(&(d % 1.)) || d >= 12.).unwrap().unwrap();
    assert!((office_hours - 6.).abs() < 0.3, "{office_hours}");
    let holiday = left(|d| !(4. ..9.).contains(&d)).unwrap().unwrap();
    assert!(
        (5.9..10.).contains(&holiday),
        "later than it will be, never sooner: {holiday}"
    );
    assert!(left(|d| d >= 9.).is_err(), "three days are too few to tell");
}

#[test]
fn too_little_history_is_said_rather_than_guessed() {
    let rise = |d: f64| 10. * GB + d * 9. * GB;
    assert!(days(&volume(2., rise)).is_err());
    let mut resized = volume(8., rise);
    for p in resized.total.iter_mut().filter(|p| p.0 < NOW - DAY_S) {
        p.1 = 50. * GB;
    }
    assert!(days(&resized).is_err(), "only the time since the resize counts");
    let mut old = volume(8., rise);
    old.total.iter_mut().for_each(|p| p.0 -= DAY_S);
    assert!(days(&old).is_err());
    let now = assess(Inputs {
        disks: disks(volume(2., rise)),
        ..quiet()
    });
    assert_eq!(now.items, []);
    assert_eq!(unread(&now, Subject::Disks), Some("/data: less than 5 days of history"));
}

#[test]
fn only_writable_fixed_disks_are_watched_once_per_device() {
    let line = |dev: &str, mount: &str, opts: &str, fs: &str, source: &str| {
        format!("1 2 {dev} / {mount} {opts} shared:1 - {fs} {source} rw")
    };
    let info = [
        line("0:28", "/home", "rw", "btrfs", "/dev/a"),
        line("0:28", "/", "rw", "btrfs", "/dev/a"),
        line("8:2", "/mnt/my\\040disk", "rw", "ext4", "/dev/b"),
        line("8:3", "/snap/x", "ro", "ext4", "/dev/c"),
        line("7:0", "/snap/y", "rw", "squashfs", "/dev/loop0"),
        line("0:30", "/tmp", "rw", "tmpfs", "tmpfs"),
        line("8:4", "/run/media/u/stick", "rw", "vfat", "/dev/d"),
        line("8:5", "/mnt/card", "rw", "vfat", "/dev/sdz1"),
    ]
    .join("\n");
    assert_eq!(watched(&info, |s| s == "/dev/sdz1"), ["/", "/mnt/my disk"]);
}

#[test]
fn every_mount_is_known_and_leads_to_the_watched_one_of_its_disk() {
    let info = "20 1 0:30 /@ / rw - btrfs /dev/nvme0n1p2 rw\n\
                21 20 0:30 /@home /home rw shared:3 - btrfs /dev/nvme0n1p2 rw\n\
                22 20 0:40 / /run rw - tmpfs tmpfs rw\n\
                23 20 0:50 / /srv/my\\040share rw - nfs4 server:/x rw\n";
    let of = |mount| mounted_in(info, mount, |_| false).map(|m| (m.file_system, m.watched));
    assert_eq!(of("/home"), Some(("btrfs".into(), Some("/".into()))));
    assert_eq!(of("/"), Some(("btrfs".into(), Some("/".into()))));
    assert_eq!(of("/run"), Some(("tmpfs".into(), None)));
    assert_eq!(of("/srv/my share"), Some(("nfs4".into(), None)));
    assert_eq!(of("/srv"), None);
}

#[test]
fn an_unsynchronised_clock_counts_only_with_a_time_service_on() {
    let clock = |ntp, synced| {
        assess(Inputs {
            clock: Ok(Clock { ntp, synced }),
            ..quiet()
        })
    };
    assert_eq!(texts(&clock(true, false)), ["The clock is not synchronised"]);
    let unknown = clock(false, false);
    assert_eq!(unknown.items, []);
    assert!(unread(&unknown, Subject::Clock).is_some());
    let other_service = clock(false, true);
    assert_eq!(
        unread(&other_service, Subject::Clock),
        None,
        "synchronised all the same"
    );
}

#[test]
fn a_disk_that_does_not_answer_is_named_while_the_others_are_read() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let stat = dir.path().join("stat");
    let script = "#!/bin/sh\ncase \"$5\" in /hangs*) exec sleep 60;; esac\necho 4096 100 40 30\n";
    std::fs::write(&stat, script).unwrap();
    std::fs::set_permissions(&stat, std::fs::Permissions::from_mode(0o755)).unwrap();
    let began = Instant::now();
    let mounts = ["/hangs", "/", "/hangs/2", "/hangs/3", "/hangs/4", "/hangs/5"].map(str::to_owned);
    let found = spaces_from(stat.to_str().unwrap(), &mounts);
    assert!(began.elapsed() < DISK_TIMEOUT * 3, "all are asked at once");
    let whole = Space {
        total: 409_600,
        used: 245_760,
        available: 122_880,
    };
    assert_eq!(*found[1].as_ref().unwrap(), whole);
    assert_eq!(found[0].as_ref().unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    let real = spaces(&["/".into()]).remove(0).unwrap();
    let asked = rustix::fs::statvfs("/").unwrap();
    assert_eq!(real.total, asked.f_blocks * asked.f_frsize);
}

#[test]
fn the_clock_is_judged_as_the_time_service_would_without_starting_it() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("50-own.list"), "# a comment\n\nown-time.service\n").unwrap();
    let services = time_services(&[dir.path(), &dir.path().join("none")]);
    let unit = |name: &str, active: &str| Listed {
        name: name.into(),
        active: active.into(),
        ..Listed::default()
    };
    let ntp = |name, active| clock(CLOCK_ADRIFT_US, &Ok(vec![unit(name, active)]), &services).unwrap();
    let on = Clock {
        ntp: true,
        synced: false,
    };
    assert_eq!(ntp("own-time.service", "active"), on);
    assert_eq!(ntp("chronyd.service", "activating"), on);
    for (name, active) in [("chronyd.service", "inactive"), ("web.service", "active")] {
        assert!(!ntp(name, active).ntp, "{name}");
    }
    let no_bus = Err("no bus".to_owned());
    assert_eq!(clock(CLOCK_ADRIFT_US, &no_bus, &services), Err("no bus".into()));
    assert!(
        clock(1_000, &no_bus, &services).unwrap().synced,
        "the kernel says so by itself"
    );
}

#[test]
fn a_flooded_server_gets_one_calm_line() {
    let tries = (0..5000).map(|i| sshd(i, "Failed password for invalid user x from 10.0.0.1 port 5 ssh2"));
    let now = assess(Inputs {
        journal: Ok(JournalRead {
            cut: true,
            ..journal(tries.collect())
        }),
        ..quiet()
    });
    assert_eq!(
        texts(&now),
        ["At least 5000 failed sign-ins with a wrong password in the last 24 hours"]
    );
    assert_eq!(now.items[0].severity, Severity::Advisory);
    assert!(unread(&now, Subject::SignIns).is_some());
}

#[test]
fn only_entries_that_can_be_counted_are_kept() {
    let kernel = |m: &str| entry(1, &[("_TRANSPORT", "kernel"), ("MESSAGE", m)]);
    assert!(relevant(&kernel("tool[7]: segfault at 0 ip 0 sp 0 error 4")));
    assert!(relevant(&kernel("traps: tool[7] trap invalid opcode ip:0")));
    assert!(!relevant(&kernel("firewall: blocked a packet")));
    assert!(relevant(&sshd(1, "Failed password for ann from 10.0.0.1 port 5 ssh2")));
    assert!(!relevant(&sshd(
        1,
        "Accepted password for ann from 10.0.0.1 port 5 ssh2"
    )));
    let now = assess(Inputs {
        journal: Ok(journal(vec![kernel("tool[7]: segfault at 0 ip 0 sp 0 error 4")])),
        ..quiet()
    });
    assert_eq!(texts(&now), ["1 crash in the last 24 hours: tool"]);
}

#[test]
fn one_kill_reported_by_the_kernel_and_systemd_is_counted_once() {
    let kernel = entry(
        1_000_000,
        &[
            ("_TRANSPORT", "kernel"),
            ("MESSAGE", "Out of memory: Killed process 7 (tool) total-vm:1kB"),
        ],
    );
    let unit = entry(
        2_000_000,
        &[
            ("MESSAGE_ID", ids::UNIT_OOM),
            ("_PID", "1"),
            ("_UID", "0"),
            ("UNIT", "tool.service"),
            (
                "MESSAGE",
                "tool.service: A process of this unit has been killed by the OOM killer.",
            ),
        ],
    );
    assert!(relevant(&kernel) && relevant(&unit), "or the day's read drops them");
    let now = assess(Inputs {
        journal: Ok(journal(vec![kernel, unit])),
        ..quiet()
    });
    assert_eq!(
        texts(&now),
        ["A program was killed for lack of memory in the last 24 hours: tool"]
    );
    assert_eq!(now.items[0].severity, Severity::Warning);
    let lines = [
        "Out of memory: Killed process 7 (tool) total-vm:1kB",
        "Memory cgroup out of memory: Killed process 7 (tool)",
        "oom-kill:constraint=CONSTRAINT_NONE,task=tool,pid=7",
        "tool.service: A process of this unit has been killed by the OOM killer.",
        "Killed /user.slice/app.scope due to memory pressure for /user.slice being 60.00%",
    ];
    let filter = logs::Query::parse(KILL_QUERY, 0, &jiff::tz::TimeZone::UTC);
    assert_eq!(filter.problems, []);
    let pattern = regex::RegexBuilder::new(&KILL_QUERY[1..KILL_QUERY.len() - 2])
        .case_insensitive(true)
        .build()
        .unwrap();
    for line in lines {
        assert!(pattern.is_match(line), "Logs would not show {line}");
    }
}

#[test]
fn only_pressure_that_is_recent_counts_as_now() {
    let at = |readings: &[(f64, f64)]| {
        assess(Inputs {
            pressure: Ok(pressure(readings)),
            ..quiet()
        })
    };
    let hour_old = at(&[(3600., 90.), (10., 0.)]);
    assert_eq!(
        hour_old.items,
        [],
        "a spike an hour ago is not what needs attention now"
    );
    assert_eq!(unread(&hour_old, Subject::Pressure), None);
    assert_eq!(texts(&at(&[(10., 33.)])), [] as [&str; 0]);
    let lately = at(&[(600., 80.), (10., 0.)]);
    assert_eq!(texts(&lately), ["Memory pressure reached Critical 9m ago"]);
    assert_eq!(lately.items[0].severity, Severity::Critical);
    let blip = at(&[(25., 40.), (15., 40.), (5., 40.)]);
    assert_eq!(
        blip.items,
        [],
        "a burst of swapping in is over before anyone can act on it"
    );
    let lasting: Vec<_> = (0..9).rev().map(|i| (5. + 10. * f64::from(i), 40.)).collect();
    assert_eq!(texts(&at(&lasting)), ["Memory pressure reached Warning just now"]);
}

#[test]
fn a_kernel_or_collector_that_records_no_pressure_is_not_called_fine() {
    for readings in [&[][..], &[(800., 0.)]] {
        let now = assess(Inputs {
            pressure: Ok(pressure(readings)),
            ..quiet()
        });
        assert!(unread(&now, Subject::Pressure).is_some(), "{readings:?}");
        assert_ne!(now.verdict(), Verdict::Fine);
    }
}

#[test]
fn zfs_is_said_to_be_left_out() {
    let now = assess(Inputs {
        disks: Ok(Disks {
            volumes: Vec::new(),
            zfs: true,
        }),
        ..quiet()
    });
    assert_eq!(unread(&now, Subject::Disks), Some("ZFS datasets are not forecast"));
}

#[test]
fn network_and_fuse_mounts_are_never_watched() {
    let info = "1 2 0:40 / /mnt/nfs rw shared:1 - nfs4 server:/x rw\n\
                3 2 0:41 / /mnt/ssh rw shared:2 - fuse.sshfs u@h:/x rw\n\
                4 2 0:42 / / ro shared:3 - overlay composefs ro\n\
                5 2 252:0 / /var rw shared:4 - xfs /dev/mapper/fedora-var rw\n\
                6 2 252:0 /etc /etc rw shared:5 - xfs /dev/mapper/fedora-var rw";
    assert_eq!(
        watched(info, |_| false),
        ["/etc"],
        "the mount the daemon keys the device by"
    );
}

fn root(files: &[(&str, &str)], dirs: &[&str]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for dir in dirs {
        fs::create_dir_all(root.path().join(dir)).unwrap();
    }
    for (path, text) in files {
        let path = root.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    root
}

const RELEASE: (&str, &str) = ("proc/sys/kernel/osrelease", "6.1-old\n");
const LOADED: (&str, &str) = ("proc/modules", "ext4 1 0\n");

fn need(files: &[(&str, &str)], dirs: &[&str]) -> Result<Option<Vec<String>>, String> {
    restart_needed(root(files, dirs).path())
}

#[test]
fn a_restart_is_claimed_from_the_flag_file_or_a_replaced_kernel_only() {
    let base = [RELEASE, LOADED];
    assert_eq!(need(&base, &["usr/lib/modules/6.2-new"]), Ok(Some(Vec::new())));
    assert_eq!(need(&base, &["usr/lib/modules/6.1-old"]), Ok(None));
    assert_eq!(need(&base, &["lib/modules/6.1-old"]), Ok(None));
    let flag = [
        ("run/reboot-required", ""),
        ("run/reboot-required.pkgs", "libc6\nlinux-image\nlibc6\n"),
    ];
    assert_eq!(need(&flag, &[]), Ok(Some(vec!["libc6".into(), "linux-image".into()])));
    let flagged = [("run/reboot-required", ""), ("run/systemd/container", "lxc")];
    assert!(need(&flagged, &[]).is_err(), "a container");
    assert!(need(&[RELEASE, LOADED, (".dockerenv", "")], &["lib/modules/6.2"]).is_err());
    assert!(need(&[RELEASE], &["usr/lib/modules/6.2-new"]).is_err(), "no modules");
    assert!(need(&base, &[]).is_err(), "a kernel from outside");
}

#[test]
fn kernels_kept_side_by_side_are_not_taken_for_no_restart() {
    let both = ["usr/lib/modules/6.1-old", "usr/lib/modules/6.2-new"];
    assert!(need(&[RELEASE, LOADED], &both).is_err(), "rpm systems keep several");
    let pacman = [RELEASE, ("var/lib/pacman/x", "")];
    assert_eq!(need(&pacman, &both), Ok(None));
    let notifier = [RELEASE, ("usr/share/update-notifier/notify-reboot-required", "")];
    assert_eq!(need(&notifier, &both), Ok(None));
    let ostree = [RELEASE, ("run/ostree-booted", "")];
    assert!(need(&ostree, &["usr/lib/modules/6.1-old"]).is_err());
}

#[test]
fn a_restart_names_what_asked_for_it() {
    let names = ["a", "b", "c", "d"].map(String::from).to_vec();
    let now = assess(Inputs {
        restart: Ok(Some(names)),
        ..quiet()
    });
    assert_eq!(
        texts(&now),
        ["A restart is needed to finish updating a, b, c and others"]
    );
}

#[test]
fn on_nixos_a_restart_waits_while_the_booted_kernel_is_not_the_current_one() {
    // the release has a module folder nowhere on NixOS, which elsewhere would mean a replaced kernel
    let made = root(
        &[("etc/NIXOS", ""), RELEASE, LOADED],
        &["run/booted-system", "run/current-system"],
    );
    let point = |system: &str, part: &str, to: &str| {
        let link = made.path().join("run").join(system).join(part);
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(to, link).unwrap();
    };
    assert!(restart_needed(made.path()).is_err(), "nothing to compare");
    for system in ["booted-system", "current-system"] {
        for part in ["kernel", "initrd", "kernel-modules"] {
            point(system, part, "/nix/store/old");
        }
    }
    assert_eq!(restart_needed(made.path()), Ok(None));
    for part in ["kernel", "initrd", "kernel-modules"] {
        point("current-system", part, "/nix/store/new");
        assert_eq!(restart_needed(made.path()), Ok(Some(Vec::new())), "{part}");
        point("current-system", part, "/nix/store/old");
    }
}

fn dump(t_us: u64, comm: &str) -> Entry {
    entry(
        t_us,
        &[
            ("MESSAGE_ID", ids::COREDUMP),
            ("COREDUMP_COMM", comm),
            ("COREDUMP_PID", "7"),
        ],
    )
}

const READ_US: u64 = (NOW * 1e6) as u64;

fn put_away(items: &[Item], forever: bool) -> Dismissed {
    let mut all = Dismissed::default();
    items.iter().for_each(|i| i.dismiss(READ_US, forever, &mut all));
    all
}

#[test]
fn a_dismissed_crash_leaves_the_count_until_that_program_crashes_again() {
    let read = |entries: Vec<Entry>, dismissed: &Dismissed| {
        assess(Inputs {
            journal: Ok(journal(entries)),
            dismissed: dismissed.clone(),
            ..quiet()
        })
    };
    let first = read(vec![dump(10, "tool")], &Dismissed::default());
    let all = put_away(&first.items, false);
    let other = read(vec![dump(10, "tool"), dump(20, "cage")], &all);
    assert_eq!(texts(&other), ["1 crash in the last 24 hours: cage"]);
    assert_eq!(other.dismissed[0].text, "1 crash in the last 24 hours: tool");
    let again = read(vec![dump(READ_US + 1, "tool")], &all);
    assert_eq!(texts(&again), ["1 crash in the last 24 hours: tool"]);
    let never = put_away(&first.items, true);
    let never = read(vec![dump(READ_US + 1, "tool")], &never);
    assert_eq!((never.items.len(), never.verdict()), (0, Verdict::Fine));
    let mut restored = all.clone();
    other.dismissed[0].restore(&mut restored);
    assert_eq!(restored, Dismissed::default());
}

#[test]
fn dismissed_sign_ins_are_not_counted_again() {
    let wrong = |t| sshd(t, "Failed password for ann from 10.0.0.1 port 5 ssh2");
    let read = |entries: Vec<Entry>, dismissed: Dismissed| {
        assess(Inputs {
            journal: Ok(journal(entries)),
            dismissed,
            ..quiet()
        })
    };
    let all = put_away(&read(vec![wrong(10)], Dismissed::default()).items, false);
    let later = read(vec![wrong(10), wrong(READ_US + 1)], all);
    assert_eq!(
        texts(&later),
        ["1 failed sign-in with a wrong password in the last 24 hours"]
    );
    assert_eq!(later.dismissed.len(), 1);
}

#[test]
fn a_dismissed_failure_is_back_when_the_service_fails_again() {
    let read = |at: Option<u64>, dismissed: Dismissed| {
        let id = Id {
            name: "a.service".into(),
            user: false,
        };
        assess(Inputs {
            system_units: Ok(vec![Listed {
                name: "a.service".into(),
                active: "failed".into(),
                ..Listed::default()
            }]),
            failed_at: at.map(|at| (id, at)).into_iter().collect(),
            dismissed,
            ..quiet()
        })
    };
    let all = put_away(&read(Some(10), Dismissed::default()).items, false);
    let same = read(Some(10), all.clone());
    assert_eq!((same.verdict(), same.dismissed.len()), (Verdict::Fine, 1));
    assert_eq!(read(Some(READ_US + 1), all.clone()).items.len(), 1);
    assert_eq!(read(None, all).items.len(), 1, "it may have failed since");
    let never = put_away(&same.dismissed, true);
    assert_eq!(read(None, never).items, []);
}

#[test]
fn a_dismissed_alert_is_back_when_it_is_raised_again() {
    let read = |t: i64, dismissed: Dismissed| {
        let alert = Event {
            t,
            kind: EventKind::Alert,
            summary: "Disk almost full".into(),
            alert: Some(events::Alert {
                rule: "disk_space".into(),
                entity: "/".into(),
                active: true,
            }),
            port: None,
            behind: None,
        };
        assess(Inputs {
            alerts: Ok(Alerts {
                active: vec![alert],
                recording: true,
            }),
            dismissed,
            ..quiet()
        })
    };
    let all = put_away(&read(1, Dismissed::default()).items, false);
    assert_eq!(read(1, all.clone()).items, []);
    assert_eq!(read(NOW as i64 + 1, all).items.len(), 1);
}

#[test]
fn dismissed_pressure_stays_away_while_it_goes_on_and_is_forgotten_when_over() {
    let read = |readings: &[(f64, f64)], dismissed: &Dismissed| {
        assess(Inputs {
            pressure: Ok(pressure(readings)),
            dismissed: dismissed.clone(),
            ..quiet()
        })
    };
    let warning: Vec<_> = (0..12).map(|i| (110. - 10. * f64::from(i), 45.)).collect();
    let mild = put_away(&read(&warning, &Dismissed::default()).items, false);
    let bad = put_away(&read(&[(0., 80.)], &Dismissed::default()).items, false);

    let going_on = read(&[(20., 80.), (0., 80.)], &bad);
    assert_eq!((going_on.items.len(), going_on.dismissed.len()), (0, 1));
    assert_eq!(read(&warning, &bad).items, [], "better is not news");
    assert_eq!(read(&[(0., 80.)], &mild).items.len(), 1, "worse is");
    assert_eq!(going_on.over, [] as [String; 0]);
    assert_eq!(read(&[(0., 0.)], &bad).over, ["memory-pressure/"]);
}

#[test]
fn what_lasts_is_forgotten_once_seen_over_but_not_when_unread() {
    let filling = || disks(volume(9., |d| 10. * GB + d * 5. * GB));
    let lasting = || Inputs {
        disks: filling(),
        restart: Ok(Some(vec!["b".into(), "a".into()])),
        clock: Ok(Clock {
            ntp: true,
            synced: false,
        }),
        ..quiet()
    };
    let seen = assess(lasting());
    let all = put_away(&seen.items, false);
    let same = assess(Inputs {
        dismissed: all.clone(),
        ..lasting()
    });
    assert_eq!((same.items.len(), same.dismissed.len()), (0, 3));
    assert_eq!((same.verdict(), same.over.len()), (Verdict::Fine, 0));
    let more = assess(Inputs {
        restart: Ok(Some(vec!["c".into()])),
        dismissed: all.clone(),
        ..lasting()
    });
    assert_eq!(more.items.len(), 1, "something else needs the restart now");
    let over = assess(Inputs {
        dismissed: all.clone(),
        ..quiet()
    });
    assert_eq!(over.over, ["disk//data", "restart/", "clock/"]);
    let unread = assess(Inputs {
        disks: Err("no".into()),
        restart: Err("no".into()),
        clock: Err("no".into()),
        dismissed: all,
        ..quiet()
    });
    assert_eq!(unread.over, [] as [&str; 0]);
    let never = assess(Inputs {
        dismissed: put_away(&seen.items, true),
        ..quiet()
    });
    assert_eq!(never.over, [] as [&str; 0]);
}
