use std::rc::Rc;

use gpui::{
    App, Bounds, ElementId, Entity, IntoElement, ParentElement, Path, PathBuilder, Pixels, Point, RenderOnce,
    SharedString, Styled, Window, canvas, div, point, prelude::FluentBuilder, px,
};

use crate::charts::trend::{dot, monotone, runs};
use crate::data::history::Bucket;
use crate::ui::theme::sizes::{SMALL_CAPTION, line};
use crate::ui::theme::theme;

const HEIGHT: f32 = TOP + 40.;
/// Room above the line for the caption.
const TOP: f32 = line(SMALL_CAPTION) + 6.;

/// Everything the built strokes depend on besides the data, which is compared by identity.
type Key = ((f64, f64), f64, f64, Option<f64>, bool, Option<f64>, Bounds<Pixels>);

/// Strokes and end dot kept between frames while the data and size stay the same.
struct Built {
    data: Rc<[Bucket]>,
    key: Key,
    paths: Vec<Path<Pixels>>,
    end: Option<Point<Pixels>>,
}

#[derive(IntoElement)]
pub struct Sparkline {
    id: ElementId,
    data: Rc<[Bucket]>,
    color: gpui::Hsla,
    span: (f64, f64),
    width_s: f64,
    gap_s: f64,
    fixed: Option<(f64, SharedString)>,
    caption: Option<SharedString>,
    fit: bool,
    dot_at: Option<f64>,
    /// Height, and the room above the line for the caption.
    compact: Option<Pixels>,
}

impl Sparkline {
    /// `id` keeps the built strokes across frames, so it must be unique among the sparklines drawn together.
    pub fn new(
        id: impl Into<ElementId>,
        data: Rc<[Bucket]>,
        color: gpui::Hsla,
        span: (f64, f64),
        width_s: f64,
        gap_s: f64,
    ) -> Self {
        Self {
            id: id.into(),
            data,
            color,
            span,
            width_s,
            gap_s,
            fixed: None,
            caption: None,
            fit: false,
            dot_at: None,
            compact: None,
        }
    }

    /// The lowest and highest reading of the time shown.
    pub fn range(&self) -> Option<(f64, f64)> {
        let (from, to) = self.span;
        let seen = self
            .data
            .iter()
            .filter(|b| b.t as f64 + self.width_s >= from && b.t as f64 <= to);
        seen.map(|b| (b.min, b.max))
            .reduce(|(low, high), (min, max)| (low.min(min), high.max(max)))
    }

    /// A strip `height` tall with no caption room, for a table row.
    pub fn compact(mut self, height: Pixels) -> Self {
        self.compact = Some(height);
        self
    }

    /// Scale from zero to `max` instead of to the data, and say so.
    pub fn fixed(mut self, max: f64, label: impl Into<SharedString>) -> Self {
        self.fixed = Some((max, label.into()));
        self
    }

    /// Scale from the data's lowest to its highest value, so a slow climb fills the strip.
    pub fn fit(mut self) -> Self {
        self.fit = true;
        self
    }

    /// The dot marks this moment on the line instead of its end; none where the line has a hole.
    pub fn dot_at(mut self, t: f64) -> Self {
        self.dot_at = Some(t);
        self
    }

    /// Top-right caption in place of the fixed axis note, such as "peak 97%".
    pub fn caption(mut self, caption: impl Into<SharedString>) -> Self {
        self.caption = Some(caption.into());
        self
    }

    fn key(&self, bounds: Bounds<Pixels>) -> Key {
        let max = self.fixed.as_ref().map(|(max, _)| *max);
        (self.span, self.width_s, self.gap_s, max, self.fit, self.dot_at, bounds)
    }

    fn paint(&self, bounds: Bounds<Pixels>, cache: &Entity<Option<Built>>, window: &mut Window, cx: &mut App) {
        let key = self.key(bounds);
        let above = self.compact.map_or(theme(cx).scaled(TOP), |_| px(0.));
        cache.update(cx, |built, _| {
            if built
                .as_ref()
                .is_none_or(|b| b.key != key || !Rc::ptr_eq(&b.data, &self.data))
            {
                *built = Some(self.build(bounds, above));
            }
            let built = built.as_ref().expect("built above");
            for path in &built.paths {
                window.paint_path(path.clone(), self.color);
            }
            if let Some(end) = built.end {
                window.paint_quad(dot(end, px(2.5), self.color));
            }
        });
    }

    fn build(&self, bounds: Bounds<Pixels>, above: Pixels) -> Built {
        let (from, to) = self.span;
        let visible: Vec<&Bucket> = self
            .data
            .iter()
            .filter(|b| b.t as f64 + self.width_s >= from && b.t as f64 <= to)
            .collect();
        let max = match &self.fixed {
            Some((max, _)) => *max,
            None => visible.iter().map(|b| b.avg).fold(0., f64::max),
        }
        .max(f64::EPSILON);
        let min = if self.fit {
            visible.iter().map(|b| b.avg).fold(f64::INFINITY, f64::min).min(max)
        } else {
            0.
        };
        let range = (max - min).max(f64::EPSILON);
        let (left, width) = (f32::from(bounds.left()), f32::from(bounds.size.width) - 4.);
        let (bottom, height) = (
            f32::from(bounds.bottom()) - 3.,
            f32::from(bounds.size.height - above) - 4.,
        );
        let at = |b: &Bucket| {
            let t = (b.t as f64 + self.width_s / 2.).min(to);
            let x = left + width * ((t - from) / (to - from).max(1.)) as f32;
            (x, bottom - height * ((b.avg - min) / range).clamp(0., 1.) as f32)
        };
        let ts: Vec<i64> = visible.iter().map(|b| b.t).collect();
        let mut built = Built {
            data: self.data.clone(),
            key: self.key(bounds),
            paths: Vec::new(),
            end: None,
        };
        let mark = self
            .dot_at
            .map(|t| left + width * ((t - from) / (to - from).max(1.)) as f32);
        for run in runs(&ts, self.gap_s) {
            let p: Vec<(f32, f32)> = run.map(|i| at(visible[i])).collect();
            match mark {
                None => built.end = p.last().map(|&(x, y)| point(px(x), px(y))),
                Some(x) => built.end = built.end.or(height_at(&p, x).map(|y| point(px(x), px(y)))),
            }
            let mut path = PathBuilder::stroke(px(1.5));
            path.move_to(point(px(p[0].0), px(p[0].1)));
            for [c1, c2, e] in monotone(&p) {
                path.cubic_bezier_to(
                    point(px(e.0), px(e.1)),
                    point(px(c1.0), px(c1.1)),
                    point(px(c2.0), px(c2.1)),
                );
            }
            if let Ok(path) = path.build() {
                built.paths.push(path);
            }
        }
        built
    }
}

/// Where a line crosses `x`; a point is wide enough to stand for the time just before and after it.
fn height_at(line: &[(f32, f32)], x: f32) -> Option<f32> {
    const NEAR: f32 = 3.;
    let (first, last) = (line.first()?, line.last()?);
    if x < first.0 - NEAR || x > last.0 + NEAR {
        return None;
    }
    let after = line.iter().position(|p| p.0 >= x);
    Some(match after {
        None => last.1,
        Some(0) => first.1,
        Some(i) => {
            let ((x0, y0), (x1, y1)) = (line[i - 1], line[i]);
            y0 + (y1 - y0) * (x - x0) / (x1 - x0).max(f32::EPSILON)
        }
    })
}

impl RenderOnce for Sparkline {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let cache = window.use_keyed_state(self.id.clone(), cx, |_, _| None);
        let t = theme(cx);
        let caption = self
            .caption
            .clone()
            .or_else(|| self.fixed.as_ref().map(|(_, label)| format!("Axis max {label}").into()));
        let (color, numbers) = (t.text_tertiary, t.numbers.clone());
        div()
            .relative()
            .w_full()
            .h(self.compact.unwrap_or(t.scaled(HEIGHT)))
            .when_some(caption, |d, caption| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .text_size(t.small_caption)
                        .text_color(color)
                        .font_features(numbers)
                        .child(caption),
                )
            })
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| self.paint(bounds, &cache, window, cx),
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marked_moment_is_on_the_line_and_never_across_a_hole_in_what_was_recorded() {
        let line = [(10., 0.), (20., 10.), (30., 10.)];
        assert_eq!(height_at(&line, 15.), Some(5.));
        assert_eq!(height_at(&line, 31.), Some(10.), "the last reading still holds");
        assert_eq!(height_at(&line, 60.), None, "nothing was recorded then");
    }
}
