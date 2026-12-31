use journal::Entry;
use journal::auth::{AuthEvent, From, Kind, auth_event};
use journal::categories::INDEX_FIELDS;
use journal::reader::{Access, Fields, Filter, Journal, Seek};

use super::subject::Who;
use super::{Ask, Ended, Gather, Lane, LaneKind, Leads, Machine, Mark, Problem, Subject, US, Why, base};
use crate::data::logs::{self, Stop};

const LINES_MOST: u64 = 500_000;
const CHECK_EVERY: u64 = 256;
const FIELD_BYTES: usize = 16 * 1024;
/// systemd's "a unit was started", which is where `run0` leaves its command.
const UNIT_STARTED: &str = "39f53479d3a045ac8e11786248231fbf";

/// What the journal gave: newest first.
#[derive(Default)]
pub(super) struct Read {
    pub entries: Vec<Entry>,
    /// The second its sign-in lines begin.
    pub since: Option<i64>,
    pub limit: Option<Why>,
}

pub(super) fn of_this_computer(from: i64, to: i64, stop: &Stop) -> Read {
    let mut read = read(from, to, stop).unwrap_or_else(|e| Read {
        limit: Some(Why::Unreadable(format!("{e:#}"))),
        ..Read::default()
    });
    if journal::reader::access() == Access::OwnOnly {
        read.limit = Some(Why::OwnJournalOnly);
    }
    read
}

fn read(from: i64, to: i64, stop: &Stop) -> anyhow::Result<Read> {
    let mut j: Journal = logs::open_journal()?;
    j.set_data_threshold(FIELD_BYTES)?;
    j.set_filter(&Filter::default().any([
        ("SYSLOG_FACILITY", "4"),
        ("SYSLOG_FACILITY", "10"),
        ("_SYSTEMD_UNIT", "polkit.service"),
        ("MESSAGE_ID", UNIT_STARTED),
    ]))?;
    j.seek(Seek::Head)?;
    let oldest = j.next(Fields::Only(&[]))?;
    let mut read = Read {
        since: oldest.map(|e| e.t_us as i64 / US),
        ..Read::default()
    };
    let fields: Vec<&str> = INDEX_FIELDS.iter().copied().chain(["SESSION_ID", "__CURSOR"]).collect();
    j.seek(Seek::Realtime((to * US).max(0) as u64))?;
    for n in 0.. {
        if n % CHECK_EVERY == 0 && stop.is_set() {
            break;
        }
        let Some(e) = j.previous(Fields::Only(&fields))? else {
            break;
        };
        if (e.t_us as i64) < from * US {
            break;
        }
        if n == LINES_MOST {
            read.limit = Some(Why::ReadOnlyFrom(e.t_us as i64 / US));
            break;
        }
        // only what says something is kept, which is a small part
        if auth_event(&e).is_some() {
            read.entries.push(e);
        }
    }
    Ok(read)
}

/// Sign-ins, administrator rights, and changes of accounts.
pub(super) fn lanes(machine: &Machine, who: &Who, ask: &Ask) -> Result<[Lane; 3], Problem> {
    let read = (machine.journal)(ask.from, ask.to, ask.stop);
    ask.check()?;
    let mut gathers = [(); 3].map(|()| Gather::new(ask.from, ask.to, &ask.limits, 1));
    for entry in &read.entries {
        let t_us = entry.t_us as i64;
        if t_us < ask.from * US || t_us >= ask.to * US {
            continue;
        }
        let Some(event) = auth_event(entry) else {
            continue;
        };
        // logind says again what the program that let them in said, but it alone names the session
        if event.service == "systemd-logind" && !matches!(who.subject, Subject::Session(_)) {
            continue;
        }
        let lane = lane_of(&event);
        if !is_of(who, lane, &event, entry) {
            continue;
        }
        let ended = match event.kind {
            Kind::Failed | Kind::UserUnknown => Some(Ended::Failed),
            Kind::Refused | Kind::ElevationRefused | Kind::Locked => Some(Ended::Refused),
            _ => None,
        };
        let count = u64::from(event.count.max(1));
        let failed = if ended.is_some() { count } else { 0 };
        gathers[lane].add(t_us, count, failed, || mark(machine, &event, entry, ended, count));
    }
    let kinds = [LaneKind::SignIns, LaneKind::Rights, LaneKind::Accounts];
    let mut i = 0;
    Ok(gathers.map(|gather| {
        let mut lane = gather.lane(kinds[i]);
        i += 1;
        lane.since = read.since;
        lane.limit = read.limit.clone();
        if let Some(since) = read.since.filter(|since| ask.to <= *since) {
            lane.limit = Some(Why::NotKept(since));
        }
        lane
    }))
}

fn lane_of(e: &AuthEvent) -> usize {
    let service = e.service.split('-').next().unwrap_or_default();
    let elevator = matches!(service, "sudo" | "su" | "runuser" | "doas" | "polkit" | "run0");
    match e.kind {
        Kind::Elevated | Kind::ElevationRefused => 1,
        Kind::AccountAdded
        | Kind::AccountChanged
        | Kind::AccountRemoved
        | Kind::GroupChanged
        | Kind::PasswordChanged => 2,
        _ => usize::from(elevator),
    }
}

/// The program a command begins with.
fn first_word(command: &str) -> &str {
    base(command.split_whitespace().next().unwrap_or_default())
}

fn is_of(who: &Who, lane: usize, e: &AuthEvent, entry: &Entry) -> bool {
    let name = who.user.as_deref();
    let by_them = |uid: u32| e.uid == Some(uid) || e.by.as_deref() == name;
    match &who.subject {
        Subject::Everything => true,
        Subject::User(uid) => match lane {
            // a sign-in is of the one signed in, and rights are of the one who asked for them
            0 => e.user.as_deref() == name,
            1 => by_them(*uid),
            _ => by_them(*uid) || e.user.as_deref() == name,
        },
        Subject::Program(program) => {
            let program = base(program);
            e.service == program || e.command.as_deref().is_some_and(|c| first_word(c) == program)
        }
        Subject::Process { pid, .. } => {
            let t = entry.t_us as i64;
            entry.get("_PID") == Some(pid.to_string().as_str()) && t >= who.window.0 && t < who.window.1
        }
        Subject::Unit(unit) => entry.get("_SYSTEMD_UNIT") == Some(unit),
        Subject::Session(id) => {
            entry.get("_AUDIT_SESSION") == Some(id)
                || entry.get("SESSION_ID") == Some(id)
                || entry.get("_SYSTEMD_UNIT") == who.unit.as_deref()
        }
    }
}

fn mark(machine: &Machine, e: &AuthEvent, entry: &Entry, ended: Option<Ended>, count: u64) -> Mark {
    // what was typed as a name may be the password, so only names that are accounts here are shown
    let shown = |name: &str| match e.kind {
        Kind::Failed | Kind::UserUnknown if !(machine.is_user)(name) => "unknown user".to_string(),
        _ => name.to_string(),
    };
    let title = match e.kind {
        Kind::SignedIn => "Signed in".to_string(),
        Kind::SignedOut => "Signed out".into(),
        Kind::Failed => "Failed sign-in".into(),
        Kind::UserUnknown => "Sign-in with an unknown name".into(),
        Kind::Refused => "Sign-in refused".into(),
        Kind::Elevated => match &e.user {
            Some(user) => format!("{} as {user}", e.service),
            None => format!("{} as another user", e.service),
        },
        Kind::ElevationRefused => format!("Refused by {}", e.service),
        Kind::Locked => "Locked for a while".into(),
        Kind::AccountAdded => "Account added".into(),
        Kind::AccountChanged => "Account changed".into(),
        Kind::AccountRemoved => "Account removed".into(),
        Kind::GroupChanged => "Group changed".into(),
        Kind::PasswordChanged => "Password changed".into(),
    };
    let mut parts = Vec::new();
    match e.kind {
        Kind::Elevated | Kind::ElevationRefused => parts.extend(e.by.as_deref().map(shown)),
        _ => parts.extend(e.user.as_deref().map(shown)),
    }
    parts.push(e.service.clone());
    parts.extend(e.method.clone());
    match &e.from {
        Some(From::Address(ip)) => parts.push(format!("from {ip}")),
        Some(From::Host(host)) => parts.push(format!("from {host}")),
        _ => {}
    }
    parts.extend(e.group.as_ref().map(|g| format!("group {g}")));
    parts.extend(e.detail.as_deref().map(journal::redact::line));
    parts.extend(e.command.as_deref().map(journal::redact::line));
    let number = |field: &str| entry.get(field).and_then(|v| v.parse().ok());
    Mark {
        ended,
        count,
        leads: Leads {
            line: entry.get("__CURSOR").map(str::to_owned),
            process: number("_PID").map(|pid| (pid, entry.t_us as i64 / US)),
            unit: entry.get("_SYSTEMD_UNIT").map(str::to_owned),
            ..Leads::default()
        },
        ..Mark::new(entry.t_us as i64, title, parts.join(" · "))
    }
}
