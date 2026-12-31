use std::collections::BTreeMap;

use gpui::SharedString;
use gpui_kit_assets::IconName;
use schema::Sample;
use schema::processes::Process;
use schema::startup::clean;
use schema::storage::StorageMeta;
use serde::Deserialize;

use super::rank::Text;
use crate::data::activity::Subject as Whose;
use crate::data::live::{Live, socket_path};
use crate::data::prefs::Prefs;
use crate::data::units::{self, Unit};
use crate::data::why::unescape;
use crate::data::{net, process};
use crate::screens::dashboard::whole_disk;
use crate::screens::explorer::catalog::CHARTS;
use crate::ui::actions::{Binding, Find, OpenTab};
use crate::ui::context::Subject;
use crate::ui::did;
use crate::ui::settings;
use crate::ui::shell::Tab;
use crate::ui::views::View;

/// In the order equal matches are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// An action of the open screen.
    Here,
    Screen,
    Action,
    Setting,
    Service,
    Process,
    User,
    Disk,
    Adapter,
    Metric,
    Filter,
    Unit,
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
    pub name: SharedString,
    pub detail: SharedString,
    pub keys: SharedString,
    pub go: Go,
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
        };
        // names come from other programs
        let (name, detail) = (clean(name), clean(detail));
        Self {
            id: format!("{word}:{name}"),
            kind,
            word,
            icon,
            text: Text::new(&name),
            beside: Text::new(&detail),
            name: name.into(),
            detail: detail.into(),
            keys: SharedString::default(),
            go,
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

/// What another program is asked for, each on its own so that a slow one keeps nothing else back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Processes,
    System,
    User,
}

impl Source {
    pub const ALL: [Source; 3] = [Self::Processes, Self::System, Self::User];

    pub fn label(self) -> &'static str {
        match self {
            Self::Processes => "processes and users",
            Self::System => "services",
            Self::User => "your own services",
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
                    .chain(users(&table.rows, owner))
                    .collect())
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
            Entry::new(
                Kind::Process,
                IconName::AppWindow,
                comm,
                &detail,
                Go::Link(Tab::Processes, View::Main, subject),
            )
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
