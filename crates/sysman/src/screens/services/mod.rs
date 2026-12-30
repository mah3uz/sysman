mod boot;
mod inspector;
mod list;
mod scheduled;
mod startup;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::PoisonError;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use gpui_component::button::Button;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{Selectable, Sizable};
use gpui_kit_assets::IconName;
use schema::listeners::{Holder, Listener};

pub use self::boot::Boot;
pub use self::scheduled::Scheduled;
pub use self::startup::Startup;

use self::list::{Col, Filter, Kind, Owner, Status, UnitRows};
use crate::charts::trend::{ChartState, ago_label, clock, relative_ticks};
use crate::data::prefs::prefs;
use crate::data::units::about::{self, About};
use crate::data::units::log::{self, Log, LogError};
use crate::data::units::usage::{self, Failures, Usage, usage};
use crate::data::units::{self, ActError, Event, Handle, Id, State as Reach, Unit, Verb};
use crate::screens::processes::{InspectorPref, ask_listeners, wall_clock};
use crate::ui::context::{Link, Subject};
use crate::ui::places::{self, Keep};
use crate::ui::shell::{Tab, paused};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views;
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::range::{Range, range_picker_of, remember, remember_in, remembered, remembered_in};
use crate::ui::widgets::rows::{ListKey, list_key, step};
use crate::ui::widgets::sidebar::{self, Side, Sidebar, Toggled, Widths};
use crate::ui::widgets::sidebar_list::{group, item, item_count, item_note, sidebar_list};
use crate::ui::widgets::state::{State, banner, reading, state};
use crate::ui::widgets::table::{self, Table};
use crate::ui::widgets::timeline::{self, Span, lane_label, spans};
use crate::ui::widgets::toolbar::{inspector_button, search_field, sidebar_button, toolbar};
use crate::ui::widgets::{hairline_bottom, inspector as panel};

const SIDEBAR: Widths = Widths::new(200., 176., 300.);
const INSPECTOR: Widths = Widths::new(372., 300., 600.);
const INSPECTOR_KEY: &str = "services.inspector";
const INSPECTOR_RANGE: &str = "inspector";
const RANGES: [Range; 3] = [Range::H6, Range::H24, Range::D7];
const DRAIN_EVERY: Duration = Duration::from_millis(250);
/// No signal announces memory and CPU time, so they are read again this often: the selected unit, then the running ones.
const SELECTED_EVERY: Duration = Duration::from_secs(5);
const RUNNING_EVERY: Duration = Duration::from_secs(30);
const LANES: usize = 4;
const LANE_LABELS: f32 = 220.;
const TICK_ROOM: f32 = 60.;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Kept {
    filter: Filter,
    selected: Option<Id>,
}

impl Kept {
    /// A link drops the old filters, which could hide what it points at.
    fn at(self, link: &Link) -> Self {
        match &link.subject {
            Some(Subject::Unit { name, user }) => Self {
                filter: Filter {
                    kind: Kind::of(name.rsplit_once('.').map_or("", |(_, k)| k)),
                    ..Filter::default()
                },
                selected: Some(Id {
                    name: name.clone(),
                    user: *user,
                }),
            },
            _ => self,
        }
    }
}

/// What the inspector shows of one unit, each part `None` until it is read.
struct Inspected {
    id: Id,
    about: Option<Result<About, String>>,
    log: Option<Result<Log, LogError>>,
    usage: Option<Result<Usage, String>>,
    ports: Option<Result<Vec<Listener>, String>>,
    /// The state the journal was read in; another state means another line in it.
    seen: (String, String, Option<String>),
}

struct Action {
    id: Id,
    verb: Verb,
    result: Option<Result<(), ActError>>,
}

/// What was read for a range, until the second it ended at. `None` from a collector that records no failures.
type Recorded = (Range, i64, Result<Option<Vec<Failures>>, String>);

pub struct Services {
    handle: Handle,
    events: Receiver<Event>,
    table: Option<Entity<table::State<UnitRows>>>,
    /// The rows until the first render, which has the window the table and search field need.
    pending: Option<UnitRows>,
    search: Option<Entity<InputState>>,
    left: Entity<Sidebar>,
    right: Entity<Sidebar>,
    folded: InspectorPref,
    keys: FocusHandle,
    asked: Vec<Id>,
    inspected: Option<Inspected>,
    action: Option<Action>,
    usage_range: Range,
    version: u64,
    charts: [Rc<RefCell<ChartState>>; 2],
    range: Range,
    failures: Option<Recorded>,
    /// The selection has yet to be scrolled to.
    reveal: bool,
    stale: bool,
    selected_at: Instant,
    running_at: Instant,
}

impl Keep for Services {
    type State = Kept;

    fn keep(&self, cx: &App) -> Kept {
        let rows = self.rows(cx);
        Kept {
            filter: Filter {
                query: places::text(&rows.filter.query),
                ..rows.filter.clone()
            },
            selected: rows.selected.clone(),
        }
    }
}

impl Services {
    pub fn new(kept: Option<Kept>, link: &Link, cx: &mut Context<Self>) -> Self {
        #[allow(unused_mut)]
        let mut kept = kept.unwrap_or_default().at(link);
        #[cfg(debug_assertions)]
        dev_kept(&mut kept);
        let (handle, events) = units::subscribe();
        let left = cx.new(|_| Sidebar::new("services.left", Side::Left, SIDEBAR));
        let right = cx.new(|_| Sidebar::on_demand("services.right", Side::Right, INSPECTOR));
        cx.observe(&left, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&right, |this: &mut Self, sidebar, _: &Toggled, cx| {
            let collapsed = sidebar.read(cx).collapsed();
            if collapsed == this.inspector_open() {
                this.fold(collapsed, cx);
            }
        })
        .detach();
        cx.observe(&right, |_, _, cx| cx.notify()).detach();
        let cursor = Rc::default();
        let mut rows = UnitRows::new(kept.filter);
        rows.selected = kept.selected;
        let range = Some(remembered(Tab::Services, cx))
            .filter(|r| RANGES.contains(r))
            .unwrap_or(Range::H24);
        let mut this = Self {
            handle,
            events,
            table: None,
            reveal: rows.selected.is_some(),
            pending: Some(rows),
            search: None,
            left,
            right,
            folded: prefs()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(INSPECTOR_KEY)
                .unwrap_or_default(),
            keys: cx.focus_handle(),
            asked: Vec::new(),
            inspected: None,
            action: None,
            usage_range: remembered_in(Tab::Services, INSPECTOR_RANGE, cx),
            version: 0,
            charts: std::array::from_fn(|_| ChartState::with_cursor(Rc::clone(&cursor))),
            range,
            failures: None,
            stale: false,
            selected_at: Instant::now(),
            running_at: Instant::now(),
        };
        this.read_started_up(cx);
        this.read_failures(cx);
        this.sync_selection(cx);
        cx.spawn(async move |this, cx| {
            while this.update(cx, |this, cx| this.drain(cx)).is_ok() {
                cx.background_executor().timer(DRAIN_EVERY).await;
            }
        })
        .detach();
        this
    }

    fn rows<'a>(&'a self, cx: &'a App) -> &'a UnitRows {
        match &self.table {
            Some(table) => &table.read(cx).delegate().rows,
            None => self
                .pending
                .as_ref()
                .expect("the rows are pending until the table exists"),
        }
    }

    fn with_rows<R>(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut UnitRows) -> R) -> R {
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

    fn unit<'a>(&'a self, cx: &'a App) -> Option<&'a Unit> {
        let rows = self.rows(cx);
        rows.units.get(rows.selected.as_ref()?)
    }

    fn drain(&mut self, cx: &mut Context<Self>) {
        let events: Vec<Event> = self.events.try_iter().collect();
        if !events.is_empty() {
            self.with_rows(cx, |rows| {
                events.into_iter().for_each(|e| rows.units.apply(e));
                rows.rebuild();
            });
            self.stale = true;
            self.ask(cx);
        }
        if paused(cx) {
            return;
        }
        if std::mem::take(&mut self.stale) {
            self.follow_state(cx);
            cx.notify();
        }
        if self.selected_at.elapsed() >= SELECTED_EVERY {
            self.selected_at = Instant::now();
            if let Some(id) = &self.rows(cx).selected {
                self.handle.refresh(id);
            }
        }
        if self.running_at.elapsed() >= RUNNING_EVERY {
            self.running_at = Instant::now();
            let rows = self.rows(cx);
            let running = rows.shown.iter().filter_map(|id| rows.units.get(id));
            running
                .filter(|u| u.main_pid.is_some())
                .for_each(|u| self.handle.refresh(&u.id()));
            self.read_failures(cx);
            self.read_usage(cx);
        }
    }

    /// Asks for the details of the units listed, when they are others than last time.
    fn ask(&mut self, cx: &App) {
        let wanted = self.rows(cx).to_read();
        if wanted != self.asked {
            self.handle.visible(&wanted);
            self.asked = wanted;
        }
    }

    fn read_started_up(&mut self, cx: &mut Context<Self>) {
        for user in [false, true] {
            let task = cx.background_executor().spawn(async move { about::started_up(user) });
            cx.spawn(async move |this, cx| {
                let Ok(at) = task.await else { return };
                this.update(cx, |this, cx| {
                    this.with_rows(cx, |rows| {
                        rows.started_up[usize::from(user)] = at;
                        rows.rebuild();
                    });
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    fn read_failures(&mut self, cx: &mut Context<Self>) {
        let range = self.range;
        let to = wall_clock() as i64 + 1;
        let task = cx
            .background_executor()
            .spawn(async move { usage::failures(to - range.span_s(), to).map_err(|e| format!("{e:#}")) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.range == range {
                    this.failures = Some((range, to, result));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn set_range(&mut self, range: Range, cx: &mut Context<Self>) {
        self.range = range;
        remember(Tab::Services, range, cx);
        self.read_failures(cx);
        cx.notify();
    }

    fn set_filter(&mut self, f: impl FnOnce(&mut Filter), cx: &mut Context<Self>) {
        self.with_rows(cx, |rows| {
            f(&mut rows.filter);
            rows.rebuild();
        });
        self.ask(cx);
        cx.notify();
    }

    fn clear_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = self.search.clone() {
            search.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.set_filter(|f| *f = Filter::default(), cx);
    }

    fn select(&mut self, id: Option<Id>, cx: &mut Context<Self>) {
        self.reveal = id.is_some();
        self.with_rows(cx, |rows| rows.selected = id);
        self.sync_selection(cx);
        cx.notify();
    }

    /// Selects a unit named elsewhere on the page, showing its kind if the list does not.
    fn go_to(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        if self.rows(cx).row_of(&id).is_none() {
            if let Some(search) = self.search.clone() {
                search.update(cx, |s, cx| s.set_value("", window, cx));
            }
            let kind = Kind::of(id.name.rsplit_once('.').map_or("", |(_, k)| k));
            self.set_filter(
                |f| {
                    *f = Filter {
                        kind,
                        ..Filter::default()
                    }
                },
                cx,
            );
        }
        self.select(Some(id), cx);
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let at = rows.selected.as_ref().and_then(|id| rows.row_of(id));
        let next = step(at, rows.shown.len(), by, |_| true).and_then(|row| rows.shown.get(row).cloned());
        if next.is_some() {
            self.select(next, cx);
        }
    }

    /// Follows a change of the selected row: another unit is read from the start.
    fn sync_selection(&mut self, cx: &mut Context<Self>) {
        let selected = self.rows(cx).selected.clone();
        if selected == self.inspected.as_ref().map(|i| i.id.clone()) {
            return;
        }
        self.inspected = selected.map(|id| Inspected {
            id,
            about: None,
            log: None,
            usage: None,
            ports: None,
            seen: Default::default(),
        });
        self.sync_inspector(cx);
        self.ask(cx);
        self.follow_state(cx);
        self.read_usage(cx);
    }

    /// Reads again what a change of state adds: a new run, new lines, another main process.
    fn follow_state(&mut self, cx: &mut Context<Self>) {
        let Some(u) = self.unit(cx) else { return };
        let seen = (u.active.clone(), u.sub.clone(), u.invocation.clone());
        let failed_run = (units::rank(u) == 0).then(|| u.invocation.clone()).flatten();
        let unread = u.details == units::Details::Unread;
        let Some(i) = &mut self.inspected else { return };
        if unread || i.seen == seen {
            return;
        }
        i.seen = seen;
        let id = i.id.clone();
        self.load(
            id.clone(),
            {
                let id = id.clone();
                move || log::read(&id, failed_run.as_deref())
            },
            |i, log| i.log = Some(log),
            cx,
        );
        self.load(
            id.clone(),
            move || {
                let about = about::about(&id);
                let ports = match &about {
                    Ok(About {
                        cgroup: Some(cgroup), ..
                    }) => ports(cgroup),
                    _ => Ok(Vec::new()),
                };
                (about, ports)
            },
            |i, (about, ports)| {
                i.about = Some(about);
                i.ports = Some(ports);
            },
            cx,
        );
    }

    fn read_usage(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.inspected.as_ref().map(|i| i.id.clone()) else {
            return;
        };
        let range = self.usage_range;
        let to = wall_clock() as i64;
        let of = id.clone();
        let task = cx
            .background_executor()
            .spawn(async move { usage(&of, to - range.span_s(), to).map_err(|e| format!("{e:#}")) });
        cx.spawn(async move |this, cx| {
            let usage = task.await;
            this.update(cx, |this, cx| {
                if this.usage_range == range
                    && let Some(i) = this.inspected.as_mut().filter(|i| i.id == id)
                {
                    i.usage = Some(usage);
                    this.version += 1;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn set_usage_range(&mut self, range: Range, cx: &mut Context<Self>) {
        self.usage_range = range;
        remember_in(Tab::Services, INSPECTOR_RANGE, range, cx);
        self.read_usage(cx);
        cx.notify();
    }

    fn load<T: Send + 'static>(
        &self,
        id: Id,
        read: impl FnOnce() -> T + Send + 'static,
        put: impl FnOnce(&mut Inspected, T) + 'static,
        cx: &mut Context<Self>,
    ) {
        let task = cx.background_executor().spawn(async move { read() });
        cx.spawn(async move |this, cx| {
            let value = task.await;
            this.update(cx, |this, cx| {
                if let Some(i) = this.inspected.as_mut().filter(|i| i.id == id) {
                    put(i, value);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn act(&mut self, id: Id, verb: Verb, cx: &mut Context<Self>) {
        self.action = Some(Action {
            id: id.clone(),
            verb,
            result: None,
        });
        cx.notify();
        let of = id.clone();
        let task = cx.background_executor().spawn(async move { units::act(verb, &of) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.handle.refresh(&id);
                if let Some(a) = this.action.as_mut().filter(|a| a.id == id && a.verb == verb) {
                    a.result = Some(result);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn inspector_open(&self) -> bool {
        self.inspected.is_some() && !self.folded.collapsed
    }

    fn sync_inspector(&mut self, cx: &mut Context<Self>) {
        let open = self.inspector_open();
        self.right.update(cx, |s, cx| s.set_collapsed(!open, cx));
    }

    fn fold(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        self.folded.collapsed = collapsed;
        prefs()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set(INSPECTOR_KEY, &self.folded);
        self.sync_inspector(cx);
        cx.notify();
    }

    fn ensure_widgets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_none() {
            let query = self.rows(cx).filter.query.clone();
            let search = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Search by name, description or PID")
                    .default_value(query)
            });
            cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = search.read(cx).value().to_string();
                    this.set_filter(|f| f.query = query, cx);
                }
            })
            .detach();
            self.search = Some(search);
        }
        if let Some(rows) = self.pending.take() {
            let table = table::state(Table::new(rows), None, window, cx);
            cx.observe(&table, |this, _, cx| this.sync_selection(cx)).detach();
            self.table = Some(table);
        }
        let rows = self.rows(cx);
        if self.reveal
            && let Some(row) = rows.selected.as_ref().and_then(|id| rows.row_of(id))
            && let Some(table) = &self.table
        {
            table
                .read(cx)
                .vertical_scroll_handle
                .scroll_to_item(row, ScrollStrategy::Nearest);
            self.reveal = false;
        }
    }

    fn typing(&self, window: &Window, cx: &App) -> bool {
        use gpui::Focusable;
        let search = self.search.as_ref();
        search.is_some_and(|s| s.read(cx).focus_handle(cx).contains_focused(window, cx))
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (selected, open) = (self.inspected.is_some(), self.inspector_open());
        toolbar(cx)
            .children(views::switch(Tab::Services, cx))
            .child(sidebar_button(&self.left, cx))
            .child(search_field(self.search.as_ref(), Vec::new(), None, cx))
            .child(
                inspector_button(Button::new("services-inspector").small(), "unit", selected, open)
                    .ml_auto()
                    .selected(open)
                    .on_click(cx.listener(|this, _, _, cx| this.fold(!this.folded.collapsed, cx))),
            )
    }

    fn groups(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let rows = self.rows(cx);
        let (filter, counts) = (&rows.filter, &rows.counts);
        let known = !rows.reading() && !rows.unavailable_altogether();
        let unknown = if rows.reading() { "…" } else { "–" };
        let number = |n: usize| item_count(if known || n > 0 { n.to_string() } else { unknown.into() }, cx);
        let statuses = Status::ALL.into_iter().zip(counts.status).map(|(s, n)| {
            let unread = s == Status::Changed && counts.unread > 0;
            let count = if unread { item_count("…", cx) } else { number(n) };
            let failed = s == Status::Failed && n > 0;
            item(
                format!("services-status-{}", s.label()),
                s.icon(),
                s.label(),
                filter.status == s,
                cx,
            )
            .child(count.when(failed, |d| {
                d.text_color(Tone::Bad.colour(t)).font_weight(t.weight_semibold)
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.set_filter(|f| f.status = s, cx)))
        });
        let kinds = Kind::ALL.into_iter().zip(counts.kind).map(|(k, n)| {
            item(
                format!("services-kind-{}", k.label()),
                k.icon(),
                k.label(),
                filter.kind == k,
                cx,
            )
            .child(number(n))
            .on_click(cx.listener(move |this, _, _, cx| this.set_filter(|f| f.kind = k, cx)))
        });
        let owners = Owner::ALL.into_iter().zip(counts.owner).map(|(o, n)| {
            let missing = match o {
                Owner::Both => None,
                Owner::System => rows.unavailable(false),
                Owner::User => rows.unavailable(true),
            };
            let row = item(
                format!("services-owner-{}", o.label()),
                o.icon(),
                o.label(),
                filter.owner == o,
                cx,
            )
            .children(missing.is_none().then(|| number(n)))
            .on_click(cx.listener(move |this, _, _, cx| this.set_filter(|f| f.owner = o, cx)));
            div()
                .flex()
                .flex_col()
                .child(row)
                .children(missing.map(|reason| item_note(short(reason), cx)))
        });
        sidebar_list("services-groups", cx)
            .child(group("State", cx))
            .children(statuses)
            .child(group("Kind", cx))
            .children(kinds)
            .child(group("Run by", cx))
            .children(owners)
    }

    /// A line per unit that failed or kept restarting, from what the collector recorded.
    fn timeline(&self, room: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let t = theme(cx);
        let read = self.failures.as_ref().filter(|(range, ..)| *range == self.range);
        let range = self.range.label();
        let summary = match read {
            None => "Reading what failed…".to_owned(),
            Some((.., Err(e))) => format!("Past failures could not be read: {e}"),
            Some((.., Ok(None))) => "This collector is too old to record failures; restart it after the update".into(),
            Some((.., Ok(Some(f)))) => match f.len() {
                0 => format!("No unit failed in the last {range}"),
                1 => format!("1 unit failed in the last {range}"),
                n if n > LANES => format!("{n} units failed in the last {range}, the latest {LANES} shown"),
                n => format!("{n} units failed in the last {range}"),
            },
        };
        let failures = match read {
            Some((_, to, Ok(Some(f)))) if !f.is_empty() => Some((*to, f)),
            _ => None,
        };
        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(12.))
            .h(rem_px(38.))
            .child(range_picker_of(
                &RANGES,
                self.range,
                move |range, _, cx| {
                    this.update(cx, |this, cx| this.set_range(range, cx)).ok();
                },
                cx,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(t.caption)
                    .text_color(t.text_secondary)
                    .font_features(t.numbers.clone())
                    .child(summary),
            );
        let labels = LANE_LABELS.min(room * 0.45);
        let lanes = failures.map(|(to, failures)| {
            let length = self.range.span_s() as f32;
            let at = |s: i64| 1. - ((to - s) as f32 / length).clamp(0., 1.);
            let rows = failures.iter().take(LANES).enumerate().map(|(i, f)| {
                let colour = if f.loops { Tone::Warning } else { Tone::Bad }.colour(t);
                let what = if f.loops { "kept restarting" } else { "failed" };
                let marks = f.at.iter().map(|&s| Span {
                    from: at(s),
                    to: at(s),
                    colour,
                    tip: format!("{} {what} {}", f.unit, clock(s as f64, "%b %-d %H:%M:%S")).into(),
                });
                let id = self.failed_id(&f.unit, cx);
                let known = id.is_some();
                let name = f.unit.strip_suffix(".service").unwrap_or(&f.unit).to_owned();
                div()
                    .id(("services-lane", i))
                    .flex()
                    .flex_row()
                    .items_center()
                    .rounded(rem_px(4.))
                    .when(known, |d| d.cursor_pointer().hover(|d| d.bg(t.card)))
                    .child(
                        lane_label(IconName::CircleX, name, f.at.len().to_string(), t)
                            .w(rem_px(labels))
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(spans(&format!("services-marks-{i}"), marks, cx)),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(id) = id.clone() {
                            this.go_to(id, window, cx);
                        }
                    }))
            });
            let ticks = relative_ticks(self.range.span_s() as f64, ((room - labels) / TICK_ROOM) as usize + 1)
                .into_iter()
                .map(|ago| (1. - ago as f32 / length, ago_label(ago)));
            div().pb(rem_px(6.)).flex().flex_col().children(rows).child(
                timeline::ticks(ticks.filter(|(f, _)| *f > 0.02), cx)
                    .ml(rem_px(labels))
                    .mt(rem_px(2.)),
            )
        });
        hairline_bottom(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .px(rem_px(14.))
                .child(head)
                .children(lanes),
            t,
        )
    }

    /// The record names a unit but not whose it is.
    fn failed_id(&self, name: &str, cx: &App) -> Option<Id> {
        let units = &self.rows(cx).units;
        let ids = [false, true].map(|user| Id {
            name: name.to_owned(),
            user,
        });
        let known: Vec<&Unit> = ids.iter().filter_map(|id| units.get(id)).collect();
        known.iter().min_by_key(|u| units::rank(u)).map(|u| u.id())
    }

    fn banners(&self, cx: &App) -> Vec<AnyElement> {
        let units = &self.rows(cx).units;
        [&units.system, &units.user]
            .into_iter()
            .filter_map(|s| match s {
                Reach::Ready { files_error: Some(e) } => Some(format!(
                    "Only loaded units are listed, as unit files could not be read: {e}"
                )),
                _ => None,
            })
            .chain(match (&units.system, &units.user) {
                (Reach::Unavailable(reason), Reach::Ready { .. }) => {
                    Some(format!("Only your own units are listed: {reason}"))
                }
                _ => None,
            })
            .map(|text| banner(IconName::TriangleAlert, text, cx).into_any_element())
            .collect()
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.rows(cx);
        let filter = &rows.filter;
        let reasons: Vec<&str> = match filter.owner {
            Owner::System => vec![rows.unavailable(false)],
            Owner::User => vec![rows.unavailable(true)],
            Owner::Both => vec![rows.unavailable(false), rows.unavailable(true)],
        }
        .into_iter()
        .flatten()
        .collect();
        let all_missing = reasons.len() == if filter.owner == Owner::Both { 2 } else { 1 };
        if all_missing {
            let mut reasons = reasons;
            reasons.dedup();
            return state(
                State::Unavailable,
                "Services can't be shown",
                format!("{} sysman reads services from systemd.", reasons.join(" ")),
                cx,
            )
            .into_any_element();
        }
        if rows.shown.is_empty() && rows.reading() {
            return reading("Reading units from systemd…", cx).into_any_element();
        }
        if rows.shown.is_empty() {
            let (title, detail) = nothing(filter, &rows.counts);
            return state(State::Nothing, title, detail, cx)
                .when(*filter != Filter::default(), |d| {
                    d.child(
                        Button::new("services-clear")
                            .small()
                            .label("Clear the search and filters")
                            .on_click(cx.listener(|this, _, window, cx| this.clear_filters(window, cx))),
                    )
                })
                .into_any_element();
        }
        let table = self.table.as_ref().expect("built before the body");
        table::table(table, &self.keys, cx).into_any_element()
    }
}

/// Without the error in brackets, which the page itself shows.
pub(super) fn short(reason: &str) -> String {
    reason
        .split_once(" (")
        .map_or_else(|| reason.to_owned(), |(said, _)| format!("{said}."))
}

/// What was looked at, so an empty list is not taken for a machine without services.
fn nothing(filter: &Filter, counts: &list::Counts) -> (SharedString, String) {
    let looked = counts.status[Status::ALL.iter().position(|s| *s == filter.status).unwrap_or(0)];
    let kind = filter.kind.label().to_lowercase();
    let owner = match filter.owner {
        Owner::Both => "the system and your user",
        Owner::System => "the system",
        Owner::User => "your user",
    };
    let status = match filter.status {
        Status::Any => String::new(),
        Status::Changed => " that changed since boot".into(),
        s => format!(" in the state \u{201c}{}\u{201d}", s.label()),
    };
    if filter.query.trim().is_empty() {
        let title = match filter.status {
            Status::Failed => "Nothing has failed".into(),
            _ => format!("No {kind}{status}").into(),
        };
        return (title, format!("Looked at the {kind} of {owner}."));
    }
    (
        format!("Nothing matches \u{201c}{}\u{201d}", filter.query.trim()).into(),
        format!("Looked at the name, description and PID of {looked} {kind} of {owner}{status}."),
    )
}

/// The sockets held by processes of the unit's control group.
fn ports(cgroup: &str) -> Result<Vec<Listener>, String> {
    let answer = ask_listeners()?;
    let within = |h: &Holder| {
        std::fs::read_to_string(format!("/proc/{}/cgroup", h.pid)).is_ok_and(|text| {
            schema::cgroups::cgroup_path(&text)
                .and_then(|p| p.strip_prefix(cgroup))
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    };
    let held: Vec<Listener> = answer
        .listeners
        .into_iter()
        .filter(|l| l.holders.iter().any(within))
        .collect();
    match answer.holders_error {
        Some(reason) if held.is_empty() => Err(reason),
        _ => Ok(held),
    }
}

#[cfg(debug_assertions)]
fn dev_kept(kept: &mut Kept) {
    if let Ok(query) = std::env::var("SYSMAN_DEV_SERVICES_QUERY") {
        kept.filter.query = query;
    }
    if let Ok(name) = std::env::var("SYSMAN_DEV_SERVICE") {
        let user = std::env::var_os("SYSMAN_DEV_SERVICE_USER").is_some();
        *kept = Kept::default().at(&Subject::Unit { name, user }.into());
    }
}

impl Render for Services {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_widgets(window, cx);
        let toolbar = self.toolbar(cx).into_any_element();
        let groups = sidebar::showing(&self.left, cx).then(|| self.groups(cx).into_any_element());
        let groups = sidebar::sidebar(&self.left, groups, window, cx);
        let inspector = sidebar::showing(&self.right, cx).then(|| {
            panel::inspector("services-inspector", cx)
                .child(self.inspector(cx))
                .into_any_element()
        });
        let inspector = sidebar::sidebar(&self.right, inspector, window, cx);
        let room = window.viewport_size().width - self.left.read(cx).width() - self.right.read(cx).width();
        if let Some(table) = &self.table {
            let scale = window.rem_size() / px(16.);
            table::fit(table, Col::fitting(f32::from(room) / scale - 16.), room, window, cx);
        }
        let timeline = (!self.rows(cx).unavailable_altogether()).then(|| {
            self.timeline(f32::from(room) / f32::from(window.rem_size()) * 16., cx)
                .into_any_element()
        });
        let banners = self.banners(cx);
        let body = self.body(cx);
        let keys = self.keys.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.keys)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if this.typing(window, cx) {
                    return;
                }
                match list_key(e) {
                    Some(ListKey::Close) if this.inspected.is_some() => this.select(None, cx),
                    Some(ListKey::Step(by)) => this.step(by, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(toolbar)
            .children(banners)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(groups)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| keys.focus(window, cx))
                            .children(timeline)
                            .child(body),
                    )
                    .child(inspector),
            )
    }
}
