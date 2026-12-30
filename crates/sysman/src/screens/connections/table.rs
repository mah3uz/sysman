use std::sync::Arc;

use gpui::{
    AnyElement, App, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use gpui_component::Icon;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_kit_assets::IconName;
use jiff::Timestamp;
use schema::connections::{Direction, Proto};

use super::model::{Key, Line, Model, Named, Port, PortKey, Ports, Row, age, direction_label, endpoint};
use crate::charts::format::{Unit, bytes, thousands};
use crate::data::connections::service;
use crate::data::desktop::IconIndex;
use crate::data::why::unescape;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::app_icon::app_icon;
use crate::ui::widgets::mark::count;
use crate::ui::widgets::save::csv_cell;
use crate::ui::widgets::table::{self, Age, State, absent, absent_because, disclosure, number, text};

const ICON: f32 = 16.;
const UNCOUNTED: &str = "The kernel counts no bytes for UDP";
const FIRST_READING: &str = "Known from the second reading on";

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
}

impl Col {
    pub const ALL: [Col; 11] = [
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
}

impl table::Col for Col {
    fn key(self) -> &'static str {
        self.label()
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
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::App => 160.,
            Self::Remote => 190.,
            Self::Down | Self::Up => 86.,
            Self::State | Self::RoundTrip => 88.,
            Self::Total | Self::Direction => 78.,
            Self::OpenFor => 80.,
            Self::User => 72.,
            Self::Retransmits => 64.,
        }
    }

    fn share(self) -> f32 {
        match self {
            Self::App => 2.,
            Self::Remote => 3.,
            _ => 0.,
        }
    }

    fn numeric(self) -> bool {
        matches!(
            self,
            Self::Down | Self::Up | Self::Total | Self::RoundTrip | Self::Retransmits | Self::OpenFor
        )
    }

    fn leads(self) -> bool {
        self == Self::App
    }
}

pub fn round_trip(us: u64) -> String {
    Unit::Millis.format(us as f64 / 1000.)
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", thousands(n as i64), if n == 1 { one } else { many })
}

pub fn program_icon(
    name: &str,
    named: Named,
    command: Option<&str>,
    icons: &IconIndex,
    size: f32,
    cx: &App,
) -> AnyElement {
    let glyph = match named {
        Named::Process => return app_icon(name, command.unwrap_or(name), icons, size, cx),
        Named::Unit => IconName::Layers,
        Named::Nobody => IconName::CircleSlash,
    };
    Icon::new(glyph)
        .size(gpui::px(size))
        .flex_shrink_0()
        .text_color(theme(cx).text_tertiary)
        .into_any_element()
}

fn name(text: impl Into<SharedString>) -> gpui::Div {
    div().min_w_0().truncate().child(text.into())
}

fn beside() -> gpui::Div {
    div().flex().flex_row().items_center().gap(rem_px(6.)).min_w_0()
}

#[derive(Default)]
pub struct Talking {
    pub model: Model,
    pub icons: Arc<IconIndex>,
    pub commands: std::collections::HashMap<u32, String>,
}

impl Talking {
    pub fn icon(&self, r: &Row, size: f32, cx: &App) -> AnyElement {
        let command = r.c.pid.and_then(|pid| self.commands.get(&pid)).map(String::as_str);
        program_icon(
            &r.name,
            r.named,
            command.filter(|c| !c.is_empty()),
            &self.icons,
            size,
            cx,
        )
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
                .child(self.icon(r, ICON, cx))
                .child(name(r.name.clone()))
                .when(line.rows.len() > 1, |d| {
                    d.child(count(thousands(line.rows.len() as i64), cx))
                })
                .into_any_element();
        }
        let of = match key {
            Key::Remote(..) => plural(line.rows.len(), "connection", "connections"),
            _ => format!("{} from {}", r.c.proto.name().to_uppercase(), r.c.local.port),
        };
        cell.child(name(of).text_color(theme(cx).text_secondary))
            .into_any_element()
    }

    fn remote(&self, line: &Line, r: &Row, cx: &App) -> AnyElement {
        let end = r.c.remote;
        if line.sum.remotes > 1 {
            let of = plural(line.sum.remotes, "address", "addresses");
            return text(of, theme(cx).text_secondary);
        }
        let service = self.same(line, Row::service).flatten();
        let ours = self.same(line, |r| r.c.direction) == Some(Direction::In);
        let (address, about) = match (self.same(line, |r| r.c.remote.port).is_some(), ours) {
            (false, false) => (end.addr.to_string(), service.map(str::to_owned)),
            (one, true) => {
                let to = service.map_or_else(|| r.c.local.port.to_string(), str::to_owned);
                let address = if one { endpoint(end) } else { end.addr.to_string() };
                (address, Some(format!("to {to}")))
            }
            (true, false) => (endpoint(end), service.map(str::to_owned)),
        };
        beside()
            .child(name(address))
            .children(about.map(|s| div().flex_shrink_0().text_color(theme(cx).text_tertiary).child(s)))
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
                None => absent(col, cx).into_any_element(),
            },
            Col::Retransmits => match line.sum.retransmits {
                Some(n) => number(n.to_string(), cx),
                None => absent(col, cx).into_any_element(),
            },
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
        let rows: Vec<&Row> = line.rows.iter().map(|&i| &self.model.rows[i]).collect();
        let copied = tabbed(&TALKING, &rows.iter().map(|r| talking_fields(r)).collect::<Vec<_>>());
        menu.when(line.sum.remotes == 1, |menu| {
            menu.item(copy("Copy address", r.c.remote.addr.to_string()))
        })
        .item(copy("Copy name", r.name.to_string()))
        .item(copy("Copy all details", copied))
    }

    fn empty(&self) -> &'static str {
        "No matching connections"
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
            Self::Port => 130.,
            Self::App => 170.,
            Self::Reach => 180.,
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
                .child(program_icon(&p.name, p.named, None, &self.icons, ICON, cx))
                .child(name(p.name.clone()))
                .when_some(p.note.clone(), |d, note| {
                    d.child(
                        div()
                            .id(("port-note", row))
                            .flex_shrink_0()
                            .child(Icon::new(IconName::Info).size(rem_px(12.)).text_color(colour))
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
            .item(copy("Copy all details", tabbed(&LISTENING, &[listening_fields(p)])))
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
        let mut seen = std::collections::HashSet::new();
        let rows = self.model.lines.iter().flat_map(|l| &l.rows);
        Export {
            head: &TALKING,
            rows: rows
                .filter(|&&i| seen.insert(i))
                .map(|&i| talking_fields(&self.model.rows[i]))
                .collect(),
        }
    }
}

pub struct Export {
    head: &'static [&'static str],
    pub rows: Vec<Vec<String>>,
}

impl Export {
    pub fn tabbed(&self) -> String {
        tabbed(self.head, &self.rows)
    }

    pub fn csv(&self) -> String {
        let mut out = self.head.join(",") + "\n";
        for row in &self.rows {
            let cells: Vec<String> = row.iter().map(|c| csv_cell(c)).collect();
            out.push_str(&cells.join(","));
            out.push('\n');
        }
        out
    }
}

fn tabbed(head: &[&str], rows: &[Vec<String>]) -> String {
    std::iter::once(head.join("\t"))
        .chain(rows.iter().map(|r| r.join("\t")))
        .collect::<Vec<_>>()
        .join("\n")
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

fn talking_fields(r: &Row) -> Vec<String> {
    fn or_empty(v: Option<impl ToString>) -> String {
        v.map(|v| v.to_string()).unwrap_or_default()
    }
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
