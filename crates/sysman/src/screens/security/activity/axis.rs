use std::ops::Range;

use gpui::{
    App, Bounds, Hsla, IntoElement, PathBuilder, Pixels, Styled, Window, canvas, fill, outline, pattern_slash, point,
    px, size,
};

use crate::data::activity::{Ended, Lane, LaneKind, Mark};
use crate::ui::theme::{Theme, theme};

/// The room of one mark, so that two beside each other never touch.
pub const CELL: f32 = 9.;
const GLYPH: f32 = 6.5;
const BAR_MIN: f32 = 5.;
const LINE: f32 = 2.;
const BOX: f32 = 4.;
/// A bar of fewer than this is never the whole height, or two would look like thousands.
const FULL: u64 = 8;
pub const HATCH: f32 = 5.;
pub const HATCHED: f32 = 0.3;
/// How far from a mark the pointer still means it.
const REACH: f32 = 7.;

/// How it ended, told by its form as well.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Shape {
    Dot,
    Ring,
    Diamond,
}

impl Shape {
    pub fn of(kind: LaneKind, ended: Option<Ended>) -> Self {
        match ended {
            Some(Ended::Refused) => Self::Diamond,
            _ if kind == LaneKind::Crashes => Self::Diamond,
            Some(ended) if ended.failed() => Self::Ring,
            _ => Self::Dot,
        }
    }

    pub fn colour(self, t: &Theme) -> Hsla {
        match self {
            Self::Dot => t.blue,
            Self::Ring => t.text_secondary,
            Self::Diamond => t.orange,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Of {
    Marks(Range<usize>),
    Slices(Range<usize>),
}

/// What is drawn at one place of a lane: a single mark, or a bar for several.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Fractions of the width.
    pub from: f32,
    pub to: f32,
    pub from_us: i64,
    pub to_us: i64,
    pub count: u64,
    pub failed: u64,
    pub shape: Shape,
    pub of: Of,
}

impl Item {
    pub fn single<'a>(&self, lane: &'a Lane) -> Option<&'a Mark> {
        match &self.of {
            Of::Marks(at) if at.len() == 1 => lane.marks.get(at.start),
            _ => None,
        }
    }

    pub fn middle(&self) -> f32 {
        (self.from + self.to) / 2.
    }
}

/// `cells` is how many marks have room beside each other.
pub fn items(lane: &Lane, (from, to): (i64, i64), cells: usize) -> Vec<Item> {
    let (cells, whole) = (cells.max(1) as i64, (to - from).max(1));
    let part = |us: i64| ((us - from) as f64 / whole as f64).clamp(0., 1.) as f32;
    let cell = |us: i64| ((i128::from(us - from) * i128::from(cells) / i128::from(whole)) as i64).clamp(0, cells - 1);
    let mut out: Vec<Item> = Vec::new();
    for (i, m) in lane.marks.iter().enumerate() {
        let shape = Shape::of(lane.kind, m.ended);
        let failed = if m.ended.is_some_and(Ended::failed) { m.count } else { 0 };
        let start = from + (i128::from(cell(m.t_us)) * i128::from(whole) / i128::from(cells)) as i64;
        match out.last_mut().filter(|last| last.from_us == start) {
            Some(last) => {
                last.count += m.count;
                last.failed += failed;
                last.shape = last.shape.max(shape);
                last.of = match &last.of {
                    Of::Marks(at) => Of::Marks(at.start..i + 1),
                    of => of.clone(),
                };
            }
            None => {
                let end = start + (whole / cells).max(1);
                out.push(Item {
                    from: part(start),
                    to: part(end),
                    from_us: start,
                    to_us: end,
                    count: m.count,
                    failed,
                    shape,
                    of: Of::Marks(i..i + 1),
                });
            }
        }
    }
    let Some(folded) = &lane.folded else { return out };
    let slice = folded.slice_s.max(1) * super::words::US;
    let wide = slice * ((whole / cells) as u64).div_ceil(slice as u64).max(1) as i64;
    let first = folded.slices.first().map_or(from, |s| s.t_us);
    let marks = out.len();
    for (i, s) in folded.slices.iter().enumerate() {
        let start = first + (s.t_us - first) / wide * wide;
        let shape = if s.failed > 0 { Shape::Ring } else { Shape::Dot };
        match out[marks..].last_mut().filter(|last| last.from_us == start) {
            Some(last) => {
                last.count += s.count;
                last.failed += s.failed;
                last.shape = last.shape.max(shape);
                last.of = match &last.of {
                    Of::Slices(at) => Of::Slices(at.start..i + 1),
                    of => of.clone(),
                };
            }
            None => out.push(Item {
                from: part(start),
                to: part(start + wide),
                from_us: start,
                to_us: start + wide,
                count: s.count,
                failed: s.failed,
                shape,
                of: Of::Slices(i..i + 1),
            }),
        }
    }
    out.sort_by(|a, b| a.middle().total_cmp(&b.middle()));
    out
}

/// The one nearest the pointer; one under it wins over one beside it.
pub fn nearest(items: &[Item], x: f32, width: f32) -> Option<usize> {
    let away = |i: &Item| {
        let (a, b) = (i.from * width, i.to * width);
        (a - x).max(x - b).max(0.)
    };
    items
        .iter()
        .enumerate()
        .map(|(at, i)| (at, away(i), (i.middle() * width - x).abs()))
        .filter(|&(_, away, _)| away <= REACH)
        .min_by(|a, b| (a.1, a.2).partial_cmp(&(b.1, b.2)).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(at, ..)| at)
}

pub struct Drawn {
    pub items: Vec<Item>,
    /// How long single ones lasted, as fractions of the width.
    pub lasting: Vec<(f32, f32)>,
    /// While nothing can have happened, or none of this kind was recorded.
    pub hatched: Vec<(f32, f32)>,
    pub top: f32,
    pub height: f32,
}

pub struct Picture {
    pub lanes: Vec<Drawn>,
    pub ticks: Vec<f32>,
    pub hover: Option<(usize, usize)>,
    pub chosen: Option<(usize, usize)>,
}

impl Picture {
    pub fn element(self) -> impl IntoElement {
        canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| self.paint(bounds, window, cx),
        )
        .absolute()
        .size_full()
    }

    fn paint(&self, area: Bounds<Pixels>, window: &mut Window, cx: &App) {
        let t = theme(cx);
        let (left, top, width) = (
            f32::from(area.left()),
            f32::from(area.top()),
            f32::from(area.size.width),
        );
        let scale = f32::from(window.rem_size()) / 16.;
        let block = |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        for (li, lane) in self.lanes.iter().enumerate() {
            let y = top + lane.top;
            if li.is_multiple_of(2) {
                window.paint_quad(fill(block(left, y, width, lane.height), t.wash.opacity(0.03)));
            }
            if lane.items.is_empty() {
                continue;
            }
            for &(a, b) in &lane.hatched {
                let hatch = pattern_slash(t.text_tertiary.opacity(HATCHED), 1., HATCH);
                window.paint_quad(fill(block(left + a * width, y, (b - a) * width, lane.height), hatch));
            }
            for f in &self.ticks {
                window.paint_quad(fill(block(left + f * width, y, 1., lane.height), t.hairline));
            }
            let single = |i: &Item| matches!(&i.of, Of::Marks(at) if at.len() == 1);
            // beside bars the single ones stand on the same ground
            let middle = match lane.items.iter().all(single) {
                true => y + lane.height / 2.,
                false => y + lane.height - 1. - GLYPH * scale * 0.7,
            };
            for &(a, b) in &lane.lasting {
                let bar = block(left + a * width, middle - 1., (b - a) * width, 2.);
                window.paint_quad(fill(bar, t.blue.opacity(0.35)));
            }
            let most = lane.items.iter().map(|i| i.count).max().unwrap_or(1).max(FULL);
            for (ii, item) in lane.items.iter().enumerate() {
                let (a, b) = (left + item.from * width, left + item.to * width);
                let on = |which: Option<(usize, usize)>| which == Some((li, ii));
                if on(self.chosen) || on(self.hover) {
                    let tint = if on(self.chosen) { t.row_selected } else { t.card_hover };
                    window.paint_quad(fill(block(a, y, b - a, lane.height), tint).corner_radii(px(2.)));
                    if on(self.chosen) {
                        let edge = outline(block(a, y, b - a, lane.height), t.text, gpui::BorderStyle::Solid);
                        window.paint_quad(edge.corner_radii(px(2.)));
                    }
                }
                if single(item) {
                    glyph(
                        item.shape,
                        ((a + b) / 2., middle),
                        GLYPH * scale,
                        item.shape.colour(t),
                        window,
                    );
                    continue;
                }
                let room = lane.height - 4.;
                let share = (item.count as f32 / most as f32).sqrt();
                let h = (share * room).max(BAR_MIN * scale);
                let w = (b - a - 1.5).max(2.);
                let foot = y + lane.height - 1.;
                // what did not end well is the open part at the top, and a line where that would be too thin
                let part = h * item.failed as f32 / item.count.max(1) as f32;
                let open = match item.failed {
                    0 => 0.,
                    _ => part.max(LINE),
                };
                if h - open > 0. {
                    let full = block(a + 0.75, foot - (h - open), w, h - open);
                    window.paint_quad(fill(full, t.blue).corner_radii(px(1.)));
                }
                if open > 0. {
                    let (top, colour) = (block(a + 0.75, foot - h, w, open), item.shape.colour(t));
                    window.paint_quad(match open < BOX {
                        true => fill(top, colour),
                        false => outline(top, colour, gpui::BorderStyle::Solid),
                    });
                }
            }
        }
    }
}

pub fn glyph(shape: Shape, (x, y): (f32, f32), across: f32, colour: Hsla, window: &mut Window) {
    let half = across / 2.;
    let square = Bounds::new(point(px(x - half), px(y - half)), size(px(across), px(across)));
    match shape {
        Shape::Dot => window.paint_quad(fill(square, colour).corner_radii(px(half))),
        Shape::Ring => {
            let ring = outline(square, colour, gpui::BorderStyle::Solid).corner_radii(px(half));
            window.paint_quad(ring.border_widths(px(1.5)));
        }
        Shape::Diamond => {
            let half = half * 1.25;
            let mut path = PathBuilder::fill();
            path.move_to(point(px(x), px(y - half)));
            path.line_to(point(px(x + half), px(y)));
            path.line_to(point(px(x), px(y + half)));
            path.line_to(point(px(x - half), px(y)));
            path.close();
            if let Ok(path) = path.build() {
                window.paint_path(path, colour);
            }
        }
    }
}

/// The same mark in a list or a legend.
pub fn mark(shape: Shape, colour: Hsla) -> impl IntoElement {
    let across = crate::ui::theme::rem_px(9.);
    canvas(
        |_, _, _| {},
        move |b, (), window, _| {
            let (x, y) = (f32::from(b.center().x), f32::from(b.center().y));
            glyph(shape, (x, y), f32::from(b.size.width) * 0.72, colour, window);
        },
    )
    .flex_shrink_0()
    .size(across)
}
