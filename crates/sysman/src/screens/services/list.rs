use std::cmp::Ordering;

use gpui::App;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, div,
};
use gpui_component::menu::PopupMenu;
use gpui_component::tooltip::Tooltip;
use gpui_kit_assets::IconName;

use crate::charts::format::bytes;
use crate::data::units::{self, Details, Id, State, Unit, Units};
use crate::data::why::unescape;
use crate::screens::processes::{Icons, cpu_time, started, wall_clock};
use crate::ui::ask;
use crate::ui::context::Subject;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::app_icon::service_icon;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, badge_said, status};
use crate::ui::widgets::table::{self, Col as _, absent_because, number, text};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Col {
    State,
    Name,
    Description,
    Since,
    Restarts,
    Cpu,
    Memory,
    Enabled,
}

impl Col {
    const ALL: [Col; 8] = [
        Self::State,
        Self::Name,
        Self::Description,
        Self::Since,
        Self::Restarts,
        Self::Cpu,
        Self::Memory,
        Self::Enabled,
    ];
    /// The first to stay when there is no room for all.
    const NEEDED: [Col; 8] = [
        Self::State,
        Self::Name,
        Self::Since,
        Self::Description,
        Self::Memory,
        Self::Enabled,
        Self::Cpu,
        Self::Restarts,
    ];

    /// `room` in pixels at the standard text size.
    pub fn fitting(room: f32) -> Vec<Col> {
        table::fitting(&Self::ALL, &Self::NEEDED, 2, room)
    }
}

pub const YOUR_ACCOUNT: &str = "Runs for your account, not for the whole system";

/// systemd's own words for how a unit starts, said in a sentence.
pub(super) fn explained(state: &str, user: bool) -> Option<SharedString> {
    matches!(state, "static" | "indirect" | "generated" | "transient")
        .then(|| units::starts(state, user).to_owned().into())
}

pub(super) fn why_blank(u: &Unit, col: Col) -> &'static str {
    match col {
        Col::Restarts if u.kind != "service" => "Only services are restarted",
        Col::Since | Col::Restarts | Col::Cpu | Col::Memory if matches!(u.active.as_str(), "inactive" | "failed") => {
            "It is not running"
        }
        _ => "Not known",
    }
}

impl table::Col for Col {
    fn key(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Name => "name",
            Self::Description => "description",
            Self::Since => "since",
            Self::Restarts => "restarts",
            Self::Cpu => "cpu",
            Self::Memory => "memory",
            Self::Enabled => "enabled",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::State => "State",
            Self::Name => "Name",
            Self::Description => "Description",
            Self::Since => "Since",
            Self::Restarts => "Restarts",
            Self::Cpu => "CPU time",
            Self::Memory => "Memory",
            Self::Enabled => "Enabled",
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::State => 112.,
            Self::Name => 190.,
            Self::Description => 190.,
            Self::Since => 80.,
            Self::Restarts => 86.,
            Self::Cpu => 92.,
            Self::Memory => 90.,
            Self::Enabled => 92.,
        }
    }

    fn share(self) -> f32 {
        match self {
            Self::Name => 1.,
            Self::Description => 1.2,
            _ => 0.,
        }
    }

    fn numeric(self) -> bool {
        matches!(self, Self::Since | Self::Restarts | Self::Cpu | Self::Memory)
    }

    fn leads(self) -> bool {
        self == Self::State
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Any,
    Failed,
    Starting,
    Running,
    Changed,
}

impl Status {
    pub const ALL: [Status; 5] = [Self::Any, Self::Failed, Self::Starting, Self::Running, Self::Changed];

    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "All",
            Self::Failed => "Failed",
            Self::Starting => "Starting",
            Self::Running => "Running",
            Self::Changed => "Changed since boot",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Any => IconName::List,
            Self::Failed => IconName::CircleX,
            Self::Starting => IconName::RefreshCw,
            Self::Running => IconName::Play,
            Self::Changed => IconName::Clock,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Services,
    Timers,
    Sockets,
    Paths,
    Mounts,
    Targets,
    Groups,
    Devices,
}

impl Kind {
    pub const ALL: [Kind; 8] = [
        Self::Services,
        Self::Timers,
        Self::Sockets,
        Self::Paths,
        Self::Mounts,
        Self::Targets,
        Self::Groups,
        Self::Devices,
    ];

    pub fn of(kind: &str) -> Self {
        match kind {
            "timer" => Self::Timers,
            "socket" => Self::Sockets,
            "path" => Self::Paths,
            "mount" | "automount" | "swap" => Self::Mounts,
            "target" => Self::Targets,
            "slice" | "scope" => Self::Groups,
            "device" => Self::Devices,
            _ => Self::Services,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Services => "Services",
            Self::Timers => "Timers",
            Self::Sockets => "Sockets",
            Self::Paths => "Watched paths",
            Self::Mounts => "Mounts and swap",
            Self::Targets => "Targets",
            Self::Groups => "Process groups",
            Self::Devices => "Devices",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Services => IconName::Layers,
            Self::Timers => IconName::Timer,
            Self::Sockets => IconName::Plug,
            Self::Paths => IconName::Search,
            Self::Mounts => IconName::HardDrive,
            Self::Targets => IconName::Crosshair,
            Self::Groups => IconName::Blocks,
            Self::Devices => IconName::Cpu,
        }
    }
}

/// Mid-sentence: "a system service", "your timer".
pub fn noun(u: &Unit) -> String {
    let kind = match u.kind.as_str() {
        "path" => "watched path",
        "slice" | "scope" => "process group",
        kind => kind,
    };
    let owner = if u.user { "user" } else { "system" };
    format!("{owner} {kind}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Owner {
    #[default]
    Both,
    System,
    User,
}

impl Owner {
    pub const ALL: [Owner; 3] = [Self::Both, Self::System, Self::User];

    pub fn label(self) -> &'static str {
        match self {
            Self::Both => "System and user",
            Self::System => "System",
            Self::User => "User",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Both => IconName::List,
            Self::System => IconName::Laptop,
            Self::User => IconName::AppWindow,
        }
    }

    pub fn takes(self, user: bool) -> bool {
        match self {
            Self::Both => true,
            Self::System => !user,
            Self::User => user,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Filter {
    pub status: Status,
    pub kind: Kind,
    pub owner: Owner,
    pub query: String,
}

/// When each manager finished starting, in microseconds: the system's, then the user's.
pub type StartedUp = [Option<u64>; 2];

pub fn changed(u: &Unit, started_up: StartedUp) -> bool {
    u.since
        .zip(started_up[usize::from(u.user)])
        .is_some_and(|(at, boot)| at > boot)
}

impl Filter {
    /// Failures of every kind stay in the default list: a mount that failed must not wait to be looked for.
    fn takes_kind(&self, u: &Unit) -> bool {
        Kind::of(&u.kind) == self.kind || (self.kind == Kind::Services && units::rank(u) == 0)
    }

    fn takes_status(&self, u: &Unit, started_up: StartedUp) -> bool {
        match self.status {
            Status::Any => true,
            Status::Failed => units::rank(u) == 0,
            Status::Starting => units::rank(u) == 1,
            Status::Running => units::rank(u) == 2,
            Status::Changed => changed(u, started_up),
        }
    }

    fn takes_text(&self, u: &Unit) -> bool {
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            // only named by another unit, with no file of its own
            return u.load != "not-found" || u.active != "inactive";
        }
        let name = u.name.to_lowercase();
        name.contains(&query)
            || unescape(&name).contains(&query)
            || u.description.to_lowercase().contains(&query)
            || u.main_pid.is_some_and(|p| p.to_string() == query)
    }

    pub fn takes(&self, u: &Unit, started_up: StartedUp) -> bool {
        self.owner.takes(u.user) && self.takes_kind(u) && self.takes_status(u, started_up) && self.takes_text(u)
    }
}

pub fn word(u: &Unit) -> (Tone, &'static str) {
    match (u.active.as_str(), u.sub.as_str(), u.load.as_str()) {
        ("failed", ..) => (Tone::Bad, "Failed"),
        ("activating", "auto-restart", _) => (Tone::Warning, "Restarting"),
        ("activating", ..) => (Tone::Warning, "Starting"),
        ("deactivating", ..) => (Tone::Warning, "Stopping"),
        ("reloading", ..) => (Tone::Notice, "Reloading"),
        ("active", "running", _) => (Tone::Good, "Running"),
        ("active", "exited", _) => (Tone::Quiet, "Done"),
        ("active", "listening", _) => (Tone::Good, "Listening"),
        ("active", "waiting", _) => (Tone::Good, "Waiting"),
        ("active", "mounted", _) => (Tone::Good, "Mounted"),
        ("active", ..) => (Tone::Good, "Active"),
        (_, _, "masked") => (Tone::Quiet, "Masked"),
        (_, _, "not-found") => (Tone::Quiet, "Not installed"),
        (_, _, "bad-setting" | "error") => (Tone::Warning, "Bad file"),
        _ => (Tone::Quiet, "Stopped"),
    }
}

/// `.service` goes without saying, as it does for `systemctl`.
pub fn asked_of(u: &Unit) -> (Subject, Option<u64>) {
    let (name, user) = (u.name.clone(), u.user);
    if u.active == "failed" {
        (Subject::Failed { name, user }, u.since)
    } else {
        (Subject::Unit { name, user }, None)
    }
}

pub fn display_name(u: &Unit) -> String {
    unescape(u.name.strip_suffix(".service").unwrap_or(&u.name))
}

fn compare(a: &Unit, b: &Unit, col: Col) -> Ordering {
    match col {
        Col::State => units::rank(a)
            .cmp(&units::rank(b))
            .then_with(|| word(a).1.cmp(word(b).1)),
        Col::Name => display_name(a).to_lowercase().cmp(&display_name(b).to_lowercase()),
        Col::Description => a.description.to_lowercase().cmp(&b.description.to_lowercase()),
        Col::Since => a.since.cmp(&b.since),
        Col::Restarts => a.restarts.cmp(&b.restarts),
        Col::Cpu => a.cpu_ns.cmp(&b.cpu_ns),
        Col::Memory => a.memory.cmp(&b.memory),
        Col::Enabled => a.file_state.cmp(&b.file_state),
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Counts {
    pub status: [usize; 5],
    pub kind: [usize; 8],
    pub owner: [usize; 3],
    /// Units whose times are not read yet, so how many changed is not known.
    pub unread: usize,
}

pub struct UnitRows {
    pub units: Units,
    pub filter: Filter,
    pub started_up: StartedUp,
    pub selected: Option<Id>,
    pub sort: (Col, bool),
    pub shown: Vec<Id>,
    pub counts: Counts,
}

impl UnitRows {
    pub fn new(filter: Filter) -> Self {
        Self {
            units: Units::default(),
            filter,
            started_up: [None; 2],
            selected: None,
            sort: (Col::State, false),
            shown: Vec::new(),
            counts: Counts::default(),
        }
    }

    pub fn rebuild(&mut self) {
        let (filter, started_up) = (&self.filter, self.started_up);
        let mut ordered = self.units.ordered();
        ordered.retain(|u| !self.mirrored(u));
        let (col, descending) = self.sort;
        let mut shown: Vec<&Unit> = ordered
            .iter()
            .copied()
            .filter(|u| filter.takes(u, started_up))
            .collect();
        if self.sort != (Col::State, false) {
            shown.sort_by(|a, b| {
                let by = compare(a, b, col);
                if descending { by.reverse() } else { by }
            });
        }
        self.shown = shown.into_iter().map(Unit::id).collect();
        self.counts = count(&ordered, filter, started_up);
    }

    /// A user's manager lists the machine's devices and mounts again.
    fn mirrored(&self, u: &Unit) -> bool {
        u.user
            && matches!(u.kind.as_str(), "device" | "mount" | "swap")
            && self.units.get(&Id { user: false, ..u.id() }).is_some()
    }

    pub fn unit(&self, row: usize) -> Option<&Unit> {
        self.units.get(self.shown.get(row)?)
    }

    pub fn row_of(&self, id: &Id) -> Option<usize> {
        self.shown.iter().position(|i| i == id)
    }

    pub fn unavailable(&self, user: bool) -> Option<&str> {
        match if user { &self.units.user } else { &self.units.system } {
            State::Unavailable(reason) => Some(reason),
            _ => None,
        }
    }

    pub fn unavailable_altogether(&self) -> bool {
        [false, true].iter().all(|user| self.unavailable(*user).is_some())
    }

    pub fn reading(&self) -> bool {
        [&self.units.system, &self.units.user].contains(&&State::Reading)
    }

    /// Units not loaded are left out: reading one makes systemd load it. A device has nothing to read.
    pub fn to_read(&self) -> Vec<Id> {
        let listed = self.units.ordered().into_iter().filter(|u| {
            let loaded = !u.load.is_empty() && u.load != "masked" && u.load != "not-found";
            loaded && u.kind != "device" && self.filter.takes_kind(u)
        });
        let mut ids: Vec<Id> = listed.map(Unit::id).collect();
        ids.extend(self.selected.clone());
        ids.sort();
        ids.dedup();
        ids
    }
}

/// Each group counts what clicking it would list, the search left aside.
fn count(units: &[&Unit], filter: &Filter, started_up: StartedUp) -> Counts {
    let of = |status: Status, kind: Kind, owner: Owner| Filter {
        status,
        kind,
        owner,
        query: String::new(),
    };
    let statuses = Status::ALL.map(|s| of(s, filter.kind, filter.owner));
    let kinds = Kind::ALL.map(|k| of(filter.status, k, filter.owner));
    let owners = Owner::ALL.map(|o| of(filter.status, filter.kind, o));
    let mut counts = Counts::default();
    for u in units {
        for (n, f) in counts.status.iter_mut().zip(&statuses) {
            *n += usize::from(f.takes(u, started_up));
        }
        for (n, f) in counts.kind.iter_mut().zip(&kinds) {
            *n += usize::from(f.takes(u, started_up));
        }
        for (n, f) in counts.owner.iter_mut().zip(&owners) {
            *n += usize::from(f.takes(u, started_up));
        }
        let waits = u.details == Details::Unread && u.load == "loaded" && u.kind != "device";
        counts.unread += usize::from(waits && statuses[0].takes(u, started_up));
    }
    counts
}

impl table::Rows for UnitRows {
    type Col = Col;
    type Key = Id;

    fn count(&self) -> usize {
        self.shown.len()
    }

    fn key(&self, row: usize) -> Option<Id> {
        self.shown.get(row).cloned()
    }

    fn selected(&self) -> Option<Id> {
        self.selected.clone()
    }

    fn select(&mut self, key: Option<Id>) {
        self.selected = key;
    }

    fn sort(&self) -> (Col, bool) {
        self.sort
    }

    fn set_sort(&mut self, sort: (Col, bool)) {
        self.sort = sort;
        self.rebuild();
    }

    fn name(&self, row: usize, _: &App) -> String {
        let Some(u) = self.unit(row) else {
            return String::new();
        };
        let mut said = format!("{}, {}", display_name(u), word(u).1.to_lowercase());
        if u.user {
            said.push_str(", a service of your user");
        }
        if let Some(memory) = u.memory {
            said = format!("{said}, {} of memory", bytes(memory as f64));
        }
        if let Some(n) = u.restarts.filter(|&n| n > 0) {
            said = format!("{said}, restarted {n} times");
        }
        said
    }

    fn cell(&self, row: usize, col: Col, cx: &mut Context<table::State<Self>>) -> AnyElement {
        let Some(u) = self.unit(row) else {
            return div().into_any_element();
        };
        let t = theme(cx);
        let absent = || match u.details {
            Details::Unread if u.load == "loaded" && col.numeric() => {
                let reading = div().text_color(t.text_tertiary).child("Reading…");
                div().w_full().flex().justify_end().child(reading).into_any_element()
            }
            _ => absent_because(row, col, why_blank(u, col), cx),
        };
        match col {
            Col::State => {
                let (tone, word) = word(u);
                let colour = match tone {
                    Tone::Bad | Tone::Warning => tone.colour(t),
                    Tone::Quiet => t.text_secondary,
                    _ => t.text,
                };
                status(tone.colour(t), word)
                    .text_color(t.ink(colour))
                    .into_any_element()
            }
            Col::Name => div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(6.))
                .min_w_0()
                .child(service_icon(&u.name, Kind::of(&u.kind).icon(), &Icons::index(cx), 18.))
                .child(div().min_w_0().truncate().child(display_name(u)))
                .children(
                    u.user
                        .then(|| badge_said("user", YOUR_ACCOUNT, t.text_secondary, cx).flex_shrink_0()),
                )
                .into_any_element(),
            Col::Description => text(u.description.clone(), t.text_secondary),
            Col::Since => u
                .since
                .map_or_else(absent, |us| number(started(us / 1_000_000, wall_clock()), cx)),
            Col::Restarts => u.restarts.map_or_else(absent, |n| number(n.to_string(), cx)),
            Col::Cpu => u.cpu_ns.map_or_else(absent, |ns| number(cpu_time(ns as f64 / 1e9), cx)),
            Col::Memory => u.memory.map_or_else(absent, |b| number(bytes(b as f64), cx)),
            Col::Enabled => match &u.file_state {
                Some(state) => match explained(state, u.user) {
                    Some(meaning) => div()
                        .id(("enabled", row))
                        .w_full()
                        .truncate()
                        .text_color(t.text_secondary)
                        .child(units::enabled(state).to_owned())
                        .tooltip(move |window, cx| Tooltip::new(meaning.clone()).build(window, cx))
                        .into_any_element(),
                    None => text(units::enabled(state).to_owned(), t.text_secondary),
                },
                None => absent(),
            },
        }
    }

    fn menu(&self, row: usize, menu: PopupMenu) -> PopupMenu {
        match self.unit(row) {
            Some(u) => {
                let (subject, at_us) = asked_of(u);
                menu.item(ask::menu_item(subject, at_us))
            }
            None => menu,
        }
    }

    fn empty(&self) -> &'static str {
        "No units"
    }
}
