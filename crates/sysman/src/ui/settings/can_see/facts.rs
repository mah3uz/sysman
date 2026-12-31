use journal::reader::Access;
use schema::activity::Activity;
use schema::gpu::Gpu;
use schema::helper::Helper;
use schema::history::History;
use sysman_config::{Config, Connections, Retention};

use crate::data::agent::Agent;
use crate::data::deletion::Problem;
use crate::data::live::{Conn, Live};
use crate::data::logs;
use crate::data::systemd::Unit;
use crate::ui::settings::Toggle;

#[derive(Debug, Clone, PartialEq)]
pub enum Systemd {
    Asking,
    /// Not there, or without a session for this user.
    Silent,
    Said(Unit),
}

impl Systemd {
    pub(super) fn of(toggle: &Toggle) -> Self {
        match (&toggle.unit, &toggle.error) {
            // where nobody answers, `is-active` prints nothing at all
            (Some(unit), _) if unit.active.is_empty() => Self::Silent,
            (Some(unit), _) => Self::Said(unit.clone()),
            (None, Some(_)) => Self::Silent,
            (None, None) => Self::Asking,
        }
    }
}

/// How this user gets into a group that may read something.
#[derive(Debug, Clone, PartialEq)]
pub enum Join {
    Command(String),
    /// A member since after this session began.
    SignIn(String),
    /// `usermod` is not the way here, or is not there.
    Ask(String),
    /// Nobody but root, or it is not known who.
    Nobody,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Desktop {
    Shows,
    ShowsNone,
    Unknown,
}

/// The part of the collector's settings that this page speaks of.
#[derive(Debug, Clone)]
pub struct Set {
    pub interval: u64,
    pub retention: Retention,
    pub alerts: bool,
    pub activity: sysman_config::Activity,
    pub connections: Connections,
    /// Modules that are switched off.
    pub off: Vec<String>,
}

impl From<Config> for Set {
    fn from(c: Config) -> Self {
        let off = c.modules.into_iter().filter(|(_, m)| !m.enabled).map(|(name, _)| name);
        Self {
            interval: c.general.interval,
            retention: c.retention,
            alerts: c.alerts.enabled,
            activity: c.activity,
            connections: c.connections,
            off: off.collect(),
        }
    }
}

/// What has to be read from this computer for the page.
#[derive(Debug, Clone)]
pub struct Read {
    /// Whether this session has a folder for the sockets of running programs.
    pub session: bool,
    pub set: Result<Set, String>,
    pub log: logs::Status,
    pub journal: Join,
    pub helper: Join,
    pub programs: Result<Activity, Problem>,
    pub desktop: Desktop,
    pub crash_log: Option<u64>,
    /// Whether the system shows this user the processes of others.
    pub others: bool,
    pub assistants: Vec<Agent>,
}

pub(super) fn join(group: &str, groups: &str, user: &str, mine: &[u32], by_command: bool) -> Join {
    let line = groups.lines().find(|line| line.split(':').next() == Some(group));
    let Some(line) = line else {
        // systems whose own groups are elsewhere refuse `usermod` for them
        return Join::Ask(group.to_owned());
    };
    let mut fields = line.split(':').skip(2);
    let gid = fields.next().and_then(|n| n.parse::<u32>().ok());
    let member = fields.next().is_some_and(|all| all.split(',').any(|name| name == user));
    if member && gid.is_some_and(|gid| !mine.contains(&gid)) {
        Join::SignIn(group.to_owned())
    } else if by_command {
        Join::Command(group.to_owned())
    } else {
        Join::Ask(group.to_owned())
    }
}

/// All that the page is made of.
#[derive(Debug, Clone)]
pub struct Facts {
    pub connected: bool,
    pub collector: Systemd,
    pub helper: Systemd,
    /// As the running collector told last.
    pub helped: Option<Helper>,
    pub gpu: Option<Gpu>,
    /// Why there is nothing about the graphics card.
    pub gpu_error: Option<String>,
    pub gpu_awaited: bool,
    pub history: Option<History>,
    /// `None` until it was read once.
    pub read: Option<Read>,
}

impl Facts {
    pub(super) fn of(live: &Live, collector: Systemd, helper: Systemd, read: Option<Read>) -> Self {
        let connected = live.conn == Conn::Connected;
        // what it told before it stopped says nothing about now
        let latest = live.latest.as_ref().filter(|_| connected);
        let failed = live.meta.as_ref().and_then(|m| m.failed_modules.get("gpu"));
        Self {
            connected,
            collector,
            helper,
            helped: latest.and_then(|s| s.helper.clone()),
            gpu: latest.and_then(|s| s.gpu.clone()),
            gpu_error: latest.and_then(|s| s.errors.get("gpu")).or(failed).cloned(),
            gpu_awaited: live.awaits("gpu", |s| s.gpu.is_some()),
            history: live.meta.as_ref().and_then(|m| m.history.as_deref().cloned()),
            read,
        }
    }

    pub fn own_only(&self) -> bool {
        self.read.as_ref().is_some_and(|r| r.log.access == Access::OwnOnly)
    }
}
