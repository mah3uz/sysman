mod compare;
mod inspector;
mod list;
mod said;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, Div, FocusHandle, Hsla, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::button::Button;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;

use self::compare::{Compared, Comparing};
use self::list::{Axis, Col, Filter, Show, UnitRows};
use self::said::{changed, compared, headline, missing, parts, phase, slowest, tick, time, total, trend, usual};
use super::frame::{Frame, Framed};
use super::list::Kind;
use crate::charts::trend::{clock, nice_ticks};
use crate::data::boot::compare::{Unfinished, With};
use crate::data::boot::{self, PhaseKind, Recorded};
use crate::data::logs::current_boot_id;
use crate::ui::context::{Link, Subject};
use crate::ui::places::{self, Keep};
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::fold::fold;
use crate::ui::widgets::legend;
use crate::ui::widgets::mark::status;
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::sidebar_list::{group, item, item_count, item_note, sidebar_list};
use crate::ui::widgets::state::{State, reading, state};
use crate::ui::widgets::table::{self};
use crate::ui::widgets::text::{body, caption_said, footnote_said};
use crate::ui::widgets::timeline::{self, COLUMN_MAX, Column, LANE, Span, columns, cut_above, lane_label, spans};
use crate::ui::widgets::{hairline_bottom, hairline_top};

/// More starts than this would be columns too thin to point at.
const STARTS: usize = 60;
const COLUMN: f32 = 9.;
/// A window lower than this has the list to think of.
const LOW: f32 = 600.;
/// Beside the details in a small window, what explains the bars would take more room than the list.
const NARROW: f32 = 420.;
const TICK_ROOM: f32 = 70.;
/// The room beside the bar of the start where no column of the list has bars to line up with.
const LABEL: f32 = 10.75 * BODY;
const EDGE: f32 = 20.;

#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    filter: Filter,
    selected: Option<String>,
    whole: bool,
    trend_open: Option<bool>,
    compared: Option<Compared>,
}

impl Default for Kept {
    fn default() -> Self {
        Self {
            filter: Filter::default(),
            selected: None,
            whole: true,
            trend_open: None,
            compared: None,
        }
    }
}

impl Kept {
    /// A link drops the old filters, which could hide what it points at.
    fn at(self, link: &Link) -> Self {
        match &link.subject {
            Some(Subject::Unit { name, user: false }) => Self {
                selected: Some(name.clone()),
                ..Self::default()
            },
            _ => self,
        }
    }
}

type ReadBoot = Result<boot::Boot, String>;
type ReadTrend = Result<Vec<Recorded>, String>;

#[cfg(test)]
thread_local! {
    static MACHINE: std::cell::RefCell<Option<(ReadBoot, ReadTrend)>> = const { std::cell::RefCell::new(None) };
    static UNFINISHED: std::cell::RefCell<Vec<Unfinished>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn read_boot() -> ReadBoot {
    #[cfg(test)]
    return MACHINE
        .with_borrow(|m| m.clone())
        .map_or(Ok(boot::Boot::default()), |m| m.0);
    #[cfg(all(debug_assertions, not(test)))]
    return dev::boot(boot::read());
    #[cfg(not(any(test, debug_assertions)))]
    boot::read()
}

fn read_trend() -> ReadTrend {
    #[cfg(test)]
    return MACHINE.with_borrow(|m| m.clone()).map_or(Ok(Vec::new()), |m| m.1);
    #[cfg(all(debug_assertions, not(test)))]
    return dev::trend(boot::read_trend());
    #[cfg(not(any(test, debug_assertions)))]
    boot::read_trend()
}

fn read_unfinished(finished: &ReadTrend) -> Vec<Unfinished> {
    let Ok(finished) = finished else { return Vec::new() };
    #[cfg(test)]
    return UNFINISHED.with_borrow(|u| {
        let done = |id: &str| finished.iter().any(|r| r.id == id);
        u.iter().filter(|u| !done(&u.id)).cloned().collect()
    });
    #[cfg(not(test))]
    boot::compare::read_unfinished(finished)
}

pub struct Boot {
    frame: Frame<UnitRows>,
    boot: Option<ReadBoot>,
    trend: Option<ReadTrend>,
    unfinished: Vec<Unfinished>,
    closed: Option<&'static str>,
    whole: bool,
    /// Unset until it is opened or closed by hand: the height of the window decides.
    trend_open: Option<bool>,
    this_boot: String,
    comparing: Option<Comparing>,
}

impl Keep for Boot {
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
            whole: self.whole,
            trend_open: self.trend_open,
            compared: self.comparing.as_ref().map(Comparing::kept),
        }
    }
}

impl Boot {
    pub fn new(kept: Option<Kept>, link: &Link, cx: &mut Context<Self>) -> Self {
        #[allow(unused_mut)]
        let mut kept = kept.unwrap_or_default().at(link);
        #[cfg(all(debug_assertions, not(test)))]
        dev::kept(&mut kept);
        let mut this = Self {
            frame: Frame::new(UnitRows::new(kept.filter, kept.selected), cx),
            boot: None,
            trend: None,
            unfinished: Vec::new(),
            closed: None,
            whole: kept.whole,
            trend_open: kept.trend_open,
            this_boot: current_boot_id(),
            comparing: None,
        };
        if let Some(compared) = kept.compared {
            this.resume(compared, cx);
        }
        this.sync_inspector(cx);
        this.read(cx);
        this
    }

    fn rows<'a>(&'a self, cx: &'a App) -> &'a UnitRows {
        self.frame.held.read(cx)
    }

    fn reading(&self) -> bool {
        self.boot.is_none() || self.trend.is_none()
    }

    /// The journal of a year may take long to search, so the two parts show as each arrives.
    fn read(&mut self, cx: &mut Context<Self>) {
        (self.boot, self.trend) = (None, None);
        let boot = cx.background_executor().spawn(async { read_boot() });
        cx.spawn(async move |this, cx| {
            let boot = boot.await;
            this.update(cx, |this, cx| this.show(boot, cx)).ok();
        })
        .detach();
        let trend = cx.background_executor().spawn(async {
            let trend = read_trend();
            let unfinished = read_unfinished(&trend);
            (trend, unfinished, crate::data::logs::zypper_closed())
        });
        cx.spawn(async move |this, cx| {
            let (trend, unfinished, closed) = trend.await;
            this.update(cx, |this, cx| {
                (this.trend, this.unfinished, this.closed) = (Some(trend), unfinished, closed);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn show(&mut self, boot: ReadBoot, cx: &mut Context<Self>) {
        let (units, chain) = boot
            .as_ref()
            .map_or_else(|_| Default::default(), |b| (b.units.clone(), b.chain.clone()));
        self.boot = Some(boot);
        let axis = self.axis();
        self.frame.held.with(cx, |rows| {
            (rows.units, rows.chain, rows.axis) = (units, chain, axis);
            // a filter only a machine still starting has
            if rows.filter.show == Show::Unfinished && rows.units.iter().all(|u| u.length_us.is_some()) {
                rows.filter.show = Show::All;
            }
            rows.rebuild();
        });
        cx.notify();
    }

    fn axis(&self) -> Axis {
        let boot = self.boot.as_ref().and_then(|b| b.as_ref().ok());
        boot.map_or_else(Axis::default, |b| Axis::new(b, self.whole))
    }

    fn set_whole(&mut self, whole: bool, cx: &mut Context<Self>) {
        self.whole = whole;
        let axis = self.axis();
        self.frame.held.with(cx, |rows| rows.axis = axis);
        cx.notify();
    }

    fn set_filter(&mut self, f: impl FnOnce(&mut Filter), cx: &mut Context<Self>) {
        self.frame.held.with(cx, |rows| {
            f(&mut rows.filter);
            rows.rebuild();
        });
        cx.notify();
    }

    fn go_to(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.rows(cx).row_of(&name).is_none() {
            self.clear_filters(window, cx);
        }
        self.select(Some(name), cx);
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        self.toolbar_start(cx)
            .child(
                Button::new("boot-read")
                    .small()
                    .icon(Icon::new(IconName::RefreshCw))
                    .disabled(self.reading())
                    .map(|b| crate::ui::widgets::button::named(b, "Read it again"))
                    .ml_auto()
                    .on_click(cx.listener(|this, _, _, cx| this.read(cx))),
            )
            .child(self.inspector_toggle("unit", cx))
    }

    fn groups(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows(cx);
        let (filter, counts) = (&rows.filter, &rows.counts);
        let number = |n: usize| {
            let text = match &self.boot {
                None => "…".into(),
                Some(Err(_)) => "–".into(),
                Some(Ok(_)) => n.to_string(),
            };
            item_count(text, cx)
        };
        let shows = Show::ALL.into_iter().zip(counts.show).filter_map(|(show, n)| {
            if n == 0 && show != Show::All && show != filter.show {
                return None;
            }
            let row = item(
                format!("boot-show-{}", show.label()),
                show.icon(),
                show.label(),
                filter.show == show,
                cx,
            )
            .child(number(n))
            .on_click(cx.listener(move |this, _, _, cx| this.set_filter(|f| f.show = show, cx)));
            let note = (show == Show::Chain).then(|| item_note("What the end waited for", cx));
            Some(div().flex().flex_col().child(row).children(note))
        });
        let all = [(None, counts.kinds)].into_iter();
        let each = Kind::ALL.into_iter().zip(counts.kind).map(|(k, n)| (Some(k), n));
        let kinds = all.chain(each).filter_map(|(kind, n)| {
            if n == 0 && kind.is_some() && kind != filter.kind {
                return None;
            }
            let (icon, label) = kind.map_or((IconName::List, "All kinds"), |k| (k.icon(), k.label()));
            let row = item(format!("boot-kind-{label}"), icon, label, filter.kind == kind, cx);
            Some(
                row.child(number(n))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_filter(|f| f.kind = kind, cx))),
            )
        });
        sidebar_list("boot-groups", cx)
            .child(group("Show", cx))
            .children(shows)
            .child(group("Kind", cx))
            .children(kinds)
    }

    fn strip(&self, room: f32, (before, after): (f32, f32), cx: &mut Context<Self>) -> Option<Div> {
        let this = cx.entity().downgrade();
        let t = theme(cx);
        let boot = self.boot.as_ref()?.as_ref().ok()?;
        let axis = self.rows(cx).axis;
        let boots = self.trend.as_ref().and_then(|t| t.as_deref().ok()).unwrap_or_default();
        let more: Vec<String> = [slowest(boot), compared(boots, boot)].into_iter().flatten().collect();
        let zooms = boot.phases.len() > 1 && Axis::new(boot, false).from > axis.zero;
        let switch = zooms.then(|| {
            segmented(
                "boot-axis",
                [(true, "Whole start"), (false, "Services only")],
                &self.whole,
                move |whole, _, cx| {
                    this.update(cx, |this, cx| this.set_whole(whole, cx)).ok();
                },
                cx,
            )
            .flex_shrink_0()
        });
        let head = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_start()
            .gap(rem_px(8.))
            .px(rem_px(14.))
            .pt(rem_px(9.))
            .pb(rem_px(8.))
            .font_features(t.numbers.clone())
            .child(
                div()
                    .flex_1()
                    .min_w(rem_px(240.))
                    .flex()
                    .flex_col()
                    .gap(rem_px(3.))
                    .child(body(headline(boot), cx).font_weight(t.weight_semibold))
                    .children((!more.is_empty() && room >= NARROW).then(|| footnote_said(more.join(" "), cx))),
            )
            .children(switch);
        let bars = boot.phases.iter().filter_map(|p| {
            let (from, to) = axis.bar(p.start_us, p.length_us);
            let length = p.length_us.map_or_else(|| "not finished".into(), time);
            (to > from).then(|| Span {
                from,
                to,
                colour: phase_colour(p.kind, t),
                tip: format!("{}: {length}", phase(p.kind)).into(),
            })
        });
        let (label, length) = match self.whole || !zooms {
            true => ("The start", total(boot)),
            false => ("Services", boot.phases.last().and_then(|p| p.length_us)),
        };
        let length = length.map_or_else(SharedString::default, |us| time(us).into());
        let lane = lane("boot-phases", label, length, bars, (before, after), cx);
        let (from, to) = axis.seconds();
        let ticks = second_ticks(from, to, room);
        let drawn = (to > from && !boot.phases.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .child(lane)
                .child(timeline::ticks(ticks, cx).ml(px(before)).mr(px(after)).mt(rem_px(2.)))
                .when(room >= NARROW, |d| d.child(self.legend(boot, cx)))
        });
        Some(hairline_bottom(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .pb(rem_px(7.))
                .child(head)
                .children(drawn),
            t,
        ))
    }

    fn legend(&self, boot: &boot::Boot, cx: &App) -> Div {
        let t = theme(cx);
        let phases = boot.phases.iter().map(|p| {
            let length = p.length_us.map(|us| format!(" {}", time(us))).unwrap_or_default();
            (phase_colour(p.kind, t), format!("{}{length}", phase(p.kind)))
        });
        div()
            .px(rem_px(14.))
            .mt(rem_px(5.))
            .flex()
            .flex_col()
            .gap(rem_px(2.))
            .child(colours(phases, cx))
            .children(missing(boot).map(|text| caption_said(text, cx)))
    }

    fn trend(&self, open: bool, room: f32, cx: &mut Context<Self>) -> Div {
        let this = cx.entity().downgrade();
        let boots = self.trend.as_ref().and_then(|t| t.as_deref().ok()).unwrap_or_default();
        let compare = self.compare_button(cx);
        let unfinished = self.unfinished_button(cx);
        let chart = (open && boots.len() > 1).then(|| self.starts(boots, room, cx));
        let said = trend(self.trend.as_ref(), self.closed);
        hairline_top(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(rem_px(4.))
                .px(rem_px(14.))
                .py(rem_px(6.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .when(open, |d| d.flex_wrap())
                        .items_center()
                        .gap(rem_px(10.))
                        .child(
                            fold("boot-trend", "Earlier starts", open, move |_, cx| {
                                this.update(cx, |this, cx| {
                                    this.trend_open = Some(!open);
                                    cx.notify();
                                })
                                .ok();
                            })
                            .flex_shrink_0(),
                        )
                        .child(footnote_said(said, cx).flex_1().map(|d| match open {
                            true => d.min_w(rem_px(180.)),
                            false => d.min_w_0().truncate(),
                        }))
                        .children(unfinished.filter(|_| open))
                        .children(compare),
                )
                .children(chart),
            theme(cx),
        )
    }

    fn starts(&self, boots: &[Recorded], room: f32, cx: &mut Context<Self>) -> Div {
        let this = cx.entity().downgrade();
        let t = theme(cx);
        let usual = usual(boots).map(|u| u.total_us);
        let shown = &boots[boots.len().saturating_sub(STARTS.min((room / COLUMN) as usize))..];
        let count = shown.len() as f32;
        let highest = shown.iter().map(Recorded::total_us).max().unwrap_or(0);
        let top = cut_above(usual, highest);
        let seconds = |r: &Recorded| (r.finished_us / 1_000_000) as f64;
        let each = shown.iter().map(|r| {
            let head = format!("{} · {}", clock(seconds(r), "%b %-d %H:%M"), time(r.total_us()));
            let timed = parts(r).into_iter();
            let timed = timed.filter_map(|(kind, us)| Some(format!("{}: {}", phase(kind), time(us?))));
            Column {
                parts: parts(r).map(|(_, us)| us.unwrap_or(0)),
                marked: !r.changes.is_empty(),
                tip: [head]
                    .into_iter()
                    .chain(timed)
                    .chain(changed(r))
                    .map(Into::into)
                    .collect(),
            }
        });
        let at: Rc<[u64]> = shown.iter().map(|r| r.finished_us).collect();
        let logs = Rc::clone(&at);
        let open = move |i: usize, _: &mut Window, cx: &mut App| {
            navigate(Tab::Logs, View::Main, Link::at(logs[i]), cx);
        };
        let ids: Vec<Option<String>> = shown
            .iter()
            .map(|r| self.before(boots).iter().any(|b| b.id == r.id).then(|| r.id.clone()))
            .collect();
        let menu = move |i: usize, menu: PopupMenu| {
            let (at, this) = (at[i], this.clone());
            let menu = menu.item(
                PopupMenuItem::new("Open its log")
                    .icon(Icon::new(IconName::FileText))
                    .on_click(move |_, _, cx| navigate(Tab::Logs, View::Main, Link::at(at), cx)),
            );
            let Some(id) = ids[i].clone() else { return menu };
            menu.item(
                PopupMenuItem::new("Compare with this start")
                    .icon(Icon::new(IconName::ArrowLeftRight))
                    .on_click(move |_, window, cx| {
                        let with = With::Start(id.clone());
                        this.update(cx, |this, cx| this.compare(with, window, cx)).ok();
                    }),
            )
        };
        let colours = parts(&shown[0]).map(|(kind, _)| phase_colour(kind, t));
        let every = (count * TICK_ROOM / room.min(count * COLUMN_MAX)).ceil() as usize;
        let days = shown.iter().enumerate().rev().step_by(every.max(1));
        let days = days.map(|(i, r)| ((i as f32 + 0.5) / count, clock(seconds(r), "%b %-d")));
        let mut notes = Vec::new();
        if shown.len() < boots.len() {
            notes.push(format!("The latest {} are shown.", shown.len()));
        }
        if shown.iter().any(|r| !r.changes.is_empty()) {
            notes.push("A dot marks a start after packages changed.".to_owned());
        }
        if let Some(usual) = usual {
            notes.push(format!("The line is the usual {}.", time(usual)));
        }
        if highest > top {
            notes.push(format!("Columns with a gap took more than {}.", time(top)));
        }
        notes.push("Right-click a column to compare it with this start.".to_owned());
        div()
            .flex()
            .flex_col()
            .gap(rem_px(3.))
            .child(columns("boot-starts", each.collect(), colours, usual, open, menu, cx))
            .child(timeline::ticks(days, cx).w(rem_px(COLUMN_MAX * count)).max_w_full())
            .child(caption_said(notes.join(" "), cx))
    }

    fn body(&self, bars: bool, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.rows(cx);
        match &self.boot {
            None => return reading("Reading what was started, and when…", cx).into_any_element(),
            Some(Err(e)) => {
                let detail = format!("{e} sysman reads how this computer started from systemd.");
                return state(State::Unavailable, "This start can't be shown", detail, cx).into_any_element();
            }
            Some(Ok(_)) => {}
        }
        if rows.shown.is_empty() {
            let query = rows.filter.query.trim();
            let title = match query.is_empty() {
                true => "No unit to show".into(),
                false => format!("Nothing matches \u{201c}{query}\u{201d}"),
            };
            let detail = format!(
                "Looked at the names of the {} units started while this computer started.",
                rows.units.len()
            );
            return state(State::Nothing, title, detail, cx)
                .when(rows.filter != Filter::default(), |d| {
                    d.child(self.clear_button("boot-clear", cx))
                })
                .into_any_element();
        }
        if !bars {
            return self.frame.table(cx);
        }
        let t = theme(cx);
        let unfinished = rows.units.iter().any(|u| u.length_us.is_none());
        let kinds = [
            (t.blue, "The end waited for it"),
            (t.text_secondary, "Ran beside"),
            (t.teal, "Not finished"),
        ];
        let kinds = kinds.into_iter().take(2 + usize::from(unfinished));
        let legend = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .flex_shrink_0()
            .gap_x(rem_px(16.))
            .px(rem_px(14.))
            .py(rem_px(4.))
            .text_size(t.caption)
            .text_color(t.text_secondary)
            .children(kinds.map(|(colour, name)| legend::item(legend::square(colour), name)));
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(legend)
            .child(div().flex_1().min_h_0().child(self.frame.table(cx)))
            .into_any_element()
    }
}

fn lane(
    id: &str,
    label: impl Into<SharedString>,
    length: impl Into<SharedString>,
    bars: impl IntoIterator<Item = Span>,
    (before, after): (f32, f32),
    cx: &App,
) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .child(
            lane_label(IconName::Clock, label, length, theme(cx))
                .w(px(before))
                .pl(rem_px(12.))
                .flex_shrink_0(),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h(rem_px(LANE))
                .flex()
                .items_center()
                .child(spans(id, bars, cx)),
        )
        .pr(px(after))
}

fn second_ticks(from: f64, to: f64, room: f32) -> Vec<(f32, String)> {
    let step = nice_ticks(0., (to - from) * f64::from(TICK_ROOM * 5.) / f64::from(room.max(1.)));
    let step = step.get(1).copied().unwrap_or(1.).max(0.001);
    let first = (from / step).ceil() as i64;
    let last = (to / step).floor() as i64;
    let ticks = (first..=last).map(|n| {
        let at = n as f64 * step;
        (((at - from) / (to - from)) as f32, tick(at))
    });
    ticks.collect()
}

fn colours(of: impl IntoIterator<Item = (Hsla, String)>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap_x(rem_px(14.))
        .text_size(t.caption)
        .text_color(t.text_secondary)
        .font_features(t.numbers.clone())
        .children(of.into_iter().map(|(colour, word)| status(colour, word)))
}

fn phase_colour(kind: PhaseKind, t: &Theme) -> Hsla {
    match kind {
        PhaseKind::Firmware => t.indigo,
        PhaseKind::Loader => t.teal,
        PhaseKind::Kernel => t.purple,
        PhaseKind::Initrd => t.text_secondary,
        PhaseKind::Userspace => t.blue,
    }
}

#[cfg(all(debug_assertions, not(test)))]
mod dev {
    use super::*;

    fn asked(what: &str) -> bool {
        std::env::var("SYSMAN_DEV_BOOT").is_ok_and(|v| v.split(',').any(|w| w == what))
    }

    pub fn kept(kept: &mut Kept) {
        if let Ok(name) = std::env::var("SYSMAN_DEV_SERVICE") {
            kept.selected = Some(name);
        }
        kept.whole = !asked("services");
        if asked("chain") {
            kept.filter.show = Show::Chain;
        }
        kept.trend_open = asked("trend").then_some(true);
        if asked("compare") {
            kept.compared = Some(Compared::of(With::Before));
        }
    }

    fn made_up() -> Option<u64> {
        let last = asked("slow").then_some(70_100);
        last.or_else(|| {
            ["device", "same", "incomplete"]
                .into_iter()
                .any(asked)
                .then_some(12_400)
        })
    }

    pub fn found(read: compare::Found) -> compare::Found {
        let cases = ["slow", "device", "same", "incomplete"]
            .into_iter()
            .filter(|case| asked(case));
        cases.filter_map(boot::compare::made_up::case).next().map_or(read, Ok)
    }

    pub fn boot(read: ReadBoot) -> ReadBoot {
        if asked("unavailable") {
            return Err("This system is not run by systemd.".into());
        }
        if let Some(last) = made_up() {
            return Ok(boot::compare::made_up::boot(last));
        }
        let mut boot = read?;
        if asked("container") {
            boot.phases.retain(|p| p.kind == PhaseKind::Userspace);
        }
        if asked("nofirmware") {
            boot.phases
                .retain(|p| !matches!(p.kind, PhaseKind::Firmware | PhaseKind::Loader));
        }
        if asked("starting") {
            let last = boot.phases.last_mut().ok_or("no phase")?;
            last.length_us = None;
            let until = last.start_us + 7_000_000;
            boot.starting = true;
            boot.chain.clear();
            boot.units.retain(|u| u.start_us < until);
            for u in &mut boot.units {
                u.length_us = u.length_us.filter(|us| u.start_us + *us as i64 <= until);
            }
        }
        Ok(boot)
    }

    pub fn trend(read: ReadTrend) -> ReadTrend {
        if asked("denied") {
            return Err(
                "Earlier starts are in the system journal, which this user may not read. \
                 Join the systemd-journal group and sign in again to see them."
                    .into(),
            );
        }
        if let Some(last) = made_up() {
            return Ok(boot::compare::made_up::trend(last));
        }
        let mut boots = read?;
        if asked("one") {
            boots.drain(..boots.len().saturating_sub(1));
        }
        Ok(boots)
    }
}

impl Framed for Boot {
    type Rows = UnitRows;

    fn frame(&self) -> &Frame<UnitRows> {
        &self.frame
    }

    fn frame_mut(&mut self) -> &mut Frame<UnitRows> {
        &mut self.frame
    }

    fn copied(&self, cx: &App) -> Option<String> {
        self.rows(cx).selected.clone()
    }

    fn inspecting(&self, cx: &App) -> bool {
        self.rows(cx).selected.is_some()
    }

    fn select(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        self.frame.put(key, cx);
        self.sync_inspector(cx);
        cx.notify();
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        self.sync_inspector(cx);
        cx.notify();
    }

    fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.set_filter(|f| f.query = query, cx);
    }

    fn unfilter(&mut self, cx: &mut Context<Self>) {
        self.set_filter(|f| *f = Filter::default(), cx);
    }
}

impl Render for Boot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.comparing.is_some() {
            return self.comparison(window, cx);
        }
        let query = self.rows(cx).filter.query.clone();
        self.ensure_widgets("Search by name", query, window, cx);
        let panes = self.panes(
            "boot-inspector",
            |this, cx| this.groups(cx).into_any_element(),
            Self::inspector,
            window,
            cx,
        );
        let room = panes.room;
        let scale = window.rem_size() / px(16.);
        let standard = f32::from(room) / scale;
        let cols = Col::fitting(standard - 16.);
        let place = match cols.contains(&Col::When) {
            true => table::place(&cols, Col::When, f32::from(room), scale),
            false => (LABEL * scale, EDGE * scale),
        };
        let cols_when = cols.contains(&Col::When);
        self.frame.fit(cols, room, window, cx);
        let height = f32::from(window.viewport_size().height) / scale;
        let strip = self.strip(standard, place, cx);
        let body = self.body(cols_when, cx);
        let trend = self
            .trend(self.trend_open.unwrap_or(height >= LOW), standard, cx)
            .into_any_element();
        let toolbar = self.toolbar(cx);
        self.page(
            toolbar,
            Vec::new(),
            panes,
            [strip.map(IntoElement::into_any_element), Some(body), Some(trend)]
                .into_iter()
                .flatten(),
            cx,
        )
    }
}
