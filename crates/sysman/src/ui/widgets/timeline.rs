use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, Background, Bounds, Context, Div, ElementId, Hsla, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Point, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, canvas, div, fill, point, prelude::FluentBuilder, px, relative, size,
};
use gpui_component::menu::{ContextMenuExt, PopupMenu};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::theme::sizes::{AXIS, BODY, line};
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::mark::tipped;
use crate::ui::widgets::mark::{Tone, dot, row_mark};
use crate::ui::widgets::ring::ring;
use crate::ui::widgets::rows::menu_by_key;

const BARS_HEIGHT: f32 = 40.;
const COLUMNS_HEIGHT: f32 = 76.;
const COLUMN_MARK: f32 = 8.;
const DOT: f32 = 4.;
pub const COLUMN_MAX: f32 = 28.;
const TICK: f32 = 6. * AXIS;
pub const LANE: f32 = line(BODY) + 1.;
/// The nearest mark within this many pixels of the pointer is the hovered one.
const REACH: f32 = 6.;
const MARK_MIN: f32 = 3.;
/// A drag narrower than this share of the width is a click.
const MIN_SLICE: f32 = 0.004;

#[derive(Default)]
pub struct Brush {
    area: Rc<Cell<Bounds<Pixels>>>,
    drag: Option<(f32, f32)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Brushed {
    /// From and to, as fractions of the width.
    Slice(f32, f32),
    Click,
    DoubleClick,
}

impl Brush {
    pub fn area(&self) -> Bounds<Pixels> {
        self.area.get()
    }

    pub fn dragged(&self) -> Option<(f32, f32)> {
        self.drag.map(|(a, b)| (a.min(b), a.max(b)))
    }

    /// Which of `n` equal parts of the width the pointer is over.
    pub fn at(&self, at: Point<Pixels>, n: usize) -> Option<usize> {
        let inside = self.area.get().contains(&at);
        inside.then(|| ((self.fraction(at) * n as f32) as usize).min(n.saturating_sub(1)))
    }

    fn fraction(&self, at: Point<Pixels>) -> f32 {
        let b = self.area.get();
        if b.size.width <= px(0.) {
            return 0.;
        }
        (f32::from(at.x - b.origin.x) / f32::from(b.size.width)).clamp(0., 1.)
    }

    fn end(&mut self) -> Option<Brushed> {
        let (a, b) = self.dragged()?;
        self.drag = None;
        Some(if b - a >= MIN_SLICE {
            Brushed::Slice(a, b)
        } else {
            Brushed::Click
        })
    }
}

pub fn brushable<V: 'static>(
    area: Stateful<Div>,
    brush: fn(&mut V) -> &mut Brush,
    on: fn(&mut V, Brushed, &mut Context<V>),
    cx: &Context<V>,
) -> Stateful<Div> {
    let end = move |this: &mut V, cx: &mut Context<V>| {
        if let Some(brushed) = brush(this).end() {
            on(this, brushed, cx);
            cx.notify();
        }
    };
    let measured = cx.weak_entity();
    area.child(
        canvas(
            move |bounds, _, cx| measured.update(cx, |this, _| brush(this).area.set(bounds)).ok(),
            |_, _, _, _| {},
        )
        .absolute()
        .size_full(),
    )
    .on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
            if e.click_count >= 2 {
                brush(this).drag = None;
                on(this, Brushed::DoubleClick, cx);
                return;
            }
            let brush = brush(this);
            let at = brush.fraction(e.position);
            brush.drag = Some((at, at));
            cx.notify();
        }),
    )
    .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
        let brush = brush(this);
        let Some((start, _)) = brush.drag else { return };
        if e.pressed_button != Some(MouseButton::Left) {
            end(this, cx);
            return;
        }
        brush.drag = Some((start, brush.fraction(e.position)));
        cx.notify();
    }))
    .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| end(this, cx)))
    .on_mouse_up_out(MouseButton::Left, cx.listener(move |this, _, _, cx| end(this, cx)))
}

pub fn bars<const N: usize>(
    id: impl Into<ElementId>,
    stacks: impl ExactSizeIterator<Item = [u64; N]> + Clone,
    colours: [impl Into<Background> + Copy; N],
    cx: &App,
) -> Stateful<Div> {
    drawn_bars(id, stacks, colours, [0.; N], |share| share, cx)
}

/// [`bars`] on a square-root scale, so few stay in sight beside many; `least` is the pixels a part keeps.
pub fn rooted_bars<const N: usize>(
    id: impl Into<ElementId>,
    stacks: impl ExactSizeIterator<Item = [u64; N]> + Clone,
    colours: [impl Into<Background> + Copy; N],
    least: [f32; N],
    cx: &App,
) -> Stateful<Div> {
    drawn_bars(id, stacks, colours, least, f32::sqrt, cx)
}

fn drawn_bars<const N: usize>(
    id: impl Into<ElementId>,
    stacks: impl ExactSizeIterator<Item = [u64; N]> + Clone,
    colours: [impl Into<Background> + Copy; N],
    least: [f32; N],
    height: fn(f32) -> f32,
    cx: &App,
) -> Stateful<Div> {
    let total = |stack: &[u64; N]| stack.iter().sum::<u64>();
    let max = stacks.clone().map(|s| total(&s)).max().unwrap_or(0);
    let share = move |stack: &[u64; N]| height(total(stack) as f32 / max.max(1) as f32);
    div()
        .id(id)
        .relative()
        .flex_1()
        .min_w_0()
        .h(rem_px(BARS_HEIGHT))
        .flex()
        .flex_row()
        .items_end()
        .gap(px(1.))
        .cursor_col_resize()
        .children(stacks.map(|s| stack(s, colours, share(&s), least).flex_1()))
        .when(max == 0, |d| {
            d.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(1.))
                    .bg(theme(cx).hairline),
            )
        })
}

/// What each bar holds, over a row of `bars` and for its whole height, so that a low one can be pointed at too.
pub fn tips(id: &'static str, count: usize, tip: impl Fn(usize, &App) -> Div + 'static, cx: &App) -> Div {
    let (tip, hover) = (Rc::new(tip), theme(cx).card_hover);
    div()
        .absolute()
        .inset_0()
        .flex()
        .flex_row()
        .gap(px(1.))
        .children((0..count).map(|i| {
            let tip = Rc::clone(&tip);
            div()
                .id((id, i))
                .flex_1()
                .h_full()
                .hover(|d| d.bg(hover))
                .tooltip(move |window, cx| {
                    let tip = Rc::clone(&tip);
                    Tooltip::element(move |_, cx| tip(i, cx)).build(window, cx)
                })
        }))
}

/// Quiet marks above a row of bars, at fractions of the width.
pub fn dots(at: impl IntoIterator<Item = f32>, cx: &App) -> Div {
    let t = theme(cx);
    div().relative().h(rem_px(DOT + 2.)).children(at.into_iter().map(|f| {
        let mark = dot(t.text_secondary, DOT).absolute().top_0();
        mark.left(relative(f)).ml(rem_px(-DOT / 2.))
    }))
}

fn stack<const N: usize>(
    parts: [u64; N],
    colours: [impl Into<Background> + Copy; N],
    share: f32,
    least: [f32; N],
) -> Div {
    let total = parts.iter().sum::<u64>() as f32;
    let needed: f32 = parts.iter().zip(least).filter(|(n, _)| **n > 0).map(|(_, l)| l).sum();
    div()
        .h(relative(share.min(1.)))
        .when(total > 0., |d| d.min_h(px(needed.max(1.))))
        .flex()
        .flex_col_reverse()
        .rounded_t(px(1.5))
        .overflow_hidden()
        .children(
            parts
                .into_iter()
                .zip(colours.into_iter().zip(least))
                .filter(|(n, _)| *n > 0)
                .map(|(n, (c, least))| {
                    div()
                        .w_full()
                        .h(relative(n as f32 / total))
                        .min_h(px(least))
                        .bg(c.into())
                }),
        )
}

pub struct Column<const N: usize> {
    pub parts: [u64; N],
    pub marked: bool,
    pub tip: Vec<SharedString>,
}

/// One column for each thing measured, oldest first, against what is `usual`. One far above that is drawn cut.
pub fn columns<const N: usize>(
    id: &'static str,
    columns: Vec<Column<N>>,
    colours: [Hsla; N],
    usual: Option<u64>,
    on_click: impl Fn(usize, &mut Window, &mut App) + 'static,
    menu: impl Fn(usize, PopupMenu) -> PopupMenu + 'static,
    cx: &App,
) -> Div {
    let t = theme(cx);
    let (on_click, menu) = (Rc::new(on_click), Rc::new(menu));
    let highest = columns.iter().map(|c| c.parts.iter().sum()).max().unwrap_or(0);
    let top = cut_above(usual, highest);
    let line = usual.map(|usual| {
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(relative(usual as f32 / top.max(1) as f32))
            .h(px(1.))
            .bg(t.text_secondary)
    });
    let count = columns.len() as f32;
    let share = move |parts: &[u64; N]| parts.iter().sum::<u64>() as f32 / top.max(1) as f32;
    let drawn = columns.into_iter().enumerate().map(|(i, column)| {
        let Column { parts, marked, tip } = column;
        let cut = parts.iter().sum::<u64>() > top;
        let (on_click, menu) = (Rc::clone(&on_click), Rc::clone(&menu));
        let column = div()
            .id((id, i))
            .role(Role::Button)
            .aria_label(tip.first().cloned().unwrap_or_default())
            .relative()
            .flex_1()
            .h_full()
            .pt(rem_px(COLUMN_MARK))
            .px(px(1.))
            .rounded(px(2.))
            .cursor_pointer()
            .hover(|d| d.bg(t.card_hover))
            .children(marked.then(|| {
                div()
                    .absolute()
                    .top(rem_px(1.))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(dot(t.text, 4.))
            }))
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .child(stack(parts, colours, share(&parts), [0.; N]).w_full())
                    .children(cut.then(|| div().absolute().top(rem_px(5.)).w_full().h(px(2.)).bg(t.window))),
            )
            .tooltip(move |window, cx| {
                let tip = tip.clone();
                Tooltip::element(move |_, _| div().flex().flex_col().children(tip.clone())).build(window, cx)
            })
            .on_click(move |_, window, cx| on_click(i, window, cx));
        menu_by_key(ring(column, t.blue)).context_menu(move |shown, _, _| menu(i, shown))
    });
    div()
        .relative()
        .w(rem_px(COLUMN_MAX * count))
        .max_w_full()
        .h(rem_px(COLUMNS_HEIGHT))
        .flex()
        .flex_row()
        .children(drawn)
        .child(div().absolute().inset_0().top(rem_px(COLUMN_MARK)).children(line))
}

/// The value a column reaches at full height: one that took ten times as long would flatten all others.
pub fn cut_above(usual: Option<u64>, highest: u64) -> u64 {
    usual.map_or(highest, |usual| highest.min(usual * 2))
}

pub struct Span {
    /// Fractions of the width; equal for a moment.
    pub from: f32,
    pub to: f32,
    pub colour: Hsla,
    pub tip: SharedString,
}

/// What lasted from one moment to another, on one track.
pub fn spans(id: &str, spans: impl IntoIterator<Item = Span>, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    div()
        .id(ElementId::Name(id.to_owned().into()))
        .relative()
        .w_full()
        .h(rem_px(LANE - 5.))
        .rounded(px(2.))
        .overflow_hidden()
        .bg(t.wash.opacity(0.03))
        .children(spans.into_iter().enumerate().map(|(i, span)| {
            let Span { from, to, colour, tip } = span;
            div()
                .id(ElementId::NamedInteger(id.to_owned().into(), i as u64))
                .absolute()
                .top_0()
                .bottom_0()
                .map(|d| placed(d, from, to))
                .rounded(px(1.))
                .bg(colour)
                .hover(|d| d.bg(t.text))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        }))
}

pub fn placed<D: Styled>(d: D, from: f32, to: f32) -> D {
    // held by its end, or a mark at the very end would be drawn past the edge
    let d = if from > 0.5 {
        d.right(relative(1. - to))
    } else {
        d.left(relative(from))
    };
    d.w(relative((to - from).max(0.))).min_w(px(MARK_MIN))
}

/// The times at the two ends of what is drawn above it.
pub fn ends(from: impl Into<SharedString>, to: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .justify_between()
        .text_size(t.axis)
        .text_color(t.text_tertiary)
        .font_features(t.numbers.clone())
        .child(from.into())
        .child(to.into())
}

/// One of [`spans`] in words: when it began and how it went.
pub fn span_line(
    id: impl Into<ElementId>,
    tone: Tone,
    began: impl Into<SharedString>,
    how: impl Into<SharedString>,
    selected: bool,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    div()
        .id(id)
        .flex()
        .flex_row()
        .gap(rem_px(8.))
        .px(rem_px(4.))
        .py(px(2.))
        .rounded(rem_px(4.))
        .text_size(t.caption)
        .font_features(t.numbers.clone())
        .cursor_pointer()
        .map(|d| match selected {
            true => d.bg(t.row_selected),
            false => d.hover(|d| d.bg(t.card_hover)),
        })
        .child(row_mark(tone, t).mt(px(1.)))
        .child(div().flex_shrink_0().child(began.into()))
        .child(div().flex_1().min_w_0().text_color(t.text_secondary).child(how.into()))
}

pub fn slice((from, to): (f32, f32)) -> Div {
    div()
        .absolute()
        .left(relative(from))
        .w(relative((to - from).max(0.002)))
}

/// The part of a row of bars that is dragged out or in force.
pub fn chosen(part: (f32, f32), cx: &App) -> Div {
    let t = theme(cx);
    slice(part)
        .top(px(-2.))
        .bottom(px(-2.))
        .rounded(rem_px(3.))
        .border_1()
        .border_color(t.blue.opacity(0.8))
        .bg(t.blue.opacity(0.08))
}

pub fn ticks(at: impl IntoIterator<Item = (f32, String)>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .relative()
        .h(rem_px(line(AXIS)))
        .line_height(rem_px(line(AXIS)))
        .children(at.into_iter().map(|(f, label)| {
            div()
                .absolute()
                .left(relative(f))
                .top_0()
                .w(rem_px(TICK))
                // the last one would reach past the edge
                .map(|d| match f < 1. {
                    true => d.ml(rem_px(-TICK / 2.)).text_center(),
                    false => d.ml(rem_px(-TICK)).text_right(),
                })
                .text_size(t.axis)
                .text_color(t.text_tertiary)
                .font_features(t.numbers.clone())
                .child(label)
        }))
}

/// Marks by lane over the same buckets, each lane to its own scale: the one crash of a week has to be seen.
pub struct Lanes<L> {
    pub lanes: Arc<Vec<L>>,
    /// How many there will be, before the first are counted.
    pub count: usize,
    /// The colour of a mark by its lane and bucket.
    pub colour: Box<dyn Fn(usize, usize) -> Hsla>,
    /// Moments across every lane, as fractions of the width.
    pub rules: Vec<(f32, Hsla)>,
    pub hover: Option<(usize, usize)>,
}

impl<L: AsRef<[u32]> + 'static> Lanes<L> {
    /// `behind` draws under the marks, over the lanes' stripes.
    pub fn element(self, behind: impl FnOnce(Bounds<Pixels>, &mut Window) + 'static) -> impl IntoElement {
        canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                let t = theme(cx);
                let (stripe, hovered) = (t.wash.opacity(0.03), t.text);
                self.stripes(bounds, stripe, window);
                behind(bounds, window);
                self.marks(bounds, hovered, window);
            },
        )
        .absolute()
        .size_full()
    }

    fn stripes(&self, area: Bounds<Pixels>, colour: Hsla, window: &mut Window) {
        let height = area.size.height / self.count as f32;
        for lane in (0..self.count).step_by(2) {
            let top = area.top() + height * lane as f32;
            let stripe = Bounds::new(point(area.left(), top), size(area.size.width, height));
            window.paint_quad(fill(stripe, colour));
        }
    }

    fn marks(&self, area: Bounds<Pixels>, hovered: Hsla, window: &mut Window) {
        let (left, top) = (f32::from(area.left()), f32::from(area.top()));
        let (width, height) = (f32::from(area.size.width), f32::from(area.size.height));
        let lane_height = height / self.count as f32;
        let counts = || self.lanes.iter().map(AsRef::as_ref);
        let room = lane_height - 3.;
        for (li, counts) in counts().enumerate() {
            let bottom = top + (li + 1) as f32 * lane_height - 1.;
            let max = counts.iter().copied().max().unwrap_or(0).max(1);
            let pitch = width / counts.len().max(1) as f32;
            let w = mark_width(pitch);
            for (b, &n) in counts.iter().enumerate().filter(|(_, n)| **n > 0) {
                let x = left + (b as f32 + 0.5) * pitch - w / 2.;
                let h = ((n as f32 / max as f32).sqrt() * room).max(MARK_MIN);
                let mark = Bounds::new(point(px(x), px(bottom - h)), size(px(w), px(h)));
                let colour = if self.hover == Some((li, b)) {
                    hovered
                } else {
                    (self.colour)(li, b)
                };
                window.paint_quad(fill(mark, colour).corner_radii(px(1.)));
            }
        }
        for &(f, colour) in &self.rules {
            let rule = Bounds::new(point(px(left + width * f), px(top)), size(px(1.), px(height)));
            window.paint_quad(fill(rule, colour));
        }
    }
}

/// The lane and bucket of the mark under the pointer.
pub fn mark_at<L: AsRef<[u32]>>(lanes: &[L], area: Bounds<Pixels>, at: Point<Pixels>) -> Option<(usize, usize)> {
    let (x, y) = (f32::from(at.x - area.origin.x), f32::from(at.y - area.origin.y));
    let (w, h) = (f32::from(area.size.width), f32::from(area.size.height));
    if !(0. ..h).contains(&y) || !(-REACH..w + REACH).contains(&x) {
        return None;
    }
    let li = (y / (h / lanes.len() as f32)) as usize;
    nearest(lanes.get(li)?.as_ref(), x, w).map(|b| (li, b))
}

fn nearest(counts: &[u32], x: f32, width: f32) -> Option<usize> {
    if counts.is_empty() || width <= 0. {
        return None;
    }
    let pitch = width / counts.len() as f32;
    let half = mark_width(pitch) / 2.;
    let centre = |b: usize| (b as f32 + 0.5) * pitch;
    let span = ((REACH + half) / pitch).ceil() as isize + 1;
    let at = (x / pitch).floor() as isize;
    (at - span..=at + span)
        .filter(|&b| b >= 0 && (b as usize) < counts.len() && counts[b as usize] > 0)
        .map(|b| (b as usize, (centre(b as usize) - x).abs()))
        .filter(|&(_, d)| d <= REACH + half)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(b, _)| b)
}

fn mark_width(pitch: f32) -> f32 {
    (pitch * 0.8).max(MARK_MIN)
}

/// `said` is what the number counts, for a lane where the row does not say it.
pub fn lane_label(
    icon: IconName,
    label: impl Into<SharedString>,
    n: impl Into<SharedString>,
    said: Option<String>,
    t: &Theme,
) -> Div {
    div()
        .h(rem_px(LANE))
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(6.))
        .pr(rem_px(10.))
        .text_size(t.body)
        .child(Icon::new(icon).xsmall().text_color(t.text_secondary))
        .child(div().flex_1().min_w_0().truncate().child(label.into()))
        .child({
            let n = div()
                .text_size(t.small_caption)
                .text_color(t.text_tertiary)
                .font_features(t.numbers.clone())
                .child(n.into());
            match said {
                Some(said) => tipped(n, said).into_any_element(),
                None => n.into_any_element(),
            }
        })
}

pub fn mark_tip((lane, bucket): (usize, usize), buckets: usize, text: impl Into<SharedString>, cx: &App) -> Div {
    tip(bucket, buckets, cx)
        .top(rem_px(if lane == 0 { LANE + 3. } else { LANE * lane as f32 - 21. }))
        .child(text.into())
}

/// What stands beside bucket `i` of `n` while the pointer is on it.
pub fn tip(i: usize, n: usize, cx: &App) -> Div {
    let t = theme(cx);
    let f = (i as f32 + 0.5) / n.max(1) as f32;
    div()
        .absolute()
        .map(|d| {
            if f > 0.6 {
                d.right(relative(1. - f)).mr(rem_px(6.))
            } else {
                d.left(relative(f)).ml(rem_px(6.))
            }
        })
        .px(rem_px(7.))
        .py(rem_px(2.))
        .rounded(rem_px(5.))
        .bg(t.tooltip)
        .border_1()
        .border_color(t.hairline)
        .text_size(t.caption)
        .font_features(t.numbers.clone())
        .whitespace_nowrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hovered_mark_is_the_nearest_one_within_reach() {
        // 10 buckets over 100 px: centres at 5, 15, 25…; marks 8 px wide
        let counts = [0, 3, 0, 0, 0, 0, 0, 1, 1, 0];
        assert_eq!(nearest(&counts, 15., 100.), Some(1));
        assert_eq!(nearest(&counts, 24., 100.), Some(1));
        // 10.5 px past bucket 1's edge and far from bucket 7: nothing
        assert_eq!(nearest(&counts, 29.5, 100.), None);
        assert_eq!(nearest(&counts, 81., 100.), Some(8));
    }

    #[test]
    fn marks_stay_wide_enough_to_hit_on_a_dense_lane() {
        assert_eq!(mark_width(1.), MARK_MIN);
        assert!(mark_width(10.) > MARK_MIN);
    }

    #[test]
    fn a_drag_either_way_is_the_same_slice_and_a_shaky_click_stays_a_click() {
        let drawn = |drag| {
            Brush {
                drag,
                ..Brush::default()
            }
            .end()
        };
        assert_eq!(drawn(Some((0.6, 0.2))), Some(Brushed::Slice(0.2, 0.6)));
        assert_eq!(drawn(Some((0.5, 0.501))), Some(Brushed::Click));
        assert_eq!(drawn(None), None, "a release that began elsewhere is not ours");
    }

    #[test]
    fn one_very_long_start_does_not_flatten_the_others() {
        assert_eq!(cut_above(Some(40), 300), 80, "the usual one still has half the height");
        assert_eq!(cut_above(Some(40), 50), 50, "nothing is cut where all fit");
        assert_eq!(cut_above(None, 300), 300);
    }
}

#[cfg(test)]
mod column_tests {
    use std::cell::Cell;

    use gpui::{AppContext, Context, Render, TestAppContext};

    use super::*;
    use crate::ui::theme::{Appearance, TextSize, install};

    struct Starts(Rc<Cell<Option<usize>>>);

    impl Render for Starts {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let opened = self.0.clone();
            let each = || Column {
                parts: [1],
                marked: false,
                tip: vec!["A start".into()],
            };
            let open = move |i, _: &mut Window, _: &mut App| opened.set(Some(i));
            let colour = [theme(cx).blue];
            columns("starts", vec![each(), each()], colour, None, open, |_, menu| menu, cx)
        }
    }

    #[gpui::test]
    fn a_column_opens_without_a_mouse(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install(Appearance::Dark, TextSize::default(), cx);
        });
        let opened = Rc::new(Cell::new(None));
        let seen = opened.clone();
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| Starts(seen));
            gpui_component::Root::new(view, window, cx)
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("tab enter");
        // a button is pressed when the key comes up
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        assert_eq!(opened.get(), Some(1));
    }
}
