use std::net::IpAddr;
use std::path::PathBuf;

use jiff::tz::TimeZone;

use crate::data::activity;
use crate::data::logs::{Moment, Part, time, written};
use crate::data::open_files::start_time;
use crate::request::Text;
use crate::ui::shell::Tab;
use crate::ui::views::View;
use crate::ui::widgets::range::Period;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Link {
    /// Unix seconds.
    pub range: Option<(i64, i64)>,
    pub at_us: Option<u64>,
    pub subject: Option<Subject>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Subject {
    Process {
        comm: String,
        instance: Option<(u32, u64)>,
    },
    Unit {
        name: String,
        user: bool,
    },
    User(u32),
    Mount(String),
    /// For Disk: where to find something, or what to show in the map.
    Folder(PathBuf),
    Device(String),
    Series(String),
    LogQuery(String),
    Remote(IpAddr),
    Port(u16),
    /// The ports that other devices can reach.
    Listening,
    /// What was recorded of the network over a time.
    Talked {
        who: Talked,
        over: Period,
    },
    /// A process as a log entry names it: by its pid, without its start time.
    Logged {
        comm: String,
        pid: u32,
    },
    /// The sign-ins that failed in the last 24 hours.
    SignIns,
    /// A service or timer that failed.
    Failed {
        name: String,
        user: bool,
    },
    /// A log entry, as its writer put it.
    Entry {
        message: Text,
        source: Text,
        unit: Option<(String, bool)>,
        pid: Option<u32>,
    },
    /// An alert or event, as it was summed up.
    Event(Text),
    /// A connection that has not been made.
    Connection {
        comm: String,
        instance: Option<(u32, u64)>,
        remote: String,
    },
    /// The account and key changes around the link's time.
    Accounts,
    /// What was recorded of one of these, on one time axis.
    Activity(activity::Subject),
    /// For Ask: the whole of it, or a question in the user's words.
    Computer,
    Question(String),
    /// What a command printed, asked about as it is.
    Output(String),
    /// One that is kept, by its id.
    Case(String),
}

/// Whose part of the recorded connections is meant.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Talked {
    /// With its `conn_history::app_id`, as two users may run one of the same name.
    Program {
        name: String,
        app: u64,
    },
    /// Of the network the other side is in.
    Owner(String),
    Address(IpAddr),
    Anyone,
}

impl Link {
    pub fn at(at_us: u64) -> Self {
        Self {
            at_us: Some(at_us),
            ..Self::default()
        }
    }

    pub fn about(subject: Subject, at_us: u64) -> Self {
        Self {
            at_us: Some(at_us),
            subject: Some(subject),
            ..Self::default()
        }
    }
}

impl From<Subject> for Link {
    fn from(subject: Subject) -> Self {
        Self {
            subject: Some(subject),
            ..Self::default()
        }
    }
}

/// What a short span is widened by on each side, so that the lines around it show.
const AROUND_S: i64 = 60;

/// Explorer's window, or its pinned time, in Logs.
pub fn window_logs((from, to): (i64, i64), pinned: Option<i64>, pid: Option<i64>, tz: &TimeZone) -> (Tab, Link) {
    let at_us = pinned.map(|t| t.max(0) as u64 * 1_000_000);
    let mut query = Vec::new();
    // times in the query would give way to the moment, so a pinned one goes alone
    if at_us.is_none() {
        let short = if to - from < 2 * AROUND_S { AROUND_S } else { 0 };
        let bound = |s: i64| time::write(&Moment::at(s.max(0) as u64 * 1_000_000), tz);
        query.push(format!("since:{} until:{}", bound(from - short), bound(to + short)));
    }
    query.extend(pid.map(|pid| format!("pid:{pid}")));
    let subject = (!query.is_empty()).then(|| Subject::LogQuery(query.join(" ")));
    let link = Link {
        at_us,
        subject,
        ..Link::default()
    };
    (Tab::Logs, link)
}

pub fn still_running((pid, started): (u32, u64)) -> bool {
    // the boot time the start is counted from can move by a second
    start_time(pid).is_some_and(|now| now.abs_diff(started) <= 1)
}

/// A running program opens live, one that has ended in what Explorer recorded of it.
pub fn process(comm: &str, instance: Option<(u32, u64)>, running: bool) -> (Tab, Link) {
    let tab = if running { Tab::Processes } else { Tab::Explorer };
    let comm = comm.to_owned();
    (tab, Subject::Process { comm, instance }.into())
}

/// The process that wrote a log entry; `started` is when the one that has its pid now did.
pub fn logged_process(comm: &str, pid: u32, t_us: u64, started: Option<u64>) -> (Tab, Link) {
    // a pid is given again only after its holder ends, so one that started before the entry wrote it
    if let Some(started) = started.filter(|s| s.saturating_mul(1_000_000) <= t_us) {
        return process(comm, Some((pid, started)), true);
    }
    let comm = comm.to_owned();
    (Tab::Explorer, Link::about(Subject::Logged { comm, pid }, t_us))
}

pub fn processes_at(t_us: u64) -> (Tab, Link) {
    (Tab::Processes, Link::at(t_us))
}

pub fn logged_unit(name: &str, user: bool, t_us: u64) -> (Tab, Link) {
    let name = name.to_owned();
    (Tab::Services, Link::about(Subject::Unit { name, user }, t_us))
}

pub fn logged_user(name: &str, t_us: u64) -> (Tab, Link) {
    let query = written(false, &Part::Key("user"), name);
    (Tab::Logs, Link::about(Subject::LogQuery(query), t_us))
}

/// What the kernel says of one drive, under each of the names it uses for it.
pub fn drive_logs(disk: &str) -> (Tab, Link) {
    let namespace = disk.strip_prefix("nvme").and_then(|rest| rest.split_once('n'));
    let names = match namespace {
        Some((controller, n)) => format!("nvme{controller}(n{n}(p\\d+)?)?"),
        None if disk.starts_with("mmcblk") => format!("{disk}(p\\d+)?"),
        None if disk.starts_with("sd") => format!("{disk}\\d*"),
        None => disk.to_owned(),
    };
    let query = format!("unit:kernel /\\b{names}\\b/");
    (Tab::Logs, Subject::LogQuery(query).into())
}

pub fn find_in(folder: PathBuf) -> (Tab, View, Link) {
    (Tab::Disk, View::Find, Subject::Folder(folder).into())
}

pub fn on_the_map(folder: PathBuf) -> (Tab, View, Link) {
    (Tab::Disk, View::DiskMap, Subject::Folder(folder).into())
}

pub fn free_space(at: Option<PathBuf>) -> (Tab, View, Link) {
    let link = at.map_or_else(Link::default, |at| Subject::Folder(at).into());
    (Tab::Disk, View::FreeSpace, link)
}

pub fn app_connections(comm: &str, instance: (u32, u64)) -> (Tab, Link) {
    let comm = comm.to_owned();
    let instance = Some(instance);
    (Tab::Network, Subject::Process { comm, instance }.into())
}

pub fn talked(who: Talked, over: Period) -> (Tab, View, Link) {
    let range = match over {
        Period::Exact(from, to) => Some((from, to)),
        Period::Last(_) => None,
    };
    let subject = Some(Subject::Talked { who, over });
    let link = Link {
        range,
        subject,
        ..Link::default()
    };
    (Tab::Network, View::Connections, link)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::events::{Alert, Event, Kind};
    use crate::data::insights::Severity;
    use crate::data::logs::Query;
    use crate::data::now::{Item, Kind as NowKind, Target};
    use crate::ui::events::EventPlace as _;
    use crate::ui::now::ItemPlace as _;

    const AT: i64 = 1_790_000_000;
    const US: u64 = AT as u64 * 1_000_000;

    fn query(text: &str) -> Option<Subject> {
        Some(Subject::LogQuery(text.into()))
    }

    fn named(instance: Option<(u32, u64)>) -> Option<Subject> {
        let comm = "firefox".into();
        Some(Subject::Process { comm, instance })
    }

    fn event(rule: Option<&str>) -> (Tab, Link) {
        let alert = rule.map(|rule| Alert {
            entity: String::new(),
            rule: rule.into(),
            active: false,
        });
        let kind = if alert.is_some() { Kind::Alert } else { Kind::Suspend };
        let summary = "".into();
        Event {
            t: AT,
            kind,
            summary,
            alert,
            port: None,
            behind: None,
        }
        .screen()
    }

    type Row = (&'static str, (Tab, Link), Tab, Option<u64>, Option<Subject>);

    #[test]
    fn every_link_leads_where_it_says_with_its_time_and_subject() {
        let tz = TimeZone::UTC;
        let series = |id: &str| Some(Subject::Series(id.into()));
        let logged = Some(Subject::Logged {
            comm: "firefox".into(),
            pid: 7,
        });
        let unit = Some(Subject::Unit {
            name: "cups.service".into(),
            user: false,
        });
        let sign_ins = Item {
            kind: NowKind::FailedSignIns,
            severity: Severity::Advisory,
            text: String::new(),
            target: Target::Times {
                from_us: 1,
                to_us: US,
                behind: None,
            },
            keys: Vec::new(),
            state: None,
        };
        let table: Vec<Row> = vec![
            (
                "Explorer's pinned time",
                window_logs((AT - 900, AT), Some(AT - 60), Some(7), &tz),
                Tab::Logs,
                Some(US - 60_000_000),
                query("pid:7"),
            ),
            (
                "Explorer's window",
                window_logs((AT - 900, AT), None, None, &tz),
                Tab::Logs,
                None,
                query("since:2026-09-21T13:58:20 until:2026-09-21T14:13:20"),
            ),
            (
                "a running program",
                process("firefox", Some((7, 100)), true),
                Tab::Processes,
                None,
                named(Some((7, 100))),
            ),
            (
                "an ended program",
                process("firefox", Some((7, 100)), false),
                Tab::Explorer,
                None,
                named(Some((7, 100))),
            ),
            (
                "an entry's live process",
                logged_process("firefox", 7, US, Some(100)),
                Tab::Processes,
                None,
                named(Some((7, 100))),
            ),
            (
                "an entry's ended process",
                logged_process("firefox", 7, US, None),
                Tab::Explorer,
                Some(US),
                logged.clone(),
            ),
            (
                "the processes at an entry's time",
                processes_at(US),
                Tab::Processes,
                Some(US),
                None,
            ),
            (
                "an entry's unit",
                logged_unit("cups.service", false, US),
                Tab::Services,
                Some(US),
                unit,
            ),
            (
                "an entry's user",
                logged_user("alex", US),
                Tab::Logs,
                Some(US),
                query("user:alex"),
            ),
            (
                "a drive's health",
                drive_logs("sda"),
                Tab::Logs,
                None,
                query(r"unit:kernel /\bsda\d*\b/"),
            ),
            (
                "an app's traffic",
                app_connections("firefox", (7, 100)),
                Tab::Network,
                None,
                named(Some((7, 100))),
            ),
            (
                "a memory alert",
                event(Some("memory")),
                Tab::Explorer,
                Some(US),
                series("memory_used"),
            ),
            (
                "a temperature alert",
                event(Some("drive_temp")),
                Tab::Explorer,
                Some(US),
                series("storage_temps"),
            ),
            ("a full disk", event(Some("disk_space")), Tab::Explorer, Some(US), None),
            (
                "a custom alert",
                event(Some("custom.hot")),
                Tab::Explorer,
                Some(US),
                None,
            ),
            (
                "a failing drive",
                event(Some("drive_health")),
                Tab::Logs,
                Some(US),
                None,
            ),
            ("a recent event", event(None), Tab::Logs, Some(US), None),
            (
                "failed sign-ins",
                sign_ins.screen(),
                Tab::Logs,
                None,
                Some(Subject::SignIns),
            ),
        ];
        for (what, (tab, link), to, at_us, subject) in table {
            assert_eq!((tab, link.at_us, &link.subject), (to, at_us, &subject), "{what}");
            assert_eq!(link.range, None, "{what} must not move the other screens' range");
            if let Some(Subject::LogQuery(text)) = &link.subject {
                assert_eq!(Query::parse(text, US, &tz).problems, [], "{what}: Logs reads it");
            }
        }
    }

    #[test]
    fn a_pid_given_again_since_the_entry_is_not_taken_for_its_writer() {
        let (tab, link) = logged_process("firefox", 7, US, Some(AT as u64 + 5));
        assert_eq!(tab, Tab::Explorer);
        let comm = "firefox".into();
        assert_eq!(link.subject, Some(Subject::Logged { comm, pid: 7 }));
    }

    #[test]
    fn a_short_window_is_widened_so_the_lines_around_it_show() {
        let (_, link) = window_logs((AT, AT + 10), None, None, &TimeZone::UTC);
        assert_eq!(
            link.subject,
            query("since:2026-09-21T14:12:20 until:2026-09-21T14:14:30")
        );
    }

    #[test]
    fn a_drive_is_found_by_the_names_the_kernel_gives_it() {
        for (disk, names) in [
            ("nvme0n1", r"nvme0(n1(p\d+)?)?"),
            ("mmcblk0", r"mmcblk0(p\d+)?"),
            ("dm-0", "dm-0"),
        ] {
            let (_, link) = drive_logs(disk);
            assert_eq!(link.subject, query(&format!(r"unit:kernel /\b{names}\b/")));
        }
    }
}
