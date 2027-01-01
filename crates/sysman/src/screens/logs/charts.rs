use std::sync::PoisonError;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};

use super::compare::Compare;
use super::facets::{COUNTING, key_of, title, top};
use super::menu::choice_menu;
use super::model::{self, LANES_KEY, LanesPref, Panel, Span, thousands};
use super::strip::ERRORS_LEAST;
use super::{Key, Logs};
use crate::charts::bars::{Bar, bar};
use crate::charts::heatmap::{self, heatmap, shades};
use crate::data::logs::{Bucket, Field, Top};
use crate::data::prefs::prefs;
use crate::ui::theme::sizes::{CAPTION, line};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::hairline_bottom;
pub(super) use crate::ui::widgets::layout::short;
use crate::ui::widgets::legend;
use crate::ui::widgets::range::Range;
use crate::ui::widgets::ring::press;
use crate::ui::widgets::rows::menu_by_key;
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::state::{State, reading, state};
use crate::ui::widgets::text::caption;

const FIELDS: [Field; 6] = [
    Field::Unit,
    Field::App,
    Field::User,
    Field::Exe,
    Field::Source,
    Field::Category,
];
const TOP: usize = 10;
/// One height for every chart, so changing between them moves nothing.
const BODY: f32 = 128.;
/// One line: what does not fit wraps out of sight whole.
pub(super) const NOTE: f32 = line(CAPTION) + 2.;
const COLUMN: f32 = 340.;
const DAY_US: u64 = 86_400 * 1_000_000;
const DAYS: u64 = 3;
const DAYS_DRAWN: usize = 28;
/// Under this height, in rems, a chart takes the strip's place.
/// While entries keep arriving, a chart is counted again only this often.
const AGAIN: Duration = Duration::from_secs(2);

/// One local hour of one local day, its end not included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hour {
    from: u64,
    to: u64,
    /// `None` where the range or the journal does not reach.
    count: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
struct Day {
    name: String,
    hours: Vec<Hour>,
}

/// The local hours that touch `from..to`, by day from the oldest; a clock change makes an hour empty or twice as long.
fn edges(from: u64, to: u64, tz: &TimeZone) -> Vec<u64> {
    let date = |us: u64| {
        let at = Timestamp::from_microsecond(us as i64).unwrap_or(Timestamp::MAX);
        at.to_zoned(tz.clone()).date()
    };
    let (mut day, last) = (date(from), date(to.saturating_sub(1).max(from)));
    let mut out = vec![];
    let start = |day: jiff::civil::Date, hour: i8| {
        let at = day.at(hour, 0, 0, 0).to_zoned(tz.clone()).ok()?;
        u64::try_from(at.timestamp().as_microsecond()).ok()
    };
    while day <= last {
        out.extend((0..24).filter_map(|h| start(day, h)));
        let Ok(next) = day.checked_add(1.day()) else { break };
        day = next;
    }
    out.extend(start(day, 0));
    out
}

fn days(edges: &[u64], counts: &[Bucket], (from, to): (u64, u64), tz: &TimeZone) -> Vec<Day> {
    let hours: Vec<Hour> = edges
        .windows(2)
        .zip(counts)
        .map(|(e, c)| Hour {
            from: e[0],
            to: e[1],
            count: (e[1] > e[0] && e[1] > from && e[0] < to).then(|| c.total()),
        })
        .collect();
    let day = |hours: &[Hour]| Day {
        name: model::clock(hours[0].from, "%a %b %-d", tz),
        hours: hours.to_vec(),
    };
    hours.chunks(24).map(day).collect()
}

enum Data {
    Who(Top),
    Repeats(Vec<Day>),
}

struct Drawn {
    of: (Panel, Field),
    key: Key,
    at: Instant,
    data: Data,
}

pub(super) struct Charts {
    pub open: bool,
    pub panel: Panel,
    who: Field,
    drawn: Option<Drawn>,
    counting: bool,
    pub compare: Compare,
}

impl Charts {
    pub fn load(pref: &LanesPref) -> Charts {
        let who = FIELDS.into_iter().find(|f| Some(key_of(*f)) == pref.who.as_deref());
        Charts {
            open: pref.open,
            panel: pref.panel,
            who: who.unwrap_or(Field::Unit),
            drawn: None,
            counting: false,
            compare: Compare::default(),
        }
    }
}

impl Logs {
    pub(super) fn lanes_open(&self) -> bool {
        self.charts.open && self.charts.panel == Panel::Lanes
    }

    pub(super) fn set_panel(&mut self, open: bool, panel: Panel, cx: &mut Context<Self>) {
        (self.charts.open, self.charts.panel) = (open, panel);
        self.lane_hover = None;
        self.charts.compare = Compare::default();
        self.save_lanes();
        self.recompute(cx);
        self.count_chart(cx);
        cx.notify();
    }

    pub(super) fn save_lanes(&self) {
        let pref = LanesPref {
            open: self.charts.open,
            split: self.strip.split.map(|f| key_of(f).to_string()),
            panel: self.charts.panel,
            who: Some(key_of(self.charts.who).to_string()),
        };
        prefs()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set(LANES_KEY, &pref);
    }

    /// What the heat map can show: the range, without what is older than the journal.
    fn reached(&self) -> (u64, u64) {
        let (from, to) = self.view.range;
        (self.view.starts_us.map_or(from, |s| s.max(from)), to)
    }

    /// Counts for the open chart again when what it counted has changed.
    pub(super) fn count_chart(&mut self, cx: &mut Context<Self>) {
        let panel = self.charts.panel;
        if !self.charts.open || panel == Panel::Lanes {
            return;
        }
        if panel == Panel::Compared {
            self.compare(cx);
            return;
        }
        let key = self.view.key;
        if self.charts.counting || !key.settled || self.stale() || key.query != self.query_gen {
            return;
        }
        let of = (panel, self.charts.who);
        let asked = |k: &Key| (k.scan, k.query, k.dropped);
        let wait = match &self.charts.drawn {
            Some(d) if d.of == of && d.key == key => return,
            Some(d) if d.of == of && asked(&d.key) == asked(&key) => AGAIN.saturating_sub(d.at.elapsed()),
            _ => Duration::ZERO,
        };
        let reached = self.reached();
        self.charts.counting = true;
        let (scan, search, query) = (self.scan.clone(), self.search.clone(), self.query.clone());
        let tz = self.tz.clone();
        let executor = cx.background_executor().clone();
        let task = cx.background_executor().spawn(async move {
            if wait > Duration::ZERO {
                executor.timer(wait).await;
                return None;
            }
            Some(match panel {
                Panel::Who => {
                    let mut top = top(&scan, search.as_deref(), &query, of.1);
                    top.values.truncate(TOP);
                    Data::Who(top)
                }
                _ if reached.1.saturating_sub(reached.0) < DAYS * DAY_US => Data::Repeats(vec![]),
                _ => {
                    let edges = edges(reached.0, reached.1, &tz);
                    let hits = search.map(|s| s.hits().clone());
                    let counts = scan.index().between(&query, hits.as_deref(), &edges);
                    Data::Repeats(days(&edges, &counts, reached, &tz))
                }
            })
        });
        cx.spawn(async move |this, cx| {
            let data = task.await;
            this.update(cx, |this, cx| {
                this.charts.counting = false;
                if let Some(data) = data {
                    let at = Instant::now();
                    this.charts.drawn = Some(Drawn { of, key, at, data });
                    cx.notify();
                }
                this.count_chart(cx);
            })
            .ok();
        })
        .detach();
    }

    /// The strip, and what is opened with it.
    pub(super) fn over_time(&self, window: &mut Window, cx: &Context<Self>) -> AnyElement {
        if !self.charts.open {
            let open = Button::new("logs-lanes")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::ChevronDown))
                .map(|b| crate::ui::widgets::button::named(b, "Lanes and charts"))
                .on_click(cx.listener(|this, _, _, cx| this.set_panel(true, this.charts.panel, cx)));
            return self.strip(Some(open), window, cx).into_any_element();
        }
        if self.lanes_open() {
            return self.lanes(window, cx).into_any_element();
        }
        let t = theme(cx);
        let drawn = self.charts.drawn.as_ref();
        let drawn = drawn.filter(|d| d.of == (self.charts.panel, self.charts.who));
        let (note, body) = match (self.charts.panel, drawn.map(|d| &d.data)) {
            (Panel::Compared, _) => (div(), self.comparison(cx)),
            (Panel::Who, Some(Data::Who(top))) => self.who(top, cx),
            (Panel::Repeats, Some(Data::Repeats(days))) => self.repeats(days, cx),
            _ => (div(), reading(COUNTING, cx).into_any_element()),
        };
        let note = note
            .flex_1()
            .min_w_0()
            .h(rem_px(NOTE))
            .line_height(rem_px(NOTE))
            .overflow_hidden()
            .whitespace_nowrap()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_x(rem_px(12.))
            .text_size(t.caption)
            .text_color(t.text_secondary);
        // a short window has no room for both, and the way back from a slice has to stay
        let short = short(window);
        let note = match self.controls.window {
            Some(_) if short => self.trail("", cx).overflow_hidden().whitespace_nowrap(),
            _ => note,
        };
        let field = (self.charts.panel == Panel::Who).then(|| self.who_button(cx));
        let middle = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(10.));
        let middle = middle.child(note).children(field);
        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .children((!short).then(|| self.strip(None, window, cx)))
            .child(
                hairline_bottom(
                    div()
                        .flex()
                        .flex_col()
                        .gap(rem_px(4.))
                        .px(rem_px(14.))
                        .pt(rem_px(4.))
                        .pb(rem_px(6.)),
                    t,
                )
                .child(self.panel_head(middle, cx))
                .child(
                    div()
                        .id("logs-chart")
                        .h(rem_px(BODY))
                        .flex()
                        .flex_col()
                        .overflow_y_scroll()
                        .child(body),
                ),
            )
            .into_any_element()
    }

    /// The choice of what is open, `middle`, and the way to close it.
    pub(super) fn panel_head(&self, middle: impl IntoElement, cx: &Context<Self>) -> Div {
        let logs = cx.entity().downgrade();
        let choose = move |panel, _: &mut Window, cx: &mut gpui::App| {
            logs.update(cx, |l, cx| l.set_panel(true, panel, cx)).ok();
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(10.))
            .child(segmented("logs-panel", Panel::ALL, &self.charts.panel, choose, cx).flex_shrink_0())
            .child(middle)
            .child(
                Button::new("logs-lanes")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ChevronUp))
                    .map(|b| crate::ui::widgets::button::named(b, "Back to the strip"))
                    .on_click(cx.listener(|this, _, _, cx| this.set_panel(false, this.charts.panel, cx))),
            )
    }

    fn who_button(&self, cx: &Context<Self>) -> impl IntoElement {
        let who = self.charts.who;
        let logs = cx.entity().downgrade();
        div().flex_shrink_0().child(
            Button::new("logs-who")
                .ghost()
                .xsmall()
                .label(format!("By {}", title(who).to_lowercase()))
                .dropdown_caret(true)
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                    FIELDS.into_iter().fold(menu, |menu, f| {
                        let logs = logs.clone();
                        let item = PopupMenuItem::new(title(f)).checked(f == who);
                        menu.item(item.on_click(move |_, _, cx| {
                            logs.update(cx, |l, cx| {
                                l.charts.who = f;
                                l.save_lanes();
                                l.count_chart(cx);
                                cx.notify();
                            })
                            .ok();
                        }))
                    })
                }),
        )
    }

    fn who(&self, top: &Top, cx: &Context<Self>) -> (Div, AnyElement) {
        let t = theme(cx);
        let field = self.charts.who;
        let Some(first) = top.values.first() else {
            let what = match self.view.entries {
                0 => "There are no entries here.".to_string(),
                _ => format!("None of these entries names {}.", with_article(field)),
            };
            let empty = state(State::Nothing, "Nothing to count", what, cx);
            return (div(), empty.into_any_element());
        };
        let most = first.by_priority.total().into();
        let levels = super::strip::levels(t);
        let colours = levels.each_ref().map(|l| l.1);
        let bars: Vec<AnyElement> = top
            .values
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let (name, choice) = self.value_of(field, &v.value);
                let named = self.names(&choice);
                let b = v.by_priority;
                let parts = [b.errors, b.warnings, b.notices, b.info].map(u64::from);
                let told: Vec<String> = levels
                    .iter()
                    .zip(parts)
                    .filter(|(_, n)| *n > 0)
                    .map(|((level, ..), n)| format!("{} {}", thousands(n), level.to_lowercase()))
                    .collect();
                let act = if named {
                    "click to take this filter out"
                } else {
                    "click to show only this, Alt+click to hide it"
                };
                let tip = format!("{name}: {} · {act}", told.join(", "));
                let drawn = Bar {
                    label: name,
                    count: thousands(b.total().into()).into(),
                    parts,
                    chosen: named,
                };
                let (picked, logs) = (choice.clone(), cx.entity().downgrade());
                let line = bar(
                    ("logs-who-bar", i),
                    drawn,
                    colours,
                    [ERRORS_LEAST, 0., 0., 0.],
                    most,
                    cx,
                );
                let said = format!("{}: {}", choice.shown, thousands(b.total().into()));
                menu_by_key(press(line, said, t.blue))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, e, _, cx| this.pick(&picked, named, e, cx)))
                    .test_support()
                    .context_menu(move |menu, window, cx| {
                        choice_menu(menu, &logs, |_| vec![choice.clone()], window, cx)
                    })
                    .into_any_element()
            })
            .collect();
        let mut columns = vec![];
        let mut bars = bars.into_iter().peekable();
        while bars.peek().is_some() {
            let column = div().flex_1().flex_basis(rem_px(COLUMN)).min_w_0().flex().flex_col();
            columns.push(column.children(bars.by_ref().take(TOP / 2)));
        }
        let shown = top.values.len();
        let of = match top.distinct {
            all if all > shown => format!("The largest {shown} of {}", thousands(all as u64)),
            _ => format!("All {shown}"),
        };
        let note = div()
            .children(levels.map(|(name, colour, _)| legend::item(legend::square(colour), name)))
            .child(div().text_color(t.text_tertiary).child(of));
        let body = div().flex().flex_row().flex_wrap().gap_x(rem_px(24.)).children(columns);
        (note, body.into_any_element())
    }

    fn repeats(&self, days: &[Day], cx: &Context<Self>) -> (Div, AnyElement) {
        let t = theme(cx);
        if days.is_empty() {
            let (from, to) = self.reached();
            let what = format!(
                "An hour that repeats shows over {DAYS} days or more. There are {} here.",
                model::span(to.saturating_sub(from))
            );
            let week = Span::Last(Range::D7);
            let more = (self.span != week).then(|| {
                let button = Button::new("logs-week").small().outline().label("Show 7 days");
                button.on_click(cx.listener(move |this, _, _, cx| this.set_span(week.clone(), cx)))
            });
            let few = state(State::Nothing, "Too short to see a pattern", what, cx).children(more);
            return (div(), few.into_any_element());
        }
        let most = days
            .iter()
            .flat_map(|d| &d.hours)
            .filter_map(|h| h.count)
            .max()
            .unwrap_or(0);
        let window = self.controls.window;
        let drawn: Vec<&Day> = days.iter().rev().take(DAYS_DRAWN).collect();
        let rows = drawn.iter().map(|day| {
            let cells = day.hours.iter().map(|h| {
                let n = u64::from(h.count.unwrap_or(0));
                let entries = if n == 1 { "entry" } else { "entries" };
                heatmap::Cell {
                    share: h.count.map(|n| n as f32 / most.max(1) as f32),
                    tip: format!(
                        "{} {} – {} · {} {entries} · click to zoom in",
                        day.name,
                        model::clock(h.from, "%H:%M", &self.tz),
                        model::clock(h.to, "%H:%M", &self.tz),
                        thousands(n)
                    )
                    .into(),
                    chosen: window.is_some_and(|(a, b)| h.from <= a && b < h.to),
                }
            });
            heatmap::Row {
                label: day.name.clone().into(),
                cells: cells.collect(),
            }
        });
        let columns: Vec<SharedString> = (0..24)
            .map(|h| match h % 3 {
                0 => format!("{h:02}").into(),
                _ => "".into(),
            })
            .collect();
        let hours: Vec<Vec<Hour>> = drawn.iter().map(|d| d.hours.clone()).collect();
        let logs = cx.entity().downgrade();
        let map = heatmap(
            "logs-hours",
            &columns,
            rows.collect(),
            t.blue,
            move |r, c, _, cx| {
                let hour = hours[r][c];
                logs.update(cx, |l, cx| l.zoom(Some((hour.from, hour.to - 1)), cx)).ok();
            },
            cx,
        );
        let left = days.len() - drawn.len();
        let note =
            div()
                .child("Entries in each hour, the newest day first")
                .child(shades(t.blue, thousands(most.into()), cx));
        let older = (left > 0).then(|| caption(format!("{left} earlier days are not drawn"), cx));
        let body = div().flex().flex_col().gap(rem_px(4.)).child(map).children(older);
        (note, body.into_any_element())
    }
}

fn with_article(field: Field) -> String {
    let name = title(field).to_lowercase();
    let an = name.starts_with(['a', 'e', 'i', 'o']);
    format!("{} {name}", if an { "an" } else { "a" })
}

#[cfg(test)]
mod tests {
    use gpui::{ClickEvent, TestAppContext};

    use super::super::testing::{entries, open, shown};
    use super::*;

    const HOUR: u64 = DAY_US / 24;

    fn at(text: &str, tz: &TimeZone) -> u64 {
        let zoned = text
            .parse::<jiff::civil::DateTime>()
            .unwrap()
            .to_zoned(tz.clone())
            .unwrap();
        zoned.timestamp().as_microsecond() as u64
    }

    #[test]
    fn hours_are_the_clocks_on_the_wall_through_a_clock_change() {
        let tz = TimeZone::get("Europe/Berlin").expect("these tests need the zone database");
        let (from, to) = (at("2026-10-24T12:00", &tz), at("2026-10-26T06:30", &tz));
        let edges = edges(from, to, &tz);
        assert_eq!(edges.len(), 3 * 24 + 1);
        let counts = vec![Bucket::default(); edges.len() - 1];
        let days = days(&edges, &counts, (from, to), &tz);
        let long = days[1].hours[2];
        assert_eq!(long.to - long.from, 2 * HOUR, "02:00 came twice that night");
        assert_eq!(
            days[2].hours[3].from,
            at("2026-10-26T03:00", &tz),
            "and the next day is in step"
        );
        assert_eq!(
            days[0].hours[11].count, None,
            "an hour before the range is not a quiet one"
        );
        assert_eq!(days[0].hours[12].count, Some(0));
        assert_eq!(days[2].hours[6].count, Some(0), "the hour the range ends in counts");
        assert_eq!(days[2].hours[7].count, None);
    }

    #[gpui::test]
    fn who_wrote_the_most_is_counted_as_the_list_counts_and_stays_beside_the_others(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        logs.update(cx, |l, cx| l.set_panel(true, Panel::Who, cx));
        shown(&logs, cx);
        let bars = |l: &Logs| match &l.charts.drawn.as_ref().expect("counted").data {
            Data::Who(top) => top.values.clone(),
            Data::Repeats(_) => panic!("another chart"),
        };
        let all = logs.read_with(cx, |l, _| bars(l));
        assert_eq!(all.len(), 2, "web and db");
        let choice = logs.read_with(cx, |l, _| l.value_of(Field::Unit, &all[0].value).1);
        logs.update(cx, |l, cx| l.pick(&choice, false, &ClickEvent::default(), cx));
        assert_eq!(shown(&logs, cx), u64::from(all[0].by_priority.total()));
        logs.read_with(cx, |l, _| {
            assert_eq!(bars(l), all, "the others stay to be clicked next");
            assert!(l.names(&choice));
        });
    }

    #[gpui::test]
    fn a_short_range_says_it_is_too_short_for_a_pattern(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        logs.update(cx, |l, cx| l.set_panel(true, Panel::Repeats, cx));
        shown(&logs, cx);
        logs.read_with(cx, |l, _| {
            let drawn = &l.charts.drawn.as_ref().expect("counted").data;
            assert!(matches!(drawn, Data::Repeats(days) if days.is_empty()));
        });
    }
}
