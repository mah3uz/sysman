use super::*;
use crate::dismissed::crash_key;

fn quiet() -> Inputs {
    Inputs {
        now: 0.,
        system_units: Ok(Vec::new()),
        user_units: Ok(Vec::new()),
        alerts: Ok(Alerts {
            active: Vec::new(),
            recording: true,
        }),
        pressure: Ok(Vec::new()),
        journal: Ok(JournalRead {
            entries: Vec::new(),
            own_only: false,
            cut: false,
            crash_reports: true,
        }),
        disks: Ok(Disks {
            volumes: vec![],
            zfs: false,
        }),
        restart: Ok(None),
        clock: Ok(Clock {
            ntp: true,
            synced: true,
        }),
        failed_at: Default::default(),
        dismissed: Default::default(),
    }
}

fn fine() -> Now {
    let mut now = assess(quiet());
    now.read_us = logs::now_us();
    now.checked.iter_mut().for_each(|c| c.unread = None);
    now
}

fn failed(name: &str) -> Listed {
    Listed {
        name: name.into(),
        description: String::new(),
        load: "loaded".into(),
        active: "failed".into(),
        sub: "failed".into(),
    }
}

fn with(add: impl FnOnce(&mut Now)) -> Now {
    let mut now = fine();
    add(&mut now);
    now.items.sort_by_key(|i| i.severity);
    now
}

fn item(kind: Kind, severity: Severity, text: &str, target: Target, keys: &[String]) -> Item {
    Item::new(kind, severity, text.into(), target, keys.to_vec())
}

fn key(of: FindingKind, about: &str) -> String {
    format!("{}/{about}", of.key())
}

fn one() -> Now {
    with(|now| {
        let units = Ok(vec![failed("bluetooth.service")]);
        units_items(
            now,
            Subject::SystemUnits,
            units,
            &Default::default(),
            &Default::default(),
        )
    })
}

fn six() -> Now {
    let day = Target::Times {
        from_us: logs::now_us() - 3_600_000_000,
        to_us: logs::now_us() - 60_000_000,
        behind: None,
    };
    with(|now| {
        now.items.push(item(
            Kind::Crashes,
            Severity::Warning,
            "14 crashes in the last 24 hours: gnome-shell, xdg-desktop-por, Isolated Web Co and others",
            day.clone(),
            &["gnome-shell", "xdg-desktop-por", "Isolated Web Co", "made-up"].map(crash_key),
        ));
        now.items.push(item(
            Kind::FailedSignIns,
            Severity::Advisory,
            "3 failed sign-ins with a wrong password in the last 24 hours",
            day,
            &[key(FindingKind::FailedSignIns, "")],
        ));
        let disk = item(
            Kind::DiskFilling,
            Severity::Critical,
            "/mnt/made-up: full in about 2 days at this rate",
            Target::Mount("/mnt/made-up".into()),
            &["disk//mnt/made-up".into()],
        );
        now.items.push(disk.lasting("critical"));
        let restart = item(
            Kind::Restart,
            Severity::Advisory,
            "A restart is needed to finish updating linux-image-6.8.0-51-generic, libc6, dbus and others",
            Target::None,
            &["restart/".into()],
        );
        now.items.push(restart.lasting("linux-image-6.8.0-51-generic"));
        let clock = item(
            Kind::Clock,
            Severity::Warning,
            "The clock is not synchronised",
            Target::None,
            &["clock/".into()],
        );
        now.items.push(clock.lasting("unsynchronised"));
        let unit = "app-flatpak-org.mozilla.Thunderbird-notifications@autostart.service";
        now.items.push(item(
            Kind::FailedUnit,
            Severity::Warning,
            &format!("{unit} (user) has failed"),
            Target::Unit {
                name: unit.into(),
                user: true,
            },
            &[failed_unit_key(unit)],
        ));
    })
}

fn memory() -> Now {
    with(|now| {
        let pressure = item(
            Kind::MemoryPressure,
            Severity::Critical,
            "Memory pressure reached Critical 4m ago",
            Target::None,
            &["memory-pressure/".into()],
        );
        now.items.push(pressure.lasting("critical"));
        now.items.push(item(
            Kind::MemoryKills,
            Severity::Warning,
            "3 programs were killed for lack of memory in the last 24 hours: firefox, cargo",
            Target::Times {
                from_us: logs::now_us() - 3_600_000_000,
                to_us: logs::now_us() - 240_000_000,
                behind: None,
            },
            &["firefox", "cargo"].map(|name| key(FindingKind::OomKill, name)),
        ));
    })
}

fn unread() -> Now {
    let mut inputs = quiet();
    inputs.alerts = Err("sysmand has not recorded any history yet".into());
    inputs.disks = Err("sysmand has not recorded any history yet".into());
    inputs.pressure = Err("sysmand has not recorded any history yet".into());
    if let Ok(journal) = &mut inputs.journal {
        journal.own_only = true;
    }
    assess(inputs)
}

fn unknown() -> Now {
    let mut now = fine();
    let why = "The system bus did not answer";
    now.checked.iter_mut().for_each(|c| c.unread = Some(why.into()));
    now
}

fn dismissed() -> Now {
    let mut now = one();
    now.items.extend(memory().items);
    now.dismissed = six().items;
    now.dismissed
        .retain(|i| matches!(i.kind, Kind::Crashes | Kind::DiskFilling));
    now.items.sort_by_key(|i| i.severity);
    now
}

fn all_dismissed() -> Now {
    let mut now = dismissed();
    now.dismissed.append(&mut now.items);
    now.dismissed.sort_by_key(|i| i.severity);
    now
}

/// `SYSMAN_DEV_NOW=<scene>` shows a made-up reading; `loading` never answers.
pub fn scene() -> Option<Option<fn() -> Now>> {
    let name = std::env::var("SYSMAN_DEV_NOW").ok()?;
    Some(match name.as_str() {
        "fine" => Some(fine),
        "one" => Some(one),
        "six" => Some(six),
        "memory" => Some(memory),
        "dismissed" => Some(dismissed),
        "all-dismissed" => Some(all_dismissed),
        "unread" => Some(unread),
        "unknown" => Some(unknown),
        "loading" => None,
        _ => {
            eprintln!(
                "SYSMAN_DEV_NOW: no scene {name:?}; known are fine, one, six, memory, dismissed, all-dismissed, loading, unread, unknown"
            );
            return None;
        }
    })
}
