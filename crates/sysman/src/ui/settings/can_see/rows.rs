use schema::activity::{ActivityMode, ActivityState};

use super::facts::{Desktop, Facts, Join, Set, Systemd};
use crate::charts::format::{bytes, plural};
use crate::data::agent::{Agent, Missing};
use crate::data::assist::Choice;
use crate::data::deletion::{Problem, length};
use crate::data::helper;
use crate::ui::widgets::state::RESTART;

const HOUR: i64 = 3600;
pub const COLLECTOR: &str = "sysmand";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Checking,
    On,
    Ready,
    Partly,
    Off,
    Paused,
    NotInstalled,
    NoPermission,
    NotPossible,
    NotShown,
    NoneFound,
    NotWorking,
    Unknown,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            Self::Checking => "Checking…",
            Self::On => "On",
            Self::Ready => "Ready",
            Self::Partly => "Partly on",
            Self::Off => "Off",
            Self::Paused => "Paused",
            Self::NotInstalled => "Not installed",
            Self::NoPermission => "No permission",
            Self::NotPossible => "Not possible here",
            Self::NotShown => "Not shown",
            Self::NoneFound => "None found",
            Self::NotWorking => "Not working",
            Self::Unknown => "Not known",
        }
    }

    pub fn full(self) -> bool {
        matches!(self, Self::On | Self::Ready)
    }
}

/// Where in Settings something is changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Collector,
    Connections,
    Storage,
    Modules,
    Alerts,
    Helper,
    Assistants,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Say(String),
    /// To copy; sysman never runs it.
    Run(String),
    Open(&'static str, Place),
}

fn say(text: impl Into<String>) -> Step {
    Step::Say(text.into())
}

fn run(command: impl Into<String>) -> Step {
    Step::Run(command.into())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub name: &'static str,
    /// What it is called by those who know such things.
    pub known_as: &'static str,
    pub state: State,
    pub about: String,
    pub missing: Option<String>,
    pub change: Vec<Step>,
}

impl Row {
    fn new(name: &'static str, known_as: &'static str, about: impl Into<String>) -> Self {
        Self {
            name,
            known_as,
            state: State::Unknown,
            about: about.into(),
            missing: None,
            change: Vec::new(),
        }
    }

    fn is(self, state: State) -> Self {
        Self { state, ..self }
    }

    fn lacks(self, state: State, missing: impl Into<String>, change: impl Into<Vec<Step>>) -> Self {
        Self {
            state,
            missing: Some(missing.into()),
            change: change.into(),
            ..self
        }
    }
}

pub fn rows(f: &Facts) -> Vec<Row> {
    vec![
        collector(f),
        helper(f),
        system_log(f),
        crash_reports(f),
        notifications(f),
        programs(f),
        connections(f),
        graphics(f),
        others(f),
        assistant(f.read.as_ref().map(|r| r.assistants.as_slice())),
    ]
}

fn set(f: &Facts) -> Option<&Set> {
    f.read.as_ref()?.set.as_ref().ok()
}

fn collector(f: &Facts) -> Row {
    let every = set(f).map_or("every few seconds".into(), |s| match s.interval {
        1 => "every second".into(),
        n => format!("every {n} seconds"),
    });
    let on_battery = f
        .on_battery
        .map_or(String::new(), |n| format!(" ({n} on battery while sysman is closed)"));
    let about = format!("Reads this computer {every}{on_battery} and writes the history, also while sysman is closed.");
    let row = Row::new("Collector", COLLECTOR, about);
    if f.connected {
        return row.is(State::On);
    }
    let Some(read) = &f.read else {
        return row.is(State::Checking);
    };
    let none = "Nothing is live, nothing new is recorded, and no notifications come.";
    if !read.session {
        let why = "sysman can't look for it, as this session has no folder for running programs (XDG_RUNTIME_DIR).";
        let how = say("Signing in to a desktop, or over the network with systemd, makes one.");
        return row.lacks(State::Unknown, why, [how]);
    }
    let unit = match &f.collector {
        Systemd::Asking => return row.is(State::Checking),
        Systemd::Silent => {
            let how = "There is no systemd for your user here to start it. The program sysmand has to run as you, for \
                       example as one of the programs that your desktop starts when you sign in.";
            return row.lacks(State::Off, none, [say(how)]);
        }
        Systemd::Said(unit) => unit,
    };
    if read.nixos
        && (!unit.installed || !unit.enabled && !matches!(unit.active.as_str(), "active" | "activating" | "failed"))
    {
        let state = if unit.installed {
            State::Off
        } else {
            State::NotInstalled
        };
        return row.lacks(state, none, declared("services.sysman.enable = true;"));
    }
    if !unit.installed {
        let how =
            "It is part of sysman's package and of install.sh. Built from source, it is installed beside the app.";
        return row.lacks(State::NotInstalled, none, [say(how)]);
    }
    match unit.active.as_str() {
        "active" | "activating" => {
            let why = "Its service is running, but gives no answer yet. If that lasts, start it again:";
            row.lacks(State::Unknown, why, [run(RESTART)])
        }
        "failed" => {
            let steps = [
                say("It stopped with an error. Its log says why:"),
                run("journalctl --user -u sysmand -e"),
                say("Then start it again:"),
                run(RESTART),
            ];
            row.lacks(State::Off, none, steps)
        }
        _ if unit.enabled => {
            let steps = [say("To start it now:"), run("systemctl --user start sysmand")];
            row.lacks(State::Off, none, steps)
        }
        _ => {
            let steps = [
                say("To start it, now and each time you sign in:"),
                run("systemctl --user enable --now sysmand"),
            ];
            row.lacks(State::Off, none, steps)
        }
    }
}

fn helper(f: &Facts) -> Row {
    let about = "Reads what only an administrator may read, and changes nothing. It is optional.";
    let row = Row::new("Helper", "sysman-helper", about);
    let none = "Not known without it: the health of drives, the power the processor takes, the network traffic of each \
                program, the disk use, open files, connections and startup programs of other users, and on openSUSE the \
                package history.";
    let module = f.helped.as_ref();
    match module.map(|m| m.state.as_str()) {
        Some("running") => {
            let not: Vec<String> = helper::features(module)
                .into_iter()
                .filter(|(_, works)| !works)
                .map(|(name, _)| name.to_owned())
                .collect();
            if not.is_empty() {
                return row.is(State::On);
            }
            let steps = [say("Its log says why:"), run("journalctl -u sysman-helper -e")];
            return row.lacks(State::Partly, format!("Doesn't work here: {}.", not.join(", ")), steps);
        }
        Some("error") => {
            let why = module.and_then(|m| m.error.clone()).unwrap_or_default();
            if why.to_lowercase().contains("permission denied") {
                let join = f.read.as_ref().map_or(&Join::Nobody, |r| &r.helper);
                return row.lacks(State::NoPermission, none, for_helper(join));
            }
            let steps = [say(format!("It gave no usable answer: {why}. Its log can say more:"))];
            let steps = steps.into_iter().chain([run("journalctl -u sysman-helper -e")]);
            return row.lacks(State::NotWorking, none, steps.collect::<Vec<_>>());
        }
        _ => {}
    }
    if f.connected && set(f).is_some_and(|s| s.off.iter().any(|m| m == "helper")) {
        let steps = [
            say("Reading from it is switched off."),
            Step::Open("Show the switch", Place::Modules),
        ];
        return row.lacks(State::Off, none, steps);
    }
    let unit = match &f.helper {
        Systemd::Asking => return row.is(State::Checking),
        Systemd::Silent if f.connected => {
            let how = "It runs as a service of systemd, which gives no answer here.";
            return row.lacks(State::Off, none, [say(how)]);
        }
        Systemd::Silent => {
            let how = "It runs as a service of systemd, which gives no answer here.";
            return row.lacks(State::Unknown, none, [say(how)]);
        }
        Systemd::Said(unit) => unit,
    };
    let nixos = f.read.as_ref().is_some_and(|r| r.nixos);
    if nixos && !matches!(unit.active.as_str(), "active" | "activating" | "failed") {
        let state = if unit.installed {
            State::Off
        } else {
            State::NotInstalled
        };
        return row.lacks(state, none, declared("services.sysman.helper.enable = true;"));
    }
    if !unit.installed {
        let how = "It is part of sysman's package and of install.sh, and off until it is switched on.";
        return row.lacks(State::NotInstalled, none, [say(how)]);
    }
    match unit.active.as_str() {
        "active" | "activating" if f.connected => row.lacks(
            State::Checking,
            "It is running; the collector looks for it every 10 seconds.",
            [],
        ),
        "active" | "activating" => {
            let why = "It is running. Whether you may read from it shows once the collector runs.";
            row.lacks(State::Unknown, why, [])
        }
        "failed" => {
            let steps = [
                say("It stopped with an error. Its log says why:"),
                run("journalctl -u sysman-helper -e"),
            ];
            row.lacks(State::NotWorking, none, steps)
        }
        _ => {
            let steps = [
                say("Switching it on asks for the password of an administrator."),
                Step::Open("Show the switch", Place::Helper),
            ];
            row.lacks(State::Off, none, steps)
        }
    }
}

fn declared(line: &str) -> [Step; 2] {
    [say("In your NixOS configuration, then rebuild the system:"), run(line)]
}

fn joining(join: &Join) -> Vec<Step> {
    match join {
        Join::Command(group) => vec![
            say(format!("An administrator can add you to the group {group}:")),
            run(format!("sudo usermod -aG {group} $USER")),
            say("It counts after you sign out and in again."),
        ],
        Join::SignIn(group) => vec![say(format!(
            "You are in the group {group} by now. It counts after you sign out and in again."
        ))],
        Join::Ask(group) => vec![say(format!(
            "An administrator has to add you to the group {group}, in the way of this system. It counts after you sign \
             out and in again."
        ))],
        Join::Nobody => vec![],
    }
}

fn for_helper(join: &Join) -> Vec<Step> {
    match join {
        Join::Nobody => vec![say(
            "It runs, but only a member of its group may read from it. Which one that is stands in \
             sysman-helper.service, after Group=.",
        )],
        Join::SignIn(_) => joining(join),
        Join::Command(group) | Join::Ask(group) => {
            let mut steps = vec![say(format!(
                "It runs, but only members of the group {group} may read from it. They can often do everything on a \
                 computer, so this is for its administrator to decide."
            ))];
            steps.extend(joining(join));
            steps
        }
    }
}

fn system_log(f: &Facts) -> Row {
    let about = "What the system and its services write down: starts, errors, crashes and sign-ins. sysman only reads \
                 it.";
    let row = Row::new("System log", "journal", about);
    let Some(read) = &f.read else {
        return row.is(State::Checking);
    };
    let none = "Logs stays empty, and Ask, Security and Boot can't say what happened.";
    if read.log.no_journal {
        let how = "sysman reads the journal of systemd, and there is none on this system.";
        return row.lacks(State::NoneFound, none, [say(how)]);
    }
    if read.log.backend.is_none() {
        let how = "It takes the library libsystemd or the program journalctl, and neither was found. Both are part of \
                   systemd.";
        return row.lacks(State::NotPossible, none, [say(how)]);
    }
    if f.own_only() {
        let why = "You see only what your own programs wrote. How the computer went off, failed sign-ins and errors of \
                   services are missing.";
        return row.lacks(State::NoPermission, why, joining(&read.journal));
    }
    row.is(State::On)
}

fn crash_reports(f: &Facts) -> Row {
    let about = "Which program crashed, when and where in it. The system keeps them, not sysman.";
    let row = Row::new("Crash reports", "systemd-coredump", about);
    let Some(read) = &f.read else {
        return row.is(State::Checking);
    };
    let none = "sysman doesn't notice when a program crashes.";
    if !read.log.crash_reports {
        let how = "This system doesn't keep them where sysman reads them. The program systemd-coredump does; some \
                   systems have another one in its place.";
        return row.lacks(State::Off, none, [say(how)]);
    }
    if read.log.no_journal || read.log.backend.is_none() {
        return row.lacks(
            State::Unknown,
            "They are read from the system log, which can't be read.",
            [],
        );
    }
    if f.own_only() {
        let why = "Only crashes of your own programs are seen, until you may read the system log.";
        return row.lacks(State::Partly, why, []);
    }
    row.is(State::On)
}

pub const UNREAD: &str = "The settings file can't be read, so sysman can't tell.";

fn unread(row: Row) -> Row {
    let steps = [Step::Open("Show what is wrong", Place::Collector)];
    row.lacks(State::Unknown, UNREAD, steps)
}

fn notifications(f: &Facts) -> Row {
    let about = "Tell you, with sysman closed too, when a disk fills up, a drive fails or a program crashes.";
    let row = Row::new("Notifications", "alerts", about);
    let Some(read) = &f.read else {
        return row.is(State::Checking);
    };
    let Ok(set) = &read.set else {
        return unread(row);
    };
    if !set.alerts {
        let steps = [Step::Open("Show the switch", Place::Alerts)];
        return row.lacks(State::Off, "Nothing tells you while you don't look.", steps);
    }
    if !f.connected {
        return row.lacks(State::Off, "The collector sends them, and it isn't running.", []);
    }
    match read.desktop {
        Desktop::Shows => row.is(State::On),
        Desktop::ShowsNone => {
            let how = "Nothing on this desktop shows notifications. Many desktops have it built in; others need a \
                       program for it.";
            row.lacks(
                State::NotShown,
                "sysman sends them, but you would not see them.",
                [say(how)],
            )
        }
        Desktop::Unknown => {
            let steps = [Step::Open("Send a test there", Place::Alerts)];
            row.lacks(
                State::Unknown,
                "sysman can't tell whether your desktop shows them.",
                steps,
            )
        }
    }
}

const STOPPED: &str = "Nothing is recorded while the collector isn't running.";
const FULL: &str = "The disk is nearly full, so this isn't recorded just now. It goes on by itself once there is room.";

fn reduced(f: &Facts) -> bool {
    f.history.as_ref().is_some_and(|h| h.reduced)
}

fn programs(f: &Facts) -> Row {
    let about = "Every program that starts, also a very short one: who started it, when, and how it ended.";
    let row = Row::new("Program history", "exec events", about);
    let Some(read) = &f.read else {
        return row.is(State::Checking);
    };
    let switch = || Step::Open("Show the switch", Place::Collector);
    let gone = "Programs too short to be seen in Processes leave no trace.";
    let of = match &read.programs {
        Ok(of) if f.connected => of,
        Err(Problem::TooOld) if f.connected => {
            let how = "The collector that runs is of an older version. Start it again:";
            return row.lacks(State::Unknown, how, [run(RESTART)]);
        }
        Err(_) if f.connected => {
            return row.lacks(State::Unknown, "The collector didn't say how it is going.", []);
        }
        _ => {
            return match &read.set {
                Err(_) => unread(row),
                Ok(set) if !set.activity.enabled => row.lacks(State::Off, gone, [switch()]),
                Ok(_) => row.lacks(State::Off, STOPPED, []),
            };
        }
    };
    let because = || of.reason.as_ref().map(|why| say(format!("The collector says: {why}.")));
    match of.state {
        ActivityState::On if of.mode == Some(ActivityMode::Counts) => {
            let why = "So many programs start just now that only their number is recorded.";
            row.lacks(State::Partly, why, [])
        }
        ActivityState::On => row.is(State::On),
        ActivityState::Off => row.lacks(State::Off, gone, [switch()]),
        ActivityState::Starting => row.is(State::Checking),
        ActivityState::Paused => row.lacks(State::Paused, FULL, []),
        ActivityState::Unsupported => row.lacks(State::NotPossible, gone, because().into_iter().collect::<Vec<_>>()),
        ActivityState::Failed => row.lacks(State::NotWorking, gone, because().into_iter().collect::<Vec<_>>()),
    }
}

fn connections(f: &Facts) -> Row {
    let about = "Which addresses each program was connected to, when, and how much went over. Never what it was.";
    let row = Row::new("Connection history", "TCP and UDP", about);
    let Some(read) = &f.read else {
        return row.is(State::Checking);
    };
    let Ok(set) = &read.set else {
        return unread(row);
    };
    if !set.connections.enabled {
        let steps = [Step::Open("Show the switch", Place::Connections)];
        let gone = "Only connections that are open now are known.";
        row.lacks(State::Off, gone, steps)
    } else if !f.connected {
        row.lacks(State::Off, STOPPED, [])
    } else if reduced(f) {
        row.lacks(State::Paused, FULL, [])
    } else {
        row.is(State::On)
    }
}

fn graphics(f: &Facts) -> Row {
    let about = "How busy and how warm it is, and which programs use it.";
    let row = Row::new("Graphics card", "GPU", about);
    let denied = |why: &str| why.to_lowercase().contains("permission");
    let refused = |row: Row| {
        let how = "Some systems let only members of a group use it, often video or render. An administrator can add \
                   you; it counts after you sign out and in again.";
        row.lacks(
            State::NoPermission,
            "Its load, memory and temperature are missing.",
            [say(how)],
        )
    };
    if !f.connected {
        return row.lacks(State::Unknown, "The collector reads it, and it isn't running.", []);
    }
    if set(f).is_some_and(|s| s.off.iter().any(|m| m == "gpu")) {
        let steps = [Step::Open("Show the switch", Place::Modules)];
        return row.lacks(State::Off, "Nothing is read of it.", steps);
    }
    let Some(gpu) = &f.gpu else {
        return match &f.gpu_error {
            Some(why) if denied(why) => refused(row),
            Some(why) => row.lacks(State::NotWorking, format!("It could not be read: {why}."), []),
            None if f.gpu_awaited => row.is(State::Checking),
            None => row.lacks(State::Unknown, "The collector says nothing about it.", []),
        };
    };
    if gpu.devices.is_empty() {
        return row.lacks(
            State::NoneFound,
            "The system shows none, as in many virtual machines.",
            [],
        );
    }
    let Some(why) = gpu.backend_errors.values().next() else {
        return row.is(State::On);
    };
    if denied(why) {
        return refused(row);
    }
    let state = if gpu.backend_errors.len() < gpu.devices.len() {
        State::Partly
    } else {
        State::NotWorking
    };
    row.lacks(state, format!("Not all of it could be read: {why}."), [])
}

fn others(f: &Facts) -> Row {
    let about = "The programs of other users and of the system: their names, processor and memory use.";
    let row = Row::new("Other users’ programs", "/proc", about);
    match f.read.as_ref().map(|r| r.others) {
        None => row.is(State::Checking),
        Some(true) => row.is(State::On),
        Some(false) => {
            let how = "This system hides them from everybody but an administrator (hidepid, where /proc is mounted). \
                       That is a choice of whoever set it up, and sysman works with it.";
            row.lacks(State::NoPermission, "You see only your own programs.", [say(how)])
        }
    }
}

const ADD: Step = Step::Open("Show the assistants", Place::Assistants);

fn assistant(found: Option<&[Agent]>) -> Row {
    let about = "A program of another maker that Ask can hand a question to. It is optional, and starts only when you \
                 press Send.";
    let mut row = Row::new("Assistant in Ask", "", about);
    let Some(found) = found else {
        return row.is(State::Checking);
    };
    if let Some(ready) = found.iter().find(|a| a.hosting.is_ok()) {
        row.known_as = ready.name;
        return row.is(State::Ready);
    }
    let unasked = |a: &&Agent| a.hosting == Err(Missing::Unasked);
    let Some(first) = found.iter().find(unasked).or(found.first()) else {
        let without = "Ask still answers from what sysman finds itself.";
        return row.lacks(State::NotInstalled, without, [ADD]);
    };
    row.known_as = first.name;
    let state = match &first.hosting {
        Err(Missing::Unasked) => State::Unknown,
        _ => State::NotPossible,
    };
    let choice = Choice::of(first.clone());
    let problem = choice.problem().map(|p| (p.title.clone(), p.text.clone()));
    let (title, text) = problem.unwrap_or_default();
    row.lacks(state, format!("{title}."), [say(text), ADD])
}

#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub name: &'static str,
    pub what: String,
    /// `None` where it is not known, which is not nothing.
    pub bytes: Option<u64>,
    pub change: Place,
}

impl Kept {
    pub fn size(&self) -> String {
        self.bytes.map_or("Not known".into(), |n| bytes(n as f64))
    }
}

fn days(n: u32) -> String {
    match n {
        n if n >= 730 && n.is_multiple_of(365) => plural(n as usize / 365, "year", "years"),
        n => plural(n as usize, "day", "days"),
    }
}

/// `None` until the settings were read, and where they can't be: times that are not known are not made up.
pub fn kept(f: &Facts) -> Option<Vec<Kept>> {
    let read = f.read.as_ref()?;
    let set = read.set.as_ref().ok()?;
    let (r, a, c) = (&set.retention, &set.activity, &set.connections);
    let size = |kinds: &[&str]| {
        let kinds = kinds
            .iter()
            .map(|kind| Some(f.history.as_ref()?.kinds.get(*kind)?.bytes));
        kinds.sum::<Option<u64>>()
    };
    let started = if a.enabled {
        let lines = if a.command_lines {
            "with its command line but without passwords that sysman recognises"
        } else {
            "without its command line"
        };
        format!(
            "Each start for {}, {lines}, and how often each started for {}.",
            length(i64::from(a.raw_hours) * HOUR),
            days(a.days),
        )
    } else {
        "New starts aren't recorded.".into()
    };
    let connected = if c.enabled {
        format!(
            "Program, address, time and amount for {}, in at most {} MB.",
            days(c.days),
            c.max_mb
        )
    } else {
        "New ones aren't recorded. What was recorded before goes with time.".into()
    };
    let all = [
        Kept {
            name: "Readings",
            what: format!(
                "Processor, memory, temperatures, disks and network. Each reading for {}, an average of each minute \
                 for {}, and of each quarter of an hour for {}.",
                length(i64::from(r.raw_hours) * HOUR),
                days(r.rollup_1m_days),
                days(r.rollup_15m_days),
            ),
            bytes: size(&["points", "minutes", "quarters"]),
            change: Place::Storage,
        },
        Kept {
            name: "Programs",
            what: format!("What each program used, for {}. {started}", days(r.proc_rollup_days)),
            bytes: size(&["processes"]),
            change: Place::Collector,
        },
        Kept {
            name: "Connections",
            what: connected,
            bytes: size(&["connections"]),
            change: Place::Connections,
        },
        Kept {
            name: "Events",
            what: format!("Crashes, alerts, updates and restarts, for {}.", days(r.events_days)),
            bytes: size(&["events"]),
            change: Place::Storage,
        },
        Kept {
            name: "Crash log",
            what: format!(
                "The last readings before a crash or power cut, about {} of them. Its size is fixed.",
                days(r.log_days)
            ),
            bytes: read.crash_log,
            change: Place::Storage,
        },
    ];
    Some(all.into())
}

pub const OWN: &str = "Marks, bookmarks, what you chose last in the search and how you set up sysman are kept too, in \
                       small files, until you change or remove them.";

pub const NOT_KEPT: [&str; 3] = [
    "What goes over a connection. Only how much it was.",
    "What is in your files, what you type and what is on your screen.",
    "Talks with an assistant. They are gone once sysman is closed; the assistant itself can keep them.",
];

pub const STAYS: &str = "All of this is on this computer only. sysman sends none of it anywhere by itself. The histories of \
                         programs and connections are on unless you switch them off; Change leads to their switches.";

/// What is promised of an assistant here must be what Ask says before the first message.
pub const TO_ASSISTANT: &str = "Nothing goes to an assistant before you have seen it and pressed Send. From then on it \
                                also reads on this computer by itself, such as log lines and settings, and what it \
                                reads goes to its maker. Ask says so before you start.";
