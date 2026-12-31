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

fn volume(days: f64, used: impl Fn(f64) -> f64) -> Volume {
    let n = (days * DAY_S / BUCKET_S) as usize;
    let at = |i: usize| NOW - (n - i) as f64 * BUCKET_S;
    Volume {
        mount: "/data".into(),
        used: (0..=n).map(|i| (at(i), used(i as f64 * BUCKET_S / DAY_S))).collect(),
        total: (0..=n).map(|i| (at(i), 100. * GB)).collect(),
        avail: 9. * GB,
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
fn every_item_leads_to_a_place_with_a_filter_that_place_understands() {
    let item = |kind, target| Item {
        kind,
        severity: Severity::Warning,
        text: String::new(),
        target,
    };
    let times = Target::Times { from_us: 1, to_us: 9 };
    let (_, link) = item(Kind::FailedSignIns, times.clone()).screen();
    assert_eq!(
        link.subject,
        Some(context::Subject::SignIns),
        "the failures themselves, over the day"
    );
    let (tab, _) = item(Kind::MemoryPressure, Target::None).screen();
    assert_eq!(tab, Tab::Processes, "which program holds the memory");
    for (item, query, at_us) in [
        (item(Kind::MemoryKills, times.clone()), KILL_QUERY, Some(9)),
        (item(Kind::Crashes, times.clone()), "cat:crashes", Some(9)),
        (item(Kind::Restart, Target::None), "cat:packages", None),
        (item(Kind::Clock, Target::None), TIME_SERVICES, None),
    ] {
        let (tab, link) = item.screen();
        assert_eq!((tab, link.at_us), (Tab::Logs, at_us));
        assert_eq!(link.subject, Some(context::Subject::LogQuery(query.into())));
        let read = logs::Query::parse(query, 0, &jiff::tz::TimeZone::UTC);
        assert_eq!(read.problems, [], "{query}");
    }
    let (name, user) = ("pipewire.service".to_owned(), true);
    let unit = Target::Unit {
        name: name.clone(),
        user,
    };
    let (tab, link) = item(Kind::FailedUnit, unit).screen();
    assert_eq!(
        (tab, link),
        (Tab::Services, context::Subject::Unit { name, user }.into())
    );
    let (tab, link) = item(Kind::DiskFilling, Target::Mount("/home".into())).screen();
    assert_eq!((tab, link), (Tab::Disk, context::Subject::Mount("/home".into()).into()));
}

#[test]
fn every_kind_has_an_icon_the_app_carries() {
    use gpui::AssetSource;
    for kind in [
        Kind::FailedUnit,
        Kind::Alert,
        Kind::MemoryPressure,
        Kind::MemoryKills,
        Kind::Crashes,
        Kind::FailedSignIns,
        Kind::DiskFilling,
        Kind::Restart,
        Kind::Clock,
    ] {
        let icon = crate::ui::Assets.load(&kind.icon().path());
        assert!(matches!(icon, Ok(Some(_))), "{kind:?} would show an empty space");
    }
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
    assert_eq!(now.items[1].target, Target::Times { from_us: 30, to_us: 30 });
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

#[test]
fn a_steady_rise_is_forecast_in_days() {
    let now = assess(Inputs {
        disks: disks(volume(5., |d| 10. * GB + d * GB)),
        ..quiet()
    });
    assert_eq!(texts(&now), ["/data: full in about 9 days at this rate"]);
    assert_eq!(now.items[0].target, Target::Mount("/data".into()));
    let daily = volume(5., |d| 10. * GB + d.floor() * GB);
    assert!(days(&daily).unwrap().is_some(), "a nightly backup is a trend");
}

#[test]
fn one_big_copy_or_two_are_not_a_rate() {
    let one = volume(5., |d| if d < 2.5 { 10. * GB } else { 30. * GB });
    assert_eq!(days(&one), Ok(None));
    let two = volume(6., |d| 10. * GB + 10. * GB * ((d >= 2.) as u8 + (d >= 4.) as u8) as f64);
    assert_eq!(days(&two), Ok(None));
    let mut gap = volume(10., |d| if d < 5. { 10. * GB } else { 30. * GB });
    gap.used
        .retain(|p| !(NOW - 8. * DAY_S..NOW - 2. * DAY_S).contains(&p.0));
    assert_eq!(days(&gap), Ok(None), "copied while the daemon was off");
}

#[test]
fn cleanups_and_falling_use_are_not_filling() {
    let sawtooth = volume(6., |d| 10. * GB + (d % 1.5) * 5. * GB);
    assert_eq!(days(&sawtooth), Ok(None));
    assert_eq!(days(&volume(5., |d| 30. * GB - d * GB)), Ok(None));
    let stopped = volume(9., |d| 10. * GB + d.min(6.) * GB);
    assert_eq!(days(&stopped), Ok(None), "the last third no longer rises");
}

#[test]
fn a_slow_rise_beyond_two_weeks_is_left_out() {
    assert_eq!(days(&volume(5., |d| 10. * GB + d * 0.1 * GB)), Ok(None));
}

#[test]
fn too_little_history_is_said_rather_than_guessed() {
    let rise = |d: f64| 10. * GB + d * GB;
    assert!(days(&volume(2., rise)).is_err());
    let mut resized = volume(5., rise);
    for p in resized.total.iter_mut().filter(|p| p.0 < NOW - DAY_S) {
        p.1 = 50. * GB;
    }
    assert!(days(&resized).is_err(), "only the time since the resize counts");
    let mut old = volume(5., rise);
    old.total.iter_mut().for_each(|p| p.0 -= DAY_S);
    assert!(days(&old).is_err());
    let now = assess(Inputs {
        disks: disks(volume(2., rise)),
        ..quiet()
    });
    assert_eq!(now.items, []);
    assert_eq!(unread(&now, Subject::Disks), Some("/data: less than 3 days of history"));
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
