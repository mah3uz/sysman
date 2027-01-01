use std::collections::BTreeMap;
use std::path::PathBuf;

use journal::reader::{Access, Backend};
use schema::activity::{Activity, ActivityState};
use schema::gpu::{Device, Gpu};
use schema::helper::Helper;
use schema::history::{History, Kept};
use sysman_config::Config;

use super::facts::{Desktop, Facts, Join, Read, Set, Systemd};
use crate::data::agent::{Agent, Launch, Missing};
use crate::data::deletion::Problem;
use crate::data::logs;
use crate::data::systemd::Unit;

pub fn named(name: &str) -> Option<fn() -> Facts> {
    match name {
        "all" => Some(all),
        "missing" => Some(missing),
        "off" => Some(off),
        "nolog" => Some(no_log),
        _ => None,
    }
}

pub fn unit(installed: bool, enabled: bool, active: &str) -> Systemd {
    Systemd::Said(Unit {
        installed,
        enabled,
        active: active.into(),
    })
}

pub fn agent(name: &'static str, hosting: Result<Launch, Missing>) -> Agent {
    Agent {
        name,
        program: PathBuf::new(),
        version: None,
        hosting,
    }
}

pub fn set(text: &str) -> Set {
    Config::parse(text).expect("settings").into()
}

pub fn read() -> Read {
    Read {
        session: true,
        set: Ok(set("")),
        log: logs::Status {
            access: Access::Full,
            backend: Some(Backend::Libsystemd),
            no_journal: false,
            crash_reports: true,
            unread_packages: None,
        },
        journal: Join::Command("systemd-journal".into()),
        helper: Join::Command("wheel".into()),
        programs: Ok(Activity {
            state: ActivityState::On,
            command_lines: true,
            ..Default::default()
        }),
        desktop: Desktop::Shows,
        crash_log: Some(18 << 20),
        others: true,
        assistants: vec![agent("Claude", Ok(Launch::nowhere()))],
        nixos: false,
    }
}

pub fn helper(state: &str, works: bool, error: Option<&str>) -> Helper {
    Helper {
        state: state.into(),
        version: None,
        features: ["smart", "rapl", "proc_io", "net"]
            .map(|name| (name.to_owned(), name != "rapl" || works))
            .into(),
        error: error.map(Into::into),
    }
}

pub fn all() -> Facts {
    let sizes = [
        ("points", 214),
        ("minutes", 96),
        ("quarters", 41),
        ("processes", 62),
        ("connections", 9),
        ("events", 1),
    ];
    let kept = |mb: u64| Kept {
        bytes: mb << 20,
        oldest: None,
    };
    Facts {
        connected: true,
        collector: unit(true, true, "active"),
        helper: unit(true, true, "active"),
        helped: Some(helper("running", true, None)),
        gpu: Some(Gpu {
            devices: BTreeMap::from([("0000:01:00.0".into(), Device::default())]),
            ..Default::default()
        }),
        gpu_error: None,
        gpu_awaited: false,
        history: Some(History {
            limit_bytes: 2 << 30,
            limit_set: false,
            used_bytes: 423 << 20,
            disk_free_bytes: 200 << 30,
            reduced: false,
            converting: false,
            kinds: sizes.map(|(kind, mb)| (kind.to_owned(), kept(mb))).into(),
        }),
        on_battery: None,
        read: Some(read()),
    }
}

fn no_log() -> Facts {
    let mut facts = all();
    facts.read.as_mut().expect("read").log.access = Access::OwnOnly;
    facts
}

fn missing() -> Facts {
    let mut facts = no_log();
    facts.helper = unit(true, false, "inactive");
    facts.helped = None;
    facts.gpu = Some(Gpu::default());
    let read = facts.read.as_mut().expect("read");
    read.log.crash_reports = false;
    read.set = Ok(set("[connections]\nenabled = false\n[activity]\nenabled = false\n"));
    read.programs = Ok(Activity::default());
    read.desktop = Desktop::ShowsNone;
    read.others = false;
    read.assistants = Vec::new();
    facts
}

fn off() -> Facts {
    let mut facts = all();
    facts.connected = false;
    facts.collector = unit(true, false, "inactive");
    (facts.helped, facts.gpu, facts.history) = (None, None, None);
    facts.read.as_mut().expect("read").programs = Err(Problem::NotRunning);
    facts
}
