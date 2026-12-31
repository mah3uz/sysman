use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Background, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Task, div, prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use schema::connections::Direction;

use super::inspector::LABEL;
use super::model::{Controls, Key, Named, Row, Sum, direction_label};
use super::table::{Talking, plural, round_trip, when};
use super::{Connections, Show};
use crate::ui::widgets::mark::ToneColour as _;
use crate::charts::format::{bytes, thousands};
use crate::data::conn_history::{self, Before, Chart, Contacts, Flow, HOUR, Owner, Past, Period, Problem, Stop, Sums};
#[cfg(not(test))]
use crate::data::history::db_path;
use crate::data::logs::user_name;
use crate::data::why::unescape;
use crate::screens::logs::model::ticks;
use crate::ui::settings;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::button;
use crate::ui::widgets::chip::{chip, words};
use crate::ui::widgets::hairline_bottom;
use crate::ui::widgets::inspector::{fact, facts_card, state_line};
use crate::ui::widgets::legend::series;
use crate::ui::widgets::mark::{Tone, dot, status};
use crate::ui::widgets::range::{self, Range, Scope, go_live, pick, picked, range_picker, shortest};
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::state::{RESTART, State, banner, command, needs_newer, reading, spinner, state};
use crate::ui::widgets::table::Held;
use crate::ui::widgets::tally::{tallies, tally};
use crate::ui::widgets::text::caption;
use crate::ui::widgets::timeline::{self, Brush, Brushed, brushable};
use crate::ui::widgets::toolbar::status_bar;

const TYPED: Duration = Duration::from_millis(250);
const CHART: f32 = 64.;
const SHORT: &str = "Very short connections may be missing or without a program.";
const SCOPE: &str = "Read every 10 seconds and summed: by the minute for a day, then by the hour. A connection shorter \
                     than that may be without its program, or missing if it was UDP. The kernel counts no bytes for \
                     UDP. Connections within this machine are not recorded.";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum When {
    #[default]
    Now,
    Last(Range),
    /// Unix seconds.
    Exact(i64, i64),
    All,
}

impl When {
    const ALL: [(When, &'static str); 6] = [
        (Self::Now, "Now"),
        (Self::Last(Range::H1), "1 hr"),
        (Self::Last(Range::H6), "6 hr"),
        (Self::Last(Range::H24), "24 hr"),
        (Self::Last(Range::D7), "7 day"),
        (Self::All, "All"),
    ];

    /// What to show once the shared range is `shared`: a preset is for looking back, and leaves Now live.
    pub(super) fn following(self, shared: Option<range::Period>) -> Self {
        match shared {
            Some(range::Period::Exact(from, to)) => Self::Exact(from, to),
            Some(range::Period::Last(range)) if self != Self::Now => {
                Self::Last(if range.span_s() < HOUR { Range::H1 } else { range })
            }
            None if matches!(self, Self::Exact(..)) => Self::Now,
            _ => self,
        }
    }

    #[cfg(debug_assertions)]
    pub fn named(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|(_, l)| *l == label).map(|(when, _)| when)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Last(Range::H1) => "in the last hour",
            Self::Last(Range::H6) => "in the last 6 hours",
            Self::Last(Range::H24) => "in the last 24 hours",
            Self::Last(Range::D7) => "in the last 7 days",
            Self::Exact(..) => "in that time",
            _ => "",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Recording {
    on: bool,
    days: u32,
}

/// What of a reading is shown beside the rows, which the table holds.
struct Shown {
    sums: Sums,
    matched: usize,
    oldest: Option<i64>,
    recording: Recording,
}

struct Answer {
    past: Past,
    rows: Vec<Row>,
    recording: Recording,
}

#[derive(Default)]
pub(super) struct History {
    pub when: When,
    pub window: Option<Period>,
    /// The list was read with a filter or is too long to hold, so another filter needs another reading.
    cut: bool,
    problem: Option<Problem>,
    shown: Option<Shown>,
    /// The reading the chart is of; a narrower window keeps it.
    whole: Option<Arc<Past>>,
    contacts: Contacts,
    marks: Rc<[u32]>,
    brush: Brush,
    asked: Option<(Stop, Task<()>)>,
    asked_contacts: Option<(Stop, Task<()>)>,
}

impl History {
    pub fn at(when: When, window: Option<Period>) -> Self {
        Self {
            when,
            window,
            ..Self::default()
        }
    }

    fn chart(&self) -> Option<&Chart> {
        self.whole.as_ref().map(|w| &w.chart).filter(|c| !c.bars.is_empty())
    }
}

fn offset() -> i64 {
    TimeZone::system().to_offset(Timestamp::now()).seconds().into()
}

fn rows(flows: &[Flow], owners: &HashMap<i64, Owner>, users: &RefCell<HashMap<u32, Option<String>>>) -> Vec<Row> {
    flows.iter().map(|f| row(f, owners, users)).collect()
}

fn row(flow: &Flow, owners: &HashMap<i64, Owner>, users: &RefCell<HashMap<u32, Option<String>>>) -> Row {
    let of: Vec<&Owner> = flow.owners.iter().filter_map(|id| owners.get(id)).collect();
    let user = of.last().and_then(|o| o.uid).and_then(|uid| {
        let mut known = users.borrow_mut();
        known.entry(uid).or_insert_with(|| user_name(uid)).clone()
    });
    Row::past(flow, &of, user)
}

fn recording() -> Recording {
    if cfg!(test) {
        return Recording { on: true, days: 7 };
    }
    // a file the collector refuses is told of in Settings; it then runs as it was
    let c = sysman_config::Config::load(&sysman_config::config_path())
        .map_or_else(|_| sysman_config::Connections::default(), |c| c.connections.clone());
    Recording {
        on: c.enabled,
        days: c.days,
    }
}

fn period_text((from, to): Period) -> String {
    let day = |t| crate::charts::trend::clock(t as f64, "%F");
    let end = if day(from) == day(to - 1) {
        crate::charts::trend::clock(to as f64, "%H:%M")
    } else {
        when(to)
    };
    format!("{} – {end}", when(from))
}

fn bar_text(s: i64) -> String {
    match s {
        60 => "1 minute".into(),
        s if s < HOUR => format!("{} minutes", s / 60),
        HOUR => "1 hour".into(),
        s if s < 86400 => format!("{} hours", s / HOUR),
        86400 => "1 day".into(),
        s => format!("{} days", s / 86400),
    }
}

impl Connections {
    pub(super) fn looking_back(&self) -> bool {
        self.show == Show::Talking && self.history.when != When::Now
    }

    pub(super) fn current(&self) -> &Held<Talking> {
        if self.history.when == When::Now {
            &self.talking
        } else {
            &self.past
        }
    }

    pub(super) fn current_mut(&mut self) -> &mut Held<Talking> {
        if self.history.when == When::Now {
            &mut self.talking
        } else {
            &mut self.past
        }
    }

    fn history_path() -> PathBuf {
        #[cfg(test)]
        return super::tests::RECORDED.with_borrow(Clone::clone);
        #[cfg(not(test))]
        db_path()
    }

    pub(super) fn set_when(&mut self, when: When, cx: &mut Context<Self>) {
        match when {
            When::Now => go_live(Scope::Connections, cx),
            When::Last(range) => pick(Scope::Connections, range::Period::Last(range), cx),
            When::Exact(..) | When::All => {}
        }
        self.seen = picked(Scope::Connections, cx);
        self.show_when(when, cx);
    }

    pub(super) fn follow_range(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let shared = picked(Scope::Connections, cx);
        if shared == self.seen {
            return;
        }
        self.seen = shared;
        let when = self.history.when.following(shared);
        if when != self.history.when {
            self.show_when(when, cx);
        }
    }

    fn show_when(&mut self, when: When, cx: &mut Context<Self>) {
        let model = &self.current().read(cx).model;
        let (query, grouped) = (model.query.clone(), model.grouped);
        let controls = Controls {
            phase: None,
            failed: false,
            new: false,
            ..model.controls.clone()
        };
        // one connection of now is not one of the records, but its address is in both
        let selected = match model.selected {
            Some(key @ Key::Connection((_, end))) => {
                let row = model.covered(key).next();
                row.map(|r| Key::Remote(r.app, end.addr))
            }
            key => key,
        };
        self.history = History::at(when, None);
        self.current_mut().with(cx, |t| {
            t.model.selected = selected;
            (t.model.query, t.model.controls, t.model.grouped) = (query, controls, grouped);
            t.model.rebuild();
        });
        self.past.with(cx, |t| t.model.show(Vec::new(), 0));
        if when != When::Now {
            self.read_past(true, Duration::ZERO, cx);
        }
        self.version += 1;
        self.sync(cx);
        cx.notify();
    }

    fn set_window(&mut self, window: Option<Period>, cx: &mut Context<Self>) {
        if self.history.window != window {
            self.history.window = window;
            self.read_past(false, Duration::ZERO, cx);
            cx.notify();
        }
    }

    /// The list holds only the largest of very many, so what a filter asks for has to be read.
    pub(super) fn refilter(&mut self, cx: &mut Context<Self>) {
        if self.looking_back() && self.history.cut {
            self.read_past(false, TYPED, cx);
        }
    }

    pub(super) fn read_past(&mut self, whole: bool, after: Duration, cx: &mut Context<Self>) {
        if whole {
            self.history.asked_contacts = None;
        }
        let stop = Stop::default();
        let told = stop.told();
        let (when, window) = (self.history.when, self.history.window);
        let drawn = self.history.chart().filter(|_| !whole).map(|c| (c.bar_s, c.period));
        let fits = self.history.cut.then(|| self.past.read(cx).model.filter());
        let path = Self::history_path();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            let read = cx.background_executor().spawn(async move {
                let now = Timestamp::now().as_second();
                let (bar_s, range) = match (drawn, when) {
                    (Some(drawn), _) => drawn,
                    (None, When::Last(range)) => conn_history::bars((now - range.span_s(), now), offset()),
                    (None, When::Exact(from, to)) => conn_history::bars((from, to), offset()),
                    (None, _) => {
                        let from = conn_history::oldest(&path)?.unwrap_or(now - HOUR);
                        conn_history::bars((from.min(now - HOUR), now), offset())
                    }
                };
                let users = RefCell::default();
                let keep = |f: &Flow, owners: &HashMap<i64, Owner>| {
                    fits.as_ref().is_none_or(|fits| fits(row(f, owners, &users)))
                };
                let mut past = conn_history::read(&path, range, bar_s, window.unwrap_or(range), keep, &told)?;
                Ok(Answer {
                    rows: rows(&std::mem::take(&mut past.flows), &past.owners, &users),
                    past,
                    recording: recording(),
                })
            });
            let got = read.await;
            this.update(cx, |this, cx| this.apply_past(whole, got, cx)).ok();
        });
        self.history.asked = Some((stop, task));
    }

    fn apply_past(&mut self, whole: bool, got: Result<Answer, Problem>, cx: &mut Context<Self>) {
        self.history.asked = None;
        self.version += 1;
        match got {
            Err(Problem::Stopped) => return,
            Err(problem) => {
                self.history = History {
                    problem: Some(problem),
                    ..History::at(self.history.when, self.history.window)
                };
                self.past.with(cx, |t| t.model.show(Vec::new(), 0));
            }
            Ok(Answer { past, rows, recording }) => {
                let model = &self.past.read(cx).model;
                let filtered = model.controls != Controls::default() || model.query != Default::default();
                let first = !self.history.cut;
                self.history.problem = None;
                self.history.cut = !first && filtered || past.matched > conn_history::MOST_FLOWS;
                self.history.shown = Some(Shown {
                    sums: past.sums,
                    matched: past.matched,
                    oldest: past.oldest,
                    recording,
                });
                let now = Timestamp::now().as_second();
                self.past.with(cx, |t| t.model.show(rows, now));
                if whole {
                    self.history.whole = Some(Arc::new(past));
                    self.read_contacts(cx);
                }
                #[cfg(debug_assertions)]
                self.dev_past(cx);
                self.mark_contacts(cx);
                if first && filtered {
                    self.refilter(cx);
                }
            }
        }
        self.sync(cx);
        cx.notify();
    }

    fn read_contacts(&mut self, cx: &mut Context<Self>) {
        let Some(whole) = self.history.whole.clone() else {
            return;
        };
        (self.history.contacts, self.history.marks) = Default::default();
        let stop = Stop::default();
        let told = stop.told();
        let path = Self::history_path();
        let task = cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move {
                let contacts = conn_history::contacts(&path, &whole, &told)?;
                let marks = contacts.marks(&whole.chart);
                Ok::<_, Problem>((contacts, marks))
            });
            // without an answer nothing is claimed
            let Ok((contacts, marks)) = read.await else { return };
            this.update(cx, |this, cx| {
                this.history.asked_contacts = None;
                (this.history.contacts, this.history.marks) = (contacts, marks.into());
                this.version += 1;
                this.mark_contacts(cx);
                this.sync(cx);
                cx.notify();
            })
            .ok();
        });
        self.history.asked_contacts = Some((stop, task));
    }

    fn mark_contacts(&mut self, cx: &mut Context<Self>) {
        let Some(from) = self.history.chart().map(|c| c.period.0) else {
            return;
        };
        let from = self.history.window.map_or(from, |w| w.0);
        let contacts = &self.history.contacts;
        self.past.with(cx, |t| {
            t.model.set_before(|r| {
                let out = r.c.direction == Direction::Out;
                out.then(|| contacts.before(r.app, r.c.remote.addr, from)).flatten()
            });
        });
    }

    #[cfg(debug_assertions)]
    fn dev_past(&mut self, cx: &mut Context<Self>) {
        if let Ok(part) = std::env::var("SYSMAN_DEV_CONNECTIONS_WINDOW")
            && self.history.window.is_none()
            && let Some((a, b)) = part.split_once(',')
            && let (Ok(a), Ok(b)) = (a.parse(), b.parse())
        {
            self.brushed(Brushed::Slice(a, b), cx);
        }
        let Some(name) = self.dev_select.clone() else { return };
        let remote = std::env::var_os("SYSMAN_DEV_CONNECTIONS_ONE").is_some();
        self.past.with(cx, |t| {
            let row = t.model.rows.iter().find(|r| r.name.contains(&name));
            t.model.selected = row.map(|r| match remote {
                true => Key::Remote(r.app, r.c.remote.addr),
                false => Key::App(r.app),
            });
        });
    }

    /// Nothing before the shown time is on record, so no contact in it can be called the first.
    pub(super) fn new_unknown(&self) -> bool {
        let from = self
            .history
            .chart()
            .map(|c| self.history.window.map_or(c.period.0, |w| w.0));
        let any = self.history.shown.as_ref().is_some_and(|s| s.oldest.is_some());
        any && self.history.asked_contacts.is_none() && from.is_some_and(|from| !self.history.contacts.reach(from))
    }

    pub(super) fn when_picker(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity().downgrade();
        let when = self.history.when;
        let presets = segmented(
            "connections-when",
            When::ALL,
            &when,
            move |when, _, cx| {
                this.update(cx, |this, cx| this.set_when(when, cx)).ok();
            },
            cx,
        );
        let short = (when == When::Last(Range::H1)).then(|| shortest(Scope::Connections, Range::H1, cx));
        div()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap(rem_px(8.))
            .child(range_picker(Scope::Connections).bare(matches!(when, When::Exact(..))))
            .child(presets)
            .children(short.flatten())
    }

    pub(super) fn window_chip(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let window = self.history.window.filter(|_| self.looking_back())?;
        let made = chip(
            "connections-window",
            theme(cx).selection,
            words("time", period_text(window), cx),
            "Show the whole time again",
            cx.listener(|this, _, _, cx| this.set_window(None, cx)),
            cx,
        );
        Some(made.into_any_element())
    }

    pub(super) fn past_header(&self, cx: &Context<Self>) -> Div {
        let known = self.history.shown.as_ref().map(|s| s.sums).unwrap_or_default();
        let new = self.past.read(cx).model.counts.sum.new;
        let say = |n: u64, one: &'static str, many: &'static str| {
            tally(thousands(n as i64), if n == 1 { one } else { many }, None, cx)
        };
        let any = self.history.shown.as_ref().is_some_and(|s| s.oldest.is_some());
        tallies(cx)
            .child(self.when_picker(cx))
            .when(any, |d| {
                d.child(say(known.count, "connection", "connections"))
                    .child(say(known.remotes as u64, "address", "addresses"))
                    .when(known.failed > 0, |d| d.child(say(known.failed, "failed", "failed")))
                    .when(new > 0, |d| d.child(say(new as u64, "first contact", "first contacts")))
            })
            .child(
                div()
                    .ml_auto()
                    .flex()
                    .flex_row()
                    .flex_shrink_0()
                    .items_center()
                    .gap(rem_px(12.))
                    .when(any, |d| {
                        d.child(self.moved(
                            Some(bytes(known.rx as f64)),
                            Some(bytes(known.tx as f64)),
                            "Received and sent over TCP; the kernel counts no bytes for UDP",
                            cx,
                        ))
                    })
                    .children(self.history.asked.is_some().then(|| spinner(cx)))
                    .child(
                        Button::new("connections-again")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::RefreshCw))
                            .disabled(self.history.asked.is_some())
                            .map(|b| crate::ui::widgets::button::named(b, "Read the records again"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.read_past(true, Duration::ZERO, cx);
                                cx.notify();
                            })),
                    ),
            )
    }

    fn app_name(&self, app: u64) -> SharedString {
        let owners = self.history.whole.iter().flat_map(|w| w.owners.values());
        let owner = owners.into_iter().find(|o| o.app == app);
        let name = owner.map(|o| conn_history::program_name(o.comm.as_deref(), o.unit.as_deref()).0);
        name.unwrap_or_else(|| conn_history::program_name(None, None).0).into()
    }

    pub(super) fn strip(&self, named: bool, cx: &Context<Self>) -> Option<Div> {
        let t = theme(cx);
        let chart = self.history.chart()?;
        self.history.shown.as_ref()?.oldest?;
        let (from, to) = chart.period;
        let picked = match self.past.read(cx).model.selected {
            Some(Key::App(app) | Key::Remote(app, _)) => Some(app),
            Some(key) => self.past.read(cx).model.covered(key).next().map(|r| r.app),
            None => None,
        };
        let place = picked.and_then(|app| chart.apps.iter().position(|(a, _)| *a == app));
        let mut fills = t.series();
        for (i, fill) in fills.iter_mut().enumerate() {
            if place.is_some_and(|p| p != i) {
                *fill = fill.opacity(0.3);
            }
        }
        let fraction = |at: i64| ((at - from) as f32 / (to - from) as f32).clamp(0., 1.);
        let slice = self.history.brush.dragged();
        let slice = slice.or_else(|| self.history.window.map(|(a, b)| (fraction(a), fraction(b))));
        let mut names: Vec<(SharedString, u64)> = chart.apps.iter().map(|(app, n)| (self.app_name(*app), *n)).collect();
        names.resize(conn_history::TOP, (SharedString::default(), 0));
        names.push(("Other".into(), chart.others));
        let tip = Tip {
            names: names.iter().map(|n| n.0.clone()).collect(),
            fills: t.series(),
            marks: self.history.marks.clone(),
            from,
            bar_s: chart.bar_s,
            bars: chart.bars.as_slice().into(),
        };
        let bars = timeline::bars("connections-strip", chart.bars.iter().copied(), fills, cx)
            .h(rem_px(CHART))
            .children(slice.map(|s| timeline::chosen(s, cx)))
            .child(timeline::tips(
                "connections-bar",
                chart.bars.len(),
                move |i, cx| tip.element(i, cx),
                cx,
            ));
        let bars = brushable(bars, |this: &mut Self| &mut this.history.brush, Self::brushed, cx);
        let any = self.history.marks.iter().any(|n| *n > 0);
        let count = chart.bars.len() as f32;
        let marked = self.history.marks.iter().enumerate().filter(|(_, n)| **n > 0);
        let dots = timeline::dots(marked.map(|(i, _)| (i as f32 + 0.5) / count), cx);
        let keys = names
            .into_iter()
            .zip(t.series())
            .enumerate()
            .filter(|(_, ((_, n), _))| *n > 0);
        let keys = keys.map(|(i, ((name, n), fill))| {
            let key = series(("connections-key", i), fill, name, bytes(n as f64), cx);
            match chart.apps.get(i) {
                Some(&(app, _)) => key
                    .cursor_pointer()
                    .hover(|d| d.text_color(t.ink(t.blue)))
                    .when(place == Some(i), |d| d.font_weight(t.weight_semibold))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let key = Some(Key::App(app));
                        this.past
                            .with(cx, |t| t.model.selected = key.filter(|_| t.model.selected != key));
                        this.sync(cx);
                    })),
                None => key,
            }
        });
        let us = |s: i64| s.max(0) as u64 * 1_000_000;
        Some(
            hairline_bottom(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(rem_px(3.))
                    .px(rem_px(14.))
                    .pt(rem_px(6.))
                    .pb(rem_px(6.)),
                t,
            )
            .child(dots)
            .child(div().flex().flex_row().child(bars))
            .child(timeline::ticks(ticks(us(from), us(to), &TimeZone::system()), cx))
            .children(named.then(|| {
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_x(rem_px(14.))
                    .gap_y(rem_px(2.))
                    .children(keys)
                    .children(any.then(|| {
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(rem_px(5.))
                            .text_size(t.small_caption)
                            .child(dot(t.text_secondary, 4.))
                            .child("First contact")
                    }))
                    .child(div().flex_1())
                    .child(caption(format!("Each bar is {} of traffic", bar_text(chart.bar_s)), cx).flex_shrink_0())
            })),
        )
    }

    pub(super) fn brushed(&mut self, brushed: Brushed, cx: &mut Context<Self>) {
        let Some(chart) = self.history.chart() else { return };
        match brushed {
            Brushed::Slice(a, b) => {
                let bars = chart.bars.len() as f32;
                let at = |bar: f32| chart.period.0 + bar as i64 * chart.bar_s;
                let window = (
                    at((a * bars).floor()),
                    at((b * bars).ceil().max((a * bars).floor() + 1.)),
                );
                self.set_window(Some(window), cx);
            }
            Brushed::DoubleClick => self.set_window(None, cx),
            Brushed::Click => {}
        }
    }

    pub(super) fn past_notes(&self, cx: &App) -> Vec<Div> {
        let Some(shown) = &self.history.shown else {
            return Vec::new();
        };
        let off = (!shown.recording.on && shown.oldest.is_some()).then(|| {
            banner(
                IconName::Info,
                "Connections are not recorded any more: this is off in Settings. What was recorded before is shown \
                 until it expires.",
                cx,
            )
            .child(div().flex_1())
            .child(
                Button::new("connections-off")
                    .ghost()
                    .xsmall()
                    .label("Settings…")
                    .on_click(|_, _, cx| settings::open_connections(cx)),
            )
        });
        let capped = (shown.matched > conn_history::MOST_FLOWS).then(|| {
            let text = format!(
                "Listing the {} that moved most of {}. A filter looks through all of them; first contacts are known only of those listed.",
                thousands(conn_history::MOST_FLOWS as i64),
                thousands(shown.matched as i64)
            );
            banner(IconName::Info, text, cx)
        });
        [off, capped].into_iter().flatten().collect()
    }

    /// What stands in place of the list, unless it has rows.
    pub(super) fn past_state(&self, cx: &App) -> Option<Div> {
        let unavailable = |title: &'static str, detail: String| state(State::Unavailable, title, detail, cx);
        let shown = match (&self.history.problem, &self.history.shown) {
            (Some(Problem::NoHistory), _) => {
                let detail = "sysmand records connections while it runs, and has not written anything yet.";
                return Some(unavailable("There are no records yet", detail.into()));
            }
            (Some(Problem::TooOld), _) => {
                let restart = div().flex().flex_row().items_center().children(command(RESTART, cx));
                let title = "The running collector is older than this app";
                return Some(unavailable(title, needs_newer("Past connections")).child(restart));
            }
            (Some(Problem::Failed(why)), _) => {
                return Some(state(State::Failed, "The records could not be read", why.clone(), cx));
            }
            (_, None) => return Some(reading("Reading past connections…", cx)),
            (_, Some(shown)) => shown,
        };
        let rows = self.past.read(cx);
        if !rows.model.lines.is_empty() {
            return None;
        }
        Some(match shown.oldest {
            None if !shown.recording.on => {
                let detail = "Turned on, sysmand records which addresses each program connected to, when, and how much \
                              it sent and received. It stays on this machine.";
                unavailable("Connection history is off", detail.into()).child(
                    button("connections-turn-on", "Turn on in Settings…", cx)
                        .on_click(|_, _, cx| settings::open_connections(cx)),
                )
            }
            None => state(
                State::Nothing,
                "Nothing is on record yet",
                "sysmand records connections by the minute while it runs. Those within this machine are left out.",
                cx,
            ),
            Some(oldest) if shown.sums.count == 0 => {
                let title = match self.history.window {
                    Some(window) => format!("No connections in {}", period_text(window)),
                    None => format!("No connections {}", self.history.when.label()),
                };
                let detail = format!(
                    "The records begin {}. This machine may have been off or asleep, or without a network. \
                     Connections within it are not recorded.",
                    when(oldest)
                );
                state(State::Nothing, title.trim().to_owned(), detail, cx)
            }
            Some(_) => {
                let looked = format!(
                    "None of the {} to {} fits the filters.",
                    plural(shown.sums.count as usize, "connection", "connections"),
                    plural(shown.sums.remotes, "address", "addresses")
                );
                state(State::Nothing, "No matching connections", looked, cx)
            }
        })
    }

    pub(super) fn past_status(&self, cx: &App) -> Div {
        let t = theme(cx);
        let shown = self.history.shown.as_ref();
        let since = shown.and_then(|s| s.oldest);
        let (tone, text) = match (since, &self.history.problem) {
            (_, Some(Problem::NoHistory)) => (Tone::Quiet, "Nothing on record".to_owned()),
            (_, Some(_)) => (Tone::Bad, "Not reading".to_owned()),
            (Some(since), _) => {
                let kept = shown.map_or(0, |s| s.recording.days);
                let short = matches!(self.history.when, When::Last(_) | When::Exact(..))
                    && self.history.chart().is_some_and(|c| since > c.period.0);
                let part = if short { ", which is not all of this time" } else { "" };
                let days = plural(kept as usize, "day", "days");
                (
                    Tone::Good,
                    format!("On record since {}{part} · kept for {days}", when(since)),
                )
            }
            (None, _) if shown.is_none() => (Tone::Notice, "Reading".to_owned()),
            (None, _) => (Tone::Quiet, "Nothing on record".to_owned()),
        };
        let by = match self.history.whole.as_ref().map(|w| w.step) {
            Some(HOUR) => "Summed by the hour. ",
            Some(_) => "Summed by the minute. ",
            None => "",
        };
        status_bar(cx)
            .child(status(tone.colour(t), text).flex_shrink_0())
            .child(div().flex_1())
            .child(
                div()
                    .id("connections-past-scope")
                    .min_w_0()
                    .truncate()
                    .child(format!("{by}{SHORT}"))
                    .tooltip(|window, cx| Tooltip::new(SCOPE).build(window, cx)),
            )
    }

    pub(super) fn about_past(&self, body: Div, key: Key, rows: &[Row], cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let Some(first) = rows.first() else { return body };
        let Some(past) = &first.past else { return body };
        let sum = Sum::of(rows.iter());
        let kv = |label: &'static str, value: String| fact(label, value, LABEL, cx);
        let word = plural(sum.count as usize, "connection", "connections");
        let of = match (key, first.c.direction) {
            (Key::App(_), _) if sum.remotes > 1 => plural(sum.remotes, "address", "addresses"),
            (_, Direction::Unknown) => "direction unclear".into(),
            (_, d) => direction_label(d).to_lowercase(),
        };
        let line = state_line(Tone::Notice.colour(t), word, of, "", cx);
        let hourly = self.history.whole.as_ref().is_some_and(|w| w.step == HOUR);
        let moment = |t: i64| match hourly {
            true => format!(
                "{} to {}",
                when(t),
                crate::charts::trend::clock((t + HOUR) as f64, "%H:%M")
            ),
            false => when(t),
        };
        let counted = |v: Option<u64>| v.map_or_else(|| "Not counted for UDP".into(), |v| bytes(v as f64));
        let mut units: Vec<String> = rows
            .iter()
            .filter_map(|r| r.past.as_ref())
            .flat_map(|p| &p.units)
            .cloned()
            .collect();
        units.sort();
        units.dedup();
        let more = units.len().saturating_sub(1);
        let unit = first.c.unit.as_deref().map(|u| {
            let label = if u.ends_with(".service") { "Service" } else { "Unit" };
            let and = if more > 0 {
                format!(" and {more} earlier")
            } else {
                String::new()
            };
            kv(label, format!("{}{and}", unescape(u)))
        });
        let rtt = rows.iter().filter_map(|r| r.past.as_ref()?.rtt_min_us).min();
        let single = rows.len() == 1;
        let one_address = sum.remotes == 1 && !past.folded;
        let facts = facts_card(cx)
            .child(kv("User", first.user()))
            .children(unit)
            .child(kv("Received", counted(sum.received)))
            .child(kv("Sent", counted(sum.sent)))
            .child(kv(
                "Failed",
                match sum.failed {
                    0 => "None".into(),
                    n => format!("{} never opened", thousands(n as i64)),
                },
            ))
            .children(
                sum.retransmits
                    .filter(|n| *n > 0)
                    .map(|n| kv("Resent", plural(n as usize, "packet", "packets"))),
            )
            .children(
                rtt.filter(|_| one_address)
                    .map(|us| kv("Round trip", format!("{} at best", round_trip(us)))),
            )
            .children(
                sum.first
                    .map(|t| kv(if sum.last == Some(t) { "When" } else { "First" }, moment(t))),
            )
            .children(
                sum.last
                    .filter(|t| sum.first != Some(*t))
                    .map(|t| kv("Last", moment(t))),
            );
        let before = one_address
            .then(|| self.before_text(rows.iter().find(|r| r.c.direction == Direction::Out)?))
            .flatten()
            .map(|text| caption(text, cx));
        let nameless = (first.named == Named::Nobody).then(|| {
            caption(
                "These opened and closed between two readings, or belong to a program that could not be seen.",
                cx,
            )
        });
        let folded = past.folded.then(|| {
            caption(
                "A minute keeps 200 addresses for each program. What went to others is added up here.",
                cx,
            )
        });
        body.child(line)
            .children(nameless)
            .children(folded)
            .children(one_address.then(|| self.remote_card(first, single, cx)))
            .child(div().flex().flex_col().gap(rem_px(6.)).child(facts).children(before))
    }

    fn before_text(&self, r: &Row) -> Option<String> {
        if r.named == Named::Nobody {
            return None;
        }
        let since = self.history.contacts.since;
        Some(match (r.past.as_ref()?.before, since) {
            (Some(Before::Never), Some(since)) => format!(
                "First contact: {} had not connected here before, on record since {}.",
                r.name,
                when(since)
            ),
            (Some(Before::Since(t)), _) => format!("{} connected here before, first on {}.", r.name, when(t)),
            (Some(Before::Perhaps), _) => format!(
                "Whether {} connected here before is not certain: something without a known program did, or it had too \
                 many addresses to keep apart.",
                r.name
            ),
            _ if self.history.asked_contacts.is_some() => return None,
            _ => {
                "The records do not reach back further than this time, so they cannot tell whether this is new.".into()
            }
        })
    }
}

struct Tip {
    names: Vec<SharedString>,
    fills: [Background; conn_history::TOP + 1],
    marks: Rc<[u32]>,
    from: i64,
    bar_s: i64,
    bars: Rc<[[u64; conn_history::TOP + 1]]>,
}

impl Tip {
    fn element(&self, i: usize, cx: &App) -> Div {
        let t = theme(cx);
        let from = self.from + i as i64 * self.bar_s;
        let parts = self.bars.get(i).copied().unwrap_or_default();
        let new = self.marks.get(i).copied().unwrap_or(0);
        let lines = parts.into_iter().enumerate().filter(|(_, n)| *n > 0).map(|(p, n)| {
            series(
                ("connections-tip", p),
                self.fills[p],
                self.names[p].clone(),
                bytes(n as f64),
                cx,
            )
        });
        div()
            .flex()
            .flex_col()
            .gap(rem_px(3.))
            .child(
                div()
                    .font_weight(t.weight_medium)
                    .child(period_text((from, from + self.bar_s))),
            )
            .children(lines)
            .when(parts.iter().sum::<u64>() == 0, |d| {
                d.child(caption("No traffic over TCP", cx))
            })
            .when(new > 0, |d| {
                d.child(caption(plural(new as usize, "first contact", "first contacts"), cx))
            })
            .child(caption("Drag across to narrow the time, double-click to clear", cx))
    }
}
