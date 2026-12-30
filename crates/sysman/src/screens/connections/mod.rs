mod inspector;
mod model;
mod table;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::mem;
use std::net::IpAddr;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, ClipboardItem, Context, Div, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Task, Window,
    div, prelude::FluentBuilder,
};
use gpui_component::button::Button;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Selectable, Sizable};
use gpui_kit_assets::IconName;
use schema::connections::{Direction, Proto};

use self::inspector::Inspected;
use self::model::{Controls, Id, Key, Phase, PortControls, PortKey, Query, Reach, direction_label};
use self::table::{Col, Listening, PortCol, Talking, plural};
use crate::charts::format::{Unit, thousands};
use crate::charts::trend::{ChartState, clock};
use crate::data::connections::{Client, Problem, Reading};
use crate::data::desktop::IconIndex;
use crate::data::live::socket_path;
use crate::data::why::Why;
use crate::screens::processes::Icons;
use crate::ui::actions::ToggleDetails;
use crate::ui::context::{Link, Subject};
use crate::ui::places::{self, Keep};
use crate::ui::shell::{Tab, paused, refresh_interval};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views;
use crate::ui::widgets::hint::helper_hint;
use crate::ui::widgets::mark::{Tone, status};
use crate::ui::widgets::rows::{ListKey, list_key, step};
use crate::ui::widgets::save::save_as;
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::sidebar::{self, Side, Sidebar, Toggled, Widths};
use crate::ui::widgets::sidebar_list::{group, item, item_count, sidebar_list};
use crate::ui::widgets::state::{State, banner, command, reading, state};
use crate::ui::widgets::table::{self as grid, Rows, Table};
use crate::ui::widgets::toolbar::{inspector_button, search_field, sidebar_button, status_bar, toolbar};
use crate::ui::widgets::{hairline_bottom, inspector as panel};

const SIDEBAR: Widths = Widths::new(184., 160., 340.);
const INSPECTOR: Widths = Widths::new(352., 280., 600.);
const PAUSED_POLL: Duration = Duration::from_millis(250);
const RESTART: &str = "systemctl --user restart sysmand";
const SCOPE: &str = "UDP is listed only where it has one remote address. Containers have a network of their own and \
                     are not in this list.";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Show {
    #[default]
    Talking,
    Listening,
}

#[derive(Debug, Clone, PartialEq)]
enum Page {
    Reading,
    Ready,
    Missing(Problem),
}

/// The rows of a table, which cannot be made before the first render has a window.
struct Held<R: Rows> {
    state: Option<Entity<grid::State<R>>>,
    pending: Option<R>,
}

impl<R: Rows> Held<R> {
    fn new(rows: R) -> Self {
        Self {
            state: None,
            pending: Some(rows),
        }
    }

    fn read<'a>(&'a self, cx: &'a App) -> &'a R {
        match &self.state {
            Some(state) => &state.read(cx).delegate().rows,
            None => self.pending.as_ref().expect("pending until the table exists"),
        }
    }

    fn with<T>(&mut self, cx: &mut App, f: impl FnOnce(&mut R) -> T) -> T {
        match &self.state {
            Some(state) => state.update(cx, |state, cx| {
                cx.notify();
                f(&mut state.delegate_mut().rows)
            }),
            None => f(self.pending.as_mut().expect("pending until the table exists")),
        }
    }

    fn step(&mut self, by: isize, cx: &mut App) {
        let rows = self.read(cx);
        let count = rows.count();
        let from = rows
            .selected()
            .and_then(|key| (0..count).find(|&i| rows.key(i).as_ref() == Some(&key)));
        let Some(to) = step(from, count, by, |_| true) else {
            return;
        };
        self.with(cx, |rows| rows.select(rows.key(to)));
        if let Some(state) = &self.state {
            state.update(cx, |state, cx| state.scroll_to_row(to, cx));
        }
    }
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Kept {
    show: Show,
    text: String,
    flat: bool,
    folded: bool,
    controls: Controls,
    port_controls: PortControls,
    sort: Option<(Col, bool)>,
    port_sort: Option<(PortCol, bool)>,
    toggled: HashSet<Key>,
    selected: Option<Key>,
    port: Option<PortKey>,
}

impl Kept {
    /// A link drops the old filters, which could hide what it points at.
    fn at(self, link: &Link) -> Self {
        let mut controls = Controls::default();
        let quoted = |field: &str, text: &str| format!("{field}:\"{}\"", text.replace('"', ""));
        let text = match &link.subject {
            Some(Subject::Process { comm, .. }) => quoted("app", comm),
            Some(Subject::Unit { name, .. }) => quoted("unit", name),
            Some(Subject::Remote(address)) => {
                controls.within = address.is_loopback();
                quoted("address", &address.to_string())
            }
            Some(Subject::User(uid)) => {
                controls.user = Some(*uid);
                String::new()
            }
            _ => return self,
        };
        Self {
            text,
            controls,
            flat: self.flat,
            sort: self.sort,
            port_sort: self.port_sort,
            folded: self.folded,
            ..Self::default()
        }
    }
}

type Asked<T> = Option<Result<T, String>>;

pub struct Connections {
    talking: Held<Talking>,
    listening: Held<Listening>,
    show: Show,
    page: Page,
    text: String,
    input: Option<Entity<InputState>>,
    unseen: Option<String>,
    udp_error: Option<String>,
    ports_error: Option<String>,
    ports_read: bool,
    left: Entity<Sidebar>,
    right: Entity<Sidebar>,
    folded: bool,
    keys: FocusHandle,
    inspected: Option<Inspected>,
    why: Option<((u32, u64), Option<Why>)>,
    names: HashMap<IpAddr, Asked<Option<String>>>,
    chart: Rc<RefCell<ChartState>>,
    version: u64,
    synced: Option<(u64, Option<Key>, Option<PortKey>)>,
    #[cfg(debug_assertions)]
    dev_select: Option<String>,
    _poll: Task<()>,
}

impl Keep for Connections {
    type State = Kept;

    fn keys(&self) -> Option<FocusHandle> {
        Some(self.keys.clone())
    }

    fn keep(&self, cx: &App) -> Kept {
        let (model, ports) = (&self.talking.read(cx).model, &self.listening.read(cx).ports);
        Kept {
            show: self.show,
            text: places::text(&self.text),
            flat: !model.grouped,
            folded: self.folded,
            controls: model.controls.clone(),
            port_controls: ports.controls.clone(),
            sort: Some(model.sort),
            port_sort: Some(ports.sort),
            toggled: model.toggled.clone(),
            selected: model.selected,
            port: ports.selected,
        }
    }
}

impl Connections {
    pub fn new(kept: Option<Kept>, link: &Link, cx: &mut Context<Self>) -> Self {
        #[allow(unused_mut)]
        let mut kept = kept.unwrap_or_default().at(link);
        #[cfg(debug_assertions)]
        {
            let var = |name: &str| std::env::var(format!("SYSMAN_DEV_CONNECTIONS_{name}")).ok();
            kept.text = var("QUERY").unwrap_or(kept.text);
            kept.flat |= var("FLAT").is_some();
            kept.controls.within |= var("WITHIN").is_some();
            if var("LISTENING").is_some() {
                kept.show = Show::Listening;
            }
        }
        let (mut talking, mut listening) = (Talking::default(), Listening::default());
        let query = Query::parse(&kept.text);
        let model = &mut talking.model;
        (model.grouped, model.controls, model.toggled) = (!kept.flat, kept.controls, kept.toggled);
        (model.query, model.selected) = (query.clone(), kept.selected);
        model.sort = kept.sort.unwrap_or(model.sort);
        let ports = &mut listening.ports;
        (ports.controls, ports.query, ports.selected) = (kept.port_controls, query, kept.port);
        ports.sort = kept.port_sort.unwrap_or(ports.sort);
        let right = cx.new(|_| Sidebar::on_demand("connections.right", Side::Right, INSPECTOR));
        cx.subscribe(&right, |this: &mut Self, right, _: &Toggled, cx| {
            let collapsed = right.read(cx).collapsed();
            if this.inspected.is_some() && collapsed != this.folded {
                this.folded = collapsed;
                cx.notify();
            }
        })
        .detach();
        let left = cx.new(|_| Sidebar::new("connections.left", Side::Left, SIDEBAR));
        cx.observe(&left, |_, _, cx| cx.notify()).detach();
        let mut this = Self {
            talking: Held::new(talking),
            listening: Held::new(listening),
            show: kept.show,
            page: Page::Reading,
            text: kept.text,
            input: None,
            unseen: None,
            udp_error: None,
            ports_error: None,
            ports_read: false,
            left,
            right,
            folded: kept.folded,
            keys: cx.focus_handle(),
            inspected: None,
            why: None,
            names: HashMap::new(),
            chart: ChartState::new(),
            version: 0,
            synced: None,
            #[cfg(debug_assertions)]
            dev_select: std::env::var("SYSMAN_DEV_SELECT").ok(),
            _poll: Self::poll(cx),
        };
        this.load_icons(cx);
        this
    }

    /// Ends with the screen, and the daemon's work for it with that.
    fn poll(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let mut client = Client::default();
            loop {
                if cx.update(|cx| paused(cx)) {
                    cx.background_executor().timer(PAUSED_POLL).await;
                    continue;
                }
                let asked = Instant::now();
                let ask = cx.background_executor().spawn(async move {
                    let got = client.ask(socket_path().as_deref());
                    (client, got)
                });
                let (back, got) = ask.await;
                client = back;
                if this.update(cx, |this, cx| this.apply(got, cx)).is_err() {
                    return;
                }
                let took = asked.elapsed();
                // a machine that needs long for an answer is not asked for the next one at once
                let wait = refresh_interval().saturating_sub(took).max(took);
                cx.background_executor().timer(wait).await;
            }
        })
    }

    fn load_icons(&mut self, cx: &mut Context<Self>) {
        if let Some(icons) = cx.try_global::<Icons>().map(|i| i.0.clone()) {
            self.set_icons(icons, cx);
            return;
        }
        let task = cx.background_executor().spawn(async { IconIndex::load() });
        cx.spawn(async move |this, cx| {
            let icons = Arc::new(task.await);
            cx.update(|cx| cx.set_global(Icons(icons.clone())));
            this.update(cx, |this, cx| this.set_icons(icons, cx)).ok();
        })
        .detach();
    }

    fn set_icons(&mut self, icons: Arc<IconIndex>, cx: &mut Context<Self>) {
        self.talking.with(cx, |t| t.icons = icons.clone());
        self.listening.with(cx, |l| l.icons = icons);
        cx.notify();
    }

    fn apply(&mut self, got: Result<Reading, Problem>, cx: &mut Context<Self>) {
        match got {
            Ok(reading) => self.read(reading, cx),
            Err(problem) => self.page = Page::Missing(problem),
        }
        cx.notify();
    }

    fn read(&mut self, reading: Reading, cx: &mut Context<Self>) {
        self.page = Page::Ready;
        self.version += 1;
        self.unseen.clone_from(&reading.table.holders_error);
        self.udp_error.clone_from(&reading.table.udp_error);
        let rows = self.talking.with(cx, |t| {
            t.model.read(&reading);
            t.commands.clone_from(&reading.commands);
            mem::take(&mut t.model.rows)
        });
        if let Some(listeners) = &reading.listeners {
            self.ports_read = true;
            self.ports_error = listeners.as_ref().err().cloned();
        }
        self.listening.with(cx, |l| {
            if let Some(Ok(found)) = &reading.listeners {
                l.ports.read(&reading, &found.listeners, found.holders_error.as_deref());
            }
            l.ports.connect(&rows);
        });
        self.talking.with(cx, |t| t.model.rows = rows);
        #[cfg(debug_assertions)]
        self.dev_selection(cx);
        self.sync(cx);
    }

    #[cfg(debug_assertions)]
    fn dev_selection(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.dev_select.take() else { return };
        self.talking.with(cx, |t| {
            let row = t.model.rows.iter().find(|r| r.name.contains(&name) && !r.within());
            t.model.selected = row.map(|r| match std::env::var("SYSMAN_DEV_CONNECTIONS_ONE") {
                Ok(_) => Key::Connection(r.id()),
                Err(_) => Key::App(r.app),
            });
        });
        self.listening.with(cx, |l| {
            let port = l.ports.all.iter().find(|p| p.name.contains(&name));
            l.ports.selected = port.map(|p| p.key());
        });
    }

    fn filter(&mut self, text: String, cx: &mut Context<Self>) {
        if text == self.text {
            return;
        }
        let query = Query::parse(&text);
        self.text = text;
        self.talking.with(cx, |t| {
            t.model.query = query.clone();
            t.model.rebuild();
        });
        self.listening.with(cx, |l| {
            l.ports.query = query;
            l.ports.rebuild();
        });
        cx.notify();
    }

    fn set_controls(&mut self, change: impl FnOnce(&mut Controls), cx: &mut Context<Self>) {
        self.talking.with(cx, |t| {
            change(&mut t.model.controls);
            t.model.rebuild();
        });
        cx.notify();
    }

    fn set_port_controls(&mut self, change: impl FnOnce(&mut PortControls), cx: &mut Context<Self>) {
        self.listening.with(cx, |l| {
            change(&mut l.ports.controls);
            l.ports.rebuild();
        });
        cx.notify();
    }

    fn set_show(&mut self, show: Show, cx: &mut Context<Self>) {
        self.show = show;
        self.sync(cx);
        cx.notify();
    }

    fn select(&mut self, id: Id, cx: &mut Context<Self>) {
        let line = self.talking.with(cx, |t| {
            t.model.selected = Some(Key::Connection(id));
            t.model.reveal(id)
        });
        if let (Some(line), Some(state)) = (line, &self.talking.state) {
            state.update(cx, |state, cx| state.scroll_to_row(line, cx));
        }
        self.sync(cx);
    }

    fn deselect(&mut self, cx: &mut Context<Self>) {
        match self.show {
            Show::Talking => self.talking.with(cx, |t| t.select(None)),
            Show::Listening => self.listening.with(cx, |l| l.select(None)),
        }
        self.sync(cx);
    }

    fn inspector_open(&self) -> bool {
        self.inspected.is_some() && !self.folded
    }

    fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        self.folded = !self.folded;
        self.show_inspector(cx);
        cx.notify();
    }

    fn show_inspector(&mut self, cx: &mut Context<Self>) {
        let open = self.inspector_open();
        self.right.update(cx, |s, cx| s.set_collapsed(!open, cx));
    }

    fn typing(&self, window: &Window, cx: &App) -> bool {
        self.input
            .as_ref()
            .is_some_and(|i| i.read(cx).focus_handle(cx).contains_focused(window, cx))
    }

    fn ensure_widgets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.is_none() {
            let text = self.text.clone();
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Filter by app, address, port:443 or user:name")
                    .default_value(text)
            });
            cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    this.filter(text, cx);
                }
            })
            .detach();
            self.input = Some(input);
        }
        if let Some(rows) = self.talking.pending.take() {
            let table = grid::state(Table::new(rows), None, window, cx);
            cx.observe(&table, |this, _, cx| this.sync(cx)).detach();
            self.talking.state = Some(table);
        }
        if let Some(rows) = self.listening.pending.take() {
            let table = grid::state(Table::new(rows), None, window, cx);
            cx.observe(&table, |this, _, cx| this.sync(cx)).detach();
            self.listening.state = Some(table);
        }
    }

    fn toolbar(&self, cx: &Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let (selected, open) = (self.inspected.is_some(), self.inspector_open());
        let grouped = self.talking.read(cx).model.grouped;
        let row = match self.show {
            Show::Talking => "connection",
            Show::Listening => "port",
        };
        toolbar(cx)
            .children(views::switch(Tab::Network, cx))
            .child(sidebar_button(&self.left, cx))
            .child(search_field(self.input.as_ref(), [], cx))
            .child(
                segmented(
                    "connections-show",
                    [(Show::Talking, "Talking"), (Show::Listening, "Listening")],
                    &self.show,
                    {
                        let this = this.clone();
                        move |show, _, cx| {
                            this.update(cx, |this, cx| this.set_show(show, cx)).ok();
                        }
                    },
                    cx,
                )
                .flex_shrink_0(),
            )
            .when(self.show == Show::Talking, |d| {
                d.child(
                    Button::new("connections-group")
                        .small()
                        .icon(Icon::new(IconName::ListTree))
                        .selected(grouped)
                        .tooltip(if grouped {
                            "Show every connection on its own"
                        } else {
                            "Group by app and address"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.talking.with(cx, |t| {
                                t.model.grouped = !t.model.grouped;
                                t.model.rebuild();
                            });
                            cx.notify();
                        })),
                )
            })
            .child(
                Button::new("connections-export")
                    .small()
                    .icon(Icon::new(IconName::Share))
                    .tooltip("Copy or save what is listed")
                    .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
                        let (copy, save) = (this.clone(), this.clone());
                        menu.item(PopupMenuItem::new("Copy the list").on_click(move |_, _, cx| {
                            copy.update(cx, |this, cx| {
                                let text = this.export(cx).tabbed();
                                cx.write_to_clipboard(ClipboardItem::new_string(text));
                            })
                            .ok();
                        }))
                        .item(PopupMenuItem::new("Save as CSV…").on_click(move |_, window, cx| {
                            save.update(cx, |this, cx| {
                                let what = match this.show {
                                    Show::Talking => "connections",
                                    Show::Listening => "ports",
                                };
                                let now = this.talking.read(cx).model.now;
                                let name = format!("sysman-{what}-{}.csv", clock(now, "%Y%m%d-%H%M%S"));
                                save_as(name, this.export(cx).csv(), window, cx);
                            })
                            .ok();
                        }))
                    }),
            )
            .child(
                inspector_button(Button::new("connections-inspector").small(), row, selected, open)
                    .ml_auto()
                    .selected(open)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_inspector(cx))),
            )
    }

    fn export(&self, cx: &App) -> table::Export {
        match self.show {
            Show::Talking => self.talking.read(cx).export(),
            Show::Listening => self.listening.read(cx).export(),
        }
    }

    fn header(&self, cx: &App) -> Div {
        let t = theme(cx);
        let counts = &self.talking.read(cx).model.counts;
        let ports = &self.listening.read(cx).ports;
        let known = self.ports_read && self.ports_error.is_none();
        let port_count = |n: usize| if known { thousands(n as i64) } else { "–".into() };
        let tally = |value: String, label: &'static str| {
            div()
                .flex()
                .flex_row()
                .flex_shrink_0()
                .items_baseline()
                .gap(rem_px(5.))
                .child(
                    div()
                        .text_size(t.card_value)
                        .font_weight(t.weight_semibold)
                        .child(value),
                )
                .child(div().text_color(t.text_secondary).child(label))
        };
        let rate = |icon: IconName, colour, v: Option<f64>| {
            div()
                .flex()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap(rem_px(4.))
                .child(Icon::new(icon).xsmall().text_color(colour))
                .child(v.map_or_else(|| "–".into(), |v| Unit::BytesPerSec.format(v)))
        };
        let incoming = counts.directions.get(&Direction::In).copied().unwrap_or_default();
        let reachable = ports.listening().filter(|p| p.reach() != Reach::Machine).count();
        hairline_bottom(
            div()
                .flex()
                .flex_row()
                .flex_shrink_0()
                .flex_wrap()
                .items_center()
                .gap_x(rem_px(18.))
                .gap_y(rem_px(4.))
                .min_h(rem_px(38.))
                .py(rem_px(6.))
                .px(rem_px(14.))
                .text_size(t.caption)
                .font_features(t.numbers.clone()),
            t,
        )
        .child(tally(thousands(counts.all as i64), "connections"))
        .child(tally(thousands(incoming as i64), "incoming"))
        .child(tally(port_count(ports.listening().count()), "TCP ports listening"))
        .child(tally(port_count(reachable), "reachable from the network"))
        .child(
            div()
                .id("connections-rate")
                .ml_auto()
                .flex()
                .flex_row()
                .flex_shrink_0()
                .gap(rem_px(12.))
                .child(rate(IconName::ArrowDown, t.green, counts.sum.down))
                .child(rate(IconName::ArrowUp, t.red, counts.sum.up))
                .tooltip(|window, cx| {
                    Tooltip::new("Of the TCP connections counted here; the kernel counts no bytes for UDP")
                        .build(window, cx)
                }),
        )
    }

    fn filters(&self, cx: &Context<Self>) -> AnyElement {
        match self.show {
            Show::Talking => self.talking_filters(cx).into_any_element(),
            Show::Listening => self.port_filters(cx).into_any_element(),
        }
    }

    fn talking_filters(&self, cx: &Context<Self>) -> impl IntoElement {
        let model = &self.talking.read(cx).model;
        let (counts, controls) = (&model.counts, &model.controls);
        let entry = |icon: IconName, label: SharedString, n: usize, on: bool, change: Box<dyn Fn(&mut Controls)>| {
            item(format!("connections-{label}"), icon, label, on, cx)
                .child(item_count(thousands(n as i64), cx))
                .on_click(cx.listener(move |this, _, _, cx| this.set_controls(&change, cx)))
        };
        let everything = *controls
            == Controls {
                within: controls.within,
                ..Controls::default()
            };
        let all = entry(
            IconName::Waypoints,
            "All".into(),
            counts.all,
            everything,
            Box::new(|c| {
                *c = Controls {
                    within: c.within,
                    ..Controls::default()
                }
            }),
        );
        let directions = [Direction::Out, Direction::In, Direction::Unknown].map(|d| {
            let icon = match d {
                Direction::Out => IconName::ArrowUp,
                Direction::In => IconName::ArrowDown,
                Direction::Unknown => IconName::ArrowLeftRight,
            };
            let (n, on) = (
                counts.directions.get(&d).copied().unwrap_or_default(),
                controls.direction == Some(d),
            );
            let change = move |c: &mut Controls| c.direction = (c.direction != Some(d)).then_some(d);
            (n > 0 || on || d != Direction::Unknown)
                .then(|| entry(icon, direction_label(d).into(), n, on, Box::new(change)))
        });
        let phases = Phase::ALL.map(|p| {
            let icon = match p {
                Phase::Open => IconName::CircleCheck,
                Phase::Connecting => IconName::Clock,
                Phase::Closing => IconName::CircleStop,
            };
            let (n, on) = (
                counts.phases.get(&p).copied().unwrap_or_default(),
                controls.phase == Some(p),
            );
            let change = move |c: &mut Controls| c.phase = (c.phase != Some(p)).then_some(p);
            entry(icon, p.label().into(), n, on, Box::new(change))
        });
        let users = counts.users.iter().map(|(uid, name, n)| {
            let (uid, on) = (*uid, controls.user == Some(*uid));
            let change = move |c: &mut Controls| c.user = (c.user != Some(uid)).then_some(uid);
            entry(IconName::User, name.clone().into(), *n, on, Box::new(change))
        });
        let within = entry(
            IconName::Monitor,
            "Show these too".into(),
            counts.within,
            controls.within,
            Box::new(|c| c.within = !c.within),
        )
        .tooltip(|window, cx| {
            Tooltip::new("Connections between two programs of this machine, which never reach the network")
                .build(window, cx)
        });
        sidebar_list("connections-filters", cx)
            .child(group("Connections", cx))
            .child(all)
            .children(directions.into_iter().flatten())
            .child(group("State", cx))
            .children(phases)
            .child(group("User", cx))
            .children(users)
            .child(group("Within this machine", cx))
            .child(within)
    }

    fn port_filters(&self, cx: &Context<Self>) -> impl IntoElement {
        let ports = &self.listening.read(cx).ports;
        let controls = &ports.controls;
        let entry =
            |icon: IconName, label: &'static str, n: usize, on: bool, change: Box<dyn Fn(&mut PortControls)>| {
                item(format!("connections-{label}"), icon, label, on, cx)
                    .child(item_count(thousands(n as i64), cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_port_controls(&change, cx)))
            };
        let count = |f: &dyn Fn(&model::Port) -> bool| ports.all.iter().filter(|p| f(p)).count();
        let reach = [
            (true, IconName::Globe, "From the network"),
            (false, IconName::Monitor, "This machine only"),
        ]
        .map(|(reachable, icon, label)| {
            let n = count(&|p| (p.reach() != Reach::Machine) == reachable);
            let on = controls.reachable == Some(reachable);
            let change =
                move |c: &mut PortControls| c.reachable = (c.reachable != Some(reachable)).then_some(reachable);
            entry(icon, label, n, on, Box::new(change))
        });
        let protocols = [(Proto::Tcp, "TCP"), (Proto::Udp, "UDP")].map(|(proto, label)| {
            let on = controls.proto == Some(proto);
            let change = move |c: &mut PortControls| c.proto = (c.proto != Some(proto)).then_some(proto);
            entry(
                IconName::Plug,
                label,
                count(&|p| p.proto == proto),
                on,
                Box::new(change),
            )
        });
        sidebar_list("ports-filters", cx)
            .child(group("Ports", cx))
            .child(entry(
                IconName::Radio,
                "All",
                ports.all.len(),
                *controls == PortControls::default(),
                Box::new(|c| *c = PortControls::default()),
            ))
            .child(group("Reachable", cx))
            .children(reach)
            .child(group("Protocol", cx))
            .children(protocols)
    }

    fn notes(&self, cx: &App) -> Option<Div> {
        let model = &self.talking.read(cx).model;
        let listed = model.rows.iter().filter(|r| r.age != grid::Age::Gone).count();
        let capped = (model.total as usize > listed).then(|| {
            banner(
                IconName::Info,
                format!(
                    "Listing {} of {} connections; this machine has more than sysman lists at once.",
                    thousands(listed as i64),
                    thousands(model.total as i64)
                ),
                cx,
            )
        });
        let udp = self
            .udp_error
            .as_ref()
            .map(|e| banner(IconName::TriangleAlert, format!("UDP connections are missing: {e}"), cx));
        let unseen = self.unseen.as_ref().filter(|_| model.counts.unnamed > 0).map(|why| {
            let n = model.counts.unnamed;
            let text = if n == 1 {
                format!("1 connection shows its service in place of its program: {why}")
            } else {
                format!(
                    "{} connections show their service in place of their program: {why}",
                    thousands(n as i64)
                )
            };
            hairline_bottom(div().flex_shrink_0().px(rem_px(14.)).py(rem_px(3.)), theme(cx)).child(helper_hint(
                "connections-enable",
                text,
                cx,
            ))
        });
        let notes = [capped, udp, unseen.filter(|_| self.show == Show::Talking)];
        notes.iter().any(Option::is_some).then(|| {
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .children(notes.into_iter().flatten())
        })
    }

    fn body(&self, cx: &App) -> AnyElement {
        let page = match (&self.page, self.show) {
            (Page::Reading, _) => reading("Reading connections…", cx),
            (Page::Missing(Problem::NoDaemon), _) => state(
                State::Unavailable,
                "The collector is not running",
                "Connections are read by sysmand. This page fills in by itself once it runs.",
                cx,
            ),
            (Page::Missing(Problem::TooOld), _) => state(
                State::Unavailable,
                "The running collector is older than this app",
                format!(
                    "Connections need the sysmand that comes with sysman {}. After an update it keeps running as it \
                     was until it is restarted:",
                    env!("CARGO_PKG_VERSION")
                ),
                cx,
            )
            .child(div().flex().flex_row().items_center().children(command(RESTART, cx))),
            (Page::Missing(Problem::Failed(why)), _) => {
                state(State::Failed, "Connections could not be read", why.clone(), cx)
            }
            (Page::Ready, Show::Listening) if self.ports_error.is_some() => state(
                State::Failed,
                "Listening ports could not be read",
                self.ports_error.clone().unwrap_or_default(),
                cx,
            ),
            (Page::Ready, Show::Listening) => {
                let rows = self.listening.read(cx);
                if rows.count() > 0 {
                    return self.grid(&self.listening, cx);
                }
                if rows.ports.all.is_empty() {
                    state(
                        State::Nothing,
                        "No program is listening",
                        "No TCP or UDP port is open for others to connect to, on the network or on this machine.",
                        cx,
                    )
                } else {
                    let all = rows.ports.all.len();
                    let looked = format!(
                        "None of the {} open to connect to fits the filters.",
                        plural(all, "port", "ports")
                    );
                    state(State::Nothing, "No matching ports", looked, cx)
                }
            }
            (Page::Ready, Show::Talking) => {
                let rows = self.talking.read(cx);
                if rows.count() > 0 {
                    return self.grid(&self.talking, cx);
                }
                let hidden = rows.model.counts.within;
                let within = |n| {
                    format!(
                        "Not shown: {} within this machine.",
                        plural(n, "connection", "connections")
                    )
                };
                match (rows.model.counts.all, hidden) {
                    (0, 0) => state(
                        State::Nothing,
                        "No open connections",
                        "No program is connected to another machine or to another program here.",
                        cx,
                    ),
                    (0, n) if !rows.model.controls.within => {
                        state(State::Nothing, "Nothing is connected to another machine", within(n), cx)
                    }
                    (all, n) => {
                        let mut looked = format!(
                            "None of the {} fits the filters.",
                            plural(all, "connection", "connections")
                        );
                        if n > 0 && !rows.model.controls.within {
                            looked.push(' ');
                            looked.push_str(&within(n));
                        }
                        state(State::Nothing, "No matching connections", looked, cx)
                    }
                }
            }
        };
        page.into_any_element()
    }

    fn grid<R: Rows>(&self, held: &Held<R>, cx: &App) -> AnyElement {
        let state = held.state.as_ref().expect("built before the first draw");
        grid::table(state, &self.keys, cx).into_any_element()
    }

    fn status(&self, cx: &App) -> impl IntoElement {
        let t = theme(cx);
        let (tone, text) = match &self.page {
            Page::Reading => (Tone::Notice, "Reading".to_owned()),
            Page::Ready => (
                Tone::Good,
                format!("Read every {} s while shown", refresh_interval().as_secs()),
            ),
            Page::Missing(_) => (Tone::Bad, "Not reading".to_owned()),
        };
        status_bar(cx)
            .child(status(tone.colour(t), text).flex_shrink_0())
            .child(div().flex_1())
            .when(self.page == Page::Ready, |d| {
                d.child(
                    div()
                        .id("connections-scope")
                        .min_w_0()
                        .truncate()
                        .child(SCOPE)
                        .tooltip(|window, cx| Tooltip::new(SCOPE).build(window, cx)),
                )
            })
    }
}

impl Render for Connections {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_widgets(window, cx);
        let room = window.viewport_size().width - self.left.read(cx).width() - self.right.read(cx).width();
        if let Some(state) = &self.talking.state {
            grid::fit(state, Col::ALL.to_vec(), room, window, cx);
        }
        if let Some(state) = &self.listening.state {
            grid::fit(state, PortCol::ALL.to_vec(), room, window, cx);
        }
        let ready = self.page == Page::Ready;
        let filters = sidebar::showing(&self.left, cx).then(|| self.filters(cx));
        let filters = sidebar::sidebar(&self.left, filters, window, cx);
        let inspector = sidebar::showing(&self.right, cx).then(|| {
            panel::inspector("connection-inspector", cx)
                .child(self.inspector(cx))
                .into_any_element()
        });
        let inspector = sidebar::sidebar(&self.right, inspector, window, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.keys)
            .when(self.inspected.is_some(), |d| {
                d.on_action(cx.listener(|this, _: &ToggleDetails, _, cx| this.toggle_inspector(cx)))
            })
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if this.typing(window, cx) {
                    return;
                }
                match list_key(e) {
                    Some(ListKey::Close) if this.inspected.is_some() => this.deselect(cx),
                    Some(ListKey::Step(by)) => match this.show {
                        Show::Talking => this.talking.step(by, cx),
                        Show::Listening => this.listening.step(by, cx),
                    },
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(self.toolbar(cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .when(ready, |d| d.child(filters))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .when(ready, |d| d.child(self.header(cx)).children(self.notes(cx)))
                            .child(self.body(cx)),
                    )
                    .when(ready, |d| d.child(inspector)),
            )
            .child(self.status(cx))
    }
}

#[cfg(test)]
mod tests;
