mod calm;
mod files;
mod past;

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ffi::CStr;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use gpui::Role;
use gpui::{
    Anchor, AnyElement, App, AppContext, ClipboardItem, Context, Div, Entity, FocusHandle, Focusable, Global, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels, Render, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable, Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;
use schema::Sample;
use schema::cpu::CpuMeta;
use schema::listeners::{Holder, Listener, Listeners};
use schema::processes::Process;
use serde::{Deserialize, Serialize};

use self::calm::{Calm, marks_of};
use self::files::{Of, OpenFiles};
use self::past::{NO_PORTS, NOT_RECORDED, OFF, Past, UNREAD};
use crate::charts::core_bars::{CoreBar, core_bars};
use crate::charts::format::{Unit, bytes};
use crate::charts::sparkline::Sparkline;
use crate::charts::trend::{ChartState, TrendChart, YScale, clock};
use crate::data::about::{About, Target};
use crate::data::activity::Subject as Whose;
use crate::data::calm::{self as calming, Kind, Mark};
use crate::data::desktop::IconIndex;
use crate::data::helper;
use crate::data::history::{Bucket, History, ProcField, bucket_width, db_path};
use crate::data::live::{Live, socket_path};
use crate::data::prefs::{Prefs, prefs};
use crate::data::process::{ProcessFeed, listeners};
use crate::data::processes_at::{Change, Instance};
use crate::data::source::{Combine, Source, top_up};
use crate::data::systemd::{Runner, System};
use crate::data::why::{self, Probe, Why};
use crate::screens::dashboard::{Groups, cpu_colour};
use crate::ui::actions::{
    ContinueProcess, CopyRow, EndProcess, KillProcess, NextMoment, PauseProcess, PreviousMoment, RestoreProcess,
    SlowProcess, ToggleDetails, ToggleHierarchy,
};
use crate::ui::ask;
use crate::ui::context::{Link, Subject};
use crate::ui::did;
use crate::ui::places::{self, Keep};
use crate::ui::shell::{CONTROL_HEIGHT, Tab, navigate, pill};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::{self, View};
use crate::ui::widgets;
use crate::ui::widgets::app_icon::{self, app_icon};
use crate::ui::widgets::button;
use crate::ui::widgets::card::{card, card_name};
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::detail_sheet::{Detail, Series, opener};
use crate::ui::widgets::hint::helper_hint;
use crate::ui::widgets::inspector::{
    Outcome, action, actions, chart_section, copyable, fact, facts_card, inspector, outcome, section, sections, title,
};
use crate::ui::widgets::layout;
use crate::ui::widgets::listening::{in_order, sockets};
use crate::ui::widgets::mark::{badge, dot};
use crate::ui::widgets::range::{Period, Ranges, Scope, not_kept, period, range_picker};
use crate::ui::widgets::ring;
use crate::ui::widgets::ring::field_ring;
use crate::ui::widgets::rows::{LIST_CONTEXT, ListKey, list_key};
use crate::ui::widgets::sidebar::{self, Side, Sidebar, Toggled, Widths};
use crate::ui::widgets::table::{self, Col as _, Table, absent, not_permitted, number, text};
use crate::ui::widgets::text::{body_said, caption, caption_said, said};
use crate::ui::widgets::toolbar::{inspector_button, toolbar};

const BUCKETS: u32 = 120;
const RELOAD_S: f64 = 60.;
const INSPECTOR: Widths = Widths::new(420., 320., 640.);
const COLUMNS_KEY: &str = "processes.columns";
const SORT_KEY: &str = "processes.sort";
const INSPECTOR_KEY: &str = "processes.inspector";
const WHY_KEY: &str = "processes.why";
/// How long the cgroup-only answer waits for the full one before it shows, so a quick D-Bus reply does not flicker.
const QUICK_AFTER: Duration = Duration::from_millis(150);
/// A `port:` search asks the daemon once typing pauses, not per keystroke.
const PORT_DEBOUNCE: Duration = Duration::from_millis(300);
const TOOLBAR_HEIGHT: f32 = 46.;
/// Narrower than this, the toolbar's buttons show their icons alone.
const TOOLBAR_LABELS: f32 = 35.;
const CHART_HEIGHT: f32 = 110.;
const TRAIL_S: f64 = 30. * 60.;
/// The daemon records processes every 10 s.
const RECORD_INTERVAL_S: f64 = 10.;
const FIELDS: [ProcField; 5] = [
    ProcField::Rss,
    ProcField::Cpu,
    ProcField::Fds,
    ProcField::Read,
    ProcField::Write,
];

/// A process instance: pids are reused, start times disambiguate.
pub type Key = (u32, u64);

pub fn key(p: &Process) -> Key {
    (p.pid, p.start_time)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Col {
    Process,
    Command,
    Path,
    Memory,
    MemPct,
    Virtual,
    Cpu,
    CpuTime,
    Threads,
    Fds,
    Read,
    Write,
    NetRx,
    NetTx,
    User,
    State,
    Nice,
    Priority,
    Started,
    Pid,
    Ppid,
    /// Shown only beside a past moment that is compared with another.
    Change,
}

impl Col {
    /// Every column, in display order.
    pub const ALL: [Col; 21] = [
        Self::Pid,
        Self::Process,
        Self::Command,
        Self::Path,
        Self::Memory,
        Self::MemPct,
        Self::Virtual,
        Self::Cpu,
        Self::CpuTime,
        Self::Threads,
        Self::Fds,
        Self::Read,
        Self::Write,
        Self::NetRx,
        Self::NetTx,
        Self::User,
        Self::State,
        Self::Nice,
        Self::Priority,
        Self::Started,
        Self::Ppid,
    ];
    const DEFAULT: [Col; 7] = [
        Self::Process,
        Self::Memory,
        Self::Cpu,
        Self::Threads,
        Self::Fds,
        Self::User,
        Self::Pid,
    ];

    /// The first to stay when there is no room for all.
    const NEEDED: [Col; 9] = [
        Self::Process,
        Self::Memory,
        Self::Cpu,
        Self::Pid,
        Self::Threads,
        Self::NetRx,
        Self::NetTx,
        Self::User,
        Self::Fds,
    ];

    /// The default columns, with the Net pair when the helper reports per-process traffic.
    pub fn defaults(net: bool) -> Vec<Col> {
        Self::ALL
            .into_iter()
            .filter(|c| Self::DEFAULT.contains(c) || (net && matches!(c, Self::NetRx | Self::NetTx)))
            .collect()
    }

    fn from_key(key: &str) -> Option<Col> {
        Self::ALL.into_iter().find(|c| c.key() == key)
    }
}

impl table::Col for Col {
    fn key(self) -> &'static str {
        match self {
            Self::Process => "process",
            Self::Command => "command",
            Self::Path => "path",
            Self::Memory => "memory",
            Self::MemPct => "mem_pct",
            Self::Virtual => "virtual",
            Self::Cpu => "cpu",
            Self::CpuTime => "cpu_time",
            Self::Threads => "threads",
            Self::Fds => "fds",
            Self::Read => "read",
            Self::Write => "write",
            Self::NetRx => "net_rx",
            Self::NetTx => "net_tx",
            Self::User => "user",
            Self::State => "state",
            Self::Nice => "nice",
            Self::Priority => "priority",
            Self::Started => "started",
            Self::Pid => "pid",
            Self::Ppid => "ppid",
            Self::Change => "change",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Process => "Process",
            Self::Command => "Command",
            Self::Path => "Path",
            Self::Memory => "Memory",
            Self::MemPct => "Mem %",
            Self::Virtual => "Virtual",
            Self::Cpu => "CPU %",
            Self::CpuTime => "CPU time",
            Self::Threads => "Threads",
            Self::Fds => "FDs",
            Self::Read => "Read/s",
            Self::Write => "Write/s",
            Self::NetRx => "Net ↓",
            Self::NetTx => "Net ↑",
            Self::User => "User",
            Self::State => "State",
            Self::Nice => "Nice",
            Self::Priority => "Priority",
            Self::Started => "Started",
            Self::Pid => "PID",
            Self::Ppid => "PPID",
            Self::Change => "Change",
        }
    }

    /// The fixed width, or for a column that flexes to fill, its minimum.
    fn width(self) -> f32 {
        match self {
            Self::Process => 228.,
            Self::Command => 220.,
            Self::Path => 240.,
            Self::Memory => 96.,
            Self::MemPct => 72.,
            Self::Virtual => 92.,
            Self::Cpu => 72.,
            Self::CpuTime => 88.,
            Self::Threads => 80.,
            Self::Fds => 64.,
            Self::Read | Self::Write => 88.,
            Self::NetRx | Self::NetTx => 84.,
            Self::User => 104.,
            Self::State => 64.,
            Self::Nice => 60.,
            Self::Priority => 80.,
            Self::Started => 88.,
            Self::Pid | Self::Ppid => 76.,
            Self::Change => 104.,
        }
    }

    fn share(self) -> f32 {
        match self {
            Self::Process => 0.4,
            Self::Command => 0.6,
            _ => 0.,
        }
    }

    fn leads(self) -> bool {
        self == Self::Process
    }

    fn numeric(self) -> bool {
        !matches!(
            self,
            Self::Process | Self::Command | Self::Path | Self::User | Self::State
        )
    }
}

/// Ascending order on `col`; ties fall back to the pid so equal rows never swap places between refreshes.
pub fn compare(a: &Process, b: &Process, col: Col) -> Ordering {
    let lower = |s: &str| s.chars().flat_map(char::to_lowercase).collect::<Vec<_>>();
    let primary = match col {
        Col::Process => lower(&a.comm).cmp(&lower(&b.comm)),
        Col::Command => lower(&a.cmdline).cmp(&lower(&b.cmdline)),
        Col::Path => a.exe.cmp(&b.exe),
        Col::Memory | Col::MemPct => a.rss_bytes.cmp(&b.rss_bytes),
        Col::Virtual => a.vsize_bytes.cmp(&b.vsize_bytes),
        Col::Cpu => a.cpu_pct.total_cmp(&b.cpu_pct),
        Col::CpuTime => a.cpu_time_s.unwrap_or(-1.).total_cmp(&b.cpu_time_s.unwrap_or(-1.)),
        Col::Threads => a.threads.cmp(&b.threads),
        Col::Fds => a.fds.cmp(&b.fds),
        Col::Read => a.read_bps.cmp(&b.read_bps),
        Col::Write => a.write_bps.cmp(&b.write_bps),
        Col::NetRx => a.net_rx_bps.cmp(&b.net_rx_bps),
        Col::NetTx => a.net_tx_bps.cmp(&b.net_tx_bps),
        Col::User => a.user.cmp(&b.user),
        Col::State => a.state.cmp(&b.state),
        Col::Nice => a.nice.cmp(&b.nice),
        Col::Priority => a.priority.cmp(&b.priority),
        Col::Started => a.start_time.cmp(&b.start_time),
        Col::Pid | Col::Change => Ordering::Equal,
        Col::Ppid => a.ppid.cmp(&b.ppid),
    };
    primary.then(a.pid.cmp(&b.pid))
}

/// The columns the user picked, or `None` for the defaults.
pub fn load_columns(prefs: &Prefs) -> Option<Vec<Col>> {
    let keys: Vec<String> = prefs.get(COLUMNS_KEY)?;
    let picked: Vec<Col> = keys.iter().filter_map(|k| Col::from_key(k)).collect();
    // a picked set always holds Process, so an empty list stands for the defaults
    if picked.is_empty() {
        return None;
    }
    Some(
        Col::ALL
            .into_iter()
            .filter(|c| *c == Col::Process || picked.contains(c))
            .collect(),
    )
}

pub fn save_columns(prefs: &mut Prefs, cols: Option<&[Col]>) {
    let keys: Vec<&str> = cols.unwrap_or_default().iter().map(|c| c.key()).collect();
    prefs.set(COLUMNS_KEY, &keys);
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SortPref {
    column: String,
    descending: bool,
}

pub fn load_sort(prefs: &Prefs) -> Option<(Col, bool)> {
    let pref: SortPref = prefs.get(SORT_KEY)?;
    Some((Col::from_key(&pref.column)?, pref.descending))
}

pub fn save_sort(prefs: &mut Prefs, (col, descending): (Col, bool)) {
    let pref = SortPref {
        column: col.key().into(),
        descending,
    };
    prefs.set(SORT_KEY, &pref);
}

/// Whether the user folded the inspector away; it shows only while a process is selected either way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct InspectorPref {
    pub collapsed: bool,
}

pub fn load_inspector(prefs: &Prefs) -> InspectorPref {
    prefs.get(INSPECTOR_KEY).unwrap_or_default()
}

/// The inspector shows for a selection, unless the user folded it away.
pub fn inspector_open(selected: bool, pref: InspectorPref) -> bool {
    selected && !pref.collapsed
}

fn store(f: impl FnOnce(&mut Prefs)) {
    f(&mut prefs().lock().unwrap_or_else(PoisonError::into_inner));
}

/// Whether "How sysman knows" is unfolded under Why it's running.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct WhyPref {
    pub evidence: bool,
}

pub fn load_why(prefs: &Prefs) -> WhyPref {
    prefs.get(WHY_KEY).unwrap_or_default()
}

/// The cgroup, parent chain and files only: what `why::explain` can say before D-Bus or Docker answer.
struct Quick(why::Live);

impl Probe for Quick {
    fn proc_file(&self, pid: u32, name: &str) -> io::Result<String> {
        self.0.proc_file(pid, name)
    }

    fn read(&self, path: &Path) -> io::Result<String> {
        self.0.read(path)
    }

    fn data_dirs(&self) -> Vec<PathBuf> {
        self.0.data_dirs()
    }

    fn uid(&self) -> u32 {
        self.0.uid()
    }

    fn exe_link(&self, pid: u32) -> Option<String> {
        self.0.exe_link(pid)
    }

    fn unit(&self, _: &why::Unit) -> Result<why::UnitProps, String> {
        Err("asked next".into())
    }

    fn session(&self, _: &str) -> Result<why::Session, String> {
        Err("asked next".into())
    }

    fn docker_name(&self, _: &str) -> Result<String, String> {
        Err("asked next".into())
    }
}

/// Why one process instance runs; `complete` once D-Bus and Docker were asked too.
struct Explained {
    key: Key,
    why: Option<Why>,
    complete: bool,
}

/// Keeps a result only for the process still selected, and never lets the quick pass replace the full one.
fn accept(current: &mut Option<Explained>, key: Key, why: Why, complete: bool) -> bool {
    match current {
        Some(e) if e.key == key && (complete || !e.complete) => {
            e.why = Some(why);
            e.complete = complete;
            true
        }
        _ => false,
    }
}

/// The listening sockets of one process instance, asked once when it is selected.
struct Listening {
    key: Key,
    answer: Option<Result<Listeners, String>>,
}

pub(crate) fn ask_listeners() -> Result<Listeners, String> {
    let path = socket_path().ok_or("XDG_RUNTIME_DIR is not set")?;
    listeners(&path).map_err(|e| format!("{e:#}"))
}

fn held_by(l: &Listeners, selected: Key) -> Vec<&Listener> {
    let mut held: Vec<&Listener> = l
        .listeners
        .iter()
        .filter(|s| s.holders.iter().any(|h| (h.pid, h.start_time) == selected))
        .collect();
    in_order(&mut held);
    held
}

/// A socket unit and the units it starts.
type SocketUnit = (String, Vec<String>);

/// What a `port:` search found.
#[derive(Debug, PartialEq)]
enum PortFound {
    Process(Holder),
    /// Only PID 1 or a user `systemd` holds it: a socket unit whose service is not running yet.
    Waiting {
        system: bool,
    },
    /// Opened by the kernel itself (NFS, WireGuard).
    Kernel,
    /// No holder could be read; `helper` is why, when the helper's part is missing.
    Unknown {
        uid: u32,
        helper: Option<String>,
    },
    Nothing,
}

/// The holder of `port`, preferring a real process over PID 1 or a user `systemd` keeping a socket unit's port.
fn port_holder(port: u16, l: &Listeners) -> PortFound {
    let on: Vec<&Listener> = l.listeners.iter().filter(|s| s.port == port).collect();
    let Some(first) = on.first() else {
        return PortFound::Nothing;
    };
    let holders = || on.iter().flat_map(|s| &s.holders);
    let manager = |h: &&Holder| h.pid == 1 || h.comm == "systemd";
    if let Some(h) = holders().filter(|h| !manager(h)).min_by_key(|h| h.pid) {
        return PortFound::Process(h.clone());
    }
    if let Some(h) = holders().find(manager) {
        return PortFound::Waiting { system: h.pid == 1 };
    }
    if on.iter().all(|s| s.inode == 0) {
        return PortFound::Kernel;
    }
    PortFound::Unknown {
        uid: first.uid,
        helper: l.holders_error.clone(),
    }
}

/// The line under the search field for a `port:` search; `unit` is the socket unit and what it starts.
fn port_line(port: u16, found: &PortFound, unit: Option<&SocketUnit>, owner: &str) -> String {
    match found {
        PortFound::Process(h) => format!("Port {port} is held by {} (PID {}).", h.comm, h.pid),
        PortFound::Waiting { .. } => match unit {
            Some((socket, starts)) => match starts.first() {
                Some(service) => {
                    format!("Port {port} is held by {socket}; {service} starts on the next connection.")
                }
                None => format!("Port {port} is held by {socket}; its service starts on the next connection."),
            },
            None => {
                format!("Port {port} is held by systemd for a socket unit; its service starts on the next connection.")
            }
        },
        PortFound::Kernel => format!("Port {port} is held by the Linux kernel, not by a process."),
        PortFound::Unknown { helper: Some(_), .. } => {
            format!("Port {port} is open, held by {owner}; enable the helper to see which process.")
        }
        PortFound::Unknown { helper: None, .. } => {
            format!("Port {port} is open, held by {owner}; sysman can't see which process.")
        }
        PortFound::Nothing => format!("Nothing is listening on port {port}."),
    }
}

/// A `port:` search: the line to show once answered, and whether it needs the helper's "Enable…".
#[derive(Debug, Clone, PartialEq)]
struct PortSearch {
    port: u16,
    line: Option<(String, bool)>,
}

/// Whether "If you end it" warns that the process returns, for the End process confirmation.
fn comes_back(if_you_end: &str) -> bool {
    ["starts it again", "stays stopped until"]
        .iter()
        .any(|p| if_you_end.contains(p))
}

/// A unit action's result, `None` while it runs.
type Ended = Option<Result<(), String>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnitVerb {
    Stop,
    Restart,
    Disable,
}

impl UnitVerb {
    fn label(self) -> &'static str {
        match self {
            Self::Stop => "Stop",
            Self::Restart => "Restart",
            Self::Disable => "Disable",
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Disable => "disable",
        }
    }

    fn doing(self) -> &'static str {
        match self {
            Self::Stop => "Stopping",
            Self::Restart => "Restarting",
            Self::Disable => "Disabling",
        }
    }

    fn done(self) -> &'static str {
        match self {
            Self::Stop => "Stopped",
            Self::Restart => "Restarted",
            Self::Disable => "Disabled",
        }
    }

    fn explain(self, user: bool) -> String {
        let what = match self {
            Self::Stop => "systemd stops the service and every process in it.",
            Self::Restart => "systemd stops the service and starts it again.",
            Self::Disable if user => "It keeps running for now but no longer starts when you log in.",
            Self::Disable => "It keeps running for now but no longer starts at boot.",
        };
        let who = if user {
            "Your user's service manager does it."
        } else {
            "The system asks for your password first."
        };
        format!("{what} {who}")
    }
}

/// `--user` reaches this user's own manager; a system unit goes to systemd, which asks polkit.
pub fn unit_args<'a>(verb: &'static str, unit: &'a str, user: bool) -> Vec<&'a str> {
    let mut args = Vec::with_capacity(4);
    if user {
        args.push("--user");
    }
    args.extend([verb, "--", unit]);
    args
}

/// The Logs search that shows one unit's entries.
pub fn unit_logs_query(unit: &str) -> String {
    format!("unit:{unit}")
}

fn unit_action(runner: &dyn Runner, verb: UnitVerb, unit: &str, user: bool) -> Result<(), String> {
    let args = unit_args(verb.verb(), unit, user);
    let ran = runner
        .run("systemctl", &args)
        .map_err(|e| format!("Could not run systemctl: {e}"))?;
    if ran.ok {
        return Ok(());
    }
    let message = ran.stderr.trim();
    Err(if message.contains("Interactive authentication required") {
        format!(
            "No polkit agent is running to ask for your password. Run: sudo systemctl {} {unit}",
            verb.verb()
        )
    } else if message.is_empty() {
        format!("systemctl {} failed", args.join(" "))
    } else {
        message.to_owned()
    })
}

fn confirm_unit(
    this: WeakEntity<Processes>,
    key: Key,
    verb: UnitVerb,
    unit: String,
    user: bool,
    window: &mut Window,
    cx: &mut App,
) {
    Confirm {
        title: format!("{} {unit}?", verb.label()).into(),
        explain: verb.explain(user).into(),
        action: verb.label(),
        danger: verb != UnitVerb::Restart,
    }
    .ask(
        move |_, cx| {
            this.update(cx, |p, cx| p.run_unit(key, verb, unit.clone(), user, cx))
                .ok();
        },
        window,
        cx,
    );
}

fn state_meaning(state: &str) -> &'static str {
    match state {
        "R" => "Running or runnable",
        "S" => "Sleeping until an event",
        "D" => "Waiting on I/O, uninterruptible",
        "Z" => "Zombie: exited, not yet reaped by its parent",
        "T" => "Stopped by a signal",
        "t" => "Stopped by a debugger",
        "X" => "Dead",
        "I" => "Idle kernel thread",
        "P" => "Parked",
        "W" => "Paging or waking",
        "K" => "Wakekill",
        _ => "Unknown state",
    }
}

/// Minutes, seconds and hundredths, or hours, minutes and seconds once past an hour.
pub fn cpu_time(seconds: f64) -> String {
    let centis = (seconds.max(0.) * 100.).round() as u64;
    let (h, m, s, c) = (centis / 360_000, centis / 6000 % 60, centis / 100 % 60, centis % 100);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}.{c:02}")
    }
}

/// The time of day for a process started in the last day, else the date.
pub(crate) fn started(start: u64, now: f64) -> String {
    if now - (start as f64) < 86_400. {
        clock(start as f64, "%H:%M:%S")
    } else {
        clock(start as f64, "%b %-d")
    }
}

/// `port:<n>` typed into the filter; any other text filters by name, command line or PID.
pub fn port_query(query: &str) -> Option<u16> {
    query.trim().strip_prefix("port:")?.parse().ok().filter(|&p| p > 0)
}

/// Case-insensitive substring of the name or command line, or the exact pid; a `port:` search lists everything
/// and selects the holder instead.
pub fn matches(p: &Process, query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() || port_query(query).is_some() {
        return true;
    }
    let query = query.to_lowercase();
    p.comm.to_lowercase().contains(&query) || p.cmdline.to_lowercase().contains(&query) || p.pid.to_string() == query
}

/// Signals reach only our own processes; an unknown owner or an unknown current user allows none.
pub fn may_signal(p: &Process, me: Option<&str>) -> bool {
    me.is_some() && p.user.as_deref() == me
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    /// Index into the table.
    pub row: usize,
    pub depth: u16,
    pub children: bool,
}

/// Tree by ppid over `order` (already sorted), flattened depth first; siblings keep `order`.
/// A row whose parent is absent is a root; rows caught in a parent cycle become roots in turn.
pub fn tree(table: &[Process], order: &[usize], collapsed: &HashSet<Key>) -> Vec<Line> {
    let present: HashSet<u32> = order.iter().map(|&i| table[i].pid).collect();
    let mut children: HashMap<u32, Vec<usize>> = HashMap::new();
    let mut roots = Vec::new();
    for &i in order {
        let p = &table[i];
        if p.ppid != p.pid && present.contains(&p.ppid) {
            children.entry(p.ppid).or_default().push(i);
        } else {
            roots.push(i);
        }
    }
    let mut out = Vec::with_capacity(order.len());
    let mut seen = HashSet::new();
    let walk = |start: usize, out: &mut Vec<Line>, seen: &mut HashSet<usize>| {
        let mut stack = vec![(start, 0u16, true)];
        while let Some((row, depth, shown)) = stack.pop() {
            if !seen.insert(row) {
                continue;
            }
            let kids = children.get(&table[row].pid).map_or(&[][..], Vec::as_slice);
            if shown {
                out.push(Line {
                    row,
                    depth,
                    children: !kids.is_empty(),
                });
            }
            // Collapsed descendants are still walked, unshown, so they are not mistaken for cycle roots below.
            let open = shown && !collapsed.contains(&key(&table[row]));
            stack.extend(kids.iter().rev().map(|&k| (k, depth + 1, open)));
        }
    };
    for &root in &roots {
        walk(root, &mut out, &mut seen);
    }
    for &i in order {
        if !seen.contains(&i) {
            walk(i, &mut out, &mut seen);
        }
    }
    out
}

/// What rose comes first, then what is new, which has no rise to rank by, then the rest.
fn moved(change: Option<&Change>) -> (u8, f64) {
    match change {
        Some(&Change::By(d)) if d > 0. => (2, d),
        Some(Change::New) => (1, 0.),
        Some(&Change::By(d)) => (0, d),
        None => (0, f64::NEG_INFINITY),
    }
}

/// What the table shows: the latest scan, filtered, sorted, optionally as a tree, and the selection by key.
pub struct Model {
    pub table: Vec<Process>,
    pub sort: Col,
    pub descending: bool,
    pub filter: String,
    pub hierarchy: bool,
    pub collapsed: HashSet<Key>,
    pub selected: Option<Key>,
    pub lines: Vec<Line>,
    pub changes: HashMap<Instance, Change>,
}

impl Model {
    pub fn new(hierarchy: bool) -> Self {
        Self {
            table: Vec::new(),
            sort: Col::Memory,
            descending: true,
            filter: String::new(),
            hierarchy,
            collapsed: HashSet::new(),
            selected: None,
            lines: Vec::new(),
            changes: HashMap::new(),
        }
    }

    pub fn set_table(&mut self, table: Vec<Process>) {
        self.table = table;
        self.rebuild();
    }

    pub fn rebuild(&mut self) {
        let table = &self.table;
        let mut order: Vec<usize> = (0..table.len()).filter(|&i| matches(&table[i], &self.filter)).collect();
        order.sort_by(|&a, &b| {
            let (x, y) = (&table[a], &table[b]);
            let o = match self.sort {
                Col::Change => moved(self.changes.get(&key(x)))
                    .partial_cmp(&moved(self.changes.get(&key(y))))
                    .unwrap_or(Ordering::Equal)
                    .then(x.pid.cmp(&y.pid)),
                col => compare(x, y, col),
            };
            if self.descending { o.reverse() } else { o }
        });
        self.lines = if self.hierarchy {
            tree(table, &order, &self.collapsed)
        } else {
            order
                .into_iter()
                .map(|row| Line {
                    row,
                    depth: 0,
                    children: false,
                })
                .collect()
        };
    }

    pub fn process(&self, line: usize) -> Option<&Process> {
        self.lines.get(line).map(|l| &self.table[l.row])
    }

    fn select(&mut self, wanted: &Wanted) {
        let instance = self.table.iter().find(|p| Some(key(p)) == wanted.instance);
        let named = || {
            let comm = wanted.comm.as_ref()?;
            let named = self.table.iter().filter(|p| p.comm == *comm);
            named.max_by_key(|p| p.start_time)
        };
        if let Some(p) = instance.or_else(named) {
            self.selected = Some(key(p));
        }
    }

    pub fn selected_line(&self) -> Option<usize> {
        let selected = self.selected?;
        self.lines.iter().position(|l| key(&self.table[l.row]) == selected)
    }

    /// The selected process if it is still running, shown or filtered out.
    pub fn selected_process(&self) -> Option<&Process> {
        let selected = self.selected?;
        self.table.iter().find(|p| key(p) == selected)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signal {
    Term,
    Kill,
}

impl Signal {
    fn label(self) -> &'static str {
        match self {
            Self::Term => "End process",
            Self::Kill => "Force end",
        }
    }

    fn number(self) -> i32 {
        match self {
            Self::Term => libc::SIGTERM,
            Self::Kill => libc::SIGKILL,
        }
    }

    fn explain(self, p: &Process) -> String {
        match self {
            Self::Term => format!("PID {} receives SIGTERM and may save its work before it exits.", p.pid),
            Self::Kill => format!(
                "PID {} receives SIGKILL and stops at once; unsaved work is lost.",
                p.pid
            ),
        }
    }
}

fn send(p: &Process, signal: Signal) -> Result<(), String> {
    // A pid is reused once its process exits; refuse unless /proc still shows the same command.
    let comm = std::fs::read_to_string(format!("/proc/{}/comm", p.pid)).unwrap_or_default();
    if comm.trim_end() != p.comm {
        return Err("it has already exited".into());
    }
    // SAFETY: kill(2) takes plain integers and has no memory effects.
    if unsafe { libc::kill(p.pid as libc::pid_t, signal.number()) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().to_string())
    }
}

pub(crate) fn current_user() -> Option<String> {
    user_name(unsafe { libc::getuid() })
}

fn user_name(uid: u32) -> Option<String> {
    // SAFETY: getpwuid returns null or a pointer to static storage, read here before any other call can reuse it.
    unsafe {
        let pw = libc::getpwuid(uid);
        if pw.is_null() {
            return None;
        }
        CStr::from_ptr((*pw).pw_name).to_str().ok().map(str::to_owned)
    }
}

/// A paused process that saves its work on SIGTERM only does so once it continues; SIGKILL ends it as it stands.
fn while_paused(signal: Signal, mark: &Mark) -> String {
    match signal {
        Signal::Term => format!(
            "{} is paused. It continues first, so that it can save its work and exit.",
            mark.name
        ),
        Signal::Kill if mark.pids.len() > 1 => format!("The rest of {} stays paused.", mark.name),
        Signal::Kill => format!("{} is paused; it is ended all the same.", mark.name),
    }
}

/// `returns` is the inspector's "If you end it" line when it says the process comes back.
fn confirm(
    p: Process,
    signal: Signal,
    returns: Option<String>,
    paused: Option<Mark>,
    window: &mut Window,
    cx: &mut App,
) {
    let mut explain = signal.explain(&p);
    if let Some(mark) = &paused {
        explain = format!("{explain}\n\n{}", while_paused(signal, mark));
    }
    if let Some(returns) = returns {
        explain = format!("{explain}\n\n{returns}");
    }
    Confirm {
        title: format!("{} “{}”?", signal.label(), p.comm).into(),
        explain: explain.into(),
        action: signal.label(),
        danger: true,
    }
    .ask(
        move |window, cx| {
            let Some(unit) = paused
                .as_ref()
                .filter(|_| signal == Signal::Term)
                .map(|m| m.unit.clone())
            else {
                return window.push_notification(ended(&p, signal, send(&p, signal)), cx);
            };
            let of = p.clone();
            let task = cx.background_executor().spawn(async move {
                let desk = calming::Live::default();
                calming::continue_to_end(&desk, &unit, || send(&of, signal))
            });
            let p = p.clone();
            window
                .spawn(cx, async move |cx| {
                    let result = task.await;
                    cx.update(|window, cx| window.push_notification(ended(&p, signal, result), cx))
                        .ok();
                })
                .detach();
        },
        window,
        cx,
    );
}

fn ended(p: &Process, signal: Signal, result: Result<(), String>) -> Notification {
    match result {
        Ok(()) => Notification::success(format!("Sent {} to {} ({})", signal_name(signal), p.comm, p.pid)),
        Err(e) => Notification::error(format!("Could not end {} ({}): {e}", p.comm, p.pid)),
    }
}

fn signal_name(signal: Signal) -> &'static str {
    match signal {
        Signal::Term => "SIGTERM",
        Signal::Kill => "SIGKILL",
    }
}

pub struct ProcessRows {
    pub model: Model,
    icons: Arc<IconIndex>,
    me: Option<String>,
    mem_total: Option<u64>,
    /// The inspected process's "If you end it" line, when it says the process comes back.
    comes_back: Option<(Key, String)>,
    /// The rows are what ran at a past moment.
    past: bool,
    /// The column the change is in.
    by: Col,
    calm: Entity<Calm>,
    marks: Rc<[Mark]>,
}

impl ProcessRows {
    fn paused(&self, p: &Process) -> Option<Mark> {
        let first = marks_of(&self.marks, p.pid).into_iter().next();
        first.filter(|m| m.kind == Kind::Paused).cloned()
    }

    fn returns(&self, p: &Process) -> Option<String> {
        let line = self.comes_back.as_ref().filter(|(k, _)| *k == key(p));
        line.map(|(_, line)| line.clone())
    }
}

impl table::Rows for ProcessRows {
    type Col = Col;
    type Key = Key;

    fn count(&self) -> usize {
        self.model.lines.len()
    }

    fn key(&self, row: usize) -> Option<Key> {
        self.model.process(row).map(key)
    }

    fn selected(&self) -> Option<Key> {
        self.model.selected
    }

    fn select(&mut self, key: Option<Key>) {
        self.model.selected = key;
    }

    fn sort(&self) -> (Col, bool) {
        (self.model.sort, self.model.descending)
    }

    fn set_sort(&mut self, sort: (Col, bool)) {
        (self.model.sort, self.model.descending) = sort;
        self.model.rebuild();
        if sort.0 != Col::Change {
            store(|p| save_sort(p, sort));
        }
    }

    fn name(&self, row: usize, _: &App) -> String {
        let (Some(line), Some(p)) = (self.model.lines.get(row), self.model.process(row)) else {
            return String::new();
        };
        let (memory, cpu) = (bytes(p.rss_bytes as f64), p.cpu_pct);
        let mut said = format!("{}, {memory} of memory, {cpu:.0} percent of the processor", p.comm);
        if let Some(mark) = marks_of(&self.marks, p.pid).first().filter(|_| !self.past) {
            said = format!("{said}, {}", mark.kind.word());
        }
        if self.model.hierarchy && line.children {
            let open = !self.model.collapsed.contains(&key(p));
            said.push_str(if open { ", branch open" } else { ", branch closed" });
        }
        if self.model.hierarchy {
            said = format!("{said}, level {}", line.depth + 1);
        }
        if let Some(Change::New) = self.model.changes.get(&key(p)) {
            said.push_str(", new");
        } else if let Some(&Change::By(d)) = self.model.changes.get(&key(p)) {
            said = format!("{said}, changed {}", change_text(self.by, d));
        }
        said
    }

    fn cell(&self, row_ix: usize, col: Col, cx: &mut Context<table::State<Self>>) -> AnyElement {
        let (Some(line), Some(p)) = (self.model.lines.get(row_ix).copied(), self.model.process(row_ix)) else {
            return div().into_any_element();
        };
        let t = theme(cx);
        let dash = || absent(col, cx).into_any_element();
        let unreadable = || not_permitted(row_ix, col, cx);
        let count = |n: String| number(n, cx);
        let rate = |v: Option<u64>| v.map_or_else(unreadable, |n| count(Unit::BytesPerSec.format(n as f64)));
        if self.past {
            let why = match col {
                Col::Path
                | Col::Virtual
                | Col::CpuTime
                | Col::State
                | Col::Nice
                | Col::Priority
                | Col::NetRx
                | Col::NetTx => Some(NOT_RECORDED),
                Col::Ppid if p.ppid == 0 => Some(NOT_RECORDED),
                Col::Fds if p.fds.is_none() => Some(UNREAD),
                Col::Read if p.read_bps.is_none() => Some(UNREAD),
                Col::Write if p.write_bps.is_none() => Some(UNREAD),
                _ => None,
            };
            if let Some(why) = why {
                return table::absent_because(row_ix, col, why, cx);
            }
        }
        match col {
            Col::Change => match self.model.changes.get(&key(p)) {
                Some(Change::New) => div()
                    .w_full()
                    .flex()
                    .justify_end()
                    .child(badge("new", t.blue, cx))
                    .into_any_element(),
                Some(&Change::By(d)) => count(change_text(self.by, d)),
                None => table::absent_because(row_ix, col, "nothing to compare with", cx),
            },
            Col::Process => {
                let row_key = key(p);
                let open = line.children.then(|| !self.model.collapsed.contains(&row_key));
                let toggle = move |rows: &mut Self| {
                    let model = &mut rows.model;
                    if !model.collapsed.remove(&row_key) {
                        model.collapsed.insert(row_key);
                    }
                    model.rebuild();
                };
                let icon = app_icon(p.into(), &self.icons, 18.);
                let disclosure = self
                    .model
                    .hierarchy
                    .then(|| table::disclosure(row_ix, line.depth, open, toggle, cx));
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(6.))
                    .min_w_0()
                    .children(disclosure)
                    .child(icon)
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(p.comm.clone()),
                    )
                    .children(
                        marks_of(&self.marks, p.pid)
                            .first()
                            .filter(|_| !self.past)
                            .map(|mark| calm::cell(row_ix, mark, &self.calm, cx)),
                    )
                    .into_any_element()
            }
            Col::Command if p.cmdline.is_empty() => dash(),
            Col::Command => text(p.cmdline.clone(), t.text_secondary),
            // kernel threads have no executable at all, which is not a matter of permission
            Col::Path if p.cmdline.is_empty() => dash(),
            Col::Path => p.exe.clone().map_or_else(unreadable, |exe| text(exe, t.text_secondary)),
            Col::Memory => count(bytes(p.rss_bytes as f64)),
            Col::MemPct => self.mem_total.filter(|&total| total > 0).map_or_else(dash, |total| {
                count(memory_share(100. * p.rss_bytes as f64 / total as f64))
            }),
            Col::Virtual => p.vsize_bytes.map_or_else(dash, |v| count(bytes(v as f64))),
            Col::Cpu => count(format!("{:.1}%", p.cpu_pct)),
            Col::CpuTime => p.cpu_time_s.map_or_else(dash, |s| count(cpu_time(s))),
            Col::Threads => count(p.threads.to_string()),
            Col::Fds => p.fds.map_or_else(unreadable, |n| count(n.to_string())),
            Col::Read => rate(p.read_bps),
            Col::Write => rate(p.write_bps),
            Col::NetRx => rate(p.net_rx_bps),
            Col::NetTx => rate(p.net_tx_bps),
            Col::User => p.user.clone().map_or_else(dash, |u| text(u, t.text_secondary)),
            Col::State => {
                let meaning = state_meaning(&p.state);
                div()
                    .id(("state", row_ix))
                    .child(p.state.clone())
                    .tooltip(move |window, cx| Tooltip::new(meaning).build(window, cx))
                    .into_any_element()
            }
            Col::Nice => p.nice.map_or_else(dash, |n| count(n.to_string())),
            Col::Priority => p.priority.map_or_else(dash, |n| count(n.to_string())),
            Col::Started if p.start_time == 0 => dash(),
            Col::Started => count(started(p.start_time, wall_clock())),
            Col::Pid => count(p.pid.to_string()),
            Col::Ppid => count(p.ppid.to_string()),
        }
    }

    fn menu(&self, row: usize, menu: PopupMenu) -> PopupMenu {
        let Some(p) = self.model.process(row).cloned() else {
            return menu;
        };
        let copy = |label: &'static str, text: String| {
            PopupMenuItem::new(label)
                .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
        };
        if self.past {
            let off = |label: &'static str| PopupMenuItem::new(label).disabled(true);
            return menu
                .item(copy("Copy name", p.comm.clone()))
                .item(copy("Copy PID", p.pid.to_string()))
                .item(copy("Copy command line", p.cmdline.clone()))
                .separator()
                .item(off(calm::PAUSE))
                .item(off(calm::SLOW))
                .item(off(Signal::Term.label()))
                .item(off(Signal::Kill.label()))
                .item(off("Off: this is the past, not what runs now"));
        }
        let allowed = may_signal(&p, self.me.as_deref());
        let returns = self.returns(&p);
        let paused = self.paused(&p);
        let (marks, picked) = (marks_of(&self.marks, p.pid), key(&p));
        let gentler = |kind: Kind, label: &'static str, act: fn(&mut Calm, Key, &mut Window, &mut Context<Calm>)| {
            let (calm, mark) = (
                self.calm.clone(),
                marks.iter().find(|m| m.kind == kind).copied().cloned(),
            );
            PopupMenuItem::new(mark.as_ref().map_or(label, |m| m.kind.back()))
                .disabled(!allowed)
                .on_click(move |_, window, cx| {
                    calm.update(cx, |c, cx| match &mark {
                        Some(mark) => c.undo(mark, window, cx),
                        None => act(c, picked, window, cx),
                    })
                })
        };
        let end = |signal: Signal, p: Process| {
            let (returns, paused) = (returns.clone(), paused.clone());
            PopupMenuItem::new(signal.label())
                .disabled(!allowed)
                .on_click(move |_, window, cx| confirm(p.clone(), signal, returns.clone(), paused.clone(), window, cx))
        };
        menu.item(ask::menu_item(asked_of(&p), None))
            .item(did::menu_item(did_by(&p)))
            .separator()
            .item(copy("Copy name", p.comm.clone()))
            .item(copy("Copy PID", p.pid.to_string()))
            .item(copy("Copy command line", p.cmdline.clone()))
            .when_some(p.exe.clone(), |menu, exe| menu.item(copy("Copy path", exe)))
            .separator()
            .item(gentler(Kind::Paused, calm::PAUSE, Calm::ask_to_pause))
            .item(gentler(Kind::Slowed, calm::SLOW, Calm::slow))
            .separator()
            .item(end(Signal::Term, p.clone()))
            .item(end(Signal::Kill, p))
    }

    fn empty(&self) -> &'static str {
        "No matching processes"
    }
}

fn change_text(by: Col, d: f64) -> String {
    let amount = match by {
        Col::Cpu => format!("{:.1}%", d.abs()),
        _ => bytes(d.abs()),
    };
    // a change too small to show has no direction
    match d.abs() < if by == Col::Cpu { 0.05 } else { 1. } {
        true => amount,
        false if d < 0. => format!("−{amount}"),
        false => format!("+{amount}"),
    }
}

fn asked_of(p: &Process) -> Subject {
    Subject::Process {
        comm: p.comm.clone(),
        instance: Some((p.pid, p.start_time)),
    }
}

fn did_by(p: &Process) -> Whose {
    Whose::Process {
        pid: p.pid,
        start: p.start_time as i64,
    }
}

/// Hierarchy mode, kept for the session because tabs are unmounted when hidden.
#[derive(Default)]
struct HierarchyMode(bool);

impl Global for HierarchyMode {}

/// Built once per run on the background executor.
pub(crate) struct Icons(pub(crate) Arc<IconIndex>);

impl Global for Icons {}

impl Icons {
    /// Empty until it has been read.
    pub(crate) fn index(cx: &App) -> Arc<IconIndex> {
        cx.try_global::<Self>().map(|icons| icons.0.clone()).unwrap_or_default()
    }

    pub(crate) fn want(cx: &mut App) {
        if cx.has_global::<Self>() {
            return;
        }
        let task = cx.background_executor().spawn(async { IconIndex::load() });
        cx.spawn(async move |cx| {
            let icons = Self(Arc::new(task.await));
            cx.update(|cx| {
                cx.set_global(icons);
                cx.refresh_windows();
            });
        })
        .detach();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Card {
    Cpu,
    Load,
    Temp,
}

impl Card {
    const ALL: [Card; 3] = [Self::Cpu, Self::Load, Self::Temp];

    fn source(self) -> Source {
        let path = match self {
            Self::Cpu => "/cpu/total_pct",
            Self::Load => "/system/load/0",
            Self::Temp => "/cpu/temp_c",
        };
        Source::new(vec![path.into()], Combine::Sum)
    }
}

/// Below 1% a second decimal, so a small process on a large machine does not read as nothing.
fn memory_share(pct: f64) -> String {
    if pct >= 1. {
        format!("{pct:.1}%")
    } else if pct >= 0.01 {
        format!("{pct:.2}%")
    } else if pct > 0. {
        "<0.01%".into()
    } else {
        "0%".into()
    }
}

/// The cards' history read for one range.
struct StoredCards {
    period: Period,
    cards: HashMap<Card, Vec<Bucket>>,
}

/// History read for one range and one selected process.
struct Stored {
    period: Period,
    key: Key,
    /// `None` when the daemon has not recorded the process yet.
    proc_id: Option<i64>,
    fields: HashMap<ProcField, Vec<Bucket>>,
    /// Earlier runs of the same program in the range, summed, and how many there were.
    earlier: HashMap<ProcField, Vec<Bucket>>,
    earlier_runs: usize,
}

/// Same name and recorded command line, started before `start`, and seen inside the range.
fn earlier_runs(
    history: &History,
    name: &(String, String),
    start: u64,
    (from, to): (i64, i64),
    current: Option<i64>,
) -> Result<Vec<i64>> {
    let (comm, live) = name;
    let found = history.find_procs(comm)?;
    // the recorded one is shorter than the live one and has its passwords removed
    let cmdline = found
        .iter()
        .find(|p| Some(p.id) == current)
        .map_or(live.clone(), |p| p.cmdline.clone().unwrap_or_default());
    Ok(found
        .into_iter()
        .filter(|p| {
            &p.comm == comm
                && p.cmdline.as_deref().unwrap_or_default() == cmdline
                && Some(p.id) != current
                && p.start_time < start as i64
                && p.last_t >= from
                && p.first_t <= to
        })
        .map(|p| p.id)
        .collect())
}

fn load_cards(period: Period, now: f64) -> Result<StoredCards> {
    let history = History::joined(&db_path())?;
    let (from, to) = period.bounds(now);
    let mut cards = HashMap::new();
    for card in Card::ALL {
        cards.insert(card, card.source().query(&history, from, to, BUCKETS)?);
    }
    Ok(StoredCards { period, cards })
}

/// `live_from` is where the live trail takes over.
fn load(period: Period, now: f64, live_from: i64, selected: Key, name: (String, String)) -> Result<Stored> {
    let history = History::complete_to(&db_path(), live_from)?;
    let (from, to) = period.bounds(now);
    let (pid, start) = selected;
    let proc_id = history.proc_id(pid, start)?;
    let mut fields = HashMap::new();
    if let Some(id) = proc_id {
        for field in FIELDS {
            fields.insert(field, history.proc_series(id, field, from, to, BUCKETS)?);
        }
    }
    let ids = earlier_runs(&history, &name, start, (from, to), proc_id)?;
    let mut earlier = HashMap::new();
    if !ids.is_empty() {
        for field in [ProcField::Rss, ProcField::Cpu, ProcField::Fds] {
            earlier.insert(field, history.procs_sum(&ids, field, from, to, BUCKETS)?);
        }
    }
    Ok(Stored {
        period,
        key: selected,
        proc_id,
        fields,
        earlier,
        earlier_runs: ids.len(),
    })
}

fn field_value(p: &Process, field: ProcField) -> Option<f64> {
    match field {
        ProcField::Cpu => Some(p.cpu_pct),
        ProcField::Rss => Some(p.rss_bytes as f64),
        ProcField::Threads => Some(p.threads as f64),
        ProcField::Fds => p.fds.map(|n| n as f64),
        ProcField::Read => p.read_bps.map(|n| n as f64),
        ProcField::Write => p.write_bps.map(|n| n as f64),
    }
}

pub(crate) fn wall_clock() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0., |d| d.as_secs_f64())
}

/// The filter that shows the processes of one name; a name with a colon in it could read as `port:`.
fn named(comm: &str) -> String {
    port_query(comm).map_or_else(|| comm.to_owned(), |_| String::new())
}

/// A kept selection has no `comm`: it must not fall to another process once its own is gone.
#[derive(Debug, Clone, PartialEq)]
struct Wanted {
    instance: Option<Key>,
    comm: Option<String>,
}

/// No sort here: it is a stored preference, and an edit to that must win.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Kept {
    filter: String,
    port_search: Option<PortSearch>,
    wanted: Option<Wanted>,
    moment: Option<i64>,
}

impl Kept {
    /// A link with a time opens at it; one to a process without a time is to the one that runs now.
    fn at(mut self, link: &Link) -> Self {
        let at = link.at_us.map(|us| (us / 1_000_000) as i64);
        match (&link.subject, at) {
            (None | Some(Subject::Process { .. }), Some(_)) => self.moment = at,
            (Some(Subject::Process { .. }), None) => self.moment = None,
            _ => {}
        }
        match &link.subject {
            Some(Subject::Process { comm, instance }) => Self {
                filter: instance.map_or_else(|| named(comm), |_| String::new()),
                wanted: Some(Wanted {
                    instance: *instance,
                    comm: Some(comm.clone()),
                }),
                moment: self.moment,
                ..Self::default()
            },
            _ => self,
        }
    }
}

pub struct Processes {
    me: WeakEntity<Self>,
    live: Entity<Live>,
    feed: Entity<ProcessFeed>,
    table: Option<Entity<table::State<ProcessRows>>>,
    /// The rows until the first render, which has the window the table and search field need.
    pending: Option<ProcessRows>,
    search: Option<Entity<InputState>>,
    /// The cards' range.
    period: Period,
    cards_stored: Option<StoredCards>,
    cards_loading: bool,
    cards_attempt: Option<(Period, f64)>,
    /// The inspector's.
    proc_period: Period,
    stored: Option<Stored>,
    loading: bool,
    attempt: Option<(Period, Key, f64)>,
    error: Option<SharedString>,
    /// The selected process as last scanned; kept after it exits.
    inspected: Option<Process>,
    /// Live scans of the selected process since it was selected, to reach past the last recorded point.
    trail: Vec<(f64, Process)>,
    cards: HashMap<Card, Rc<[Bucket]>>,
    fields: HashMap<ProcField, Rc<[Bucket]>>,
    span: (f64, f64),
    width_s: i64,
    proc_span: (f64, f64),
    proc_width_s: i64,
    version: u64,
    charts: [Rc<RefCell<ChartState>>; 4],
    cpu_meta: Option<CpuMeta>,
    wanted: Option<Wanted>,
    /// The columns the user picked; `None` follows the defaults.
    columns: Option<Vec<Col>>,
    panel: InspectorPref,
    why: Option<Explained>,
    why_pref: WhyPref,
    listening: Option<Listening>,
    what: Option<(Key, Option<Arc<About>>)>,
    port_search: Option<PortSearch>,
    /// Counts edits of the search field, so only the last `port:` typed is asked.
    typed: u64,
    /// The last unit action from Why it's running.
    unit_action: Option<(Key, UnitVerb, Ended)>,
    /// A unit action succeeded: explain this process again once the next scan is in.
    rerun: Option<Key>,
    inspector: Entity<Sidebar>,
    files: Entity<OpenFiles>,
    calm: Entity<Calm>,
    keys: FocusHandle,
    past: Past,
    #[cfg(debug_assertions)]
    dev_select: Option<String>,
}

/// Toggles `col` in `cols`, keeping display order; Process stays, as it holds the tree.
pub fn toggle_column(cols: &[Col], col: Col) -> Vec<Col> {
    let on = cols.contains(&col);
    Col::ALL
        .into_iter()
        .filter(|&c| c == Col::Process || if c == col { !on } else { cols.contains(&c) })
        .collect()
}

impl Keep for Processes {
    type State = Kept;

    fn keys(&self) -> Option<FocusHandle> {
        Some(self.keys.clone())
    }

    fn keep(&self, cx: &App) -> Kept {
        let model = &self.rows(cx).model;
        Kept {
            moment: self.past.chosen,
            filter: places::text(&model.filter),
            port_search: self.port_search.clone(),
            wanted: self.wanted.clone().or(model.selected.map(|instance| Wanted {
                instance: Some(instance),
                comm: None,
            })),
        }
    }
}

impl Processes {
    pub fn new(
        live: Entity<Live>,
        feed: Entity<ProcessFeed>,
        kept: Option<Kept>,
        link: &Link,
        cx: &mut Context<Self>,
    ) -> Self {
        let kept = kept.unwrap_or_default().at(link);
        cx.observe(&live, |this, _, cx| this.refresh(cx)).detach();
        cx.observe_global::<Ranges>(|this, cx| this.refresh(cx)).detach();
        cx.observe(&feed, |this, _, cx| this.on_feed(cx)).detach();
        let icons = match cx.try_global::<Icons>() {
            Some(icons) => icons.0.clone(),
            None => {
                let task = cx.background_executor().spawn(async { IconIndex::load() });
                cx.spawn(async move |this, cx| {
                    let icons = Arc::new(task.await);
                    cx.update(|cx| cx.set_global(Icons(icons.clone())));
                    this.update(cx, |this, cx| this.with_rows(cx, |table| table.icons = icons))
                        .ok();
                })
                .detach();
                Arc::default()
            }
        };
        let cursor = Rc::new(Cell::new(None));
        let (columns, sort, panel, why_pref) = {
            let prefs = prefs().lock().unwrap_or_else(PoisonError::into_inner);
            (
                load_columns(&prefs),
                load_sort(&prefs),
                load_inspector(&prefs),
                load_why(&prefs),
            )
        };
        let mut model = Model::new(cx.try_global::<HierarchyMode>().is_some_and(|h| h.0));
        if let Some((col, descending)) = sort {
            (model.sort, model.descending) = (col, descending);
        }
        let inspector = cx.new(|_| Sidebar::on_demand("processes.right", Side::Right, INSPECTOR));
        cx.subscribe(&inspector, |this: &mut Self, sidebar, _: &Toggled, cx| {
            // its own hide button folds it away just as the toolbar's toggle does
            let collapsed = sidebar.read(cx).collapsed();
            if collapsed == this.inspector_open() {
                this.panel.collapsed = collapsed;
                this.save_inspector();
                cx.notify();
            }
        })
        .detach();
        let calm = cx.new(|_| Calm::new());
        cx.observe(&calm, |this, calm, cx| {
            let marks = calm.read(cx).marks();
            this.with_rows(cx, |rows| rows.marks = marks);
            cx.notify();
        })
        .detach();
        let mut this = Self {
            me: cx.weak_entity(),
            live,
            feed,
            table: None,
            pending: Some(ProcessRows {
                model,
                icons,
                me: current_user(),
                mem_total: None,
                comes_back: None,
                past: false,
                by: Col::Cpu,
                calm: calm.clone(),
                marks: Rc::from([]),
            }),
            columns,
            panel,
            why: None,
            why_pref,
            listening: None,
            what: None,
            port_search: None,
            typed: 0,
            unit_action: None,
            rerun: None,
            inspector,
            files: cx.new(|_| OpenFiles::new()),
            calm,
            keys: cx.focus_handle(),
            past: Past::new(kept.moment),
            search: None,
            period: period(Scope::Processes, cx),
            cards_stored: None,
            cards_loading: false,
            cards_attempt: None,
            proc_period: period(Scope::Process, cx),
            stored: None,
            loading: false,
            attempt: None,
            error: None,
            inspected: None,
            trail: Vec::new(),
            cards: HashMap::new(),
            fields: HashMap::new(),
            span: (0., 0.),
            width_s: 1,
            proc_span: (0., 0.),
            proc_width_s: 1,
            version: 0,
            charts: std::array::from_fn(|_| ChartState::with_cursor(cursor.clone())),
            cpu_meta: None,
            wanted: kept.wanted,
            #[cfg(debug_assertions)]
            dev_select: std::env::var("SYSMAN_DEV_SELECT").ok(),
        };
        if kept.port_search.as_ref().is_some_and(|s| s.line.is_none()) {
            this.set_query(kept.filter, cx);
        } else {
            this.with_rows(cx, |table| table.model.filter = kept.filter);
            this.port_search = kept.port_search;
        }
        #[cfg(debug_assertions)]
        if std::env::var_os("SYSMAN_DEV_HIERARCHY").is_some() {
            this.with_rows(cx, |table| table.model.hierarchy = true);
        }
        #[cfg(debug_assertions)]
        if let Ok(keys) = std::env::var("SYSMAN_DEV_PROC_COLUMNS") {
            this.columns = Some(match keys.as_str() {
                "all" => Col::ALL.to_vec(),
                keys => Col::ALL
                    .into_iter()
                    .filter(|c| *c == Col::Process || keys.split(',').any(|k| k == c.key()))
                    .collect(),
            });
        }
        #[cfg(debug_assertions)]
        if std::env::var_os("SYSMAN_DEV_INSPECTOR_COLLAPSED").is_some() {
            this.panel.collapsed = true;
        }
        #[cfg(debug_assertions)]
        if std::env::var_os("SYSMAN_DEV_WHY_EVIDENCE").is_some() {
            this.why_pref.evidence = true;
        }
        #[cfg(debug_assertions)]
        if let Ok(query) = std::env::var("SYSMAN_DEV_PROC_QUERY") {
            this.set_query(query, cx);
        }
        this.on_feed(cx);
        this.refresh(cx);
        #[cfg(debug_assertions)]
        if let Ok(asked) = std::env::var("SYSMAN_DEV_PROC_CHANGE") {
            this.set_compare(past::Compare::from_env(&asked), cx);
        }
        this
    }

    /// The table, the cards' history and, once a process is selected, its history are all in.
    #[cfg(debug_assertions)]
    pub fn ready(&self, cx: &App) -> bool {
        let selected = self.rows(cx).model.selected;
        self.feed.read(cx).latest.is_some()
            && self.live.read(cx).latest.is_some()
            && self.dev_select.is_none()
            && !self.cards_loading
            && !self.loading
            && !self.past.loading
            && self.cards_attempt.is_some_and(|(period, _)| period == self.period)
            && selected.filter(|_| self.past.at.is_none()).is_none_or(|selected| {
                self.attempt
                    .is_some_and(|(period, key, _)| period == self.proc_period && key == selected)
                    && self.why.as_ref().is_some_and(|e| e.key == selected && e.complete)
                    && self
                        .listening
                        .as_ref()
                        .is_some_and(|l| l.key == selected && l.answer.is_some())
            })
            && self.port_search.as_ref().is_none_or(|s| s.line.is_some())
    }

    fn rows<'a>(&'a self, cx: &'a App) -> &'a ProcessRows {
        match &self.table {
            Some(table) => &table.read(cx).delegate().rows,
            None => self
                .pending
                .as_ref()
                .expect("the rows are pending until the table exists"),
        }
    }

    /// The columns asked for, which a narrow window may not have room for.
    fn picked(&self, cx: &App) -> Vec<Col> {
        let helper = helper::running(self.live.read(cx).latest.as_deref());
        let net = || helper::net_columns(&self.rows(cx).model.table, helper);
        self.columns.clone().unwrap_or_else(|| Col::defaults(net()))
    }

    fn cols(&self, room: f32, cx: &App) -> Vec<Col> {
        let picked = self.picked(cx);
        // columns the user chose are scrolled to rather than left out
        if self.columns.is_some() {
            return self.with_change(picked);
        }
        let needed: Vec<Col> = Col::NEEDED.into_iter().filter(|c| picked.contains(c)).collect();
        let mut cols = table::fitting(&picked, &needed, 1, room - table::SCROLLBAR);
        // one direction alone reads as if the other were nothing
        if !cols.contains(&Col::NetTx) {
            cols.retain(|c| *c != Col::NetRx);
        }
        self.with_change(cols)
    }

    fn with_change(&self, mut cols: Vec<Col>) -> Vec<Col> {
        if let Some(compare) = self.past.compare {
            let at = cols.iter().position(|&c| c == compare.by).map_or(cols.len(), |i| i + 1);
            cols.insert(at, Col::Change);
        }
        cols
    }

    fn with_rows<R>(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut ProcessRows) -> R) -> R {
        match &self.table {
            Some(table) => table.update(cx, |state, cx| {
                let r = f(&mut state.delegate_mut().rows);
                cx.notify();
                r
            }),
            None => f(self
                .pending
                .as_mut()
                .expect("the rows are pending until the table exists")),
        }
    }

    fn now(&self, cx: &App) -> f64 {
        self.live.read(cx).latest.as_ref().map_or_else(wall_clock, |s| s.t)
    }

    fn on_feed(&mut self, cx: &mut Context<Self>) {
        let Some((t, table)) = self.feed.read(cx).latest.clone() else {
            return;
        };
        self.calm.update(cx, |calm, cx| calm.refresh(cx));
        if self.past.at.is_some() {
            return self.refresh(cx);
        }
        self.with_rows(cx, |delegate| delegate.model.set_table(table.rows));
        self.select_wanted(cx);
        #[cfg(debug_assertions)]
        self.dev_pick(cx);
        self.sync_selection(cx);
        if let Some(k) = self.rerun.take()
            && self.rows(cx).model.selected_process().is_some_and(|p| key(p) == k)
        {
            self.explain_fully(k, cx);
        }
        if let Some(p) = self.rows(cx).model.selected_process().cloned() {
            self.trail.retain(|(at, _)| *at >= t - TRAIL_S);
            self.trail.push((t, p.clone()));
            self.inspected = Some(p);
        }
        self.refresh(cx);
    }

    #[cfg(debug_assertions)]
    fn dev_pick(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.dev_select.take() else { return };
        let line = self.with_rows(cx, |d| {
            let line = d.model.lines.iter().position(|l| d.model.table[l.row].comm == name)?;
            d.model.selected = d.model.process(line).map(key);
            Some(line)
        });
        match line {
            Some(line) => {
                if let Some(table) = &self.table {
                    table.update(cx, |state, cx| state.scroll_to_row(line, cx));
                }
            }
            None => self.dev_select = Some(name),
        }
    }

    fn select_wanted(&mut self, cx: &mut Context<Self>) {
        let Some(wanted) = self.wanted.take() else { return };
        let line = self.with_rows(cx, |d| {
            d.model.select(&wanted);
            d.model.selected_line()
        });
        if let (Some(line), Some(table)) = (line, &self.table) {
            table.update(cx, |state, cx| state.scroll_to_row(line, cx));
        }
    }

    /// Follows a change of the selected row: a new process starts a new trail and history read.
    fn sync_selection(&mut self, cx: &mut Context<Self>) {
        let selected = self.rows(cx).model.selected;
        if selected == self.inspected.as_ref().map(key) {
            return;
        }
        if self.past.at.is_some() {
            self.follow_past(cx);
            return self.refresh(cx);
        }
        self.inspected = self.rows(cx).model.selected_process().cloned();
        self.trail.clear();
        if let (Some(p), Some((t, _))) = (&self.inspected, &self.feed.read(cx).latest) {
            self.trail.push((*t, p.clone()));
        }
        self.sync_inspector(cx);
        self.explain(cx);
        self.listen(cx);
        self.what_is(cx);
        let me = self.rows(cx).me.clone();
        let of = self.inspected.as_ref().map(|p| Of {
            key: key(p),
            comm: p.comm.clone(),
            theirs: p.user.is_none() || p.user != me,
        });
        let mine = of.as_ref().filter(|of| !of.theirs).map(|of| of.key);
        self.calm.update(cx, |calm, cx| calm.aim(mine, cx));
        self.files.update(cx, |files, cx| files.aim(of, cx));
        self.refresh(cx);
    }

    fn what_is(&mut self, cx: &mut Context<Self>) {
        self.what = self.inspected.as_ref().map(|p| (key(p), None));
        let Some(p) = &self.inspected else { return };
        let selected = key(p);
        let target = Target::Process {
            pid: p.pid,
            comm: p.comm.clone(),
            exe: p.exe.clone(),
            cmdline: p.cmdline.clone(),
            kernel: p.pid == 2 || p.ppid == 2,
        };
        widgets::about::ask(
            target,
            move |this: &Self| this.what.as_ref().is_some_and(|w| w.0 == selected),
            |this, answer| {
                if let Some(w) = &mut this.what {
                    w.1 = Some(answer);
                }
            },
            cx,
        );
    }

    /// Asks which sockets the inspected process listens on, once per instance.
    fn listen(&mut self, cx: &mut Context<Self>) {
        let selected = self.inspected.as_ref().map(key);
        if self.listening.as_ref().map(|l| l.key) == selected {
            return;
        }
        let Some(selected) = selected else {
            self.listening = None;
            return;
        };
        self.listening = Some(Listening {
            key: selected,
            answer: None,
        });
        let task = cx.background_executor().spawn(async { ask_listeners() });
        cx.spawn(async move |this, cx| {
            let answer = task.await;
            this.update(cx, |this, cx| {
                if let Some(l) = this.listening.as_mut().filter(|l| l.key == selected) {
                    l.answer = Some(answer);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.typed += 1;
        self.port_search = port_query(&query).map(|port| PortSearch { port, line: None });
        self.with_rows(cx, |table| {
            table.model.filter = query;
            table.model.rebuild();
        });
        if let Some(search) = self.port_search.as_mut().filter(|_| self.past.at.is_some()) {
            search.line = Some((NO_PORTS.into(), false));
            return;
        }
        let Some(port) = self.port_search.as_ref().map(|s| s.port) else {
            return;
        };
        let typed = self.typed;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PORT_DEBOUNCE).await;
            if !this.update(cx, |this, _| this.typed == typed).unwrap_or(false) {
                return;
            }
            let found = cx
                .background_executor()
                .spawn(async move {
                    let l = ask_listeners()?;
                    let found = port_holder(port, &l);
                    let unit = match found {
                        PortFound::Waiting { system } => why::socket_unit(system, port).ok().flatten(),
                        _ => None,
                    };
                    Ok::<_, String>((found, unit))
                })
                .await;
            this.update(cx, |this, cx| this.port_found(typed, port, found, cx)).ok();
        })
        .detach();
    }

    fn port_found(
        &mut self,
        typed: u64,
        port: u16,
        found: Result<(PortFound, Option<SocketUnit>), String>,
        cx: &mut Context<Self>,
    ) {
        if self.typed != typed {
            return;
        }
        let line = match found {
            Err(e) => (format!("Couldn't look up port {port}: {e}."), false),
            Ok((found, unit)) => {
                if let PortFound::Process(h) = &found {
                    self.wanted = Some(Wanted {
                        instance: Some((h.pid, h.start_time)),
                        comm: Some(h.comm.clone()),
                    });
                    // before the first table the next feed applies it
                    if !self.rows(cx).model.table.is_empty() {
                        self.select_wanted(cx);
                        self.sync_selection(cx);
                    }
                }
                let owner = match &found {
                    PortFound::Unknown { uid, .. } => user_name(*uid).unwrap_or_else(|| format!("uid {uid}")),
                    _ => String::new(),
                };
                let hint = matches!(found, PortFound::Unknown { helper: Some(_), .. });
                (port_line(port, &found, unit.as_ref(), &owner), hint)
            }
        };
        self.port_search = Some(PortSearch { port, line: Some(line) });
        cx.notify();
    }

    /// Works out why the inspected process runs, once per instance: the cgroup-only answer if D-Bus is slow, then
    /// the full one.
    fn explain(&mut self, cx: &mut Context<Self>) {
        let selected = self.inspected.as_ref().map(key);
        if self.why.as_ref().map(|e| e.key) == selected {
            return;
        }
        self.rerun = None;
        self.with_rows(cx, |t| t.comes_back = None);
        let Some(selected) = selected else {
            self.why = None;
            return;
        };
        self.why = Some(Explained {
            key: selected,
            why: None,
            complete: false,
        });
        let table = self.rows(cx).model.table.clone();
        let quick = cx
            .background_executor()
            .spawn(async move { why::explain_with(&Quick(why::Live::default()), selected.0, selected.1, &table) });
        cx.spawn(async move |this, cx| {
            let why = quick.await;
            cx.background_executor().timer(QUICK_AFTER).await;
            this.update(cx, |this, cx| this.explained(selected, why, false, cx))
                .ok();
        })
        .detach();
        self.explain_fully(selected, cx);
    }

    fn explain_fully(&mut self, selected: Key, cx: &mut Context<Self>) {
        let table = self.rows(cx).model.table.clone();
        let task = cx
            .background_executor()
            .spawn(async move { why::explain(selected.0, selected.1, &table) });
        cx.spawn(async move |this, cx| {
            let why = task.await;
            this.update(cx, |this, cx| this.explained(selected, why, true, cx)).ok();
        })
        .detach();
    }

    fn explained(&mut self, selected: Key, why: Why, complete: bool, cx: &mut Context<Self>) {
        let returns = why.if_you_end.clone().filter(|l| comes_back(l));
        if accept(&mut self.why, selected, why, complete) {
            self.with_rows(cx, |t| t.comes_back = returns.map(|l| (selected, l)));
            cx.notify();
        }
    }

    fn toggle_evidence(&mut self, cx: &mut Context<Self>) {
        self.why_pref.evidence = !self.why_pref.evidence;
        let pref = self.why_pref;
        store(|p| p.set(WHY_KEY, &pref));
        cx.notify();
    }

    fn run_unit(&mut self, selected: Key, verb: UnitVerb, unit: String, user: bool, cx: &mut Context<Self>) {
        if self.past.at.is_some() {
            return;
        }
        self.unit_action = Some((selected, verb, None));
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            if user && verb != UnitVerb::Disable {
                calming::wake(&calming::Live::default(), &unit)?;
            }
            unit_action(&System, verb, &unit, user)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this
                    .unit_action
                    .as_ref()
                    .is_some_and(|(k, v, _)| *k == selected && *v == verb)
                {
                    if result.is_ok() {
                        this.rerun = Some(selected);
                    }
                    this.unit_action = Some((selected, verb, Some(result)));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn inspector_open(&self) -> bool {
        inspector_open(self.inspected.is_some(), self.panel)
    }

    fn sync_inspector(&mut self, cx: &mut Context<Self>) {
        let open = self.inspector_open();
        self.inspector.update(cx, |s, cx| s.set_collapsed(!open, cx));
    }

    fn deselect(&mut self, cx: &mut Context<Self>) {
        self.with_rows(cx, |table| table.model.selected = None);
        self.sync_selection(cx);
    }

    fn typing(&self, window: &Window, cx: &App) -> bool {
        let search = self.search.as_ref();
        search.is_some_and(|s| s.read(cx).focus_handle(cx).contains_focused(window, cx))
            || self.files.read(cx).typing(window, cx)
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(table) = &self.table {
            table::step(table, by, cx);
        }
    }

    /// Opens the selected branch; closing one that is closed or has nothing under it goes to the parent.
    fn branch(&mut self, open: bool, cx: &mut Context<Self>) {
        use table::Rows as _;
        let Some(table) = &self.table else { return };
        table.update(cx, |state, cx| {
            let rows = &mut state.delegate_mut().rows;
            let Some(at) = table::selected_row(rows).filter(|_| rows.model.hierarchy) else {
                return;
            };
            let (line, own) = (rows.model.lines[at], rows.model.selected);
            if let Some(own) = own.filter(|own| line.children && rows.model.collapsed.contains(own) == open) {
                if open {
                    rows.model.collapsed.remove(&own);
                } else {
                    rows.model.collapsed.insert(own);
                }
                rows.model.rebuild();
            } else if !open && let Some(parent) = rows.model.lines[..at].iter().rposition(|l| l.depth < line.depth) {
                rows.select(rows.key(parent));
                state.scroll_to_row(parent, cx);
            }
            cx.notify();
        });
    }

    fn copy_row(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = &self.inspected {
            let row = format!("{}\t{}\t{}", p.comm, p.pid, p.cmdline);
            cx.write_to_clipboard(ClipboardItem::new_string(row));
        }
    }

    fn ask_to_end(&mut self, signal: Signal, window: &mut Window, cx: &mut Context<Self>) {
        if self.past.at.is_some() {
            return Self::refuse(window, cx);
        }
        let rows = self.rows(cx);
        if let Some(p) = rows.model.selected_process().cloned() {
            let (returns, paused) = (rows.returns(&p), rows.paused(&p));
            confirm(p, signal, returns, paused, window, cx);
        }
    }

    fn set_column(&mut self, col: Col, cx: &mut Context<Self>) {
        let cols = toggle_column(&self.picked(cx), col);
        store(|p| save_columns(p, Some(&cols)));
        self.columns = Some(cols);
        cx.notify();
    }

    fn reset_columns(&mut self, cx: &mut Context<Self>) {
        store(|p| save_columns(p, None));
        self.columns = None;
        cx.notify();
    }

    fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        self.panel.collapsed = !self.panel.collapsed;
        self.save_inspector();
        self.sync_inspector(cx);
        cx.notify();
    }

    fn save_inspector(&self) {
        store(|p| p.set(INSPECTOR_KEY, &self.panel));
    }

    fn toggle_hierarchy(&mut self, cx: &mut Context<Self>) {
        let on = self.with_rows(cx, |table| {
            table.model.hierarchy = !table.model.hierarchy;
            table.model.rebuild();
            table.model.hierarchy
        });
        cx.set_global(HierarchyMode(on));
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let cards = period(Scope::Processes, cx);
        if cards != self.period {
            self.past.chosen = None;
            self.period = cards;
        }
        self.sync_past(cx);
        self.proc_period = period(Scope::Process, cx);
        let now = self.now(cx);
        let cards_stale = self
            .cards_attempt
            .is_none_or(|(period, at)| period != self.period || period.due(self.live.read(cx), at, now, RELOAD_S));
        if cards_stale && !self.cards_loading {
            self.load_cards(now, cx);
        }
        if let Some(p) = &self.inspected {
            let selected = key(p);
            // The inspected process's series have no live rings to fill a pause.
            let stale = self.attempt.is_none_or(|(period, key, at)| {
                period != self.proc_period || key != selected || period.due_unaided(at, now, RELOAD_S)
            });
            if stale && !self.loading {
                let name = (p.comm.clone(), p.cmdline.clone());
                self.load(now, selected, name, cx);
            }
        }
        self.merge(now, cx);
        cx.notify();
    }

    fn load_cards(&mut self, now: f64, cx: &mut Context<Self>) {
        self.cards_loading = true;
        self.cards_attempt = Some((self.period, now));
        let period = self.period;
        let task = cx.background_executor().spawn(async move { load_cards(period, now) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.cards_loading = false;
                match result {
                    Ok(stored) => {
                        this.error = None;
                        this.cards_stored = Some(stored);
                    }
                    Err(e) => this.error = Some(format!("History unavailable: {e}").into()),
                }
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
    }

    fn load(&mut self, now: f64, selected: Key, name: (String, String), cx: &mut Context<Self>) {
        self.loading = true;
        self.attempt = Some((self.proc_period, selected, now));
        let period = self.proc_period;
        let live_from = self.trail.first().map_or(now, |(t, _)| *t) as i64;
        let task = cx
            .background_executor()
            .spawn(async move { load(period, now, live_from, selected, name) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(stored) => {
                        this.error = None;
                        this.stored = Some(stored);
                    }
                    Err(e) => this.error = Some(format!("History unavailable: {e}").into()),
                }
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
    }

    fn merge(&mut self, now: f64, cx: &App) {
        let live = self.live.read(cx);
        if self.cpu_meta.is_none() {
            self.cpu_meta = live
                .meta
                .as_ref()
                .and_then(|m| m.modules.get("cpu")?.info.clone())
                .and_then(|info| serde_json::from_value(info).ok());
        }
        let (from, to) = self.period.bounds(now);
        self.width_s = bucket_width(from, to, BUCKETS);
        let stored = self.cards_stored.as_ref().filter(|s| s.period == self.period);
        for card in Card::ALL {
            let history = stored.and_then(|s| s.cards.get(&card)).map_or(&[][..], Vec::as_slice);
            let merged = card.source().top_up(history, live, (from, to), self.width_s);
            self.cards.insert(card, merged.into());
        }
        self.span = self.period.span(now);
        let (from, to) = self.proc_period.bounds(now);
        self.proc_width_s = bucket_width(from, to, BUCKETS);
        let selected = self.inspected.as_ref().map(key);
        let stored = self
            .stored
            .as_ref()
            .filter(|s| s.period == self.proc_period && Some(s.key) == selected);
        let start = self.trail.first().map_or(f64::INFINITY, |(t, _)| *t);
        for field in FIELDS {
            let history = stored.and_then(|s| s.fields.get(&field)).map_or(&[][..], Vec::as_slice);
            let points = self
                .trail
                .iter()
                .filter_map(|(t, p)| Some(((t * 1000.).round() as i64, field_value(p, field)?)));
            let merged = top_up(history, start, points, (from, to), self.proc_width_s);
            self.fields.insert(field, merged.into());
        }
        self.proc_span = self.proc_period.span(now);
        self.version += 1;
    }

    fn data<K: std::hash::Hash + Eq>(map: &HashMap<K, Rc<[Bucket]>>, k: K) -> Rc<[Bucket]> {
        map.get(&k).cloned().unwrap_or_else(|| Rc::from(Vec::new()))
    }

    fn peak(&self, card: Card) -> Option<f64> {
        let (from, to) = self.span;
        Self::data(&self.cards, card)
            .iter()
            .filter(|b| b.t as f64 + self.width_s as f64 >= from && b.t as f64 <= to)
            .map(|b| b.max)
            .reduce(f64::max)
    }

    fn spark(&self, card: Card, color: Hsla) -> Sparkline {
        let gap = (self.width_s as f64 * 1.5).max(5.);
        Sparkline::new(
            ("processes-spark", card as usize),
            Self::data(&self.cards, card),
            color,
            self.span,
            self.width_s as f64,
            gap,
        )
    }
}

/// A captioned monospace value with a Copy button, or `absent` dimmed when there is nothing to copy.
/// why.rs words its notes as clauses; they stand alone here.
pub(crate) fn sentence_case(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn value_row(value: String, detail: Option<String>, cx: &App) -> impl IntoElement {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_baseline()
        .gap(rem_px(6.))
        .child(
            div()
                .flex_shrink_0()
                .text_size(t.card_value)
                .font_weight(t.weight_semibold)
                .font_features(t.numbers.clone())
                .child(value),
        )
        .child(div().flex_1())
        .children(detail.map(|d| caption(d, cx).min_w_0().truncate().font_features(t.numbers.clone())))
}

impl Processes {
    fn expand(&self, card: Card) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
        opener(self.me.clone(), card, |this, card, cx| Some(this.detail(*card, cx)))
    }

    fn detail(&self, card: Card, cx: &App) -> Detail {
        let t = theme(cx);
        let (title, icon, unit, y, color, meaning, method) = match card {
            Card::Cpu => (
                "CPU usage",
                IconName::Cpu,
                Unit::Percent,
                YScale::Fixed(0., 100.),
                t.green,
                "The share of all logical CPUs that was busy. A long run near 100% means work is queueing for \
                 the processor.",
                "From /proc/stat: the change in busy time across all CPUs between two samples, divided by the \
                 change in total time. Busy is everything except idle and I/O wait.",
            ),
            Card::Load => (
                "Load average",
                IconName::Activity,
                Unit::Count,
                YScale::Zero,
                t.orange,
                "The average number of tasks running or waiting to run, plus those in uninterruptible sleep, \
                 usually waiting for disk. Above the number of logical CPUs, work is queueing.",
                "The kernel's exponentially damped 1-minute load average from /proc/loadavg, read at each sample.",
            ),
            Card::Temp => (
                "CPU temperature",
                IconName::Thermometer,
                Unit::Celsius,
                YScale::Fit(10.),
                t.orange,
                "The processor package temperature. Sustained readings near its limit make it lower its clocks.",
                "The CPU package sensor (coretemp or k10temp) from /sys/class/hwmon, in degrees Celsius.",
            ),
        };
        Detail {
            title: title.into(),
            icon,
            unit,
            y,
            fill: card == Card::Cpu,
            lines: vec![Series {
                label: title.into(),
                color,
                source: card.source(),
            }],
            rules: vec![],
            ticks: None,
            meaning,
            method,
            scope: Scope::Processes,
            live: self.live.clone(),
        }
    }

    fn header(&self, sample: Option<&Sample>, room: Pixels, window: &Window, cx: &App) -> impl IntoElement {
        let t = theme(cx);
        let cpu = sample.and_then(|s| s.cpu.as_ref());
        let load = sample.and_then(|s| s.system.as_ref()).map(|s| s.load);
        let cores = cpu.and_then(|c| c.core_pct.clone()).unwrap_or_default();
        let groups = Groups::new(self.cpu_meta.as_ref(), t);
        let bars = cores
            .iter()
            .enumerate()
            .map(|(i, &pct)| {
                let (group, color) = groups
                    .of(i as u32)
                    .map_or(("CPU".into(), t.blue), |g| (g.0.clone(), g.1));
                CoreBar { pct, color, group }
            })
            .collect();
        let core_legend = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(rem_px(10.))
            .children(groups.groups.iter().map(|(label, color, cpus)| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(5.))
                    .text_size(t.small_caption)
                    .text_color(t.text_secondary)
                    .font_features(t.numbers.clone())
                    .child(div().size(rem_px(8.)).rounded(px(2.)).bg(*color))
                    .child(format!("{label} · {} · {:.0}%", cpus.len(), Groups::mean(&cores, cpus)))
            }));
        let topology = self.cpu_meta.as_ref().map(|m| &m.topology);
        let cores_label = topology
            .and_then(|t| t.cores)
            .map(|c| format!("{c} cores"))
            .unwrap_or_default();
        let total = cpu.map(|c| c.total_pct);
        let split = cpu.map(|c| {
            format!(
                "{:.0}% user · {:.0}% sys",
                c.breakdown_pct.user + c.breakdown_pct.nice,
                c.breakdown_pct.system + c.breakdown_pct.irq + c.breakdown_pct.softirq
            )
        });
        let temp = cpu.and_then(|c| c.temp_c);
        let peak = |card: Card, unit: Unit| self.peak(card).map(|v| format!("peak {}", unit.format(v)));
        let with_peak = |spark: Sparkline, label: Option<String>| match label {
            Some(label) => spark.caption(label),
            None => spark,
        };
        let past = self.past.at.is_some();
        let count = match past {
            true => Some(self.rows(cx).model.table.len() as u64).filter(|&n| n > 0),
            false => self.feed.read(cx).table().map(|t| t.count),
        };
        // the cards' big figures are read now, whatever the table shows
        let now = |detail: Option<String>| if past { Some("now".into()) } else { detail };
        let cpu_color = cpu_colour(total.unwrap_or(0.), t);
        let cards = room - t.page_padding * 2.;
        let whole = !layout::short(window) || layout::one_row(4, cards, window);
        let cpu_value = total.map_or("–".into(), |v| format!("{v:.0}%"));
        let cpu_name = card_name("CPU usage", &cpu_value, &self.spark(Card::Cpu, cpu_color), |v| {
            Unit::Percent.format(v)
        });
        let load_value = load.map_or("–".into(), |l| format!("{:.2}", l[0]));
        let load_name = card_name("Load average", &load_value, &self.spark(Card::Load, t.orange), |v| {
            format!("{v:.2}")
        });
        let temp_value = temp.map_or("–".into(), |v| Unit::Celsius.format(v));
        let temp_name = card_name("CPU temperature", &temp_value, &self.spark(Card::Temp, t.orange), |v| {
            Unit::Celsius.format(v)
        });
        div()
            .flex()
            .flex_col()
            .gap(rem_px(10.))
            .px(t.page_padding)
            .pt(rem_px(14.))
            .pb(rem_px(10.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_x(rem_px(10.))
                    .gap_y(rem_px(6.))
                    .children(views::switch(Tab::Processes, cx))
                    .child(caption(cores_label, cx))
                    .child(div().flex_1())
                    .child(range_picker(Scope::Processes)),
            )
            .children(not_kept(Scope::Processes, cx))
            .child(
                layout::cards(4, cards, window)
                    .child(
                        card("card-cpu", "CPU usage", cpu_color, cx)
                            .role(Role::Button)
                            .aria_label(cpu_name)
                            .on_click(self.expand(Card::Cpu))
                            .child(value_row(cpu_value, now(split), cx))
                            .child(with_peak(
                                self.spark(Card::Cpu, cpu_color).fixed(100., "100%"),
                                peak(Card::Cpu, Unit::Percent),
                            )),
                    )
                    .child(
                        card("card-cores", "Cores", t.blue, cx)
                            .role(Role::Button)
                            .aria_label("Cores")
                            .on_click(self.expand(Card::Cpu))
                            .child(core_bars(bars, px(58.), cx))
                            .child(core_legend),
                    )
                    .children(whole.then(|| {
                        card("card-load", "Load average", t.orange, cx)
                            .role(Role::Button)
                            .aria_label(load_name)
                            .on_click(self.expand(Card::Load))
                            .child(value_row(
                                load_value,
                                now(load.map(|l| format!("5 min {:.2} · 15 min {:.2}", l[1], l[2]))),
                                cx,
                            ))
                            .child(with_peak(
                                self.spark(Card::Load, t.orange),
                                self.peak(Card::Load).map(|v| format!("peak {v:.2}")),
                            ))
                    }))
                    .children(whole.then(|| {
                        card("card-temp", "CPU temperature", t.orange, cx)
                            .role(Role::Button)
                            .aria_label(temp_name)
                            .on_click(self.expand(Card::Temp))
                            .child(value_row(temp_value, now(None), cx))
                            .child(with_peak(
                                self.spark(Card::Temp, t.orange),
                                peak(Card::Temp, Unit::Celsius),
                            ))
                    })),
            )
            .child(
                caption_said(count.map_or(String::new(), |c| format!("{c} processes")), cx)
                    .font_features(t.numbers.clone())
                    .when_some(self.error.clone(), |d, e| {
                        d.child(div().text_color(t.ink(t.orange)).child(e))
                    }),
            )
    }

    fn toolbar(&self, tight: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let hierarchy = self.rows(cx).model.hierarchy;
        let (selected, open) = (self.inspected.is_some(), self.inspector_open());
        let this = cx.entity().downgrade();
        let search = self.search.as_ref().map(|search| {
            div()
                .relative()
                .w(rem_px(380.))
                .min_w(rem_px(160.))
                .h(CONTROL_HEIGHT)
                .flex()
                .items_center()
                .px(rem_px(4.))
                .rounded(rem_px(8.))
                .bg(t.window)
                .border_1()
                .border_color(t.control_border)
                .child(
                    Input::new(search)
                        .appearance(false)
                        .cleanable(true)
                        .prefix(Icon::new(IconName::Search).small().text_color(t.text_secondary)),
                )
                .child(field_ring(search, rem_px(8.)))
        });
        let labelled = |b: Button, name: &'static str| match tight {
            true => button::named(b, name).w(CONTROL_HEIGHT),
            false => b.px(rem_px(12.)).label(name),
        };
        let button = |id: &'static str| pill(Button::new(id).ghost().small(), t).font_weight(t.weight_medium);
        toolbar(cx)
            .flex_nowrap()
            .h(rem_px(TOOLBAR_HEIGHT))
            .px(rem_px(12.))
            .bg(t.panel)
            .border_t_1()
            .border_b_1()
            .children(search)
            .child(div().flex_1())
            .child(
                button("hierarchy")
                    .icon(Icon::new(IconName::ListTree))
                    .map(|b| labelled(b, "Hierarchy"))
                    .when(hierarchy, |b| b.bg(t.strip_active).border_color(t.strip_border))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_hierarchy(cx))),
            )
            .child(
                button("columns")
                    .icon(Icon::new(IconName::Columns3))
                    .map(|b| labelled(b, "Columns"))
                    .dropdown_caret(!tight)
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, cx| {
                        let Some(screen) = this.upgrade() else {
                            return menu;
                        };
                        let shown = screen.read(cx).picked(cx);
                        for col in Col::ALL {
                            let screen = screen.downgrade();
                            menu = menu.item(
                                PopupMenuItem::new(col.label())
                                    .checked(shown.contains(&col))
                                    .disabled(col == Col::Process)
                                    .on_click(move |_, _, cx| {
                                        screen.update(cx, |this, cx| this.set_column(col, cx)).ok();
                                    }),
                            );
                        }
                        let screen = screen.downgrade();
                        menu.separator()
                            .item(PopupMenuItem::new("Reset to default").on_click(move |_, _, cx| {
                                screen.update(cx, |this, cx| this.reset_columns(cx)).ok();
                            }))
                    }),
            )
            .child(
                inspector_button(button("inspector-toggle"), "process", selected, open)
                    .w(CONTROL_HEIGHT)
                    .when(open, |b| b.bg(t.strip_active).border_color(t.strip_border))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_inspector(cx))),
            )
    }

    fn chart(&self, i: usize) -> TrendChart {
        let gap = (self.proc_width_s as f64 * 1.5).max(RECORD_INTERVAL_S * 2.5);
        TrendChart::new(
            self.charts[i].clone(),
            self.version,
            self.proc_span,
            self.proc_width_s as f64,
            gap,
        )
        .picks(Scope::Process)
        .reading(self.loading)
        .when(self.proc_period.live(), TrendChart::relative_axis)
        .y(YScale::Zero)
        .height(px(CHART_HEIGHT))
    }

    /// Why it's running: the sentence, the chain, what ending it does, the unit's actions and the evidence.
    fn why_section(&self, running: bool, this: WeakEntity<Self>, cx: &App) -> Option<Div> {
        let e = self.why.as_ref()?;
        let t = theme(cx);
        let section = section(IconName::Waypoints, "Why it's running", cx);
        let Some(why) = &e.why else {
            return Some(section);
        };
        let selected = e.key;
        let chain = why.chain.iter().take(4).enumerate().map(|(i, line)| {
            let full = SharedString::from(line.clone());
            div()
                .id(("why-chain", i))
                .flex()
                .flex_row()
                .min_w_0()
                .pl(rem_px(14. * i.saturating_sub(1) as f32))
                .text_size(t.caption)
                .text_color(t.text_secondary)
                .font_features(t.numbers.clone())
                .when(i > 0, |d| d.child(div().flex_shrink_0().pr(rem_px(5.)).child("└")))
                .child(div().min_w_0().truncate().child(said(full.clone())))
                .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
        });
        let ending = why.if_you_end.clone().filter(|_| running).map(|line| {
            div()
                .flex()
                .flex_col()
                .gap(rem_px(2.))
                .child(caption_said("If you end it", cx))
                .child(div().text_size(t.caption).child(said(line)))
        });
        let notes: Vec<String> = if e.complete {
            why.notes.iter().map(|n| sentence_case(n)).collect()
        } else {
            vec!["Looking up details…".into()]
        };
        let a = &why.actions;
        let last = self.unit_action.as_ref().filter(|(k, ..)| *k == selected);
        let busy = last.is_some_and(|(_, _, r)| r.is_none());
        let unit_button = |verb: UnitVerb, icon: IconName, unit: &str| {
            let (this, unit, user) = (this.clone(), unit.to_owned(), a.user);
            action(verb.verb(), icon, verb.label())
                .disabled(busy)
                .on_click(move |_, window, cx| {
                    confirm_unit(this.clone(), selected, verb, unit.clone(), user, window, cx)
                })
        };
        let buttons = a.unit.as_deref().map(|unit| {
            let query = unit_logs_query(unit);
            actions()
                .when(a.stop, |d| {
                    d.child(unit_button(UnitVerb::Stop, IconName::CircleStop, unit))
                })
                .when(a.restart, |d| {
                    d.child(unit_button(UnitVerb::Restart, IconName::RotateCw, unit))
                })
                .when(a.disable, |d| {
                    d.child(unit_button(UnitVerb::Disable, IconName::Ban, unit))
                })
                .child(
                    action("why-logs", IconName::FileText, "Logs for this unit").on_click(move |_, _, cx| {
                        navigate(Tab::Logs, View::Main, Subject::LogQuery(query.clone()).into(), cx)
                    }),
                )
        });
        let answer = last.zip(a.unit.as_deref()).map(|((_, verb, result), unit)| {
            let answer = match result {
                None => Outcome::Running(format!("{} {unit}…", verb.doing())),
                Some(Ok(())) => Outcome::Done(format!("{} {unit}", verb.done())),
                Some(Err(error)) => Outcome::Failed {
                    title: format!("Could not {} {unit}", verb.verb()),
                    error: error.clone(),
                },
            };
            outcome(answer, cx)
        });
        let container = a
            .container_command
            .clone()
            .map(|command| copyable("why-container", "To stop the container, run", Some(command), "", cx));
        let open = self.why_pref.evidence;
        let fold = (!why.evidence.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(rem_px(6.))
                .child(
                    ring::press(div().id("why-evidence"), "How sysman knows", t.blue)
                        .aria_expanded(open)
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem_px(4.))
                        .ml(rem_px(-2.))
                        .cursor_pointer()
                        .text_size(t.caption)
                        .text_color(t.text_secondary)
                        .hover(|d| d.text_color(t.text))
                        .child(
                            Icon::new(if open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .xsmall(),
                        )
                        .child("How sysman knows")
                        .on_click(move |_, _, cx| {
                            this.update(cx, |p, cx| p.toggle_evidence(cx)).ok();
                        }),
                )
                .when(open, |d| {
                    d.child(facts_card(cx).children(why.evidence.iter().map(|(k, v)| fact(k, v.clone(), 84., cx))))
                })
        });
        Some(
            section
                .child(body_said(why.sentence.clone(), cx))
                .children(why.facts.iter().map(|f| caption_said(f.clone(), cx)))
                .child(div().flex().flex_col().gap(rem_px(2.)).children(chain))
                .children(ending)
                .children(notes.into_iter().map(|n| caption_said(n, cx)))
                .children(buttons)
                .children(answer)
                .children(container)
                .children(fold),
        )
    }

    /// The sockets the inspected process listens on; for another user's process whose sockets the daemon could not
    /// match, why. `None` when it holds none, or before the answer.
    fn listening_section(&self, p: &Process, cx: &App) -> Option<Div> {
        let l = self.listening.as_ref().filter(|l| l.key == key(p))?;
        let Some(Ok(answer)) = &l.answer else {
            return None;
        };
        let section = section(IconName::Radio, "Listening on", cx);
        let held = held_by(answer, l.key);
        if held.is_empty() {
            let theirs = p.user.is_none() || p.user != self.rows(cx).me;
            let reason = answer.holders_error.as_ref().filter(|_| theirs)?;
            return Some(section.child(helper_hint(
                "listening-enable",
                format!("Its ports can't be seen: {reason}."),
                cx,
            )));
        }
        Some(section.child(sockets(held, cx)))
    }

    fn inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let close = this.clone();
        let cx: &App = cx;
        let t = theme(cx);
        let body = sections();
        // only while sliding out after a deselect
        let Some(p) = &self.inspected else {
            return body.into_any_element();
        };
        let icons = self.rows(cx).icons.clone();
        let running = self.rows(cx).model.selected_process().is_some();
        let stored = self
            .stored
            .as_ref()
            .filter(|s| s.period == self.proc_period && s.key == key(p));
        let past = self.past.at.is_some();
        let status = if past {
            Some(if running { OFF } else { "Not recorded at this moment." })
        } else if !running {
            Some("This process has exited; its last values are shown.")
        } else if stored.is_some_and(|s| s.proc_id.is_none()) {
            Some("No recorded history yet (it started less than 10 s ago); showing live samples only.")
        } else {
            None
        };
        let kv = |label: &'static str, value: String| fact(label, value, 64., cx);
        let why = self.why_section(running, this.clone(), cx);
        let what = self
            .what
            .as_ref()
            .filter(|w| w.0 == key(p))
            .and_then(|w| w.1.as_deref());
        let command = copyable(
            "copy-command",
            "Command line",
            Some(p.cmdline.clone()).filter(|c| !c.is_empty()),
            &format!("[{}]", p.comm),
            cx,
        );
        let amount = |v: Option<u64>| v.map_or_else(|| "–".into(), |v| Unit::BytesPerSec.format(v as f64));
        let known = facts_card(cx)
            .child(kv("User", p.user.clone().unwrap_or_else(|| "–".into())))
            .child(kv("Started", clock(p.start_time as f64, "%b %-d %H:%M:%S")));
        let recorded = past.then(|| {
            facts_card(cx)
                .child(kv("User", p.user.clone().unwrap_or_else(|| "–".into())))
                .child(kv("Started", clock(p.start_time as f64, "%b %-d %H:%M:%S")))
                .child(kv("CPU", format!("{:.1}%", p.cpu_pct)))
                .child(kv("Memory", bytes(p.rss_bytes as f64)))
                .child(kv("Threads", p.threads.to_string()))
                .child(kv("FDs", p.fds.map_or_else(|| "–".into(), |n| n.to_string())))
                .child(kv("Read", amount(p.read_bps)))
                .child(kv("Write", amount(p.write_bps)))
                .child(copyable(
                    "copy-command-then",
                    "Command line",
                    Some(p.cmdline.clone()).filter(|c| !c.is_empty()),
                    &format!("[{}]", p.comm),
                    cx,
                ))
        });
        let details = known
            .child(kv("State", format!("{} · {}", p.state, state_meaning(&p.state))))
            .child(kv(
                "Nice",
                match (p.nice, p.priority) {
                    (Some(nice), Some(priority)) => format!("{nice} · priority {priority}"),
                    _ => "–".into(),
                },
            ))
            .child(kv("CPU time", p.cpu_time_s.map_or_else(|| "–".into(), cpu_time)))
            .child(kv(
                "Virtual",
                p.vsize_bytes.map_or_else(|| "–".into(), |v| bytes(v as f64)),
            ))
            .child(copyable(
                "copy-path",
                "Path",
                p.exe.clone(),
                if p.cmdline.is_empty() {
                    "–"
                } else {
                    "– (not permitted)"
                },
                cx,
            ))
            .child(command);
        let details = match recorded {
            Some(recorded) => running.then_some(recorded),
            None => Some(details),
        };
        let swatch = |color: Hsla, label: &'static str| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .text_size(t.small_caption)
                .text_color(t.text_secondary)
                .child(dot(color, 6.))
                .child(label)
        };
        let field = |f: ProcField| Self::data(&self.fields, f);
        let earlier_of = self
            .stored
            .as_ref()
            .filter(|s| s.period == self.proc_period && s.key == key(p) && s.earlier_runs > 0);
        let earlier = |f: ProcField| -> Rc<[Bucket]> {
            earlier_of
                .and_then(|s| s.earlier.get(&f))
                .map_or_else(|| Rc::from(Vec::new()), |b| Rc::from(b.as_slice()))
        };
        let runs = earlier_of.map_or(0, |s| s.earlier_runs);
        let fds_note = if p.fds.is_some() {
            "Open files, sockets and pipes. A steady climb can signal a handle leak."
        } else {
            "Not permitted: the collector cannot read another user's descriptors."
        };
        let io_note = if p.read_bps.is_some() {
            "Bytes read from and written to storage, per second."
        } else {
            "Not permitted: the collector cannot read another user's I/O."
        };
        body.child(title(
            app_icon(p.into(), &icons, app_icon::TITLE),
            p.comm.clone(),
            format!("PID {}", p.pid),
            move |_, cx| {
                close.update(cx, |this, cx| this.deselect(cx)).ok();
            },
            cx,
        ))
        .when(!past, |d| {
            d.child(widgets::about::what_is_it(what, None, cx))
                .children(why)
                .child(
                    actions()
                        .child(ask::action("process-ask", asked_of(p), None))
                        .child(did::action("process-did", did_by(p))),
                )
                .children((running && self.calm.read(cx).aimed()).then(|| self.calm.clone()))
        })
        .when(past, |d| {
            d.child(actions().child(did::action("process-did", did_by(p))))
                .children(status.map(|s| caption_said(s, cx).text_color(t.ink(t.orange))))
        })
        .children(details)
        .when(!past, |d| {
            d.children(self.listening_section(p, cx))
                .child(self.files.clone())
                .children(status.map(|s| caption_said(s, cx).text_color(t.ink(t.orange))))
        })
        .child(div().flex().child(range_picker(Scope::Process)))
        .children(not_kept(Scope::Process, cx))
        .when(runs > 0, |d| {
            let runs = if runs == 1 {
                "1 earlier run".to_owned()
            } else {
                format!("{runs} earlier runs")
            };
            d.child(caption_said(
                format!("Dashed lines: {runs} of the same command in this range, summed."),
                cx,
            ))
        })
        .child(chart_section(
            IconName::MemoryStick,
            "Memory (RSS)",
            self.chart(0)
                .dashed(earlier(ProcField::Rss), t.blue.opacity(0.5), "Earlier runs")
                .line(field(ProcField::Rss), t.blue, "RSS")
                .unit(Unit::Bytes),
            None,
            "Resident set size: pages in RAM, shared pages counted in full.",
            cx,
        ))
        .child(chart_section(
            IconName::Cpu,
            "CPU",
            self.chart(1)
                .dashed(earlier(ProcField::Cpu), t.green.opacity(0.5), "Earlier runs")
                .line(field(ProcField::Cpu), t.green, "CPU")
                .unit(Unit::Percent),
            None,
            "Percent of one core, from the CPU-time delta between scans; can exceed 100%.",
            cx,
        ))
        .child(chart_section(
            IconName::FileText,
            "File descriptors",
            self.chart(2)
                .dashed(earlier(ProcField::Fds), t.purple.opacity(0.5), "Earlier runs")
                .line(field(ProcField::Fds), t.purple, "FDs")
                .unit(Unit::Index),
            None,
            fds_note,
            cx,
        ))
        .child(chart_section(
            IconName::HardDrive,
            "Disk I/O",
            self.chart(3)
                .line(field(ProcField::Read), t.blue, "Read")
                .line(field(ProcField::Write), t.orange, "Write")
                .unit(Unit::BytesPerSec),
            Some(
                div()
                    .flex()
                    .flex_row()
                    .gap(rem_px(10.))
                    .child(swatch(t.blue, "Read"))
                    .child(swatch(t.orange, "Write"))
                    .into_any_element(),
            ),
            io_note,
            cx,
        ))
        .into_any_element()
    }

    /// Builds what needs a window: the table and the search field.
    fn ensure_widgets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_none() {
            let query = self.rows(cx).model.filter.clone();
            let search = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Filter by name or port:N")
                    .default_value(query)
            });
            cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = search.read(cx).value().to_string();
                    this.set_query(query, cx);
                }
            })
            .detach();
            self.search = Some(search);
        }
        if let Some(rows) = self.pending.take() {
            let line = rows.model.selected_line();
            let table = table::state(Table::new(rows), line, window, cx);
            cx.observe(&table, |this, _, cx| this.sync_selection(cx)).detach();
            self.table = Some(table);
        }
    }
}

impl Render for Processes {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_widgets(window, cx);
        let sample = self.live.read(cx).latest.clone();
        let room = layout::place(None, Some(&self.inspector), window, cx);
        let cols = self.cols(room / window.rem_size() * 16., cx);
        let mem_total = sample.as_ref().and_then(|s| s.memory.as_ref()).map(|m| m.total_bytes);
        if let Some(table) = &self.table {
            if table.read(cx).delegate().rows.mem_total != mem_total {
                table.update(cx, |state, _| state.delegate_mut().rows.mem_total = mem_total);
            }
            table::fit(table, cols, room, window, cx);
        }
        let toolbar = self
            .toolbar(room < window.rem_size() * TOOLBAR_LABELS, cx)
            .into_any_element();
        let inspector = sidebar::showing(&self.inspector, cx).then(|| {
            inspector("process-inspector", cx)
                .child(self.inspector(cx))
                .into_any_element()
        });
        let inspector = sidebar::sidebar(&self.inspector, inspector, window, cx);
        let bar = self.past_bar(cx);
        let rows = self.rows(cx);
        let selected = rows.model.selected_process();
        let past = self.past.at.is_some();
        let endable = !past && selected.is_some_and(|p| may_signal(p, rows.me.as_deref()));
        let t = theme(cx);
        let table = self.table.clone().expect("built above");
        let calm = self.calm.read(cx);
        let (pause, slow) = (calm.offers(Kind::Paused), calm.offers(Kind::Slowed));
        let (paused, slowed) = (calm.mark_of(Kind::Paused), calm.mark_of(Kind::Slowed));
        div()
            .size_full()
            .flex()
            .flex_row()
            .track_focus(&self.keys)
            .key_context(LIST_CONTEXT)
            .when_some(pause, |d, key| {
                d.on_action(cx.listener(move |this, _: &PauseProcess, window, cx| {
                    this.calm.update(cx, |c, cx| c.ask_to_pause(key, window, cx))
                }))
            })
            .when_some(slow, |d, key| {
                d.on_action(cx.listener(move |this, _: &SlowProcess, window, cx| {
                    this.calm.update(cx, |c, cx| c.slow(key, window, cx))
                }))
            })
            .when_some(paused, |d, mark| {
                d.on_action(cx.listener(move |this, _: &ContinueProcess, window, cx| {
                    this.calm.update(cx, |c, cx| c.undo(&mark, window, cx))
                }))
            })
            .when_some(slowed, |d, mark| {
                d.on_action(cx.listener(move |this, _: &RestoreProcess, window, cx| {
                    this.calm.update(cx, |c, cx| c.undo(&mark, window, cx))
                }))
            })
            .when(past, |d| {
                d.on_action(|_: &EndProcess, window, cx| Self::refuse(window, cx))
                    .on_action(|_: &KillProcess, window, cx| Self::refuse(window, cx))
                    .on_action(|_: &PauseProcess, window, cx| Self::refuse(window, cx))
                    .on_action(|_: &SlowProcess, window, cx| Self::refuse(window, cx))
                    .on_action(|_: &ContinueProcess, window, cx| Self::refuse(window, cx))
                    .on_action(|_: &RestoreProcess, window, cx| Self::refuse(window, cx))
                    .on_action(cx.listener(|this, _: &PreviousMoment, _, cx| this.move_in_time(false, cx)))
                    .on_action(cx.listener(|this, _: &NextMoment, _, cx| this.move_in_time(true, cx)))
            })
            .on_action(cx.listener(|this, _: &ToggleHierarchy, _, cx| this.toggle_hierarchy(cx)))
            .when(self.inspected.is_some(), |d| {
                d.on_action(cx.listener(|this, _: &ToggleDetails, _, cx| this.toggle_inspector(cx)))
                    .on_action(cx.listener(|this, _: &CopyRow, _, cx| this.copy_row(cx)))
            })
            .when(endable, |d| {
                d.on_action(cx.listener(|this, _: &EndProcess, window, cx| this.ask_to_end(Signal::Term, window, cx)))
                    .on_action(
                        cx.listener(|this, _: &KillProcess, window, cx| this.ask_to_end(Signal::Kill, window, cx)),
                    )
            })
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let selected = this.inspected.is_some();
                // a button in the screen has Enter for itself
                let on_list = this.keys.is_focused(window);
                match list_key(e) {
                    Some(ListKey::Close) if selected => this.deselect(cx),
                    _ if this.typing(window, cx) => return,
                    Some(ListKey::Close) if this.past.chosen.is_some() => this.back_to_live(cx),
                    Some(ListKey::Step(by)) => this.step(by, cx),
                    Some(ListKey::Open) if on_list && selected && !this.inspector_open() => this.toggle_inspector(cx),
                    Some(ListKey::Menu) if on_list && selected => crate::ui::widgets::rows::open_menu(window),
                    Some(ListKey::Copy) if on_list && selected => this.copy_row(cx),
                    None if on_list && selected && matches!(e.keystroke.key.as_str(), "left" | "right") => {
                        this.branch(e.keystroke.key == "right", cx);
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.header(sample.as_deref(), room, window, cx))
                    .child(toolbar)
                    .children(self.port_search.as_ref().map(|search| {
                        let strip = div()
                            .px(rem_px(12.))
                            .py(rem_px(3.))
                            .border_b_1()
                            .border_color(t.hairline);
                        match &search.line {
                            None => strip.child(caption_said(format!("Looking up port {}…", search.port), cx)),
                            Some((line, true)) => strip.child(helper_hint("port-enable", line.clone(), cx)),
                            Some((line, false)) => strip.child(caption_said(line.clone(), cx)),
                        }
                    }))
                    .children(bar)
                    .children(calm::strip(&self.calm, cx).filter(|_| !past).map(|strip| {
                        strip
                            .px(rem_px(12.))
                            .py(rem_px(3.))
                            .border_b_1()
                            .border_color(t.hairline)
                    }))
                    .when(!past && !helper::running(sample.as_deref()), |d| {
                        d.child(
                            div()
                                .px(rem_px(12.))
                                .py(rem_px(3.))
                                .border_b_1()
                                .border_color(t.hairline)
                                .child(helper_hint(
                                    "processes-enable",
                                    "Disk I/O and open files of other users' processes need the privileged helper",
                                    cx,
                                )),
                        )
                    })
                    .child(match self.past_instead(cx) {
                        Some(instead) => instead.into_any_element(),
                        None => table::table(&table, &self.keys, cx).into_any_element(),
                    }),
            )
            .child(inspector)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use schema::listeners::Protocol;

    use super::*;
    use crate::ui::shell::{Shell, settle, test_window};
    use crate::ui::widgets::table::{Rows, toggle_sort, widths};

    #[test]
    fn a_small_process_on_a_large_machine_still_shows_its_memory_share() {
        let pct = 100. * (47 << 20) as f64 / (128u64 << 30) as f64;
        assert_eq!(memory_share(pct), "0.04%", "47 MB of 128 GB is not 0.0%");
        assert_eq!(memory_share(0.004), "<0.01%");
        assert_eq!(memory_share(0.), "0%", "kernel threads own no memory");
        assert_eq!(memory_share(12.34), "12.3%");
    }

    #[test]
    fn earlier_runs_are_found_though_the_recorded_command_line_lost_its_password() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.db");
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(schema::db::SCHEMA).unwrap();
        conn.execute_batch(
            "INSERT INTO procs (id, pid, start_time, comm, cmdline, first_t, last_t) VALUES
             (1, 10, 100, 'app', 'app --token ***', 100, 200), (2, 11, 300, 'app', 'app --other', 300, 400),
             (3, 12, 500, 'app', 'app --token ***', 500, 600);",
        )
        .unwrap();
        let history = History::open(&path).unwrap();
        let live = ("app".to_owned(), "app --token invented".to_owned());
        assert_eq!(earlier_runs(&history, &live, 500, (0, 900), Some(3)).unwrap(), [1]);
        let unrecorded = ("app".to_owned(), "app --other".to_owned());
        assert_eq!(earlier_runs(&history, &unrecorded, 700, (0, 900), None).unwrap(), [2]);
    }

    fn proc(pid: u32, ppid: u32, comm: &str, rss: u64) -> Process {
        Process {
            pid,
            ppid,
            comm: comm.into(),
            state: "S".into(),
            threads: 1,
            rss_bytes: rss,
            cpu_pct: 0.,
            read_bps: None,
            write_bps: None,
            user: Some("me".into()),
            fds: None,
            net_rx_bps: None,
            net_tx_bps: None,
            cmdline: format!("/usr/bin/{comm} --flag"),
            start_time: 1000 + u64::from(pid),
            ..Default::default()
        }
    }

    fn shown(model: &Model) -> Vec<(u32, u16)> {
        model.lines.iter().map(|l| (model.table[l.row].pid, l.depth)).collect()
    }

    #[test]
    fn the_tree_nests_children_under_parents_in_sort_order() {
        let mut model = Model::new(true);
        model.set_table(vec![
            proc(1, 0, "init", 10),
            proc(20, 1, "small", 20),
            proc(30, 1, "big", 300),
            proc(31, 30, "child", 5),
            proc(40, 999, "orphan", 50),
        ]);
        assert_eq!(
            shown(&model),
            [(40, 0), (1, 0), (30, 1), (31, 2), (20, 1)],
            "memory descending within each parent; a row whose parent is gone is a root"
        );
        assert!(model.lines[1].children && !model.lines[4].children);

        model.collapsed.insert(key(&model.table[2]));
        model.rebuild();
        assert_eq!(
            shown(&model),
            [(40, 0), (1, 0), (30, 1), (20, 1)],
            "collapsing hides the subtree"
        );
    }

    #[test]
    fn a_parent_cycle_neither_hangs_nor_loses_rows() {
        let table = vec![proc(5, 6, "a", 1), proc(6, 5, "b", 2), proc(7, 7, "self", 3)];
        let order = [2, 1, 0];
        let lines = tree(&table, &order, &HashSet::new());
        let mut rows: Vec<usize> = lines.iter().map(|l| l.row).collect();
        rows.sort();
        assert_eq!(rows, [0, 1, 2], "every row appears exactly once");
        let collapsed: HashSet<Key> = [key(&table[1])].into();
        let lines = tree(&table, &order, &collapsed);
        assert_eq!(
            lines.iter().map(|l| l.row).collect::<Vec<_>>(),
            [2, 1],
            "a collapsed cycle member hides its partner instead of promoting it to a root"
        );
    }

    #[test]
    fn selection_follows_the_process_through_resorts_and_refreshes() {
        let mut model = Model::new(false);
        model.set_table(vec![proc(1, 0, "a", 100), proc(2, 0, "b", 300), proc(3, 0, "c", 200)]);
        model.selected = Some(key(&model.table[2]));
        assert_eq!(model.selected_line(), Some(1));

        model.sort = Col::Pid;
        model.descending = false;
        model.rebuild();
        assert_eq!(
            model.selected_line(),
            Some(2),
            "re-sorting moves the row, not the selection"
        );

        let mut next = vec![proc(4, 0, "d", 1), proc(3, 0, "c", 999), proc(1, 0, "a", 100)];
        next[1].cpu_pct = 50.;
        model.set_table(next.clone());
        assert_eq!(model.process(model.selected_line().unwrap()).unwrap().pid, 3);

        // The same pid reused by a new process is a different instance.
        next[1].start_time += 1;
        model.set_table(next);
        assert_eq!(model.selected_line(), None);
        assert_eq!(
            model.selected,
            Some((3, 1003)),
            "the key survives for when it reappears"
        );
    }

    #[test]
    fn equal_values_keep_a_stable_order() {
        let mut model = Model::new(false);
        model.set_table(vec![proc(9, 0, "x", 5), proc(3, 0, "y", 5), proc(5, 0, "z", 5)]);
        let first = shown(&model);
        model.set_table(vec![proc(5, 0, "z", 5), proc(9, 0, "x", 5), proc(3, 0, "y", 5)]);
        assert_eq!(shown(&model), first, "input order does not leak into ties");
        let mut a = proc(1, 0, "a", 1);
        let b = proc(2, 0, "b", 1);
        a.fds = Some(3);
        assert_eq!(
            compare(&a, &b, Col::Fds),
            Ordering::Greater,
            "an unreadable count sorts below any value"
        );
        assert_eq!(
            compare(&proc(1, 0, "Zed", 0), &proc(2, 0, "alpha", 0), Col::Process),
            Ordering::Greater
        );
    }

    #[test]
    fn net_columns_sit_after_fds_and_sort_absent_rates_lowest() {
        assert!(!Col::defaults(false).contains(&Col::NetRx));
        let cols = Col::defaults(true);
        let fds = cols.iter().position(|&c| c == Col::Fds).unwrap();
        assert_eq!(cols[fds + 1..fds + 3], [Col::NetRx, Col::NetTx]);
        let mut busy = proc(1, 0, "a", 1);
        busy.net_tx_bps = Some(10);
        assert_eq!(
            compare(&busy, &proc(2, 0, "b", 1), Col::NetTx),
            Ordering::Greater,
            "a process the helper has no rate for sorts below any rate"
        );
    }

    #[test]
    fn a_header_click_sorts_numbers_largest_first_and_text_a_first_then_reverses() {
        let start = (Col::Memory, true);
        let cpu = toggle_sort(start, Col::Cpu);
        assert_eq!(cpu, (Col::Cpu, true), "the busiest process is what one looks for first");
        assert_eq!(toggle_sort(cpu, Col::Cpu), (Col::Cpu, false));
        assert_eq!(
            toggle_sort((Col::Cpu, false), Col::Cpu),
            (Col::Cpu, true),
            "a third click flips back"
        );
        let user = toggle_sort(cpu, Col::User);
        assert_eq!(user, (Col::User, false), "names read A to Z");
        assert_eq!(toggle_sort(user, Col::User), (Col::User, true));
        assert_eq!(
            toggle_sort((Col::Cpu, false), Col::Started),
            (Col::Started, true),
            "newest first"
        );
    }

    #[test]
    fn picked_columns_and_sort_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.toml");
        let mut prefs = Prefs::load(path.clone());
        assert_eq!(load_columns(&prefs), None, "no choice yet: the defaults");
        let cols = toggle_column(&toggle_column(&Col::defaults(false), Col::Fds), Col::Ppid);
        save_columns(&mut prefs, Some(&cols));
        save_sort(&mut prefs, (Col::CpuTime, false));

        let mut prefs = Prefs::load(path.clone());
        let loaded = load_columns(&prefs).unwrap();
        assert_eq!(loaded, cols);
        assert!(!loaded.contains(&Col::Fds) && loaded.contains(&Col::Ppid));
        assert_eq!(load_sort(&prefs), Some((Col::CpuTime, false)));

        save_columns(&mut prefs, None);
        assert_eq!(
            load_columns(&Prefs::load(path)),
            None,
            "a reset follows the defaults again, so a later helper still brings the Net pair"
        );
    }

    #[test]
    fn the_process_column_cannot_be_hidden_and_unknown_names_are_dropped() {
        assert_eq!(
            toggle_column(&[Col::Pid, Col::Process], Col::Process),
            [Col::Pid, Col::Process],
            "it holds the tree and the icon"
        );
        assert_eq!(
            toggle_column(&[Col::Pid, Col::Process], Col::Memory),
            [Col::Pid, Col::Process, Col::Memory],
            "display order, not click order, with PID leading so ids line up at the left edge"
        );
        let dir = tempfile::tempdir().unwrap();
        let mut prefs = Prefs::load(dir.path().join("ui.toml"));
        // a file from a newer or older version may name columns this one does not know
        prefs.set(COLUMNS_KEY, &["pid", "gone", "user"]);
        assert_eq!(load_columns(&prefs), Some(vec![Col::Pid, Col::Process, Col::User]));
        prefs.set(COLUMNS_KEY, &["gone"]);
        assert_eq!(load_columns(&prefs), None);
    }

    #[test]
    fn the_inspector_shows_only_for_a_selection_and_remembers_being_folded() {
        let open = InspectorPref { collapsed: false };
        let folded = InspectorPref { collapsed: true };
        // with nothing selected an inspector could only be an empty pane
        assert!(!inspector_open(false, open));
        assert!(inspector_open(true, open));
        assert!(
            !inspector_open(true, folded),
            "a fold outlives the selection that showed it"
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.toml");
        let mut prefs = Prefs::load(path.clone());
        assert_eq!(load_inspector(&prefs), open);
        prefs.set(INSPECTOR_KEY, &folded);
        assert_eq!(load_inspector(&Prefs::load(path.clone())), folded);
        // a file written when the width was stored here still loads; the sidebar keeps the width now
        std::fs::write(&path, "[\"processes.inspector\"]\nwidth = 500.0\ncollapsed = true\n").unwrap();
        assert_eq!(load_inspector(&Prefs::load(path)), folded);
    }

    #[test]
    fn process_and_command_share_the_spare_width() {
        let cols = [Col::Process, Col::Memory, Col::Pid];
        let w = widths(&cols, 1000., 1.);
        assert_eq!(w.iter().sum::<f32>(), 1000., "the table fills its width");
        assert_eq!(w[1..], [Col::Memory.width(), Col::Pid.width()]);
        let w = widths(&[Col::Process, Col::Command, Col::Pid], 1076., 1.);
        assert_eq!(w, [400., 600., 76.]);
        let w = widths(&cols, 100., 1.);
        assert_eq!(
            w[0],
            Col::Process.width(),
            "too narrow: scroll rather than crush the name"
        );
    }

    #[test]
    fn cpu_time_reads_like_a_stopwatch() {
        assert_eq!(cpu_time(0.), "0:00.00");
        assert_eq!(cpu_time(83.456), "1:23.46");
        assert_eq!(cpu_time(3600. + 125.), "1:02:05");
    }

    #[test]
    fn the_filter_matches_name_command_line_or_exact_pid() {
        let p = proc(4242, 1, "firefox", 1);
        assert!(matches(&p, "FIRE"));
        assert!(matches(&p, "usr/bin"), "command line");
        assert!(matches(&p, " 4242 "));
        assert!(!matches(&p, "424"), "a partial pid would match too much");
        assert!(matches(&p, ""));
        assert!(!matches(&p, "chrome"));

        let mut model = Model::new(true);
        model.set_table(vec![proc(1, 0, "init", 1), proc(2, 1, "firefox", 1)]);
        model.filter = "fire".into();
        model.rebuild();
        assert_eq!(
            shown(&model),
            [(2, 0)],
            "a match whose parent is filtered out becomes a root"
        );
    }

    #[test]
    fn only_an_exact_port_search_leaves_the_name_filter() {
        assert_eq!(port_query("port:631"), Some(631));
        assert_eq!(port_query(" port:22 "), Some(22));
        for typed in [
            "port:",
            "port:abc",
            "port:70000",
            "port:0",
            "port: 631",
            "port:631x",
            "sport:631",
            "Port",
        ] {
            assert_eq!(port_query(typed), None, "{typed:?} is not a port search");
        }

        // while it is asked, every process stays listed so its holder can be selected and scrolled to
        let p = proc(4242, 1, "firefox", 1);
        assert!(matches(&p, "port:631"));
        // a half-typed or mistyped port filters by name as before
        assert!(!matches(&p, "port:"));
        assert!(!matches(&p, "port:abc"));
        let mut q = proc(7, 1, "port:watch", 1);
        q.cmdline = "/usr/bin/port:watch".into();
        assert!(matches(&q, "port:w"), "a name containing port: still matches");
    }

    fn socket(protocol: Protocol, address: &str, port: u16, inode: u64, holders: &[(u32, &str)]) -> Listener {
        Listener {
            protocol,
            address: address.parse().unwrap(),
            port,
            uid: 0,
            inode,
            holders: holders
                .iter()
                .map(|&(pid, comm)| Holder {
                    pid,
                    start_time: 100 + pid as u64,
                    comm: comm.into(),
                })
                .collect(),
        }
    }

    #[test]
    fn the_listening_section_lists_only_this_instance_by_port() {
        let l = Listeners {
            listeners: vec![
                socket(Protocol::Tcp6, "::1", 631, 1, &[(812, "cupsd")]),
                socket(Protocol::Tcp, "127.0.0.1", 631, 2, &[(812, "cupsd")]),
                socket(Protocol::Udp, "224.0.0.251", 53, 3, &[(812, "cupsd")]),
                socket(Protocol::Udp, "224.0.0.251", 53, 5, &[(812, "cupsd")]),
                socket(Protocol::Tcp6, "127.0.0.1", 631, 6, &[(812, "cupsd")]),
                socket(Protocol::Tcp, "0.0.0.0", 22, 4, &[(900, "sshd")]),
            ],
            holders_error: None,
        };
        let held: Vec<_> = held_by(&l, (812, 912))
            .iter()
            .map(|s| (s.port, s.protocol, s.address.to_string()))
            .collect();
        // one row per thing the reader can tell apart: per-interface copies and a v4 socket in tcp6 read the same
        assert_eq!(
            held,
            [
                (53, Protocol::Udp, "224.0.0.251".into()),
                (631, Protocol::Tcp, "127.0.0.1".into()),
                (631, Protocol::Tcp6, "::1".into())
            ]
        );
        assert!(held_by(&l, (812, 1)).is_empty(), "a reused pid is another process");
    }

    #[test]
    fn a_port_search_selects_the_service_not_the_manager_keeping_its_socket() {
        let l = |listeners: Vec<Listener>, error: Option<&str>| Listeners {
            listeners,
            holders_error: error.map(str::to_owned),
        };
        let running = l(
            vec![
                socket(
                    Protocol::Tcp,
                    "0.0.0.0",
                    22,
                    1,
                    &[(1, "systemd"), (950, "sshd"), (900, "sshd")],
                ),
                socket(Protocol::Tcp6, "::", 22, 2, &[(1, "systemd")]),
            ],
            None,
        );
        match port_holder(22, &running) {
            PortFound::Process(h) => assert_eq!((h.pid, h.comm.as_str()), (900, "sshd")),
            other => panic!("{other:?}"),
        }

        let waiting = l(vec![socket(Protocol::Tcp, "0.0.0.0", 631, 1, &[(1, "systemd")])], None);
        assert_eq!(port_holder(631, &waiting), PortFound::Waiting { system: true });
        let user = l(
            vec![socket(Protocol::Tcp, "127.0.0.1", 8080, 1, &[(1500, "systemd")])],
            None,
        );
        assert_eq!(port_holder(8080, &user), PortFound::Waiting { system: false });

        let hidden = l(
            vec![socket(Protocol::Tcp, "0.0.0.0", 5432, 7, &[])],
            Some("sysman-helper is not running"),
        );
        assert_eq!(
            port_holder(5432, &hidden),
            PortFound::Unknown {
                uid: 0,
                helper: Some("sysman-helper is not running".into())
            }
        );
        let kernel = l(vec![socket(Protocol::Udp, "0.0.0.0", 51820, 0, &[])], Some("off"));
        assert_eq!(
            port_holder(51820, &kernel),
            PortFound::Kernel,
            "no helper would find a holder"
        );
        assert_eq!(port_holder(80, &running), PortFound::Nothing);
    }

    #[test]
    fn a_waiting_port_names_its_socket_unit_and_what_starts() {
        let unit = ("cups.socket".to_owned(), vec!["cups.service".to_owned()]);
        assert_eq!(
            port_line(631, &PortFound::Waiting { system: true }, Some(&unit), ""),
            "Port 631 is held by cups.socket; cups.service starts on the next connection."
        );
        assert_eq!(
            port_line(
                5432,
                &PortFound::Unknown {
                    uid: 0,
                    helper: Some("off".into())
                },
                None,
                "root"
            ),
            "Port 5432 is open, held by root; enable the helper to see which process."
        );
        assert_eq!(
            port_line(9, &PortFound::Nothing, None, ""),
            "Nothing is listening on port 9."
        );
    }

    #[test]
    fn only_our_own_processes_can_be_signalled() {
        let mut p = proc(1, 0, "x", 1);
        assert!(may_signal(&p, Some("me")));
        assert!(!may_signal(&p, Some("root")));
        assert!(!may_signal(&p, None), "an unknown current user may signal nothing");
        p.user = None;
        assert!(!may_signal(&p, Some("me")), "an unknown owner is not ours");
    }

    fn why(sentence: &str) -> Why {
        Why {
            cause: why::Cause::Orphan,
            sentence: sentence.into(),
            chain: Vec::new(),
            if_you_end: None,
            evidence: Vec::new(),
            notes: Vec::new(),
            facts: Vec::new(),
            actions: why::Actions::default(),
        }
    }

    #[test]
    fn a_late_answer_never_lands_on_another_process_or_over_the_full_one() {
        let (a, b) = ((10, 100), (11, 110));
        let shown = |e: &Option<Explained>| e.as_ref().and_then(|e| e.why.as_ref()).map(|w| w.sentence.clone());
        let mut current = Some(Explained {
            key: b,
            why: None,
            complete: false,
        });
        assert!(
            !accept(&mut current, a, why("for a"), true),
            "the selection moved on to b while a was being explained"
        );
        assert_eq!(shown(&current), None);
        assert!(accept(&mut current, b, why("full"), true));
        assert!(
            !accept(&mut current, b, why("cgroup only"), false),
            "the quick pass waits before it shows, so it can arrive after a fast full answer"
        );
        assert_eq!(shown(&current).as_deref(), Some("full"));
        assert!(
            accept(&mut current, b, why("after restart"), true),
            "a unit action explains the same process again"
        );
        assert_eq!(shown(&current).as_deref(), Some("after restart"));
        assert!(!accept(&mut None, b, why("deselected"), true));
    }

    #[test]
    fn the_evidence_fold_is_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.toml");
        let mut prefs = Prefs::load(path.clone());
        assert_eq!(load_why(&prefs), WhyPref { evidence: false }, "folded by default");
        prefs.set(WHY_KEY, &WhyPref { evidence: true });
        assert_eq!(load_why(&Prefs::load(path)), WhyPref { evidence: true });
    }

    struct Fixed(crate::data::systemd::Ran);

    impl Runner for Fixed {
        fn run(&self, _: &str, _: &[&str]) -> io::Result<crate::data::systemd::Ran> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn a_user_unit_goes_to_the_users_manager_and_a_system_unit_to_systemd() {
        assert_eq!(
            unit_args("stop", "pipewire.service", true),
            ["--user", "stop", "--", "pipewire.service"]
        );
        assert_eq!(
            unit_args("disable", "-cups.service", false),
            ["disable", "--", "-cups.service"],
            "a unit name is never read as an option"
        );
        let refused = Fixed(crate::data::systemd::Ran {
            ok: false,
            stdout: String::new(),
            stderr: "Failed to stop cups.service: Interactive authentication required.\n".into(),
        });
        let err = unit_action(&refused, UnitVerb::Stop, "cups.service", false).unwrap_err();
        assert!(
            err.contains("sudo systemctl stop cups.service"),
            "without a polkit agent it says what to run instead: {err}"
        );
        let ok = Fixed(crate::data::systemd::Ran {
            ok: true,
            ..Default::default()
        });
        assert_eq!(unit_action(&ok, UnitVerb::Restart, "cups.service", false), Ok(()));
    }

    #[test]
    fn the_logs_link_filters_to_exactly_that_unit() {
        use crate::data::logs::Query;
        for unit in [
            "sshd.service",
            "getty@tty1.service",
            r"systemd-fsck@dev-disk-by\x2duuid-1.service",
        ] {
            let q = Query::parse(&unit_logs_query(unit), 0, &jiff::tz::TimeZone::UTC);
            assert_eq!(q.only.units, [unit], "{unit}");
            assert!(
                q.only.text.is_empty() && q.problems.is_empty(),
                "{unit} must not become a free-text search"
            );
        }
    }

    struct Machine {
        restart: &'static str,
        main_pid: u32,
    }

    impl Probe for Machine {
        fn proc_file(&self, pid: u32, name: &str) -> io::Result<String> {
            match (pid, name) {
                (700, "cgroup") => Ok("0::/system.slice/demo.service\n".into()),
                _ => Err(io::ErrorKind::NotFound.into()),
            }
        }

        fn read(&self, _: &Path) -> io::Result<String> {
            Err(io::ErrorKind::NotFound.into())
        }

        fn data_dirs(&self) -> Vec<PathBuf> {
            Vec::new()
        }

        fn uid(&self) -> u32 {
            1000
        }

        fn unit(&self, _: &why::Unit) -> Result<why::UnitProps, String> {
            Ok(why::UnitProps {
                id: "demo.service".into(),
                unit_file_state: "enabled".into(),
                wanted_by: vec!["multi-user.target".into()],
                restart: self.restart.into(),
                main_pid: Some(self.main_pid),
                ..Default::default()
            })
        }

        fn session(&self, _: &str) -> Result<why::Session, String> {
            Err("none".into())
        }

        fn docker_name(&self, _: &str) -> Result<String, String> {
            Err("none".into())
        }

        fn exe_link(&self, _: u32) -> Option<String> {
            None
        }
    }

    #[test]
    fn ending_a_process_warns_only_when_systemd_brings_it_back() {
        let table = [proc(700, 1, "demo", 1), proc(1, 0, "systemd", 1)];
        let warns = |restart, main_pid| {
            let w = why::explain_with(&Machine { restart, main_pid }, 700, 1700, &table);
            w.if_you_end.as_deref().is_some_and(comes_back)
        };
        assert!(warns("always", 700));
        assert!(warns("on-failure", 700), "Force end brings it back");
        assert!(!warns("no", 700));
        assert!(
            !warns("always", 699),
            "only the main process's exit restarts the service"
        );
    }

    #[test]
    fn the_quick_pass_names_the_cause_without_asking_d_bus() {
        let proc_root = tempfile::tempdir().unwrap();
        std::fs::create_dir(proc_root.path().join("700")).unwrap();
        std::fs::write(proc_root.path().join("700/cgroup"), "0::/system.slice/demo.service\n").unwrap();
        let table = [proc(700, 1, "demo", 1), proc(1, 0, "systemd", 1)];
        let quick = Quick(why::Live {
            proc_root: proc_root.path().to_owned(),
        });
        let w = why::explain_with(&quick, 700, 1700, &table);
        assert!(w.sentence.contains("demo.service"), "{}", w.sentence);
        assert_eq!(
            w.actions.unit.as_deref(),
            Some("demo.service"),
            "the unit's actions show at once"
        );
    }

    fn feed(shell: &Entity<Shell>, rows: Vec<Process>, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| shell.feed_table(rows, cx));
        settle(cx);
    }

    fn go(tab: Tab, link: Link, cx: &mut VisualTestContext) {
        cx.update(|_, cx| navigate(tab, View::Main, link, cx));
        settle(cx);
    }

    fn on_screen(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> (Kept, Vec<u32>) {
        cx.read(|cx| {
            let screen = shell.read(cx).screen::<Processes>().expect("Processes is open");
            let screen = screen.read(cx);
            let pids = shown(&screen.rows(cx).model).into_iter().map(|(pid, _)| pid);
            (screen.keep(cx), pids.collect())
        })
    }

    #[gpui::test]
    fn leaving_and_coming_back_keeps_the_sort_the_filter_and_the_selection(cx: &mut TestAppContext) {
        let (shell, cx) = test_window(cx);
        let rows = || vec![proc(1, 0, "fire", 1), proc(2, 0, "fire", 2), proc(3, 0, "node", 3)];
        feed(&shell, rows(), cx);
        go(Tab::Processes, Link::default(), cx);
        shell.update(cx, |shell, cx| {
            shell.screen::<Processes>().unwrap().update(cx, |this, cx| {
                this.set_query("fire".into(), cx);
                this.with_rows(cx, |t| {
                    (t.model.sort, t.model.descending) = (Col::Pid, false);
                    t.model.rebuild();
                    t.model.selected = Some((2, 1002));
                });
                store(|p| save_sort(p, (Col::Pid, false)));
            })
        });
        settle(cx);
        let left = on_screen(&shell, cx);
        assert_eq!(left.1, [1, 2]);
        go(Tab::Gpu, Link::default(), cx);
        go(Tab::Processes, Link::default(), cx);
        assert_eq!(on_screen(&shell, cx), left);
        assert_eq!(left.0.wanted.unwrap().instance, Some((2, 1002)));
        store(|p| p.retain(|k| k != SORT_KEY));
    }

    #[gpui::test]
    fn the_list_is_worked_without_the_mouse(cx: &mut TestAppContext) {
        let (shell, cx) = test_window(cx);
        feed(&shell, (1..=60).map(|pid| proc(pid, 0, "fire", 1)).collect(), cx);
        go(Tab::Processes, Link::default(), cx);
        let screen = shell.read_with(cx, |s, _| s.screen::<Processes>().unwrap());
        let row = |cx: &mut VisualTestContext| {
            screen.read_with(cx, |this, cx| {
                let rows = &this.table.as_ref().unwrap().read(cx).delegate().rows;
                let selected = rows.selected().unwrap();
                (0..rows.count())
                    .position(|i| rows.key(i).as_ref() == Some(&selected))
                    .unwrap()
            })
        };
        for (keys, at) in [
            ("down", 0),
            ("down", 1),
            ("up", 0),
            ("end", 59),
            ("pageup", 39),
            ("home", 0),
            ("pagedown", 20),
        ] {
            cx.simulate_keystrokes(keys);
            settle(cx);
            assert_eq!(row(cx), at, "{keys}");
        }
        cx.simulate_keystrokes("ctrl-c");
        let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
        assert!(copied.starts_with("fire\t"), "{copied}");
        screen.update(cx, |this, cx| {
            if this.inspector_open() {
                this.toggle_inspector(cx);
            }
        });
        cx.simulate_keystrokes("enter");
        settle(cx);
        screen.read_with(cx, |this, _| assert!(this.inspector_open()));
        cx.simulate_keystrokes("/ home down");
        settle(cx);
        assert_eq!(row(cx), 20, "these belong to the field while it has the keys");
        cx.simulate_keystrokes("escape escape");
        settle(cx);
        screen.read_with(cx, |this, _| assert!(this.inspected.is_none()));
    }

    #[gpui::test]
    fn a_link_to_a_process_shows_it_whatever_the_filter_was(cx: &mut TestAppContext) {
        let (shell, cx) = test_window(cx);
        feed(&shell, vec![proc(1, 0, "fire", 1), proc(3, 0, "node", 3)], cx);
        go(Tab::Processes, Link::default(), cx);
        shell.update(cx, |shell, cx| {
            let screen = shell.screen::<Processes>().unwrap();
            screen.update(cx, |this, cx| this.set_query("fire".into(), cx))
        });
        go(Tab::Gpu, Link::default(), cx);
        let node = Subject::Process {
            comm: "node".into(),
            instance: Some((3, 1003)),
        };
        go(Tab::Processes, node.into(), cx);
        let (kept, shown) = on_screen(&shell, cx);
        assert_eq!((kept.wanted.unwrap().instance, shown.len()), (Some((3, 1003)), 2));
    }

    #[gpui::test]
    fn a_kept_selection_never_moves_to_a_process_that_reuses_the_pid(cx: &mut TestAppContext) {
        let (shell, cx) = test_window(cx);
        feed(&shell, vec![proc(7, 0, "fire", 1)], cx);
        let link = |instance| Subject::Process {
            comm: "fire".into(),
            instance: Some(instance),
        };
        go(Tab::Processes, link((7, 1007)).into(), cx);
        assert!(on_screen(&shell, cx).0.wanted.is_some());
        go(Tab::Gpu, Link::default(), cx);
        let mut reused = proc(7, 0, "fire", 1);
        reused.start_time += 500;
        feed(&shell, vec![reused.clone()], cx);
        go(Tab::Processes, Link::default(), cx);
        assert_eq!(on_screen(&shell, cx), (Kept::default(), vec![7]));
        go(Tab::Gpu, Link::default(), cx);
        go(Tab::Processes, link((7, 1007)).into(), cx);
        let wanted = on_screen(&shell, cx).0.wanted.unwrap();
        assert_eq!(wanted.instance, Some(key(&reused)));
    }

    #[gpui::test]
    fn a_row_taken_by_mouse_is_walked_on_by_keys(cx: &mut TestAppContext) {
        let (shell, cx) = test_window(cx);
        feed(&shell, (1..=6).map(|pid| proc(pid, 0, "fire", 1)).collect(), cx);
        go(Tab::Processes, Link::default(), cx);
        let screen = shell.read_with(cx, |s, _| s.screen::<Processes>().unwrap());
        let keys = screen.read_with(cx, |this, _| this.keys.clone());
        let selected = |cx: &mut VisualTestContext| screen.read_with(cx, |this, cx| this.rows(cx).model.selected);
        table::worked_by_mouse(keys, true, selected, cx);
    }

    #[gpui::test]
    fn a_branch_of_the_tree_is_opened_closed_and_climbed_by_arrows(cx: &mut TestAppContext) {
        use crate::ui::widgets::table::Rows;

        let (shell, cx) = test_window(cx);
        let table = vec![proc(1, 0, "init", 3), proc(2, 1, "shell", 2), proc(3, 2, "worker", 1)];
        feed(&shell, table, cx);
        go(Tab::Processes, Link::default(), cx);
        let screen = shell.read_with(cx, |s, _| s.screen::<Processes>().unwrap());
        screen.update(cx, |this, cx| {
            this.with_rows(cx, |t| {
                t.model.hierarchy = true;
                t.model.sort = Col::Pid;
                t.model.descending = false;
                t.model.rebuild();
            })
        });
        let keys = screen.read_with(cx, |this, _| this.keys.clone());
        cx.update(|window, cx| keys.focus(window, cx));
        settle(cx);
        let selected = |cx: &VisualTestContext| {
            screen.read_with(cx, |this, cx| {
                let rows = this.rows(cx);
                let at = table::selected_row(rows).expect("a row is selected");
                (rows.name(at, cx), rows.model.lines.len())
            })
        };
        cx.simulate_keystrokes("down down");
        settle(cx);
        let (row, shown) = selected(cx);
        assert!(
            row.starts_with("shell") && row.ends_with(", branch open, level 2"),
            "{row}"
        );
        assert_eq!(shown, 3);
        cx.simulate_keystrokes("left");
        let (row, shown) = selected(cx);
        assert!(
            row.starts_with("shell") && row.ends_with(", branch closed, level 2"),
            "{row}"
        );
        assert_eq!(shown, 2);
        cx.simulate_keystrokes("right");
        assert_eq!(selected(cx).1, 3);
        cx.simulate_keystrokes("down left");
        let (row, _) = selected(cx);
        assert!(row.starts_with("shell"), "a leaf climbs to its parent: {row}");
    }
}
