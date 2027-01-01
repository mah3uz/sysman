use gpui::{
    Anchor, AnyElement, Context, Div, Hsla, InteractiveElement, IntoElement, MouseMoveEvent, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, deferred, div, prelude::FluentBuilder, px, relative,
};
use gpui_base::TestSupportExt as _;
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use journal::categories::Category;

use super::facets::{key_of, title};
use super::menu::{Choice, choice_menu};
use super::model::{self, Level, Span, rough, thousands};
use super::{BUCKETS, Item, LANE_BUCKETS, Logs, chips};
use crate::data::logs::{Bucket, Field, PARTS, Part, bucket_span, now_us};
use crate::ui::theme::sizes;
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::hairline_bottom;
use crate::ui::widgets::legend;
use crate::ui::widgets::range::Range;
use crate::ui::widgets::range::{Scope, link_mark};
use crate::ui::widgets::ring::press;
use crate::ui::widgets::rows::menu_by_key;
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::timeline::{self, Brushed, brushable};

pub(super) const HINT: &str = "Drag across to zoom in";
const SPLITS: [Option<Field>; 5] = [
    None,
    Some(Field::Unit),
    Some(Field::App),
    Some(Field::User),
    Some(Field::Category),
];
const AXIS: f32 = 4. * sizes::AXIS;
pub(super) const ERRORS_LEAST: f32 = 3.;
const UNLIT: f32 = 0.25;
/// The room the list has once the count of its entries can be read beside the ranges; the sidebar has it too.
const SUMMED: f32 = 700.;
/// The room one name needs to have its count beside it.
const COUNTED: f32 = 90.;

type Slice = (u64, u64);

#[derive(Default)]
pub(super) struct Strip {
    /// `None` is by level.
    pub split: Option<Field>,
    /// The values that hold the hues, so one keeps its hue when others come and go.
    hues: [Option<String>; PARTS],
    /// Where in the split's values each hue's is.
    places: [Option<usize>; PARTS],
    hover: Option<usize>,
    lit: Option<usize>,
    /// The slices that were zoomed out of to reach this one, the widest first.
    trail: Vec<Slice>,
}

impl Strip {
    pub fn load(split: Option<&str>) -> Strip {
        let split = SPLITS.into_iter().flatten().find(|f| Some(key_of(*f)) == split);
        Strip {
            split,
            ..Strip::default()
        }
    }
}

/// Which value each hue is for: those seen before keep theirs, new ones take what is free, the largest first.
fn places(before: &[Option<String>; PARTS], now: &[&str]) -> [Option<usize>; PARTS] {
    let mut out = before
        .each_ref()
        .map(|name| now.iter().position(|n| Some(*n) == name.as_deref()));
    for i in 0..now.len() {
        if !out.contains(&Some(i))
            && let Some(free) = out.iter_mut().find(|p| p.is_none())
        {
            *free = Some(i);
        }
    }
    out
}

pub(super) fn progress_line(fraction: f32, t: &Theme) -> Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(2.))
        .bg(t.blue.opacity(0.12))
        .child(div().h_full().w(relative(fraction)).bg(t.blue))
}

/// The levels a bar is made of, the worst first, and the filter each stands for.
pub(super) fn levels(t: &Theme) -> [(&'static str, Hsla, Level); 4] {
    [
        ("Errors", t.red, Level::Errors),
        ("Warnings", t.orange, Level::Warning),
        ("Notices", t.blue, Level::Notice),
        ("Info", t.faint.opacity(0.35), Level::All),
    ]
}

enum Click {
    Level(Level),
    Value(Choice),
    Nothing,
}

/// One of the things the bars are made of.
struct Made {
    name: SharedString,
    colour: Hsla,
    count: u64,
    click: Click,
}

impl Logs {
    /// How the scope reads mid-sentence: "this boot", "the last 24 hr", "boot −1".
    pub(super) fn scope_name(&self) -> String {
        self.span_name(&self.span)
    }

    pub(super) fn span_name(&self, span: &Span) -> String {
        match span {
            Span::Last(r) => format!("the last {}", r.label()),
            Span::ThisBoot => "this boot".into(),
            Span::Boot(id) => self.boot_name(id).to_lowercase(),
            Span::Exact { .. } => "the chosen range".into(),
        }
    }

    pub(super) fn boot_name(&self, id: &str) -> String {
        let boots = &self.view.boots;
        boots
            .iter()
            .position(|b| b.id == id)
            .map_or_else(|| "Earlier boot".into(), |i| model::boot_label(i, boots))
    }

    pub(super) fn header(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let mut options: Vec<(Span, String)> = Range::ALL
            .into_iter()
            .map(|r| (Span::Last(r), r.label().to_string()))
            .collect();
        options.push((Span::ThisBoot, "This boot".into()));
        if let Span::Boot(id) = &self.span {
            options.push((self.span.clone(), self.boot_name(id)));
        }
        let this = cx.entity().downgrade();
        let reading = self.reading().state().is_running();
        let progress = if reading {
            let (from, to) = self.reading_range();
            let at = self.reading().position_us();
            Some(if from == 0 || at < from || to <= from {
                0.
            } else {
                ((at - from) as f32 / (to - from) as f32).clamp(0., 1.)
            })
        } else {
            self.searching()
                .map(|s| (s.rows_done() as f32 / self.view.key.rows.max(1) as f32).min(1.))
        };
        let roomy = self.list_width(window, cx) >= SUMMED;
        div()
            .relative()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .flex_shrink_0()
            .gap_x(rem_px(if roomy { 12. } else { 6. }))
            .gap_y(rem_px(4.))
            .min_h(rem_px(38.))
            .px(rem_px(14.))
            .py(rem_px(4.))
            .child(link_mark(Scope::Logs, cx))
            .child(
                segmented(
                    "logs-range",
                    options,
                    &self.span,
                    move |span, _, cx| {
                        this.update(cx, |this, cx| this.set_span(span, cx)).ok();
                    },
                    cx,
                )
                // beside an open inspector the ranges do not fit one line
                .flex_wrap()
                .min_w_0(),
            )
            .child(self.picker_button(cx))
            .children(progress.map(|_| spinner(cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(t.caption)
                    .text_color(t.text_secondary)
                    .font_features(t.numbers.clone())
                    .when(roomy, |d| d.child(self.summary())),
            )
            .children((!self.similar.on).then(|| self.gaps_buttons(cx)))
            .child(self.view_switch(cx))
            .child(self.command_button(cx))
            .children(progress.map(|f| progress_line(f, t)))
    }

    /// The span the scan being read covers, for its progress.
    fn reading_range(&self) -> (u64, u64) {
        if !self.stale() {
            return self.view.range;
        }
        let now = now_us();
        let boots = &self.view.boots;
        match &self.span {
            Span::Last(_) => (self.from_us, now),
            Span::ThisBoot => (boots.iter().find(|b| b.current).map_or(0, |b| b.first_us), now),
            Span::Boot(id) => boots
                .iter()
                .find(|b| &b.id == id)
                .map_or((0, now), |b| (b.first_us, b.last_us + 1)),
            Span::Exact { from_us, to_us } => (*from_us, to_us.unwrap_or(now)),
        }
    }

    pub(super) fn summary(&self) -> String {
        let reading = self.reading();
        let mut out = if reading.state().is_running() || self.stale() {
            let at = reading.position_us();
            let mut s = format!(
                "Reading {} · {} entries",
                self.sources_name(),
                thousands(reading.entries_read())
            );
            if at > 0 {
                s.push_str(&format!(" · at {}", model::clock(at, "%b %-d %H:%M:%S", &self.tz)));
            }
            s
        } else {
            let total = self.view.key.rows as u64;
            let shown = self.view.entries;
            let mut s = if self.query.is_empty() || shown == total {
                format!("{} entries in {}", thousands(shown), self.scope_name())
            } else {
                format!(
                    "{} of {} entries in {}",
                    thousands(shown),
                    thousands(total),
                    self.scope_name()
                )
            };
            let (from, to) = self.view.range;
            if to > from {
                let pattern = if model::same_day(from, to, &self.tz) {
                    "%H:%M:%S"
                } else {
                    "%b %-d %H:%M"
                };
                s.push_str(&format!(
                    " · {} – {}",
                    model::clock(from, pattern, &self.tz),
                    model::clock(to, pattern, &self.tz)
                ));
            }
            let rows = self.view.items.iter().filter(|i| matches!(i, Item::Entry(_))).count() as u64;
            if rows < shown {
                s.push_str(&format!(" · {} rows after folding", thousands(rows)));
            }
            s
        };
        if let Some(search) = self.searching() {
            let of = self.view.key.rows.max(1) as f64;
            out.push_str(&format!(
                " · searching messages {:.0}%",
                (search.rows_done() as f64 / of * 100.).min(100.)
            ));
        }
        out
    }

    pub(super) fn bars_across(&self) -> usize {
        let most = if self.lanes_open() { LANE_BUCKETS } else { BUCKETS };
        crate::data::logs::buckets_in(self.view.across, most)
    }

    pub(super) fn brushed(&mut self, brushed: Brushed, cx: &mut Context<Self>) {
        match brushed {
            Brushed::Slice(a, b) if !self.view.buckets.is_empty() => {
                let n = self.bars_across();
                let first = ((a * n as f32) as usize).min(n - 1);
                let last = ((b * n as f32).ceil() as usize).clamp(first + 1, n) - 1;
                let span = |i| bucket_span(i, self.view.across, n);
                self.zoom(Some((span(first).0, span(last).1)), cx);
            }
            Brushed::DoubleClick => {
                self.zoom(None, cx);
                if self.lanes_open() {
                    self.set_category(None, cx);
                }
            }
            _ => {
                if self.lanes_open()
                    && let Some(mark) = self.lane_hover
                {
                    self.narrow_to_mark(mark, cx);
                }
            }
        }
    }

    /// Shows only this slice, or with `None` the whole range again.
    pub(super) fn zoom(&mut self, to: Option<Slice>, cx: &mut Context<Self>) {
        let now = self.controls.window;
        if to == now {
            return;
        }
        let trail = &mut self.strip.trail;
        match (now, to) {
            (None, _) | (_, None) => trail.clear(),
            (Some(now), Some(to)) => match trail.iter().position(|w| *w == to) {
                Some(back) => trail.truncate(back),
                None => trail.push(now),
            },
        }
        self.strip.hover = None;
        self.lane_hover = None;
        self.set_controls(|c| c.window = to, cx);
    }

    /// What is being dragged out, or a slice whose bars are still to come, as fractions of what is drawn.
    pub(super) fn slice(&self) -> Option<(f32, f32)> {
        let (from, to) = self.view.across;
        if let Some(drag) = self.brush.dragged() {
            return Some(drag);
        }
        let (a, b) = self.controls.window.filter(|_| to > from)?;
        let f = |x: u64| (x.saturating_sub(from) as f32 / (to - from) as f32).clamp(0., 1.);
        Some((f(a), f(b + 1))).filter(|s| *s != (0., 1.))
    }

    /// The way back from a slice; `hint` stands there while nothing is sliced, so nothing moves.
    pub(super) fn trail(&self, hint: &'static str, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let row = div()
            .flex_1()
            .min_w_0()
            .h(rem_px(18.))
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(5.))
            .text_size(t.caption)
            .font_features(t.numbers.clone())
            .text_color(t.text_tertiary);
        let Some(window) = self.controls.window else {
            return row.child(div().min_w_0().truncate().child(hint));
        };
        let back = |id: &'static str, to: Option<Slice>, name: String, tip: &'static str| {
            press(div().id(id), name.clone(), t.blue)
                .flex_shrink_0()
                .rounded(rem_px(3.))
                .text_color(t.ink(t.blue))
                .cursor_pointer()
                .hover(|d| d.underline())
                .child(name)
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.zoom(to, cx)))
                .test_support()
        };
        let step = || div().flex_shrink_0().child("›");
        let mut whole = self.scope_name();
        if let Some(first) = whole.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        let trail = &self.strip.trail;
        let earlier = trail.last().map(|&w| {
            back(
                "logs-trail-back",
                Some(w),
                model::between(w.0, w.1, &self.tz),
                "Back to the slice before",
            )
        });
        row.child(back("logs-trail-whole", None, whole, "Back to the whole range"))
            .children((trail.len() > 1).then(step))
            .children((trail.len() > 1).then(|| div().flex_shrink_0().child("…")))
            .children(earlier.is_some().then(step))
            .children(earlier)
            .child(step())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(t.weight_medium)
                    .text_color(t.text)
                    .child(model::between(window.0, window.1, &self.tz)),
            )
    }

    fn set_split(&mut self, split: Option<Field>, cx: &mut Context<Self>) {
        self.strip.split = split;
        self.strip.lit = None;
        self.save_lanes();
        self.recompute(cx);
        cx.notify();
    }

    /// Gives the values of a new split their hues.
    pub(super) fn settle_split(&mut self) {
        let Some(split) = &self.view.split else { return };
        let names: Vec<&str> = split.values.iter().map(|v| v.value.as_str()).collect();
        let places = places(&self.strip.hues, &names);
        self.strip.hues = places.map(|p| p.map(|i| names[i].to_string()));
        self.strip.places = places;
    }

    /// How a counted value reads, and the filter it is.
    pub(super) fn value_of(&self, field: Field, value: &str) -> (SharedString, Choice) {
        let name = match (field, value.parse()) {
            (Field::User, Ok(uid)) => self.person(uid),
            _ => value.to_string(),
        };
        let label = Category::from_key(value).filter(|_| field == Field::Category);
        let shown = label.map_or_else(|| model::plain(&name), |c| model::category_label(c).to_string());
        let choice = Choice::new(title(field), Part::Key(key_of(field)), name);
        (shown.into(), choice)
    }

    /// What the bars are made of from the top down, and how much of each is in every bar.
    fn made_of(&self, t: &Theme) -> (Vec<Made>, Vec<[u64; PARTS + 1]>) {
        let Some(split) = &self.view.split else {
            let bands = |b: &Bucket| [b.errors, b.warnings, b.notices, b.info, 0, 0].map(u64::from);
            let bars: Vec<_> = self.view.buckets.iter().map(bands).collect();
            let made = levels(t)
                .into_iter()
                .enumerate()
                .map(|(i, (name, colour, level))| Made {
                    name: name.into(),
                    colour,
                    count: bars.iter().map(|b| b[i]).sum(),
                    click: Click::Level(level),
                });
            return (made.collect(), bars);
        };
        let hues = [t.blue, t.teal, t.indigo, t.green, t.purple];
        let mut made: Vec<Made> = vec![];
        let mut order = vec![];
        for (place, colour) in self.strip.places.iter().zip(hues) {
            let Some((i, v)) = place.and_then(|i| Some((i, split.values.get(i)?))) else {
                continue;
            };
            let (name, choice) = self.value_of(split.field, &v.value);
            order.push(i);
            made.push(Made {
                name,
                colour,
                count: v.by_priority.total().into(),
                click: Click::Value(choice),
            });
        }
        let other: u64 = split.buckets.iter().map(|b| u64::from(b[PARTS])).sum();
        if other > 0 {
            order.push(PARTS);
            made.push(Made {
                name: "Other".into(),
                colour: t.faint.opacity(0.35),
                count: other,
                click: Click::Nothing,
            });
        }
        let bar = |b: &[u32; PARTS + 1]| {
            let mut out = [0; PARTS + 1];
            for (to, &from) in out.iter_mut().zip(&order) {
                *to = u64::from(b[from]);
            }
            out
        };
        (made, split.buckets.iter().map(bar).collect())
    }

    fn click_on(&mut self, click: &Click, event: &gpui::ClickEvent, cx: &mut Context<Self>) {
        match click {
            Click::Level(level) => self.set_level(*level, cx),
            Click::Value(choice) => self.pick(choice, self.names(choice), event, cx),
            Click::Nothing => {}
        }
    }

    /// Whether the query already asks for this value.
    pub(super) fn names(&self, choice: &Choice) -> bool {
        chips::has(&self.text, &choice.part, |v| self.same(&choice.part, v, &choice.value))
    }

    fn made_item(&self, i: usize, made: Made, counted: bool, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let Made {
            name,
            colour,
            count,
            click,
        } = made;
        let n = div()
            .flex_shrink_0()
            .text_color(t.text_tertiary)
            .child(thousands(count));
        let item = legend::item(legend::square(colour), name.clone())
            .children(counted.then_some(n))
            .px(rem_px(4.))
            .rounded(rem_px(3.))
            .min_w_0()
            .id(("logs-made-of", i))
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                let lit = over.then_some(i);
                if this.strip.lit != lit && (*over || this.strip.lit == Some(i)) {
                    this.strip.lit = lit;
                    cx.notify();
                }
            }));
        let tip = match &click {
            Click::Level(Level::All) => "click to show every level",
            Click::Level(_) => "click to show only these and worse",
            Click::Value(choice) if self.names(choice) => "click to take this filter out",
            Click::Value(_) => "click to show only this, Alt+click to hide it",
            Click::Nothing => "all the rest, and entries that name none",
        };
        let tip = format!("{name}: {} · {tip}", thousands(count));
        let item = item.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
        let offered = match &click {
            Click::Nothing => return item.into_any_element(),
            Click::Level(_) => None,
            Click::Value(choice) => Some(choice.clone()),
        };
        let item = press(item, format!("{name}: {}", thousands(count)), t.blue)
            .cursor_pointer()
            .hover(|d| d.bg(t.card_hover))
            .on_click(cx.listener(move |this, e, _, cx| this.click_on(&click, e, cx)));
        let logs = cx.entity().downgrade();
        match offered {
            Some(choice) => menu_by_key(item)
                .test_support()
                .context_menu(move |menu, window, cx| choice_menu(menu, &logs, |_| vec![choice.clone()], window, cx))
                .into_any_element(),
            None => item.test_support().into_any_element(),
        }
    }

    /// Entries over time, with what they are of, the dragged slice and the way back from one.
    pub(super) fn strip(&self, end: Option<Button>, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let (from, to) = self.view.across;
        let (made, bars) = self.made_of(t);
        let most = bars.iter().map(|b| b.iter().sum::<u64>()).max().unwrap_or(0);
        let lit = self.strip.lit;
        let mut colours = [t.faint; PARTS + 1];
        for (i, (to, made)) in colours.iter_mut().zip(&made).enumerate() {
            let dim = lit.is_some_and(|lit| lit != i);
            *to = made.colour.opacity(if dim { UNLIT } else { 1. });
        }
        colours.reverse();
        let mut least = [0.; PARTS + 1];
        if self.view.split.is_none() {
            least[PARTS] = ERRORS_LEAST;
        }
        let stacks = bars.iter().map(|b| {
            let mut up = *b;
            up.reverse();
            up
        });
        let n = bars.len();
        let hover = self.strip.hover.filter(|i| *i < n && self.brush.dragged().is_none());
        let drawn = timeline::rooted_bars("logs-strip", stacks, colours, least, cx)
            .children(hover.map(|i| {
                timeline::slice((i as f32 / n as f32, (i + 1) as f32 / n as f32))
                    .top_0()
                    .bottom_0()
                    .bg(t.wash.opacity(0.10))
            }))
            .children(self.slice().map(|s| {
                timeline::slice(s)
                    .top(px(-2.))
                    .bottom(px(-2.))
                    .rounded(rem_px(3.))
                    .border_1()
                    .border_color(t.blue.opacity(0.8))
                    .bg(t.blue.opacity(0.08))
            }))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if !over && this.strip.hover.take().is_some() {
                    cx.notify();
                }
            }));
        let drawn = brushable(drawn, |this| &mut this.brush, Self::brushed, cx).on_mouse_move(cx.listener(
            move |this, e: &MouseMoveEvent, _, cx| {
                let hover = this.brush.at(e.position, n);
                if hover != this.strip.hover {
                    this.strip.hover = hover;
                    cx.notify();
                }
            },
        ));
        let tip = hover.map(|i| deferred(self.bar_tip(i, &made, &bars[i], cx).top(relative(1.)).mt(rem_px(4.))));
        let mark = |n: u64| div().child(rough(n));
        let axis = div()
            .id("logs-strip-axis")
            .w(rem_px(AXIS))
            .flex_shrink_0()
            .relative()
            .flex()
            .flex_col()
            .items_end()
            .justify_between()
            .pr(rem_px(6.))
            .text_size(t.axis)
            .line_height(relative(1.))
            .text_color(t.text_tertiary)
            .font_features(t.numbers.clone())
            .when(most > 0, |d| d.child(mark(most)))
            .when(most >= 8, |d| d.child(mark((most as f64 / 4.).round() as u64)))
            .child(mark(0))
            .tooltip(|window, cx| {
                Tooltip::new("Square-root scale: a bar half as high holds a quarter, so quiet times stay in sight")
                    .build(window, cx)
            });
        let width = self.brush.area().size.width;
        let counts = width <= px(0.) || width >= rem_px(COUNTED).to_pixels(window.rem_size()) * made.len() as f32;
        let made = made.into_iter().enumerate();
        let made = made.map(|(i, m)| self.made_item(i, m, counts, cx));
        hairline_bottom(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(rem_px(3.))
                .px(rem_px(14.))
                .pt(rem_px(3.))
                .pb(rem_px(5.)),
            t,
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(8.))
                .child(self.trail(HINT, cx))
                .child(self.split_button(cx))
                .children(end),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .child(axis)
                .child(div().relative().flex_1().min_w_0().flex().child(drawn).children(tip)),
        )
        .child(timeline::ticks(model::ticks(from, to, &self.tz), cx).ml(rem_px(AXIS)))
        .child(
            div()
                .flex()
                .flex_row()
                .h(rem_px(16.))
                .ml(rem_px(AXIS - 4.))
                .gap(rem_px(8.))
                .overflow_hidden()
                .text_size(t.caption)
                .text_color(t.text_secondary)
                .font_features(t.numbers.clone())
                .children(made),
        )
    }

    fn bar_tip(&self, i: usize, made: &[Made], bar: &[u64; PARTS + 1], cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let (from, to) = bucket_span(i, self.view.across, self.view.buckets.len());
        let total: u64 = bar.iter().sum();
        let entries = if total == 1 { "entry" } else { "entries" };
        let of = made.iter().zip(bar).filter(|(_, n)| **n > 0).map(|(m, n)| {
            div()
                .flex()
                .flex_row()
                .justify_between()
                .gap(rem_px(12.))
                .child(legend::item(legend::square(m.colour), m.name.clone()))
                .child(thousands(*n))
        });
        let levels = self.view.split.as_ref().and_then(|_| {
            let b = self.view.buckets.get(i)?;
            let some = [(b.errors, "errors"), (b.warnings, "warnings")];
            let said: Vec<String> = some
                .into_iter()
                .filter(|(n, _)| *n > 0)
                .map(|(n, name)| format!("{} {name}", thousands(n.into())))
                .collect();
            (!said.is_empty()).then(|| format!("of them {}", said.join(", ")))
        });
        timeline::tip(i, self.view.buckets.len(), cx)
            .py(rem_px(5.))
            .flex()
            .flex_col()
            .gap(rem_px(2.))
            .child(
                div()
                    .font_weight(t.weight_medium)
                    .child(model::between(from, to + 1, &self.tz)),
            )
            .child(
                div()
                    .text_color(t.text_secondary)
                    .child(format!("{} {entries}", thousands(total))),
            )
            .children(of)
            .children(levels.map(|l| div().text_color(t.text_secondary).child(l)))
    }

    fn split_button(&self, cx: &Context<Self>) -> impl IntoElement {
        let name = |f: Option<Field>| f.map_or("Level", title);
        let split = self.strip.split;
        let logs = cx.entity().downgrade();
        Button::new("logs-split")
            .ghost()
            .xsmall()
            .label(format!("By {}", name(split).to_lowercase()))
            .dropdown_caret(true)
            .tooltip("What the bars are coloured by")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                SPLITS.into_iter().fold(menu, |menu, f| {
                    let logs = logs.clone();
                    let item = PopupMenuItem::new(name(f)).checked(f == split);
                    menu.item(item.on_click(move |_, _, cx| {
                        logs.update(cx, |l, cx| l.set_split(f, cx)).ok();
                    }))
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::super::testing::{entries, open, shown};
    use super::*;

    #[test]
    fn a_name_keeps_its_hue_when_others_come_and_go() {
        let hues = |names: [&str; 5]| names.map(|n| (!n.is_empty()).then(|| n.to_string()));
        let first = places(&hues([""; 5]), &["a", "b", "c", "d", "e"]);
        assert_eq!(first, [0, 1, 2, 3, 4].map(Some));
        let next = places(&hues(["a", "b", "c", "d", "e"]), &["e", "x", "c"]);
        assert_eq!(
            next,
            [Some(1), None, Some(2), None, Some(0)],
            "zooming in must not repaint what is still there"
        );
    }

    #[gpui::test]
    fn a_slice_zooms_to_what_it_held_and_leaves_a_way_back(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        let all = shown(&logs, cx);
        let bars = |logs: &Logs| -> u64 { logs.view.buckets.iter().map(|b| u64::from(b.total())).sum() };
        logs.read_with(cx, |l, _| assert_eq!(bars(l), all));
        logs.update(cx, |l, cx| l.brushed(Brushed::Slice(0., 0.5), cx));
        shown(&logs, cx);
        let first = logs.read_with(cx, |l, _| l.controls.window);
        logs.update(cx, |l, cx| l.brushed(Brushed::Slice(0., 0.5), cx));
        let some = shown(&logs, cx);
        logs.read_with(cx, |l, _| {
            assert!(some < all && some > 0, "{some}");
            assert_eq!(bars(l), some, "the strip shows the slice and nothing else");
            assert_eq!(l.strip.trail, [first.unwrap()]);
        });
        logs.update(cx, |l, cx| l.zoom(first, cx));
        logs.read_with(cx, |l, _| assert!(l.strip.trail.is_empty()));
        logs.update(cx, |l, cx| l.brushed(Brushed::DoubleClick, cx));
        assert_eq!(shown(&logs, cx), all);
    }

    #[gpui::test]
    fn a_name_under_the_strip_shows_as_many_as_it_says(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        for split in [Field::Unit, Field::App, Field::User, Field::Category] {
            logs.update(cx, |l, cx| l.set_split(Some(split), cx));
            shown(&logs, cx);
            let made = logs.update(cx, |l, cx| l.made_of(theme(cx)).0);
            assert!(made.len() > 1, "{split:?}");
            for made in made.iter().filter(|m| matches!(m.click, Click::Value(_))) {
                let click = gpui::ClickEvent::default();
                logs.update(cx, |l, cx| l.click_on(&made.click, &click, cx));
                assert_eq!(shown(&logs, cx), made.count, "{split:?} {}", made.name);
                logs.update(cx, |l, cx| l.click_on(&made.click, &click, cx));
                logs.read_with(cx, |l, _| assert_eq!(l.text, "", "a second click takes it out"));
            }
        }
    }
}
