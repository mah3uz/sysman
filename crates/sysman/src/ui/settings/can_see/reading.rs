use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;

use rustix::process::{getgid, getgroups};
use schema::helper::SOCKET;
use sysman_config::Config;

use super::facts::{Desktop, Join, Read, Set, join};
use crate::data::history::db_path;
use crate::data::kept_files::crash_log_bytes;
use crate::data::live::socket_path;
use crate::data::why::bus_within;
use crate::data::{agent, logs, recorded_programs};

const DESKTOP: &str = "org.freedesktop.Notifications";
const BUS_TAKES: Duration = Duration::from_secs(2);
const JOURNAL_GROUP: &str = "systemd-journal";

/// Nothing of it starts a program or asks for a right.
pub fn read() -> Read {
    let user = std::env::var("USER").unwrap_or_default();
    let groups = fs::read_to_string("/etc/group").unwrap_or_default();
    let mut mine: Vec<u32> = getgroups().unwrap_or_default().iter().map(|g| g.as_raw()).collect();
    mine.push(getgid().as_raw());
    let nixos = Path::new("/etc/NIXOS").exists();
    let by_command = !nixos && ["sudo", "usermod"].into_iter().all(installed);
    let join = |group: &str| join(group, &groups, &user, &mine, by_command);
    let socket = socket_path();
    Read {
        session: socket.is_some(),
        set: Config::load(&sysman_config::config_path())
            .map(Set::from)
            .map_err(|e| format!("{e:#}")),
        log: logs::status(),
        journal: join(JOURNAL_GROUP),
        helper: fs::metadata(SOCKET)
            .ok()
            .and_then(|m| group_name(m.gid(), &groups))
            .map_or(Join::Nobody, join),
        programs: recorded_programs::ask(socket.as_deref()),
        desktop: desktop(),
        crash_log: crash_log_bytes(&db_path()),
        others: Path::new("/proc/1/stat").exists(),
        assistants: agent::present(),
        nixos,
    }
}

fn installed(program: &str) -> bool {
    ["/usr/bin", "/usr/sbin", "/bin", "/sbin"]
        .iter()
        .any(|dir| Path::new(dir).join(program).exists())
}

fn group_name(gid: u32, groups: &str) -> Option<&str> {
    groups
        .lines()
        .find(|line| line.split(':').nth(2).and_then(|n| n.parse().ok()) == Some(gid))
        .and_then(|line| line.split(':').next())
        .filter(|name| *name != "root")
}

/// Asks the bus alone, as a question to the desktop's own program could start it.
fn desktop() -> Desktop {
    let Ok(bus) = bus_within(false, BUS_TAKES) else {
        return Desktop::Unknown;
    };
    let ask = |method: &str| {
        let bus_itself = "org.freedesktop.DBus";
        bus.call_method(Some(bus_itself), "/org/freedesktop/DBus", Some(bus_itself), method, &())
            .and_then(|answer| answer.body().deserialize::<Vec<String>>())
    };
    match (ask("ListNames"), ask("ListActivatableNames")) {
        (Ok(now), Ok(startable)) if now.iter().chain(&startable).any(|name| name == DESKTOP) => Desktop::Shows,
        (Ok(_), Ok(_)) => Desktop::ShowsNone,
        _ => Desktop::Unknown,
    }
}
