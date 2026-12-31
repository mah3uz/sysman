use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::PathBuf;

use gpui::SharedString;
use gpui_kit_assets::IconName;
use schema::Sample;
use schema::connections::Table;
use schema::listeners::{Listeners, Protocol};
use schema::processes::Process;
use schema::startup::clean;
use schema::storage::StorageMeta;
use serde::Deserialize;

use super::rank::Text;
use crate::data::activity::Subject as Whose;
use crate::data::desktop::Behind;
use crate::data::live::{Live, socket_path};
use crate::data::logs::{Part, open_journal, written};
use crate::data::prefs::Prefs;
use crate::data::units::{self, Unit};
use crate::data::why::unescape;
use crate::data::{connections, net, process};
use crate::screens::dashboard::whole_disk;
use crate::screens::explorer::catalog::CHARTS;
use crate::ui::actions::{Binding, Find, OpenTab};
use crate::ui::context::Subject;
use crate::ui::did;
use crate::ui::settings;
use crate::ui::shell::Tab;
use crate::ui::views::View;

/// In the order equal matches are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// An action of the open screen.
    Here,
    Screen,
    Path,
    Port,
    Pid,
    Action,
    Setting,
    Service,
    Process,
    User,
    Disk,
    Adapter,
    Remote,
    Metric,
    Filter,
    Unit,
    LogSource,
}

/// The most of a kind that is listed, where a machine has hundreds.
pub const FEW: usize = 5;
/// More than any machine's journal usefully names; beyond it typing would slow.
const LOG_SOURCES: usize = 1500;

impl Kind {
    pub fn handful(self) -> bool {
        matches!(self, Self::Port | Self::Pid | Self::Remote | Self::LogSource)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Go {
    Screen(Tab, View),
    Setting(usize),
    /// By its place in `actions::commands`.
    Run(usize),
    Link(Tab, View, Subject),
}

#[derive(Debug, Clone)]
pub struct Entry {
    /// Stays the same from one opening to the next, for what was chosen before.
    pub id: String,
    pub kind: Kind,
    /// The kind in a word, at the end of the row.
    pub word: &'static str,
    pub icon: IconName,
    /// Whose card stands there instead of the icon.
    pub behind: Option<Behind>,
    pub name: SharedString,
    pub detail: SharedString,
    pub keys: SharedString,
    pub go: Go,
    /// The port or PID it is, found by typing it whole.
    pub(super) number: Option<u32>,
    pub(super) text: Text,
    pub(super) beside: Text,
}

impl Entry {
    fn new(kind: Kind, icon: IconName, name: &str, detail: &str, go: Go) -> Self {
        let word = match kind {
            Kind::Screen => "Screen",
            Kind::Here | Kind::Action => "Action",
            Kind::Setting => "Setting",
            Kind::Service => "Service",
            Kind::Process => "Process",
            Kind::User => "User",
            Kind::Disk => "Disk",
            Kind::Adapter => "Adapter",
            Kind::Metric => "Metric",
            Kind::Filter => "Saved filter",
            Kind::Unit => "Unit",
            Kind::Path => "Folder",
            Kind::Port => "Port",
            Kind::Pid => "Process",
            Kind::Remote => "Address",
            Kind::LogSource => "Log source",
        };
        // names come from other programs
        let (name, detail) = (clean(name), clean(detail));
        Self {
            id: format!("{word}:{name}"),
            kind,
            word,
            icon,
            behind: None,
            text: Text::new(&name),
            beside: Text::new(&detail),
            name: name.into(),
            detail: detail.into(),
            keys: SharedString::default(),
            go,
            number: None,
        }
    }

    /// Instead of the detail, which may say where a thing is and not what it is.
    fn found_by(mut self, words: &str) -> Self {
        self.beside = Text::new(words);
        self
    }
}

/// What the app itself knows, there at once.
pub fn own(commands: &[Binding], can: impl Fn(&Binding) -> bool, prefs: &Prefs) -> Vec<Entry> {
    let mut out = screens(commands);
    let runs = commands.iter().enumerate().filter(|(_, c)| can(c));
    let again = |i: usize, c: &Binding| commands[..i].iter().any(|b| b.action.partial_eq(c.action.as_ref()));
    let runs = runs.filter(|(i, c)| tab(c).is_none() && !c.action.as_any().is::<Find>() && !again(*i, c));
    out.extend(runs.map(|(i, c)| {
        let kind = if c.on_screen { Kind::Here } else { Kind::Action };
        Entry {
            keys: c.keys.clone(),
            ..Entry::new(kind, IconName::Play, c.label, "", Go::Run(i))
        }
    }));
    out.extend(settings::places().enumerate().map(|(i, (name, also, page))| {
        Entry::new(
            Kind::Setting,
            IconName::Settings,
            name,
            &format!("Settings, {page}"),
            Go::Setting(i),
        )
        .found_by(&format!("{page} {also}"))
    }));
    out.extend(saved_filters(prefs));
    out
}

fn tab(command: &Binding) -> Option<Tab> {
    command.action.as_any().downcast_ref::<OpenTab>().map(|open| open.0)
}

fn screens(commands: &[Binding]) -> Vec<Entry> {
    let views = Tab::ALL
        .iter()
        .flat_map(|&tab| View::of(tab).iter().map(move |&v| (tab, v)));
    views
        .map(|(tab, view)| {
            let go = Go::Screen(tab, view);
            if view != View::Main {
                let entry = Entry::new(Kind::Screen, tab.icon(), view.label(tab), tab.label(), go);
                return match view {
                    View::Findings => entry.found_by("Ask Insights"),
                    View::Cases => entry.found_by("Ask kept problems notes what helped before"),
                    View::Measure => entry.found_by("Processes time benchmark command how long slow"),
                    View::FreeSpace => entry.found_by("clear cache clean up disk full Trash"),
                    _ => entry,
                };
            }
            let keys = commands
                .iter()
                .find(|c| self::tab(c) == Some(tab))
                .map(|c| c.keys.clone());
            let entry = Entry::new(Kind::Screen, tab.icon(), tab.label(), "", go);
            Entry {
                keys: keys.unwrap_or_default(),
                ..if tab == Tab::Help {
                    entry.found_by("Help")
                } else {
                    entry
                }
            }
        })
        .chain([Entry::new(
            Kind::Screen,
            did::ICON,
            "Activity",
            "Security, what a user, program or service did",
            Go::Link(Tab::Logs, View::Security, Subject::Activity(Whose::Everything)),
        )
        .found_by("timeline history what happened")])
        .collect()
}

fn saved_filters(prefs: &Prefs) -> Vec<Entry> {
    #[derive(Deserialize)]
    struct Filter {
        name: String,
        query: String,
    }
    #[derive(Deserialize)]
    struct Saved {
        filters: Vec<Filter>,
    }
    let saved = prefs.get::<Saved>("logs.saved").map_or(vec![], |s| s.filters);
    saved
        .into_iter()
        .map(|f| {
            let go = Go::Link(Tab::Logs, View::Main, Subject::LogQuery(f.query.clone()));
            Entry::new(Kind::Filter, IconName::ListFilter, &f.name, &f.query, go)
        })
        .collect()
}

/// Read from what the collector last sent, which the app has already.
pub fn hardware(live: &Live) -> Vec<Entry> {
    let mut out = Vec::new();
    if let Some(sample) = &live.latest {
        let info = live.meta.as_ref().and_then(|m| m.modules.get("storage")?.info.clone());
        let drives = info.and_then(|i| serde_json::from_value::<StorageMeta>(i).ok());
        out.extend(disks(sample, drives.as_ref()));
        out.extend(adapters(sample));
    }
    let known: Vec<&str> = live.paths().collect();
    let drawn = CHARTS.iter().filter(|c| c.available(&known));
    out.extend(drawn.map(|c| {
        let go = Go::Link(Tab::Explorer, View::Main, Subject::Series(c.id.into()));
        let group = c.group.title();
        Entry::new(
            Kind::Metric,
            IconName::ChartLine,
            c.title,
            &format!("Explorer, {group}"),
            go,
        )
        .found_by(group)
    }));
    out
}

fn disks(sample: &Sample, drives: Option<&StorageMeta>) -> Vec<Entry> {
    let model = |disk: &str| drives?.devices.get(disk)?.model.clone();
    let whole = sample.disk.iter().flat_map(|d| d.keys()).filter(|d| whole_disk(d));
    let mounts = sample.fs.iter().flat_map(|fs| fs.iter());
    whole
        .map(|disk| {
            let go = Go::Link(Tab::Disk, View::Main, Subject::Device(disk.clone()));
            Entry::new(
                Kind::Disk,
                IconName::HardDrive,
                disk,
                &model(disk).unwrap_or_default(),
                go,
            )
        })
        .chain(mounts.map(|(mount, fs)| {
            let go = Go::Link(Tab::Disk, View::Main, Subject::Mount(mount.clone()));
            Entry::new(
                Kind::Disk,
                IconName::HardDrive,
                mount,
                &format!("Files on {}", fs.device),
                go,
            )
        }))
        .collect()
}

fn adapters(sample: &Sample) -> Vec<Entry> {
    let all = sample.net.iter().flat_map(|n| n.interfaces.iter());
    all.filter(|(name, _)| net::counted(name))
        .map(|(name, i)| {
            let kind = net::Kind::of(name, i.signal_dbm.is_some());
            let words = if kind == net::Kind::Wifi {
                "wifi wireless wlan"
            } else {
                "network card lan"
            };
            let go = Go::Link(Tab::Network, View::Main, Subject::Device(name.clone()));
            Entry::new(Kind::Adapter, IconName::EthernetPort, name, kind.label(), go)
                .found_by(&format!("{} {words}", kind.label()))
        })
        .collect()
}

/// A path as typed, offered to the two screens that take a folder.
pub fn paths(typed: &str, home: Option<PathBuf>) -> Vec<Entry> {
    let folder = match typed.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            home.map(|home| home.join(rest.trim_start_matches('/')))
        }
        Some(_) => None,
        None => typed.starts_with('/').then(|| PathBuf::from(typed)),
    };
    let Some(folder) = folder else {
        return Vec::new();
    };
    let go = |view| Go::Link(Tab::Disk, view, Subject::Folder(folder.clone()));
    let entry = |name: String, view| Entry::new(Kind::Path, IconName::Folder, &name, "Disk", go(view));
    vec![
        entry(format!("Find files in {typed}"), View::Find),
        entry(format!("Show {typed} in Disk Map"), View::DiskMap),
    ]
}

pub fn ports(listeners: &Listeners) -> Vec<Entry> {
    let mut open: BTreeMap<u16, (BTreeSet<&str>, BTreeSet<&str>)> = BTreeMap::new();
    for l in &listeners.listeners {
        let (protocols, programs) = open.entry(l.port).or_default();
        protocols.insert(match l.protocol {
            Protocol::Tcp | Protocol::Tcp6 => "TCP",
            Protocol::Udp | Protocol::Udp6 => "UDP",
        });
        programs.extend(l.holders.iter().map(|h| h.comm.as_str()));
    }
    open.into_iter()
        .map(|(port, (protocols, programs))| {
            let programs = programs.into_iter().collect::<Vec<_>>().join(", ");
            let protocols = protocols.into_iter().collect::<Vec<_>>().join(" and ");
            let by = if programs.is_empty() {
                "a program that could not be read"
            } else {
                &programs
            };
            let go = Go::Link(Tab::Network, View::Connections, Subject::Port(port));
            let detail = format!("Listening, {protocols} · {by}");
            let entry = Entry::new(Kind::Port, IconName::Radio, &format!("Port {port}"), &detail, go);
            Entry {
                number: Some(port.into()),
                ..entry.found_by(&programs)
            }
        })
        .collect()
}

pub fn remotes(table: &Table) -> Vec<Entry> {
    let mut talking: BTreeMap<IpAddr, (usize, BTreeSet<&str>)> = BTreeMap::new();
    for c in &table.connections {
        if c.remote.addr.is_unspecified() || c.remote.port == 0 {
            continue;
        }
        let (n, programs) = talking.entry(c.remote.addr.to_canonical()).or_default();
        *n += 1;
        programs.extend(c.comm.as_deref());
    }
    talking
        .into_iter()
        .map(|(address, (n, programs))| {
            let programs = programs.into_iter().collect::<Vec<_>>().join(", ");
            let count = if n == 1 {
                "1 connection".into()
            } else {
                format!("{n} connections")
            };
            let parts = [count, programs];
            let detail: Vec<&str> = parts.iter().map(String::as_str).filter(|p| !p.is_empty()).collect();
            let go = Go::Link(Tab::Network, View::Connections, Subject::Remote(address));
            Entry::new(
                Kind::Remote,
                IconName::Globe,
                &address.to_string(),
                &detail.join(" · "),
                go,
            )
            .found_by("")
        })
        .collect()
}

/// `units` and `programs` as the journal names them.
pub fn log_sources(units: &[String], programs: &[String]) -> Vec<Entry> {
    // a scope is a session or one launch of an app, and there are thousands
    let units = units.iter().filter(|u| !u.ends_with(".scope")).map(|u| ("unit", u));
    let programs = programs.iter().map(|p| ("app", p));
    units
        .chain(programs)
        .take(LOG_SOURCES)
        .map(|(key, name)| {
            let query = written(false, &Part::Key(key), name);
            let go = Go::Link(Tab::Logs, View::Main, Subject::LogQuery(query));
            let detail = format!("Its lines in Logs, {key}:");
            let mut entry = Entry::new(Kind::LogSource, IconName::FileText, name, &detail, go).found_by("");
            entry.id = format!("log-{key}:{name}");
            entry
        })
        .collect()
}

/// What another program is asked for, each on its own so that a slow one keeps nothing else back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Processes,
    System,
    User,
    Network,
    Journal,
}

impl Source {
    pub const ALL: [Source; 5] = [Self::Processes, Self::System, Self::User, Self::Network, Self::Journal];

    pub fn label(self) -> &'static str {
        match self {
            Self::Processes => "processes and users",
            Self::System => "services",
            Self::User => "your own services",
            Self::Network => "ports and connections",
            Self::Journal => "log sources",
        }
    }

    /// Blocking: call it off the UI thread.
    pub fn read(self) -> Result<Vec<Entry>, String> {
        #[cfg(test)]
        return super::tests::answer(self);
        #[cfg(not(test))]
        self.ask()
    }

    #[cfg_attr(test, allow(dead_code))]
    fn ask(self) -> Result<Vec<Entry>, String> {
        let units = |user| units::list(units::connect(user)?.as_ref(), user).map(|u| self::units(&u));
        match self {
            Self::System => units(false),
            Self::User => units(true),
            Self::Processes => {
                let path = socket_path().ok_or("XDG_RUNTIME_DIR is not set")?;
                let table = process::table(&path).map_err(|e| format!("{e:#}"))?;
                Ok(processes(&table.rows)
                    .into_iter()
                    .chain(pids(&table.rows))
                    .chain(users(&table.rows, owner))
                    .collect())
            }
            Self::Network => {
                let path = socket_path();
                let mut client = connections::Client::default();
                let why = |p| match p {
                    connections::Problem::NoDaemon => "the collector is not running".to_owned(),
                    connections::Problem::TooOld => "the collector is too old".to_owned(),
                    connections::Problem::Failed(e) => e,
                };
                let table = client.table(path.as_deref()).map_err(why)?;
                let listeners = client.listeners(path.as_deref()).map_err(why)?;
                Ok(ports(&listeners).into_iter().chain(remotes(&table)).collect())
            }
            Self::Journal => {
                let mut journal = open_journal().map_err(|e| format!("{e:#}"))?;
                let mut unique = |field| journal.unique(field).map_err(|e| format!("{e:#}"));
                let (mut units, mut programs) = (unique("_SYSTEMD_UNIT")?, unique("_COMM")?);
                units.sort_unstable();
                programs.sort_unstable();
                Ok(log_sources(&units, &programs))
            }
        }
    }
}

pub fn units(units: &[Unit]) -> Vec<Entry> {
    // a device is a unit too, but nobody looks for one here and there are hundreds
    let wanted = units.iter().filter(|u| u.kind != "device");
    wanted
        .map(|u| {
            let kind = if u.kind == "service" { Kind::Service } else { Kind::Unit };
            let state = match u.active.as_str() {
                "active" => u.sub.as_str(),
                "" | "inactive" => "not running",
                other => other,
            };
            let own = u.user.then_some("yours");
            let parts = [
                Some(u.description.as_str()).filter(|d| !d.is_empty() && *d != u.name),
                Some(state),
                own,
            ];
            let detail: Vec<&str> = parts.into_iter().flatten().collect();
            let go = Go::Link(
                Tab::Services,
                View::Main,
                Subject::Unit {
                    name: u.name.clone(),
                    user: u.user,
                },
            );
            let mut entry = Entry::new(kind, IconName::Layers, &unescape(&u.name), &detail.join(" · "), go);
            entry.id = format!("{}:{}", if u.user { "user-unit" } else { "unit" }, u.name);
            entry.behind = Some(Behind::Unit(u.name.clone()));
            entry.word = match u.kind.as_str() {
                "service" => "Service",
                "timer" => "Timer",
                "socket" => "Socket",
                "mount" | "automount" => "Mount",
                "target" => "Target",
                _ => "Unit",
            };
            entry
        })
        .collect()
}

fn count(n: usize) -> String {
    if n == 1 {
        "1 process".into()
    } else {
        format!("{n} processes")
    }
}

pub fn processes(table: &[Process]) -> Vec<Entry> {
    let mut named: BTreeMap<&str, Vec<&Process>> = BTreeMap::new();
    for p in table {
        named.entry(&p.comm).or_default().push(p);
    }
    named
        .into_iter()
        .map(|(comm, all)| {
            let one = (all.len() == 1).then(|| all[0]);
            let what = one.map_or_else(|| count(all.len()), |p| format!("PID {}", p.pid));
            let mut owners: Vec<&str> = all.iter().filter_map(|p| p.user.as_deref()).collect();
            owners.sort_unstable();
            owners.dedup();
            let detail = match owners[..] {
                [] => what,
                [owner] => format!("{what} · {owner}"),
                _ => format!("{what} · {} users", owners.len()),
            };
            let subject = Subject::Process {
                comm: comm.to_owned(),
                instance: one.map(|p| (p.pid, p.start_time)),
            };
            let go = Go::Link(Tab::Processes, View::Main, subject);
            Entry {
                behind: Some(Behind::program(all[0].into())),
                ..Entry::new(Kind::Process, IconName::AppWindow, comm, &detail, go)
            }
        })
        .collect()
}

/// Each process by its number, for who types one.
pub fn pids(table: &[Process]) -> Vec<Entry> {
    table
        .iter()
        .map(|p| {
            let subject = Subject::Process {
                comm: p.comm.clone(),
                instance: Some((p.pid, p.start_time)),
            };
            let go = Go::Link(Tab::Processes, View::Main, subject);
            let name = format!("PID {} · {}", p.pid, p.comm);
            let mut entry = Entry::new(
                Kind::Pid,
                IconName::AppWindow,
                &name,
                p.user.as_deref().unwrap_or_default(),
                go,
            );
            entry.id = format!("pid:{}:{}", p.pid, p.start_time);
            entry.number = Some(p.pid);
            entry.behind = Some(Behind::program(p.into()));
            entry
        })
        .collect()
}

/// `uid_of` a process: its folder's owner, which asks no directory service.
pub fn users(table: &[Process], uid_of: impl Fn(u32) -> Option<u32>) -> Vec<Entry> {
    let mut owned: BTreeMap<&str, Vec<u32>> = BTreeMap::new();
    for p in table {
        if let Some(user) = &p.user {
            owned.entry(user).or_default().push(p.pid);
        }
    }
    owned
        .into_iter()
        .filter_map(|(user, pids)| {
            let uid = pids.iter().find_map(|&pid| uid_of(pid))?;
            let go = Go::Link(Tab::Network, View::Connections, Subject::User(uid));
            let detail = format!("Connections of {}", count(pids.len()));
            let did = Go::Link(Tab::Logs, View::Security, Subject::Activity(Whose::User(uid)));
            Some([
                Entry::new(Kind::User, IconName::User, user, &detail, go),
                Entry {
                    id: format!("did:{user}"),
                    ..Entry::new(Kind::User, did::ICON, user, did::THEIRS, did)
                },
            ])
        })
        .flatten()
        .collect()
}

#[cfg_attr(test, allow(dead_code))]
fn owner(pid: u32) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(format!("/proc/{pid}")).ok().map(|m| m.uid())
}
