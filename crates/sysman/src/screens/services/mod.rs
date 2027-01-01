mod boot;
mod frame;
mod inspector;
mod list;
mod scheduled;
mod startup;
#[cfg(test)]
mod tests;

pub(crate) use inspector::{came_of, label as verb_label};

use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::ring;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use gpui::Div;
use gpui::{
    AnyElement, App, Context, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_kit_assets::IconName;
use schema::listeners::{Holder, Listener};

pub use self::boot::Boot;
pub use self::scheduled::Scheduled;
pub use self::startup::Startup;

use self::frame::{Frame, Framed};
use self::list::{Col, Filter, Kind, Owner, Status, UnitRows};
use crate::charts::format::plural;
use crate::charts::trend::{ChartState, ago_label, clock, clock_ticks, relative_ticks};
use crate::data::about::{About as What, Target};
use crate::data::units::about::{self, About};
use crate::data::units::log::{self, Log, LogError};
use crate::data::units::usage::{self, Failures, Usage, usage};
use crate::data::units::{self, ActError, Event, Handle, Id, State as Reach, Unit, Verb};
use crate::screens::processes::{Icons, ask_listeners, wall_clock};
use crate::ui::actions::{ClearUnitFailure, DisableUnit, EnableUnit, ReloadUnit, RestartUnit, StartUnit, StopUnit};
use crate::ui::context::{Link, Subject};
use crate::ui::places::{self, Keep};
use crate::ui::shell::paused;
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets;
use crate::ui::widgets::hairline_bottom;
use crate::ui::widgets::mark::{Tone, status};
use crate::ui::widgets::range::{Period, Ranges, Scope, not_kept, period, range_picker};
use crate::ui::widgets::sidebar_list::{group, item, item_count, item_note, sidebar_list};
use crate::ui::widgets::state::{State, banner, reading, state};
use crate::ui::widgets::timeline::{self, Span, lane_label, spans};

const DRAIN_EVERY: Duration = Duration::from_millis(250);
/// No signal announces memory and CPU time, so they are read again this often: the selected unit, then the running ones.
const SELECTED_EVERY: Duration = Duration::from_secs(5);
const RUNNING_EVERY: Duration = Duration::from_secs(30);
const LANES: usize = 4;
const LANE_LABELS: f32 = 18.75 * BODY;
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
    what: Option<Arc<What>>,
    what_asked: bool,
    /// The state the journal was read in; another state means another line in it.
    seen: (String, String, Option<String>),
}

struct Action {
    id: Id,
    verb: Verb,
    result: Option<Result<(), ActError>>,
}

/// What was read for a period, and from when until when that was. `None` from a collector that records no failures.
type Recorded = (Period, (i64, i64), Result<Option<Vec<Failures>>, String>);

pub struct Services {
    handle: Handle,
    events: Receiver<Event>,
    frame: Frame<UnitRows>,
    asked: Vec<Id>,
    inspected: Option<Inspected>,
    action: Option<Action>,
    usage_period: Period,
    version: u64,
    charts: [Rc<RefCell<ChartState>>; 2],
    period: Period,
    failures: Option<Recorded>,
    stale: bool,
    selected_at: Instant,
    running_at: Instant,
}

impl Keep for Services {
    type State = Kept;

    fn keys(&self) -> Option<FocusHandle> {
        Some(self.frame.keys.clone())
    }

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
        Icons::want(cx);
        let (handle, events) = units::subscribe();
        let cursor = Rc::default();
        let mut rows = UnitRows::new(kept.filter);
        rows.selected = kept.selected;
        cx.observe_global::<Ranges>(|this, cx| this.follow_range(cx)).detach();
        let mut this = Self {
            handle,
            events,
            frame: Frame::new(rows, cx),
            asked: Vec::new(),
            inspected: None,
            action: None,
            usage_period: period(Scope::Unit, cx),
            version: 0,
            charts: std::array::from_fn(|_| ChartState::with_cursor(Rc::clone(&cursor))),
            period: period(Scope::Services, cx),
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
        self.frame.held.read(cx)
    }

    fn unit<'a>(&'a self, cx: &'a App) -> Option<&'a Unit> {
        let rows = self.rows(cx);
        rows.units.get(rows.selected.as_ref()?)
    }

    fn drain(&mut self, cx: &mut Context<Self>) {
        let events: Vec<Event> = self.events.try_iter().collect();
        if !events.is_empty() {
            self.frame.held.with(cx, |rows| {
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
                    this.frame.held.with(cx, |rows| {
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
        let period = self.period;
        let (from, to) = period.bounds(wall_clock() + 1.);
        let task = cx
            .background_executor()
            .spawn(async move { usage::failures(from, to).map_err(|e| format!("{e:#}")) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.period == period {
                    this.failures = Some((period, (from, to), result));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn follow_range(&mut self, cx: &mut Context<Self>) {
        let (failures, usage) = (period(Scope::Services, cx), period(Scope::Unit, cx));
        if std::mem::replace(&mut self.period, failures) != failures {
            self.read_failures(cx);
        }
        if std::mem::replace(&mut self.usage_period, usage) != usage {
            self.read_usage(cx);
        }
        cx.notify();
    }

    fn set_filter(&mut self, f: impl FnOnce(&mut Filter), cx: &mut Context<Self>) {
        self.frame.held.with(cx, |rows| {
            f(&mut rows.filter);
            rows.rebuild();
        });
        self.ask(cx);
        cx.notify();
    }

    /// Selects a unit named elsewhere on the page, showing its kind if the list does not.
    fn go_to(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        if self.rows(cx).row_of(&id).is_none() {
            self.frame.empty_search(window, cx);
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
            what: None,
            what_asked: false,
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
        let fragment = u.fragment.clone();
        let Some(i) = &mut self.inspected else { return };
        if unread {
            return;
        }
        if !std::mem::replace(&mut i.what_asked, true) {
            let id = i.id.clone();
            widgets::about::ask(
                Target::Unit { fragment },
                move |this: &Self| this.inspected.as_ref().is_some_and(|i| i.id == id),
                |this, what| {
                    if let Some(i) = &mut this.inspected {
                        i.what = Some(what);
                    }
                },
                cx,
            );
        }
        if i.seen == seen {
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
        let period = self.usage_period;
        let (from, to) = period.bounds(wall_clock());
        let of = id.clone();
        let task = cx
            .background_executor()
            .spawn(async move { usage(&of, from, to).map_err(|e| format!("{e:#}")) });
        cx.spawn(async move |this, cx| {
            let usage = task.await;
            this.update(cx, |this, cx| {
                if this.usage_period == period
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

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        self.toolbar_start(cx)
            .child(self.inspector_toggle("unit", cx).ml_auto())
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
                d.text_color(t.ink(Tone::Bad.colour(t))).font_weight(t.weight_semibold)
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
        let t = theme(cx);
        let read = self.failures.as_ref().filter(|(period, ..)| *period == self.period);
        let within = self.period.within();
        let summary = match read {
            None => "Reading what failed…".to_owned(),
            Some((.., Err(e))) => format!("Past failures could not be read: {e}"),
            Some((.., Ok(None))) => "This collector is too old to record failures; restart it after the update".into(),
            Some((.., Ok(Some(f)))) => match f.len() {
                0 => format!("No failure was recorded {within}"),
                1 => format!("1 unit failed {within}"),
                n if n > LANES => format!("{n} units failed {within}, the latest {LANES} shown"),
                n => format!("{n} units failed {within}"),
            },
        };
        let failures = match read {
            Some((_, span, Ok(Some(f)))) if !f.is_empty() => Some((*span, f)),
            _ => None,
        };
        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(12.))
            .h(rem_px(38.))
            .child(range_picker(Scope::Services))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(t.caption)
                    .text_color(t.text_secondary)
                    .font_features(t.numbers.clone())
                    .child(summary),
            )
            .children(not_kept(Scope::Services, cx).map(|d| d.flex_shrink_0()));
        let labels = LANE_LABELS.min(room * 0.45);
        let lanes = failures.map(|((from, to), failures)| {
            let length = (to - from) as f32;
            let at = |s: i64| ((s - from) as f32 / length).clamp(0., 1.);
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
                let line = div().id(("services-lane", i));
                let line = match known {
                    true => ring::press(line, format!("{name}, {what} {} times", f.at.len()), t.blue),
                    false => line,
                };
                line.flex()
                    .flex_row()
                    .items_center()
                    .rounded(rem_px(4.))
                    .when(known, |d| d.cursor_pointer().hover(|d| d.bg(t.card)))
                    .child(
                        lane_label(
                            IconName::CircleX,
                            name,
                            f.at.len().to_string(),
                            Some(plural(f.at.len(), "failure", "failures")),
                            t,
                        )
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
            let most = ((room - labels) / TICK_ROOM) as usize + 1;
            let ticks: Vec<(f32, String)> = if self.period.live() {
                let ago = relative_ticks(f64::from(length), most).into_iter();
                ago.map(|ago| (1. - ago as f32 / length, ago_label(ago))).collect()
            } else {
                let times = clock_ticks(from as f64, to as f64, most).into_iter();
                times.map(|(t, label)| (at(t as i64), label)).collect()
            };
            let kinds = [(false, Tone::Bad, "Failed"), (true, Tone::Warning, "Kept restarting")];
            let legend = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_x(rem_px(14.))
                .mt(rem_px(4.))
                .text_size(t.caption)
                .text_color(t.text_secondary)
                .children(
                    kinds
                        .into_iter()
                        .filter(|k| failures.iter().take(LANES).any(|f| f.loops == k.0))
                        .map(|(_, tone, word)| status(tone.colour(t), word)),
                );
            div()
                .pb(rem_px(6.))
                .flex()
                .flex_col()
                .children(rows)
                .child(
                    timeline::ticks(ticks.into_iter().filter(|(f, _)| *f > 0.02), cx)
                        .ml(rem_px(labels))
                        .mt(rem_px(2.)),
                )
                .child(legend)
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
                    d.child(self.clear_button("services-clear", cx))
                })
                .into_any_element();
        }
        self.frame.table(cx)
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

impl Framed for Services {
    type Rows = UnitRows;

    fn frame(&self) -> &Frame<UnitRows> {
        &self.frame
    }

    fn frame_mut(&mut self) -> &mut Frame<UnitRows> {
        &mut self.frame
    }

    fn copied(&self, cx: &App) -> Option<String> {
        self.rows(cx).selected.as_ref().map(|id| id.name.clone())
    }

    fn inspecting(&self, _: &App) -> bool {
        self.inspected.is_some()
    }

    fn select(&mut self, key: Option<Id>, cx: &mut Context<Self>) {
        self.frame.put(key, cx);
        self.sync_selection(cx);
        cx.notify();
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        self.sync_selection(cx);
    }

    fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.set_filter(|f| f.query = query, cx);
    }

    fn unfilter(&mut self, cx: &mut Context<Self>) {
        self.set_filter(|f| *f = Filter::default(), cx);
    }
}

impl Render for Services {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.rows(cx).filter.query.clone();
        self.ensure_widgets("Search by name, description or PID", query, window, cx);
        let panes = self.panes(
            "services-inspector",
            |this, cx| this.groups(cx).into_any_element(),
            Self::inspector,
            window,
            cx,
        );
        let room = panes.room;
        let scale = window.rem_size() / px(16.);
        self.frame
            .fit(Col::fitting(f32::from(room) / scale - 16.), room, window, cx);
        let timeline = (!self.rows(cx).unavailable_altogether()).then(|| {
            self.timeline(f32::from(room) / f32::from(window.rem_size()) * 16., cx)
                .into_any_element()
        });
        let banners = self.banners(cx);
        let body = self.body(cx);
        let toolbar = self.toolbar(cx);
        let verbs = self.open_verbs(cx);
        let page = self.page(toolbar, banners, panes, timeline.into_iter().chain([body]), cx);
        verbs.into_iter().fold(page, |page, (id, verb)| {
            let ask = cx.listener(move |this: &mut Self, _: &(), window, cx| this.ask_to(&id, verb, window, cx));
            match verb {
                Verb::Start => page.on_action(move |_: &StartUnit, window, cx| ask(&(), window, cx)),
                Verb::Stop => page.on_action(move |_: &StopUnit, window, cx| ask(&(), window, cx)),
                Verb::Restart => page.on_action(move |_: &RestartUnit, window, cx| ask(&(), window, cx)),
                Verb::Reload => page.on_action(move |_: &ReloadUnit, window, cx| ask(&(), window, cx)),
                Verb::Enable => page.on_action(move |_: &EnableUnit, window, cx| ask(&(), window, cx)),
                Verb::Disable => page.on_action(move |_: &DisableUnit, window, cx| ask(&(), window, cx)),
                Verb::ResetFailed => page.on_action(move |_: &ClearUnitFailure, window, cx| ask(&(), window, cx)),
            }
        })
    }
}
