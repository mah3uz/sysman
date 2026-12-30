mod day;
mod inspector;
mod list;
#[cfg(test)]
mod tests;

#[cfg(not(test))]
use std::path::Path;
use std::sync::PoisonError;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{Selectable, Sizable};
use gpui_kit_assets::IconName;
use jiff::tz::TimeZone;

use self::day::{DAY_US, Day, Lane, Mark, Strip, strip, summary};
use self::list::{Col, Counts, Filter, Key, Kind, ScheduleRows, Status, rows};
use super::list::Owner;
use super::{Action, INSPECTOR, INSPECTOR_KEY, LANE_LABELS, SIDEBAR, short};
use crate::charts::trend::clock;
use crate::data::cron::{self, Starts};
#[cfg(not(test))]
use crate::data::logs::accounts;
use crate::data::prefs::prefs;
use crate::data::timers::{self, Timers};
use crate::data::units::log::{self, Ending, Log, LogError};
use crate::data::units::{self, Id, Verb};
use crate::screens::processes::{InspectorPref, wall_clock};
use crate::ui::context::{Link, Subject};
use crate::ui::places::{self, Keep};
use crate::ui::shell::{Tab, paused};
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::views;
use crate::ui::widgets::mark::{Tone, status};
use crate::ui::widgets::rows::{ListKey, list_key, step};
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::sidebar::{self, Side, Sidebar, Toggled};
use crate::ui::widgets::sidebar_list::{group, item, item_count, item_note, sidebar_list};
use crate::ui::widgets::state::{State, banner, reading, state};
use crate::ui::widgets::table::{self, Table};
use crate::ui::widgets::text::caption;
use crate::ui::widgets::timeline::{self, LANE, Span, lane_label, placed, slice, spans};
use crate::ui::widgets::toolbar::{inspector_button, search_field, sidebar_button, toolbar};
use crate::ui::widgets::{hairline_bottom, inspector as panel};

/// Nothing announces that a timer was started or a crontab changed, so all is read again this often.
const READ_EVERY: Duration = Duration::from_secs(30);
/// A run asked for here shows as running before it ends.
const SOON: Duration = Duration::from_secs(1);
const LANES: usize = 5;
const LANES_LOW: usize = 3;
/// A window lower than this has the list to think of.
const LOW: f32 = 600.;
/// Beside the details in a small window, what explains the strip would take more room than the list.
const NARROW: f32 = 420.;
const TICK_ROOM: f32 = 60.;
const FILES: usize = 3;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Kept {
    filter: Filter,
    selected: Option<Key>,
    day: Day,
}

impl Kept {
    /// A link drops the old filters, which could hide what it points at.
    fn at(self, link: &Link) -> Self {
        match &link.subject {
            Some(Subject::Unit { name, user }) => Self {
                selected: Some(Key::Timer(Id {
                    name: name.clone(),
                    user: *user,
                })),
                ..Self::default()
            },
            _ => self,
        }
    }
}

#[derive(Debug, Clone)]
struct Found {
    timers: Timers,
    table: cron::Table,
    starts: Result<Starts, LogError>,
}

#[cfg(test)]
thread_local! {
    static MACHINE: std::cell::RefCell<Option<Found>> = const { std::cell::RefCell::new(None) };
}

/// Blocking; call it off the UI thread.
fn find() -> Found {
    #[cfg(test)]
    return MACHINE.with_borrow(|m| m.clone()).unwrap_or_else(|| Found {
        timers: Timers::default(),
        table: cron::Table::default(),
        starts: Ok(Starts::default()),
    });
    #[cfg(not(test))]
    {
        let root = Path::new("/");
        #[cfg(debug_assertions)]
        let dev = std::env::var_os("SYSMAN_DEV_CRON_ROOT");
        #[cfg(debug_assertions)]
        let root = dev.as_deref().map_or(root, Path::new);
        #[allow(unused_mut)]
        let mut found = Found {
            timers: timers::load(),
            table: cron::load(
                root,
                &accounts::own_name().unwrap_or_default(),
                &crate::data::systemd::System,
            ),
            starts: cron::starts((wall_clock() * 1e6) as u64),
        };
        #[cfg(debug_assertions)]
        dev_overdue(&mut found.timers);
        found
    }
}

#[cfg(all(debug_assertions, not(test)))]
fn dev_overdue(timers: &mut Timers) {
    let Ok(name) = std::env::var("SYSMAN_DEV_OVERDUE") else {
        return;
    };
    for t in timers.timers.iter_mut().filter(|t| t.name == name) {
        t.overdue = true;
        t.next_us = t
            .next_us
            .map(|us| us.min((wall_clock() * 1e6) as u64) - 3 * 3600 * 1_000_000);
    }
}

struct Inspected {
    key: Key,
    log: Option<Result<Log, LogError>>,
    /// The run the log was read after; another run means another line in it.
    seen: Option<timers::Run>,
}

pub struct Scheduled {
    table: Option<Entity<table::State<ScheduleRows>>>,
    /// The rows until the first render, which has the window the table and search field need.
    pending: Option<ScheduleRows>,
    search: Option<Entity<InputState>>,
    left: Entity<Sidebar>,
    right: Entity<Sidebar>,
    folded: InspectorPref,
    keys: FocusHandle,
    found: Option<Found>,
    day: Day,
    strip: Strip,
    all_lanes: bool,
    inspected: Option<Inspected>,
    action: Option<Action>,
    /// The selection has yet to be scrolled to.
    reveal: bool,
}

impl Keep for Scheduled {
    type State = Kept;

    fn keep(&self, cx: &App) -> Kept {
        let rows = self.rows(cx);
        Kept {
            filter: Filter {
                query: places::text(&rows.filter.query),
                ..rows.filter.clone()
            },
            selected: rows.selected.clone(),
            day: self.day,
        }
    }
}

impl Scheduled {
    pub fn new(kept: Option<Kept>, link: &Link, cx: &mut Context<Self>) -> Self {
        #[allow(unused_mut)]
        let mut kept = kept.unwrap_or_default().at(link);
        #[cfg(debug_assertions)]
        dev_kept(&mut kept);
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
        let this = Self {
            table: None,
            reveal: kept.selected.is_some(),
            pending: Some(ScheduleRows::new(kept.filter, kept.selected)),
            search: None,
            left,
            right,
            folded: prefs()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(INSPECTOR_KEY)
                .unwrap_or_default(),
            keys: cx.focus_handle(),
            found: None,
            day: kept.day,
            strip: Strip::default(),
            all_lanes: false,
            inspected: None,
            action: None,
        };
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(asleep) = this.read_with(cx, |this, cx| this.found.is_some() && paused(cx)) else {
                    return;
                };
                if !asleep {
                    let found = cx.background_executor().spawn(async { find() }).await;
                    if this.update(cx, |this, cx| this.show(found, cx)).is_err() {
                        return;
                    }
                }
                cx.background_executor().timer(READ_EVERY).await;
            }
        })
        .detach();
        this
    }

    fn rows<'a>(&'a self, cx: &'a App) -> &'a ScheduleRows {
        match &self.table {
            Some(table) => &table.read(cx).delegate().rows,
            None => self
                .pending
                .as_ref()
                .expect("the rows are pending until the table exists"),
        }
    }

    fn with_rows<R>(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut ScheduleRows) -> R) -> R {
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

    fn show(&mut self, found: Found, cx: &mut Context<Self>) {
        let started = found.starts.as_ref().map_or(&[][..], |s| &s.started);
        let now_us = (wall_clock() * 1e6) as u64;
        let all = rows(
            found.timers.timers.clone(),
            found.table.clone(),
            started,
            now_us,
            &TimeZone::system(),
        );
        self.with_rows(cx, |rows| {
            rows.all = all;
            rows.rebuild();
        });
        self.found = Some(found);
        self.draw_day(cx);
        self.sync_selection(cx);
        self.read_log(cx);
        cx.notify();
    }

    fn read_soon(&self, after: Duration, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            let found = cx.background_executor().spawn(async { find() }).await;
            this.update(cx, |this, cx| this.show(found, cx)).ok();
        })
        .detach();
    }

    fn draw_day(&mut self, cx: &App) {
        let Some(found) = &self.found else { return };
        let (tz, now_us) = (TimeZone::system(), (wall_clock() * 1e6) as u64);
        let from_us = self.day.start_us(now_us, &tz);
        let started = found.starts.as_ref().map_or(&[][..], |s| &s.started);
        let mut runs = timers::day(&found.timers.timers, &found.table.jobs, started, from_us, now_us, &tz);
        runs.extend(day::by_hand(&found.timers.timers, from_us));
        runs.sort_by_key(|r| r.start_us);
        self.strip = strip(&self.rows(cx).all, &runs, from_us, now_us);
    }

    fn set_day(&mut self, day: Day, cx: &mut Context<Self>) {
        self.day = day;
        self.draw_day(cx);
        cx.notify();
    }

    fn set_filter(&mut self, f: impl FnOnce(&mut Filter), cx: &mut Context<Self>) {
        self.with_rows(cx, |rows| {
            f(&mut rows.filter);
            rows.rebuild();
        });
        cx.notify();
    }

    fn clear_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = self.search.clone() {
            search.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.set_filter(|f| *f = Filter::default(), cx);
    }

    fn select(&mut self, key: Option<Key>, cx: &mut Context<Self>) {
        self.reveal = key.is_some();
        self.with_rows(cx, |rows| rows.selected = key);
        self.sync_selection(cx);
        cx.notify();
    }

    fn go_to(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        if self.rows(cx).row_of(&key).is_none() {
            self.clear_filters(window, cx);
        }
        self.select(Some(key), cx);
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let at = rows.selected.as_ref().and_then(|key| rows.row_of(key));
        let next = step(at, rows.shown.len(), by, |_| true).and_then(|row| rows.row(row).map(|r| r.key.clone()));
        if next.is_some() {
            self.select(next, cx);
        }
    }

    fn sync_selection(&mut self, cx: &mut Context<Self>) {
        let selected = self.rows(cx).selected.clone();
        if selected == self.inspected.as_ref().map(|i| i.key.clone()) {
            return;
        }
        self.inspected = selected.map(|key| Inspected {
            key,
            log: None,
            seen: None,
        });
        self.sync_inspector(cx);
        self.read_log(cx);
    }

    fn read_log(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.inspected.as_ref().map(|i| i.key.clone()) else {
            return;
        };
        let Some(list::Item::Timer(t)) = self.rows(cx).get(&key).map(|r| &r.item) else {
            return;
        };
        if t.unit.is_empty() {
            return;
        }
        let (run, failed) = (t.run.clone(), t.failed);
        let id = Id {
            name: t.unit.clone(),
            user: t.user,
        };
        let Some(i) = self.inspected.as_mut() else { return };
        if i.log.is_some() && i.seen == run {
            return;
        }
        i.seen = run;
        let task = cx.background_executor().spawn(async move {
            let log = log::read(&id, None)?;
            match log.runs.last() {
                Some(last) if failed && matches!(last.ending, Ending::Failed(_)) => {
                    log::read(&id, Some(&last.invocation))
                }
                _ => Ok(log),
            }
        });
        cx.spawn(async move |this, cx| {
            let log = task.await;
            this.update(cx, |this, cx| {
                if let Some(i) = this.inspected.as_mut().filter(|i| i.key == key) {
                    i.log = Some(log);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn run(&mut self, id: Id, cx: &mut Context<Self>) {
        self.action = Some(Action {
            id: id.clone(),
            verb: Verb::Start,
            result: None,
        });
        cx.notify();
        self.read_soon(SOON, cx);
        let of = id.clone();
        let task = cx
            .background_executor()
            .spawn(async move { units::act(Verb::Start, &of) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Some(a) = this.action.as_mut().filter(|a| a.id == id) {
                    a.result = Some(result);
                }
                this.read_soon(Duration::ZERO, cx);
                cx.notify();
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
                    .placeholder("Search by name, command or schedule")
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
            && let Some(row) = rows.selected.as_ref().and_then(|key| rows.row_of(key))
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
                inspector_button(Button::new("services-inspector").small(), "job", selected, open)
                    .ml_auto()
                    .selected(open)
                    .on_click(cx.listener(|this, _, _, cx| this.fold(!this.folded.collapsed, cx))),
            )
    }

    fn unavailable(&self, user: bool) -> Option<&str> {
        let missing = &self.found.as_ref()?.timers.unavailable;
        missing.iter().find(|(of, _)| *of == user).map(|(_, why)| why.as_str())
    }

    fn groups(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let rows = self.rows(cx);
        let (filter, counts) = (&rows.filter, &rows.counts);
        let known = self.found.is_some();
        let number = |n: usize| item_count(if known { n.to_string() } else { "…".into() }, cx);
        let noted = |row: gpui::Stateful<gpui::Div>, note: Option<String>| {
            div()
                .flex()
                .flex_col()
                .child(row)
                .children(note.map(|note| item_note(note, cx)))
        };
        let by_cron = rows.all.iter().any(|r| matches!(r.item, list::Item::Job(_)));
        let statuses = Status::ALL.into_iter().zip(counts.status).map(|(s, n)| {
            let tone = match s {
                Status::Failed => Some(Tone::Bad),
                Status::Overdue | Status::Never => Some(Tone::Warning),
                _ => None,
            };
            let row = item(
                format!("scheduled-status-{}", s.label()),
                s.icon(),
                s.label(),
                filter.status == s,
                cx,
            )
            .child(number(n).when_some(tone.filter(|_| n > 0), |d, tone| {
                d.text_color(tone.colour(t)).font_weight(t.weight_semibold)
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.set_filter(|f| f.status = s, cx)));
            let note = (s == Status::Failed && by_cron).then(|| "Cron keeps no result".to_owned());
            noted(row, note)
        });
        let kinds = Kind::ALL.into_iter().zip(counts.kind).map(|(k, n)| {
            let row = item(
                format!("scheduled-kind-{}", k.label()),
                k.icon(),
                k.label(),
                filter.kind == k,
                cx,
            )
            .child(number(n))
            .on_click(cx.listener(move |this, _, _, cx| this.set_filter(|f| f.kind = k, cx)));
            let note = (k == Kind::Cron && by_cron).then(|| "Cron itself is not checked".to_owned());
            noted(row, note)
        });
        let owners = Owner::ALL.into_iter().zip(counts.owner).map(|(o, n)| {
            let missing = match o {
                Owner::Both => None,
                Owner::System => self.unavailable(false),
                Owner::User => self.unavailable(true),
            };
            let row = item(
                format!("scheduled-owner-{}", o.label()),
                o.icon(),
                o.label(),
                filter.owner == o,
                cx,
            )
            .child(number(n))
            .on_click(cx.listener(move |this, _, _, cx| this.set_filter(|f| f.owner = o, cx)));
            noted(row, missing.map(|why| format!("Without timers: {}", short(why))))
        });
        sidebar_list("scheduled-groups", cx)
            .child(group("State", cx))
            .children(statuses)
            .child(group("Kind", cx))
            .children(kinds)
            .child(group("Run by", cx))
            .children(owners)
    }

    fn strip(&self, room: f32, height: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let t = theme(cx);
        let now_us = (wall_clock() * 1e6) as u64;
        let said = match &self.found {
            None => "Reading what is scheduled…".into(),
            Some(_) => summary(&self.strip, self.day, now_us),
        };
        let lanes = self.strip.lanes.len();
        let few = if height < LOW { LANES_LOW } else { LANES };
        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(12.))
            .h(rem_px(38.))
            .child(
                segmented(
                    "scheduled-day",
                    Day::ALL.map(|d| (d, d.label())),
                    &self.day,
                    move |day, _, cx| {
                        this.update(cx, |this, cx| this.set_day(day, cx)).ok();
                    },
                    cx,
                )
                .flex_shrink_0(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(t.caption)
                    .text_color(t.text_secondary)
                    .font_features(t.numbers.clone())
                    .child(said),
            )
            .children((lanes > few).then(|| {
                let label = match self.all_lanes {
                    true => "Show fewer".to_owned(),
                    false => format!("Show all {lanes}"),
                };
                Button::new("scheduled-lanes")
                    .ghost()
                    .xsmall()
                    .label(label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.all_lanes = !this.all_lanes;
                        cx.notify();
                    }))
            }));
        let labels = LANE_LABELS.min(room * 0.35);
        let shown = if self.all_lanes { lanes } else { lanes.min(few) };
        let rows: Vec<AnyElement> = self.strip.lanes[..shown]
            .iter()
            .enumerate()
            .map(|(i, lane)| self.lane(i, lane, labels, cx).into_any_element())
            .collect();
        let t = theme(cx);
        let drawn = (shown > 0).then(|| {
            let every = if (room - labels) / TICK_ROOM > 8. { 3 } else { 6 };
            let ticks = (0..=24_u64).step_by(every).map(|h| {
                let at = self.strip.from_us + h * 3_600_000_000;
                (h as f32 / 24., clock((at / 1_000_000) as f64, "%H:%M"))
            });
            let now = now_us.checked_sub(self.strip.from_us).filter(|at| *at < DAY_US);
            let now = now.map(|at| at as f32 / DAY_US as f32);
            div()
                .pb(rem_px(6.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("scheduled-day-lanes")
                        .max_h(rem_px(height * 0.35))
                        .overflow_y_scroll()
                        .child(div().relative().children(rows).children(now.map(|f| {
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(rem_px(labels))
                                .right_0()
                                .child(slice((f, f)).top_0().bottom_0().bg(t.text_secondary))
                        }))),
                )
                .child(timeline::ticks(ticks, cx).ml(rem_px(labels)).mt(rem_px(2.)))
                .when(room >= NARROW, |d| {
                    d.child(self.legend(cx).mt(rem_px(4.)))
                        .children(self.not_shown().map(|text| caption(text, cx).mt(rem_px(2.))))
                })
        });
        hairline_bottom(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .px(rem_px(14.))
                .child(head)
                .children(drawn),
            t,
        )
    }

    fn legend(&self, cx: &App) -> gpui::Div {
        let t = theme(cx);
        let drawn = |mark: Mark| self.strip.lanes.iter().flat_map(|l| &l.bars).any(|b| b.mark == mark);
        let marks = [
            (Mark::Planned, "Planned"),
            (Mark::Ran(Tone::Good), "Succeeded"),
            (Mark::Ran(Tone::Bad), "Failed"),
            (Mark::Running, "Running"),
            (Mark::Ran(Tone::Quiet), "Started, result not known"),
        ];
        let marks = marks.into_iter().filter(|(m, _)| drawn(*m));
        let together = (!self.strip.meetings.is_empty()).then_some((t.orange, "At the same time as another"));
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_x(rem_px(14.))
            .text_size(t.small_caption)
            .text_color(t.text_secondary)
            .children(
                marks
                    .map(|(m, word)| (mark_colour(m, t), word))
                    .chain(together)
                    .map(|(colour, word)| status(colour, word)),
            )
    }

    /// What is missing from the day, so a gap is not taken for a run that did not happen.
    fn not_shown(&self) -> Option<String> {
        let found = self.found.as_ref()?;
        let mut out = Vec::new();
        if self.day != Day::Tomorrow {
            if !found.timers.timers.is_empty() {
                out.push("systemd remembers only a timer's last run, and loses that at a restart.".to_owned());
            }
            match &found.starts {
                Err(LogError::NotPermitted) if !found.table.jobs.is_empty() => {
                    out.push("When cron jobs started is not shown: reading the system's log is not permitted.".into());
                }
                Err(LogError::Failed(e)) => out.push(format!("When cron jobs started could not be read: {e}.")),
                _ => {}
            }
        }
        let timeless = |j: &cron::Job| matches!(j.when, cron::When::Folder(_) | cron::When::Anacron { .. });
        if found.table.jobs.iter().any(timeless) {
            out.push("Folder scripts and anacron jobs have no set times.".into());
        }
        if self.strip.often {
            out.push("Jobs that run oftener than hourly are not compared.".into());
        }
        (!out.is_empty()).then(|| out.join(" "))
    }

    fn lane(&self, i: usize, lane: &Lane, labels: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let row = lane.key.as_ref().and_then(|k| self.rows(cx).get(k));
        let icon = row.map_or(Kind::Cron, |r| r.kind()).icon();
        let marks = lane.bars.iter().map(|b| Span {
            from: b.from,
            to: b.to,
            colour: mark_colour(b.mark, t),
            tip: b.tip.clone().into(),
        });
        let meets = lane.meets.iter().map(|&(from, to)| {
            let around = div()
                .absolute()
                .inset_0()
                .left(px(-2.))
                .right(px(-2.))
                .rounded(px(1.))
                .bg(t.orange);
            placed(div().absolute().top_0().bottom_0(), from, to).child(around)
        });
        let key = lane.key.clone();
        let selected = key.is_some() && key == self.rows(cx).selected;
        div()
            .id(("scheduled-lane", i))
            .flex()
            .flex_row()
            .items_center()
            .rounded(rem_px(4.))
            .when(selected, |d| d.bg(t.row_selected))
            .when(key.is_some() && !selected, |d| {
                d.cursor_pointer().hover(|d| d.bg(t.card))
            })
            .child(
                lane_label(icon, lane.name.clone(), lane.runs.to_string(), t)
                    .w(rem_px(labels))
                    .flex_shrink_0(),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h(rem_px(LANE))
                    .flex()
                    .items_center()
                    .children(meets)
                    .child(spans(&format!("scheduled-marks-{i}"), marks, cx)),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(key) = key.clone() {
                    this.go_to(key, window, cx);
                }
            }))
    }

    fn banners(&self, cx: &App) -> Vec<AnyElement> {
        let Some(found) = &self.found else {
            return Vec::new();
        };
        let missing = self
            .unavailable(false)
            .map(|why| format!("The system's timers can't be listed: {why}"));
        let unread = found.timers.timers.iter().find(|t| t.unread.is_some());
        let unread = unread
            .and_then(|t| t.unread.as_ref())
            .map(|why| format!("Some timers may be missing or incomplete, as not all could be read: {why}"));
        let files = &found.table.unreadable;
        let refused = (!files.is_empty()).then(|| {
            let each: Vec<String> = files
                .iter()
                .take(FILES)
                .map(|(f, why)| format!("{} ({why})", f.display()))
                .collect();
            let more = files.len().saturating_sub(FILES);
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            format!(
                "Some cron jobs are missing, as these could not be read: {}{more}",
                each.join(", ")
            )
        });
        [missing, unread, refused]
            .into_iter()
            .flatten()
            .map(|text| banner(IconName::TriangleAlert, text, cx).into_any_element())
            .collect()
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.rows(cx);
        if self.found.is_none() {
            return reading("Reading timers and cron jobs…", cx).into_any_element();
        }
        if rows.shown.is_empty() {
            let timers = self.unavailable(false).is_none();
            let (title, detail) = nothing(&rows.filter, &rows.counts, timers);
            return state(State::Nothing, title, detail, cx)
                .when(rows.filter != Filter::default(), |d| {
                    d.child(
                        Button::new("scheduled-clear")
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

fn mark_colour(mark: Mark, t: &Theme) -> gpui::Hsla {
    match mark {
        Mark::Planned => t.blue,
        Mark::Running => t.teal,
        Mark::Ran(Tone::Quiet) => t.text_secondary,
        Mark::Ran(tone) => tone.colour(t),
    }
}

/// What was looked at, so an empty list is not taken for a machine that does nothing by itself.
fn nothing(filter: &Filter, counts: &Counts, timers: bool) -> (SharedString, String) {
    const FOLDERS: &str = "/etc/cron.hourly, /etc/cron.daily, /etc/cron.weekly and /etc/cron.monthly";
    const OTHERS: &str = "Other users' own crontabs can't be read.";
    let looked = match filter.kind {
        Kind::Any => {
            let timed = if timers { "the timers of systemd, " } else { "" };
            format!(
                "Looked at {timed}/etc/crontab, /etc/cron.d, the hourly, daily, weekly and monthly folders, \
                 /etc/anacrontab and your own crontab. {OTHERS}"
            )
        }
        Kind::Timers => "Looked at the timers of the system and your user.".into(),
        Kind::Cron => format!("Looked at /etc/crontab, /etc/cron.d and your own crontab. {OTHERS}"),
        Kind::Folders => format!("Looked in {FOLDERS}."),
        Kind::Anacron => "Looked at /etc/anacrontab.".into(),
    };
    let kind = match filter.kind {
        Kind::Any => "jobs".into(),
        kind => kind.label().to_lowercase(),
    };
    if !filter.query.trim().is_empty() {
        let n = counts.status[Status::ALL.iter().position(|s| *s == filter.status).unwrap_or(0)];
        return (
            format!("Nothing matches \u{201c}{}\u{201d}", filter.query.trim()).into(),
            format!("Looked at the name, command, schedule and file of {n} {kind}."),
        );
    }
    let title = match filter.status {
        Status::Any => format!("No {kind}"),
        Status::Failed => "No timer has failed".into(),
        Status::Overdue => "Nothing is overdue".into(),
        Status::Never => "Every line and file for cron can run".into(),
        Status::Off => "No timer is switched off".into(),
    };
    let detail = match filter.status {
        Status::Failed => "Looked at the last run of each timer since the last restart. Cron keeps no result.".into(),
        Status::Overdue => "Looked at the timers. Whether a cron job was missed is not recorded.".into(),
        _ => looked,
    };
    (title.into(), detail)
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

impl Render for Scheduled {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_widgets(window, cx);
        let toolbar = self.toolbar(cx).into_any_element();
        let groups = sidebar::showing(&self.left, cx).then(|| self.groups(cx).into_any_element());
        let groups = sidebar::sidebar(&self.left, groups, window, cx);
        let inspector = sidebar::showing(&self.right, cx).then(|| {
            panel::inspector("scheduled-inspector", cx)
                .child(self.inspector(cx))
                .into_any_element()
        });
        let inspector = sidebar::sidebar(&self.right, inspector, window, cx);
        let room = window.viewport_size().width - self.left.read(cx).width() - self.right.read(cx).width();
        let scale = window.rem_size() / px(16.);
        if let Some(table) = &self.table {
            table::fit(table, Col::fitting(f32::from(room) / scale - 16.), room, window, cx);
        }
        let height = f32::from(window.viewport_size().height) / scale;
        let strip = self.strip(f32::from(room) / scale, height, cx).into_any_element();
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
                            .child(strip)
                            .child(body),
                    )
                    .child(inspector),
            )
    }
}
