use std::collections::HashSet;
use std::sync::Arc;

use gpui::{
    AnyElement, App, ClipboardItem, Context, ElementId, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use gpui_component::Icon;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_kit_assets::IconName;
use jiff::Timestamp;
use schema::connections::{Direction, Proto};

use super::model::{Key, Line, Model, Named, Phase, Port, PortKey, Ports, Row, age, direction_label, endpoint};
pub use crate::charts::format::plural;
use crate::charts::format::{Unit, bytes, thousands};
use crate::charts::trend::clock;
use crate::data::conn_history::Before;
use crate::data::connections::service;
use crate::data::desktop::IconIndex;
use crate::data::open_files::started_at;
use crate::data::why::unescape;
use crate::ui::ask;
use crate::ui::context::Subject;
use crate::ui::looks::Program;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::app_icon::{app_icon, no_app_icon, service_icon};
use crate::ui::widgets::mark::{count, count_said};
use crate::ui::widgets::save::{Export, tabbed};
use crate::ui::widgets::table::{self, Age, State, absent_because, disclosure, number, text};

const ICON: f32 = 18.;
const UNCOUNTED: &str = "The kernel counts no bytes for UDP";
const FIRST_READING: &str = "Known from the second reading on";

pub(super) fn no_tcp_figure(mut of: impl Iterator<Item = Proto>) -> &'static str {
    if of.all(|p| p == Proto::Udp) {
        "Only TCP connections have this"
    } else {
        "Not known"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Col {
    App,
    Remote,
    Down,
    Up,
    Total,
    Direction,
    State,
    User,
    RoundTrip,
    Retransmits,
    OpenFor,
    Owner,
    Received,
    Sent,
    Connections,
    Failed,
    First,
    Last,
}

impl Col {
    const LIVE: [Col; 11] = [
        Self::App,
        Self::Remote,
        Self::Down,
        Self::Up,
        Self::Total,
        Self::Direction,
        Self::State,
        Self::User,
        Self::RoundTrip,
        Self::Retransmits,
        Self::OpenFor,
    ];
    /// As the table has them, then as they give way.
    const PAST: [Col; 12] = [
        Self::App,
        Self::Remote,
        Self::Owner,
        Self::Received,
        Self::Sent,
        Self::Total,
        Self::Connections,
        Self::Failed,
        Self::Direction,
        Self::User,
        Self::First,
        Self::Last,
    ];
    const NEEDED: [Col; 12] = [
        Self::App,
        Self::Remote,
        Self::Total,
        Self::Last,
        Self::Connections,
        Self::Owner,
        Self::Failed,
        Self::First,
        Self::Received,
        Self::Sent,
        Self::Direction,
        Self::User,
    ];
}

impl table::Col for Col {
    fn key(self) -> &'static str {
        self.label()
    }

    fn meaning(self) -> Option<&'static str> {
        match self {
            Self::RoundTrip => Some("Time for an answer to come back"),
            Self::Retransmits => Some("Packets sent again because they seemed lost"),
            Self::OpenFor => Some("With +, it was open before sysman looked"),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::App => "App",
            Self::Remote => "Remote",
            Self::Down => "Down",
            Self::Up => "Up",
            Self::Total => "Total",
            Self::Direction => "Direction",
            Self::State => "State",
            Self::User => "User",
            Self::RoundTrip => "Round trip",
            Self::Retransmits => "Resent",
            Self::OpenFor => "Open for",
            Self::Owner => "Network owner",
            Self::Received => "Received",
            Self::Sent => "Sent",
            Self::Connections => "Connections",
            Self::Failed => "Failed",
            Self::First => "First",
            Self::Last => "Last",
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::App => 166.,
            Self::Remote => 158.,
            Self::Down | Self::Up => 86.,
            Self::State | Self::RoundTrip => 88.,
            Self::Total | Self::Direction | Self::Received | Self::Sent => 78.,
            Self::OpenFor => 80.,
            Self::User => 72.,
            Self::Retransmits | Self::Failed => 64.,
            Self::Owner => 190.,
            Self::Connections => 98.,
            Self::First | Self::Last => 104.,
        }
    }

    fn share(self) -> f32 {
        match self {
            Self::App => 2.,
            Self::Remote => 3.,
            Self::Owner => 2.,
            _ => 0.,
        }
    }

    fn numeric(self) -> bool {
        matches!(
            self,
            Self::Down
                | Self::Up
                | Self::Total
                | Self::RoundTrip
                | Self::Retransmits
                | Self::OpenFor
                | Self::Received
                | Self::Sent
                | Self::Connections
                | Self::Failed
                | Self::First
                | Self::Last
        )
    }

    fn leads(self) -> bool {
        self == Self::App
    }
}

pub fn round_trip(us: u64) -> String {
    Unit::Millis.format(us as f64 / 1000.)
}

pub fn program_icon(name: &str, named: Named, command: Option<&str>, icons: &IconIndex, height: f32) -> AnyElement {
    match named {
        Named::Process => app_icon(Program::new(name, command.unwrap_or_default()), icons, height),
        Named::Unit => service_icon(name, IconName::Layers, icons, height),
        Named::Nobody => no_app_icon(IconName::CircleSlash, height),
    }
}

fn name(text: impl Into<SharedString>) -> gpui::Div {
    div().min_w_0().truncate().child(text.into())
}

fn beside() -> gpui::Div {
    div().flex().flex_row().items_center().gap(rem_px(6.)).min_w_0()
}

pub fn when(t: i64) -> String {
    clock(t as f64, "%b %-d %H:%M")
}

#[derive(Default)]
pub struct Talking {
    pub model: Model,
    /// Shows what was recorded and not what is open.
    pub past: bool,
    pub icons: Arc<IconIndex>,
    pub commands: std::collections::HashMap<u32, String>,
}

impl Talking {
    /// The columns there is room for, in rems of 16 pixels.
    pub fn cols(&self, room: f32) -> Vec<Col> {
        let owned = |c: &Col| *c != Col::Owner || self.model.owners().is_some();
        let named = |cols: &[Col]| cols.iter().copied().filter(owned).collect::<Vec<_>>();
        let room = room - table::SCROLLBAR;
        let mut cols = if self.past {
            table::fitting(&named(&Col::PAST), &named(&Col::NEEDED), 3, room)
        } else {
            let mut all = Col::LIVE.to_vec();
            all.insert(2, Col::Owner);
            let first = [Col::App, Col::Remote, Col::Total];
            let rest = Col::LIVE.into_iter().filter(|c| !first.contains(c));
            let needed: Vec<Col> = first.into_iter().chain(rest).chain([Col::Owner]).collect();
            table::fitting(&named(&all), &named(&needed), 3, room)
        };
        // one direction alone reads as if the other were nothing
        for (down, up) in [(Col::Received, Col::Sent), (Col::Down, Col::Up)] {
            if !cols.contains(&up) {
                cols.retain(|c| *c != down);
            }
        }
        cols
    }

    pub fn icon(&self, r: &Row, height: f32) -> AnyElement {
        let command = r.c.pid.and_then(|pid| self.commands.get(&pid)).map(String::as_str);
        let command = command.or_else(|| r.past.as_ref()?.exe.as_deref());
        program_icon(&r.name, r.named, command.filter(|c| !c.is_empty()), &self.icons, height)
    }

    pub fn details(&self, row: usize) -> Option<String> {
        let (line, _) = self.line(row)?;
        let rows: Vec<&Row> = line.rows.iter().map(|&i| &self.model.rows[i]).collect();
        Some(if self.past {
            tabbed(&PAST, &rows.iter().map(|r| past_fields(r)).collect::<Vec<_>>())
        } else {
            tabbed(&TALKING, &rows.iter().map(|r| talking_fields(r)).collect::<Vec<_>>())
        })
    }

    fn line(&self, row: usize) -> Option<(&Line, &Row)> {
        let line = self.model.lines.get(row)?;
        Some((line, &self.model.rows[line.rows[0]]))
    }

    fn same<T: PartialEq>(&self, line: &Line, of: impl Fn(&Row) -> T) -> Option<T> {
        let mut values = line.rows.iter().map(|&i| of(&self.model.rows[i]));
        let first = values.next()?;
        values.all(|v| v == first).then_some(first)
    }

    fn app(&self, row: usize, line: &Line, r: &Row, cx: &mut Context<State<Self>>) -> AnyElement {
        let key = line.key;
        let arrow = self.model.grouped.then(|| {
            disclosure(
                row,
                line.depth,
                line.open,
                move |rows: &mut Self| rows.model.toggle(key),
                cx,
            )
        });
        let whole = !self.model.grouped || matches!(key, Key::App(_));
        let cell = beside().children(arrow);
        if whole {
            return cell
                .child(self.icon(r, ICON))
                .child(name(r.name.clone()))
                .when(line.rows.len() > 1 && !self.past, |d| {
                    let words = plural(line.rows.len(), "connection", "connections");
                    d.child(count_said(thousands(line.rows.len() as i64), words, cx))
                })
                .into_any_element();
        }
        let of = match key {
            Key::Remote(..) if self.past => {
                let rows = line.rows.iter().map(|&i| &self.model.rows[i].c);
                match rows.map(|c| c.remote.port).collect::<HashSet<_>>().len() {
                    1 if self.same(line, |r| r.c.proto).is_none() => "TCP and UDP".into(),
                    1 => "Both ways".into(),
                    n => plural(n, "port", "ports"),
                }
            }
            _ if self.past => r.c.proto.name().to_uppercase(),
            Key::Remote(..) => plural(line.rows.len(), "connection", "connections"),
            _ => format!("{} from {}", r.c.proto.name().to_uppercase(), r.c.local.port),
        };
        cell.child(name(of).text_color(theme(cx).text_secondary))
            .into_any_element()
    }

    fn remote(&self, line: &Line, r: &Row, cx: &App) -> AnyElement {
        let end = r.c.remote;
        let new = (line.sum.new > 0).then(|| {
            let (text, tip) = match line.sum.new {
                1 if line.sum.remotes == 1 => ("new".into(), "The first contact with this address on record".into()),
                n => {
                    let of = plural(n, "address was", "addresses were");
                    (
                        format!("{n} new"),
                        format!("{of} contacted for the first time on record"),
                    )
                }
            };
            count(text, cx)
                .id(ElementId::Name(format!("new-{:?}", line.key).into()))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        });
        if line.sum.remotes > 1 {
            let of = plural(line.sum.remotes, "address", "addresses");
            return beside()
                .child(name(of).text_color(theme(cx).text_secondary))
                .children(new)
                .into_any_element();
        }
        if r.past.as_ref().is_some_and(|p| p.folded) {
            return text("Further addresses, summed", theme(cx).text_secondary);
        }
        let service = self.same(line, Row::service).flatten();
        let ours = self.same(line, |r| r.c.direction) == Some(Direction::In);
        let one = self.same(line, |r| r.c.remote.port).is_some();
        let (address, about) = match (one && !(self.past && r.c.direction != Direction::Out), ours) {
            (false, false) => {
                let port = (one && self.past).then(|| format!("port {}", end.port));
                (end.addr.to_string(), service.map(str::to_owned).or(port))
            }
            (one, true) => {
                let to = service.map_or_else(|| r.c.local.port.to_string(), str::to_owned);
                let address = if one { endpoint(end) } else { end.addr.to_string() };
                (address, Some(format!("to {to}")))
            }
            (true, false) => (endpoint(end), service.map(str::to_owned)),
        };
        beside()
            .child(name(address))
            .children(
                about
                    .filter(|_| new.is_none())
                    .map(|s| div().flex_shrink_0().text_color(theme(cx).text_tertiary).child(s)),
            )
            .children(new)
            .into_any_element()
    }
}

impl table::Rows for Talking {
    type Col = Col;
    type Key = Key;

    fn count(&self) -> usize {
        self.model.lines.len()
    }

    fn key(&self, row: usize) -> Option<Key> {
        self.model.lines.get(row).map(|l| l.key)
    }

    fn selected(&self) -> Option<Key> {
        self.model.selected
    }

    fn select(&mut self, key: Option<Key>) {
        self.model.selected = key;
    }

    fn sort(&self) -> (Col, bool) {
        self.model.sort
    }

    fn set_sort(&mut self, sort: (Col, bool)) {
        self.model.sort = sort;
        self.model.rebuild();
    }

    fn name(&self, row: usize, _: &App) -> String {
        let Some((line, r)) = self.line(row) else {
            return String::new();
        };
        let mut said = r.name.to_string();
        if line.sum.remotes > 1 {
            said = format!("{said}, {} addresses", line.sum.remotes);
        } else {
            said = format!("{said}, to {} port {}", r.c.remote.addr, r.c.remote.port);
        }
        if let Some(total) = line.sum.total() {
            said = format!("{said}, {} moved", bytes(total as f64));
        }
        if let Some(phase) = self.same(line, |r| r.phase) {
            said = format!("{said}, {}", phase.label().to_lowercase());
        }
        said
    }

    fn cell(&self, row: usize, col: Col, cx: &mut Context<State<Self>>) -> AnyElement {
        let Some((line, r)) = self.line(row) else {
            return div().into_any_element();
        };
        let colour = theme(cx).text_secondary;
        let blank = || div().into_any_element();
        let uncounted = |cx: &App| {
            let why = if line.sum.uncounted == line.rows.len() {
                UNCOUNTED
            } else {
                FIRST_READING
            };
            absent_because(row, col, why, cx)
        };
        let rate = |v: Option<f64>, cx: &App| match v {
            Some(v) => div()
                .w_full()
                .when(v < 1., |d| d.text_color(theme(cx).text_tertiary))
                .child(number(Unit::BytesPerSec.format(v), cx))
                .into_any_element(),
            None => uncounted(cx),
        };
        match col {
            Col::App => self.app(row, line, r, cx),
            Col::Remote => self.remote(line, r, cx),
            Col::Down => rate(line.sum.down, cx),
            Col::Up => rate(line.sum.up, cx),
            Col::Total => match line.sum.total() {
                Some(n) => number(bytes(n as f64), cx),
                None => uncounted(cx),
            },
            Col::Direction => self
                .same(line, |r| r.c.direction)
                .map_or_else(|| text("Both", colour), |d| text(direction_label(d), colour)),
            Col::State => self
                .same(line, |r| r.phase)
                .map_or_else(|| text("Mixed", colour), |p| text(p.label(), colour)),
            Col::User => text(r.user(), colour),
            Col::RoundTrip if line.open.is_some() => blank(),
            Col::RoundTrip => match r.c.rtt_us {
                Some(us) => number(round_trip(us), cx),
                None => absent_because(
                    row,
                    col,
                    no_tcp_figure(line.rows.iter().map(|&i| self.model.rows[i].c.proto)),
                    cx,
                ),
            },
            Col::Retransmits => match line.sum.retransmits {
                Some(n) => number(n.to_string(), cx),
                None => absent_because(
                    row,
                    col,
                    no_tcp_figure(line.rows.iter().map(|&i| self.model.rows[i].c.proto)),
                    cx,
                ),
            },
            Col::Owner => match self.same(line, |r| r.owner.clone()) {
                Some(owner) => text(owner.unwrap_or_default(), colour),
                None => text("Several", theme(cx).text_tertiary),
            },
            Col::Received | Col::Sent => {
                let sum = &line.sum;
                match if col == Col::Sent { sum.sent } else { sum.received } {
                    Some(n) => number(bytes(n as f64), cx),
                    None => uncounted(cx),
                }
            }
            Col::Connections | Col::Failed => {
                let sum = &line.sum;
                let n = if col == Col::Failed { sum.failed } else { sum.count };
                div()
                    .w_full()
                    .when(n == 0, |d| d.text_color(theme(cx).text_tertiary))
                    .child(number(thousands(n as i64), cx))
                    .into_any_element()
            }
            Col::First => number(line.sum.first.map(when).unwrap_or_default(), cx),
            Col::Last => number(line.sum.last.map(when).unwrap_or_default(), cx),
            Col::OpenFor => {
                let oldest = line.rows.iter().map(|&i| &self.model.rows[i]).min_by_key(|r| r.seen);
                let r = oldest.unwrap_or(r);
                let so_far = age(self.model.now, r.seen);
                number(if r.before { format!("{so_far}+") } else { so_far }, cx)
            }
        }
    }

    fn age(&self, row: usize) -> Age {
        self.line(row)
            .and_then(|(line, _)| self.same(line, |r| r.age))
            .unwrap_or_default()
    }

    fn menu(&self, row: usize, menu: PopupMenu) -> PopupMenu {
        let Some((line, r)) = self.line(row) else {
            return menu;
        };
        let copied = self.details(row).unwrap_or_default();
        let known = line.sum.remotes == 1 && !r.past.as_ref().is_some_and(|p| p.folded);
        let stuck = (r.phase == Phase::Connecting && !self.past).then(|| asked_of(r));
        menu.when_some(stuck, |menu, subject| {
            menu.item(ask::menu_item(subject, None)).separator()
        })
        .when(known, |menu| {
            menu.item(copy("Copy address", r.c.remote.addr.to_string()))
        })
        .item(copy("Copy name", r.name.to_string()))
        .item(copy("Copy all details", copied))
    }

    fn empty(&self) -> &'static str {
        "No matching connections"
    }
}

/// For a connection that has not been made.
pub(super) fn asked_of(r: &Row) -> Subject {
    Subject::Connection {
        comm: r.name.to_string(),
        instance: r.c.pid.zip(r.c.start_ticks.and_then(started_at)),
        remote: endpoint(r.c.remote),
    }
}

fn copy(label: &'static str, text: String) -> PopupMenuItem {
    PopupMenuItem::new(label).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortCol {
    Port,
    App,
    Reach,
    Clients,
    Protocol,
    User,
}

impl PortCol {
    pub const ALL: [PortCol; 6] = [
        Self::Port,
        Self::App,
        Self::Reach,
        Self::Clients,
        Self::Protocol,
        Self::User,
    ];
    const NEEDED: [PortCol; 6] = [
        Self::Port,
        Self::App,
        Self::Reach,
        Self::User,
        Self::Clients,
        Self::Protocol,
    ];

    /// The columns there is room for, in rems of 16 pixels.
    pub fn fitting(room: f32) -> Vec<PortCol> {
        table::fitting(&Self::ALL, &Self::NEEDED, 3, room - table::SCROLLBAR)
    }
}

impl table::Col for PortCol {
    fn key(self) -> &'static str {
        self.label()
    }

    fn label(self) -> &'static str {
        match self {
            Self::Port => "Port",
            Self::App => "App",
            Self::Reach => "Reachable from",
            Self::Clients => "Connected now",
            Self::Protocol => "Protocol",
            Self::User => "User",
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::Port => 110.,
            Self::App => 144.,
            Self::Reach => 150.,
            Self::Clients => 170.,
            Self::Protocol => 80.,
            Self::User => 120.,
        }
    }

    fn share(self) -> f32 {
        match self {
            Self::App | Self::Clients => 2.,
            Self::Reach => 3.,
            _ => 0.,
        }
    }

    fn leads(self) -> bool {
        self == Self::Port
    }
}

#[derive(Default)]
pub struct Listening {
    pub ports: Ports,
    pub icons: Arc<IconIndex>,
}

impl table::Rows for Listening {
    type Col = PortCol;
    type Key = PortKey;

    fn count(&self) -> usize {
        self.ports.lines.len()
    }

    fn key(&self, row: usize) -> Option<PortKey> {
        self.port(row).map(Port::key)
    }

    fn selected(&self) -> Option<PortKey> {
        self.ports.selected
    }

    fn select(&mut self, key: Option<PortKey>) {
        self.ports.selected = key;
    }

    fn sort(&self) -> (PortCol, bool) {
        self.ports.sort
    }

    fn set_sort(&mut self, sort: (PortCol, bool)) {
        self.ports.sort = sort;
        self.ports.rebuild();
    }

    fn name(&self, row: usize, _: &App) -> String {
        let Some(p) = self.port(row) else {
            return String::new();
        };
        let proto = p.proto.name().to_uppercase();
        format!("{}, port {} {proto}, {}", p.name, p.port, p.reach_label())
    }

    fn cell(&self, row: usize, col: PortCol, cx: &mut Context<State<Self>>) -> AnyElement {
        let Some(p) = self.port(row) else {
            return div().into_any_element();
        };
        let colour = theme(cx).text_secondary;
        match col {
            PortCol::Port => beside()
                .child(div().flex_shrink_0().child(p.port.to_string()))
                .children(service(p.proto, p.port).map(|s| name(s).text_color(theme(cx).text_tertiary)))
                .into_any_element(),
            PortCol::App => beside()
                .child(program_icon(&p.name, p.named, None, &self.icons, ICON))
                .child(name(p.name.clone()))
                .when_some(p.note.clone(), |d, note| {
                    d.child(
                        div()
                            .id(("port-note", row))
                            .flex_shrink_0()
                            .child(
                                Icon::new(IconName::Info)
                                    .size(rem_px(12.))
                                    .text_color(theme(cx).ink(colour)),
                            )
                            .tooltip(move |window, cx| Tooltip::new(note.clone()).build(window, cx)),
                    )
                })
                .into_any_element(),
            PortCol::Reach => text(p.reach_label(), theme(cx).text),
            PortCol::Clients if p.clients.is_empty() && p.proto == Proto::Udp => {
                absent_because(row, col, "UDP has no connections to count here", cx)
            }
            PortCol::Clients if p.clients.is_empty() => text("Nobody", theme(cx).text_tertiary),
            PortCol::Clients => match &p.clients[..] {
                [one] => text(one.label(), theme(cx).text),
                many => text(plural(many.len(), "connection", "connections"), theme(cx).text),
            },
            PortCol::Protocol => text(p.proto.name().to_uppercase(), colour),
            PortCol::User => text(p.user.clone(), colour),
        }
    }

    fn menu(&self, row: usize, menu: PopupMenu) -> PopupMenu {
        let Some(p) = self.port(row) else {
            return menu;
        };
        menu.item(copy("Copy port", p.port.to_string()))
            .item(copy("Copy name", p.name.to_string()))
            .item(copy("Copy all details", self.details(row).unwrap_or_default()))
    }

    fn empty(&self) -> &'static str {
        "No matching ports"
    }
}

impl super::model::Client {
    pub fn label(&self) -> String {
        match &self.name {
            Some(name) => format!("{name} on this machine"),
            None => endpoint(self.remote),
        }
    }
}

impl Listening {
    fn port(&self, row: usize) -> Option<&Port> {
        self.ports.lines.get(row).map(|&i| &self.ports.all[i])
    }

    pub fn details(&self, row: usize) -> Option<String> {
        Some(tabbed(&LISTENING, &[listening_fields(self.port(row)?)]))
    }

    pub fn export(&self) -> Export {
        let rows = self.ports.lines.iter().map(|&i| listening_fields(&self.ports.all[i]));
        Export {
            head: &LISTENING,
            rows: rows.collect(),
        }
    }
}

impl Talking {
    pub fn export(&self) -> Export {
        // a group's connections come again as lines of their own when it is open
        let mut seen = HashSet::new();
        let rows = self.model.lines.iter().flat_map(|l| &l.rows);
        let rows = rows.filter(|&&i| seen.insert(i)).map(|&i| &self.model.rows[i]);
        if self.past {
            return Export {
                head: &PAST,
                rows: rows.map(past_fields).collect(),
            };
        }
        Export {
            head: &TALKING,
            rows: rows.map(talking_fields).collect(),
        }
    }
}

const TALKING: [&str; 20] = [
    "app",
    "pid",
    "unit",
    "user",
    "protocol",
    "direction",
    "state",
    "remote_address",
    "remote_port",
    "local_address",
    "local_port",
    "service",
    "received_bytes",
    "sent_bytes",
    "received_per_second",
    "sent_per_second",
    "round_trip_ms",
    "retransmits",
    "first_seen",
    "open_before_first_seen",
];

fn or_empty(v: Option<impl ToString>) -> String {
    v.map(|v| v.to_string()).unwrap_or_default()
}

const PAST: [&str; 19] = [
    "app",
    "program",
    "units",
    "user",
    "protocol",
    "direction",
    "remote_address",
    "network_owner",
    "port",
    "service",
    "connections",
    "failed",
    "received_bytes",
    "sent_bytes",
    "retransmits",
    "lowest_round_trip_ms",
    "first",
    "last",
    "first_contact",
];

fn past_fields(r: &Row) -> Vec<String> {
    let (c, Some(p)) = (&r.c, &r.past) else {
        return Vec::new();
    };
    let at = |t| or_empty(Timestamp::from_second(t).ok());
    let units: Vec<String> = p.units.iter().map(|u| unescape(u)).collect();
    vec![
        r.name.to_string(),
        or_empty(p.exe.as_ref()),
        units.join(" "),
        r.user(),
        c.proto.name().into(),
        c.direction.name().into(),
        or_empty((!p.folded).then_some(c.remote.addr)),
        or_empty(r.owner.as_ref()),
        or_empty((!p.folded).then_some(c.remote.port)),
        or_empty(r.service()),
        p.count.to_string(),
        p.failed.to_string(),
        or_empty(c.rx_bytes),
        or_empty(c.tx_bytes),
        or_empty(c.retransmits),
        or_empty(p.rtt_min_us.map(|us| us as f64 / 1000.)),
        at(p.first),
        at(p.last),
        or_empty(p.before.and_then(|b| match b {
            Before::Never => Some(true),
            Before::Since(_) => Some(false),
            Before::Perhaps => None,
        })),
    ]
}

fn talking_fields(r: &Row) -> Vec<String> {
    let c = &r.c;
    let seen = Timestamp::from_second(r.seen as i64).ok();
    vec![
        r.name.to_string(),
        or_empty(c.pid),
        c.unit.as_deref().map(unescape).unwrap_or_default(),
        r.user(),
        c.proto.name().into(),
        c.direction.name().into(),
        c.state.clone(),
        c.remote.addr.to_string(),
        c.remote.port.to_string(),
        c.local.addr.to_string(),
        c.local.port.to_string(),
        or_empty(r.service()),
        or_empty(c.rx_bytes),
        or_empty(c.tx_bytes),
        or_empty(r.down.map(f64::round)),
        or_empty(r.up.map(f64::round)),
        or_empty(c.rtt_us.map(|us| us as f64 / 1000.)),
        or_empty(c.retransmits),
        or_empty(seen),
        r.before.to_string(),
    ]
}

const LISTENING: [&str; 8] = [
    "port",
    "protocol",
    "service",
    "app",
    "pid",
    "user",
    "addresses",
    "connected_now",
];

fn listening_fields(p: &Port) -> Vec<String> {
    let addresses: Vec<String> = p.addresses.iter().map(|a| a.to_string()).collect();
    let clients: Vec<String> = p.clients.iter().map(|c| endpoint(c.remote)).collect();
    vec![
        p.port.to_string(),
        p.proto.name().into(),
        service(p.proto, p.port).unwrap_or_default().into(),
        p.name.to_string(),
        p.holder.as_ref().map(|h| h.pid.to_string()).unwrap_or_default(),
        p.user.clone(),
        addresses.join(" "),
        clients.join(" "),
    ]
}
