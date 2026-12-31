use super::*;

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
    }
}

fn fine() -> Now {
    let mut now = assess(quiet());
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

fn one() -> Now {
    with(|now| units_items(now, Subject::SystemUnits, Ok(vec![failed("bluetooth.service")])))
}

fn six() -> Now {
    let day = Target::Times {
        from_us: logs::now_us() - 3_600_000_000,
        to_us: logs::now_us() - 60_000_000,
        behind: None,
    };
    with(|now| {
        now.item(
            Kind::Crashes,
            Severity::Warning,
            "14 crashes in the last 24 hours: gnome-shell, xdg-desktop-por, Isolated Web Co and others".into(),
            day.clone(),
        );
        now.item(
            Kind::FailedSignIns,
            Severity::Advisory,
            "3 failed sign-ins with a wrong password in the last 24 hours".into(),
            day,
        );
        now.item(
            Kind::DiskFilling,
            Severity::Critical,
            "/mnt/made-up: full in about 2 days at this rate".into(),
            Target::Mount("/mnt/made-up".into()),
        );
        now.item(
            Kind::Restart,
            Severity::Advisory,
            "A restart is needed to finish updating linux-image-6.8.0-51-generic, libc6, dbus and others".into(),
            Target::None,
        );
        now.item(
            Kind::Clock,
            Severity::Warning,
            "The clock is not synchronised".into(),
            Target::None,
        );
        let unit = "app-flatpak-org.mozilla.Thunderbird-notifications@autostart.service";
        now.item(
            Kind::FailedUnit,
            Severity::Warning,
            format!("{unit} (user) has failed"),
            Target::Unit {
                name: unit.into(),
                user: true,
            },
        );
    })
}

fn memory() -> Now {
    with(|now| {
        now.item(
            Kind::MemoryPressure,
            Severity::Critical,
            "Memory pressure reached Critical 4m ago".into(),
            Target::None,
        );
        now.item(
            Kind::MemoryKills,
            Severity::Warning,
            "3 programs were killed for lack of memory in the last 24 hours: firefox, cargo".into(),
            Target::Times {
                from_us: logs::now_us() - 3_600_000_000,
                to_us: logs::now_us() - 240_000_000,
                behind: None,
            },
        );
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

/// `SYSMAN_DEV_NOW=<scene>` shows a made-up reading; `loading` never answers.
pub fn scene() -> Option<Option<fn() -> Now>> {
    let name = std::env::var("SYSMAN_DEV_NOW").ok()?;
    Some(match name.as_str() {
        "fine" => Some(fine),
        "one" => Some(one),
        "six" => Some(six),
        "memory" => Some(memory),
        "unread" => Some(unread),
        "unknown" => Some(unknown),
        "loading" => None,
        _ => {
            eprintln!("SYSMAN_DEV_NOW: no scene {name:?}; known are fine, one, six, memory, loading, unread, unknown");
            return None;
        }
    })
}
