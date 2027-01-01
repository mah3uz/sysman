use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, AnyView, App, Background, BorderStyle, Bounds, ContentMask, Context, CursorStyle, DispatchPhase,
    ElementId, Font, Hitbox, HitboxBehavior, Hsla, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Path, PathBuilder, Pixels, Point, Rems, Render, RenderOnce, Role,
    SharedString, StatefulInteractiveElement, StyleRefinement, Styled, TextAlign, TextRun, TransformationMatrix,
    Window, canvas, div, fill, linear_color_stop, linear_gradient, outline, point, px, size,
};
use gpui_base::TestSupportExt as _;
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::charts::format::Unit;
use crate::data::events::{Event, Kind};
pub use crate::data::format::clock;
use crate::data::history::Bucket;
use crate::ui::context::Link;
use crate::ui::events::EventLook as _;
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::sizes::{AXIS, CAPTION, line};
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::range::{self, Period, Scope};

pub const GUTTER: Rems = rem_px(6. * AXIS);
const AXIS_HEIGHT: Rems = rem_px(line(AXIS) + 4.);
const TOP_PAD: Pixels = px(6.);
/// Events closer than this share one marker.
const CLUSTER_PX: f32 = 20.;
/// How near the pointer must come to a marker's rule to pick it.
const MARK_REACH: Pixels = px(6.);
const GLYPH: Pixels = px(11.);
const TIP_EVENTS: usize = 5;
/// A shorter drag is a click whose hand shook.
const DRAG_MIN: Pixels = px(4.);
const TIME_STEPS: [i64; 13] = [
    60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 21600, 43200, 86400, 172800,
];

/// `None` when the plot is too narrow to hold a glyph and its count.
fn glyph_centre(x: Pixels, left: Pixels, right: Pixels, count_w: Pixels) -> Option<Pixels> {
    let (min, max) = (left + GLYPH / 2., right - GLYPH / 2. - count_w);
    (min <= max).then(|| x.clamp(min, max))
}

/// Fritsch–Carlson tangents: the cubic through these points never overshoots its neighbours.
pub fn tangents(p: &[(f32, f32)]) -> Vec<f32> {
    let n = p.len();
    if n < 2 {
        return vec![0.; n];
    }
    let d: Vec<f32> = p
        .windows(2)
        .map(|w| {
            let h = w[1].0 - w[0].0;
            if h > 0. { (w[1].1 - w[0].1) / h } else { 0. }
        })
        .collect();
    let mut m = vec![0.; n];
    m[0] = d[0];
    m[n - 1] = d[n - 2];
    for k in 1..n - 1 {
        m[k] = if d[k - 1] * d[k] <= 0. {
            0.
        } else {
            (d[k - 1] + d[k]) / 2.
        };
    }
    for k in 0..n - 1 {
        if d[k] == 0. {
            m[k] = 0.;
            m[k + 1] = 0.;
            continue;
        }
        let (a, b) = (m[k] / d[k], m[k + 1] / d[k]);
        let s = a * a + b * b;
        if s > 9. {
            let tau = 3. / s.sqrt();
            m[k] = tau * a * d[k];
            m[k + 1] = tau * b * d[k];
        }
    }
    m
}

/// Cubic Bézier segments `[control 1, control 2, end]` through `p`, starting from `p[0]`.
pub fn monotone(p: &[(f32, f32)]) -> Vec<[(f32, f32); 3]> {
    let m = tangents(p);
    p.windows(2)
        .enumerate()
        .map(|(k, w)| {
            let ((x0, y0), (x1, y1)) = (w[0], w[1]);
            let h = (x1 - x0) / 3.;
            [(x0 + h, y0 + m[k] * h), (x1 - h, y1 - m[k + 1] * h), (x1, y1)]
        })
        .collect()
}

/// Index ranges of buckets with no step wider than `max_step` seconds; a wider step is missing data.
pub fn runs(ts: &[i64], max_step: f64) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    for i in 1..=ts.len() {
        if i == ts.len() || (ts[i] - ts[i - 1]) as f64 > max_step {
            if i > start {
                out.push(start..i);
            }
            start = i;
        }
    }
    out
}

/// 2–6 round ticks (steps of 1, 2, 2.5 or 5 × 10ⁿ) covering `[lo, hi]`.
pub fn nice_ticks(lo: f64, hi: f64) -> Vec<f64> {
    let hi = if hi > lo { hi } else { lo + 1. };
    let mut mag = 10f64.powf(((hi - lo) / 5.).log10().floor() - 1.);
    loop {
        for m in [1., 2., 2.5, 5.] {
            let step = m * mag;
            let (first, last) = ((lo / step + 1e-9).floor(), (hi / step - 1e-9).ceil());
            if last - first <= 5. {
                return (first as i64..=last as i64).map(|i| i as f64 * step).collect();
            }
        }
        mag *= 10.;
    }
}

/// Clock-aligned ticks: at most `max` of them, on whole local minutes or hours.
pub fn time_ticks(from: f64, to: f64, max: usize, offset_s: i64) -> Vec<f64> {
    let span = to - from;
    let step = TIME_STEPS
        .iter()
        .copied()
        .find(|&s| span / s as f64 <= max as f64)
        .unwrap_or(TIME_STEPS[TIME_STEPS.len() - 1]);
    let first = (from.ceil() as i64 + offset_s + step - 1).div_euclid(step) * step - offset_s;
    (0..)
        .map(|i| (first + i * step) as f64)
        .take_while(|&t| t <= to)
        .collect()
}

fn local_offset(t: f64) -> i64 {
    Timestamp::from_second(t as i64).map_or(0, |ts| i64::from(TimeZone::system().to_offset(ts).seconds()))
}

pub fn nothing(reading: bool) -> &'static str {
    if reading {
        "Reading…"
    } else {
        "Nothing was recorded in this time"
    }
}

/// [`time_ticks`] by this computer's clock, with their labels.
pub fn clock_ticks(from: f64, to: f64, max: usize) -> Vec<(f64, String)> {
    let pattern = if to - from > 2. * 86400. { "%b %-d" } else { "%H:%M" };
    let ticks = time_ticks(from, to, max, local_offset(to)).into_iter();
    ticks.map(|t| (t, clock(t, pattern))).collect()
}

/// Seconds before now for each label, now included, at most `max` of them on a round step.
pub fn relative_ticks(span: f64, max: usize) -> Vec<f64> {
    let step = TIME_STEPS
        .iter()
        .copied()
        .find(|&s| span / s as f64 <= max as f64 - 1.)
        .unwrap_or(TIME_STEPS[TIME_STEPS.len() - 1]) as f64;
    (0..).map(|i| i as f64 * step).take_while(|&ago| ago <= span).collect()
}

/// `now`, `10m`, `3h`, `2d`.
pub fn ago_label(ago: f64) -> String {
    let s = ago.round() as i64;
    if s == 0 {
        "now".into()
    } else if s % 86400 == 0 {
        format!("{}d", s / 86400)
    } else if s % 3600 == 0 {
        format!("{}h", s / 3600)
    } else {
        format!("{}m", s / 60)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum YScale {
    Fixed(f64, f64),
    /// From zero to a round number above the data.
    Zero,
    /// Around the data, at least this tall.
    Fit(f64),
}

fn scaled_ticks(unit: Unit, lo: f64, hi: f64) -> Vec<f64> {
    let s = unit.tick_scale(hi.abs().max(lo.abs()));
    nice_ticks(lo / s, hi / s).into_iter().map(|v| v * s).collect()
}

fn domain(y: YScale, unit: Unit, lo: f64, hi: f64) -> (f64, f64, Vec<f64>) {
    let ticks = match y {
        YScale::Fixed(a, b) => {
            let ticks = scaled_ticks(unit, a, b)
                .into_iter()
                .filter(|v| *v >= a && *v <= b)
                .collect();
            return (a, b, ticks);
        }
        YScale::Zero => {
            // Percent ticks are whole numbers, so an idle percent axis still needs room for distinct labels.
            let floor = match unit {
                Unit::Bytes | Unit::BytesPerSec => 1024.,
                Unit::Percent => 10.,
                _ => 1.,
            };
            scaled_ticks(unit, 0., if hi.is_finite() { hi.max(floor) } else { floor })
        }
        YScale::Fit(min_span) => {
            let (lo, hi) = if lo.is_finite() { (lo, hi) } else { (0., min_span) };
            let pad = ((min_span - (hi - lo)) / 2.).max(0.);
            scaled_ticks(unit, lo - pad, hi + pad)
        }
    };
    (ticks[0], ticks[ticks.len() - 1], ticks)
}

/// `domain`, with `explicit` ticks inside it, in their given order, in place of the round ones.
fn axis(y: YScale, unit: Unit, lo: f64, hi: f64, explicit: Option<&[f64]>) -> (f64, f64, Vec<f64>) {
    let (lo, hi, ticks) = domain(y, unit, lo, hi);
    let ticks = match explicit {
        Some(explicit) => explicit.iter().copied().filter(|v| *v >= lo && *v <= hi).collect(),
        None => ticks,
    };
    (lo, hi, ticks)
}

#[derive(Clone)]
pub struct Line {
    pub data: Rc<[Bucket]>,
    pub color: Hsla,
    pub label: SharedString,
    pub dashed: bool,
}

#[derive(Clone)]
struct Rule {
    value: f64,
    label: SharedString,
    color: Hsla,
}

/// What a chart keeps between frames: built paths and the hover cursor (a time, so charts can share it).
#[derive(Default)]
pub struct ChartState {
    built: Option<Built>,
    cursor: Rc<Cell<Option<f64>>>,
    pin: Option<Rc<Cell<Option<f64>>>>,
    hovering: bool,
    /// The event marker under the pointer, by index into the built marks.
    mark: Option<usize>,
    dragging: bool,
    /// The version last painted, so an unchanged chart is replayed rather than painted again.
    shown: Option<u64>,
}

impl ChartState {
    pub fn new() -> Rc<RefCell<Self>> {
        Rc::default()
    }

    /// Charts given the same cursor show one shared vertical rule.
    pub fn with_cursor(cursor: Rc<Cell<Option<f64>>>) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            cursor,
            ..Self::default()
        }))
    }

    /// As `with_cursor`, but while `pin` holds a time the rule stays there; hovering still updates `cursor`.
    pub fn with_pin(cursor: Rc<Cell<Option<f64>>>, pin: Rc<Cell<Option<f64>>>) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            cursor,
            pin: Some(pin),
            ..Self::default()
        }))
    }
}

/// The events within a few pixels of each other, most severe first.
struct Mark {
    x: Pixels,
    events: Vec<Event>,
}

struct Built {
    key: (u64, Bounds<Pixels>, Pixels),
    plot: Bounds<Pixels>,
    under: Vec<(Path<Pixels>, Background)>,
    over: Vec<(Path<Pixels>, Background)>,
    dots: Vec<(Point<Pixels>, Hsla)>,
    markers: Vec<(Point<Pixels>, Hsla)>,
    marks: Vec<Mark>,
    sleeps: Vec<(Pixels, Pixels)>,
    rule_labels: Vec<(Pixels, SharedString, Hsla)>,
    y_ticks: Vec<(Pixels, SharedString)>,
    x_ticks: Vec<(Pixels, SharedString)>,
    lo: f64,
    hi: f64,
}

#[derive(IntoElement, Clone)]
pub struct TrendChart {
    state: Rc<RefCell<ChartState>>,
    version: u64,
    from: f64,
    to: f64,
    width_s: f64,
    gap_s: f64,
    lines: Vec<Line>,
    rules: Vec<Rule>,
    markers: Vec<(f64, f64, Hsla)>,
    events: Rc<[Event]>,
    unit: Unit,
    y: YScale,
    ticks: Option<Vec<f64>>,
    fill: bool,
    relative: bool,
    height: Pixels,
    gutter: Rems,
    y_label: Option<fn(f64) -> String>,
    scope: Option<Scope>,
    empty: Option<&'static str>,
}

impl TrendChart {
    /// `version` must change whenever the data or the time span does; it keys the path cache.
    pub fn new(state: Rc<RefCell<ChartState>>, version: u64, span: (f64, f64), width_s: f64, gap_s: f64) -> Self {
        Self {
            state,
            version,
            from: span.0,
            to: span.1,
            width_s,
            gap_s,
            lines: Vec::new(),
            rules: Vec::new(),
            markers: Vec::new(),
            events: Rc::default(),
            unit: Unit::Percent,
            y: YScale::Zero,
            ticks: None,
            fill: false,
            relative: false,
            height: px(150.),
            gutter: GUTTER,
            y_label: None,
            scope: None,
            empty: None,
        }
    }

    /// Dragging across it picks that time for `scope`.
    pub fn picks(mut self, scope: Scope) -> Self {
        self.scope = Some(scope);
        self
    }

    /// Words in place of the lines while there are none: a time without readings is not a time of zeros.
    pub fn reading(mut self, reading: bool) -> Self {
        self.empty = Some(nothing(reading));
        self
    }

    pub fn line(mut self, data: Rc<[Bucket]>, color: Hsla, label: impl Into<SharedString>) -> Self {
        self.lines.push(Line {
            data,
            color,
            label: label.into(),
            dashed: false,
        });
        self
    }

    /// A projection rather than a record: dashed, with no range band or fill.
    pub fn dashed(mut self, data: Rc<[Bucket]>, color: Hsla, label: impl Into<SharedString>) -> Self {
        self.lines.push(Line {
            data,
            color,
            label: label.into(),
            dashed: true,
        });
        self
    }

    pub fn rule(mut self, value: f64, label: impl Into<SharedString>, color: Hsla) -> Self {
        self.rules.push(Rule {
            value,
            label: label.into(),
            color,
        });
        self
    }

    /// A dot at `(t, value)`, such as a spike worth pointing at.
    pub fn marker(mut self, t: f64, value: f64, color: Hsla) -> Self {
        self.markers.push((t, value, color));
        self
    }

    /// Marks these events behind the data; hovering one shows it, clicking opens Logs there.
    pub fn events(mut self, events: Rc<[Event]>) -> Self {
        self.events = events;
        self
    }

    pub fn unit(mut self, unit: Unit) -> Self {
        self.unit = unit;
        self
    }

    pub fn y(mut self, y: YScale) -> Self {
        self.y = y;
        self
    }

    /// Y ticks at exactly these values, such as the thresholds the rules mark, instead of round steps.
    pub fn ticks(mut self, ticks: &[f64]) -> Self {
        self.ticks = Some(ticks.to_vec());
        self
    }

    pub fn fill(mut self) -> Self {
        self.fill = true;
        self
    }

    /// X labels count back from now ("30m 20m 10m now") instead of showing clock times.
    pub fn relative_axis(mut self) -> Self {
        self.relative = true;
        self
    }

    pub fn height(mut self, height: Pixels) -> Self {
        self.height = height;
        self
    }

    /// A narrower y-axis gutter with its own tick labels, for small multiples.
    pub fn compact_axis(mut self, gutter: Rems, label: fn(f64) -> String) -> Self {
        self.gutter = gutter;
        self.y_label = Some(label);
        self
    }

    fn visible<'a>(&'a self, line: &'a Line) -> impl Iterator<Item = &'a Bucket> + 'a {
        line.data
            .iter()
            .filter(|b| b.t as f64 + self.width_s >= self.from && b.t as f64 <= self.to)
    }

    fn x_of(&self, plot: &Bounds<Pixels>, t: f64) -> Pixels {
        plot.left() + plot.size.width * ((t - self.from) / (self.to - self.from).max(1.)) as f32
    }

    /// A bucket is drawn at its middle, except the newest, which may still be filling.
    fn center(&self, b: &Bucket) -> f64 {
        (b.t as f64 + self.width_s / 2.).min(self.to)
    }

    fn build(&self, bounds: Bounds<Pixels>, rem: Pixels) -> Built {
        let plot = Bounds::from_corners(
            point(bounds.left() + self.gutter.to_pixels(rem), bounds.top() + TOP_PAD),
            point(bounds.right() - px(1.), bounds.bottom() - AXIS_HEIGHT.to_pixels(rem)),
        );
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for line in &self.lines {
            for b in self.visible(line) {
                lo = lo.min(b.min);
                hi = hi.max(b.max);
            }
        }
        let (lo, hi, ticks) = axis(self.y, self.unit, lo, hi, self.ticks.as_deref());
        let span = (hi - lo).max(f64::EPSILON);
        let y_of = |v: f64| {
            let f = ((v - lo) / span).clamp(-0.02, 1.02) as f32;
            f32::from(plot.bottom()) - f32::from(plot.size.height) * f
        };
        let apart = rem_px(line(AXIS)).to_pixels(rem);
        let mut y_ticks: Vec<(Pixels, SharedString)> = Vec::new();
        for &v in &ticks {
            let y = px(y_of(v));
            if y_ticks.last().is_none_or(|(last, _)| (*last - y).abs() >= apart) {
                let label = self.y_label.map_or_else(|| self.unit.format(v), |f| f(v));
                y_ticks.push((y, label.into()));
            }
        }
        let mut built = Built {
            key: (self.version, bounds, rem),
            plot,
            under: Vec::new(),
            over: Vec::new(),
            dots: Vec::new(),
            markers: self
                .markers
                .iter()
                .filter(|m| m.0 >= self.from && m.0 <= self.to)
                .map(|&(t, v, color)| (point(self.x_of(&plot, t), px(y_of(v))), color))
                .collect(),
            marks: Vec::new(),
            sleeps: Vec::new(),
            rule_labels: Vec::new(),
            y_ticks,
            x_ticks: Vec::new(),
            lo,
            hi,
        };
        let max_ticks = (f32::from(plot.size.width) / 90.).max(3.) as usize;
        built.x_ticks = if self.relative {
            relative_ticks(self.to - self.from, (f32::from(plot.size.width) / 60.).max(3.) as usize)
                .into_iter()
                .map(|ago| (self.x_of(&plot, self.to - ago), ago_label(ago).into()))
                .collect()
        } else {
            clock_ticks(self.from, self.to, max_ticks)
                .into_iter()
                .map(|(tick, label)| (self.x_of(&plot, tick), label.into()))
                .collect()
        };

        for line in &self.lines {
            let buckets: Vec<&Bucket> = self.visible(line).collect();
            let ts: Vec<i64> = buckets.iter().map(|b| b.t).collect();
            let x: Vec<f32> = buckets
                .iter()
                .map(|b| f32::from(self.x_of(&plot, self.center(b))))
                .collect();
            for run in runs(&ts, self.gap_s) {
                let at = |f: fn(&Bucket) -> f64| -> Vec<(f32, f32)> {
                    run.clone().map(|i| (x[i], y_of(f(buckets[i])))).collect()
                };
                let avg = at(|b| b.avg);
                if avg.len() == 1 {
                    built.dots.push((point(px(avg[0].0), px(avg[0].1)), line.color));
                    continue;
                }
                if line.dashed {
                    let mut stroke = PathBuilder::stroke(px(1.5)).dash_array(&[px(5.), px(4.)]);
                    trace(&mut stroke, &avg, true);
                    if let Ok(path) = stroke.build() {
                        built.over.push((path, line.color.opacity(0.85).into()));
                    }
                    continue;
                }
                let mut lower = at(|b| b.min);
                lower.reverse();
                // Straight and faint, so the recorded range reads as backdrop to the bold mean.
                let mut band = PathBuilder::fill();
                for (i, &(x, y)) in at(|b| b.max).iter().chain(&lower).enumerate() {
                    if i == 0 {
                        band.move_to(point(px(x), px(y)));
                    } else {
                        band.line_to(point(px(x), px(y)));
                    }
                }
                band.close();
                if let Ok(path) = band.build() {
                    built.under.push((path, line.color.opacity(0.1).into()));
                }
                if self.fill {
                    let mut area = PathBuilder::fill();
                    trace(&mut area, &avg, true);
                    area.line_to(point(px(avg[avg.len() - 1].0), plot.bottom()));
                    area.line_to(point(px(avg[0].0), plot.bottom()));
                    area.close();
                    if let Ok(path) = area.build() {
                        let gradient = linear_gradient(
                            180.,
                            linear_color_stop(line.color.opacity(0.42), 0.),
                            linear_color_stop(line.color.opacity(0.04), 1.),
                        );
                        built.under.push((path, gradient));
                    }
                }
                let mut stroke = PathBuilder::stroke(px(2.));
                trace(&mut stroke, &avg, true);
                if let Ok(path) = stroke.build() {
                    built.over.push((path, line.color.into()));
                }
            }
        }

        let shown: Vec<&Event> = self
            .events
            .iter()
            .filter(|e| !matches!(e.kind, Kind::Suspend | Kind::Resume))
            .filter(|e| (self.from..=self.to).contains(&(e.t as f64)))
            .collect();
        let xs: Vec<f32> = shown.iter().map(|e| f32::from(self.x_of(&plot, e.t as f64))).collect();
        for run in clusters(&xs, CLUSTER_PX) {
            let mut events: Vec<Event> = shown[run.clone()].iter().map(|&e| e.clone()).collect();
            events.sort_by_key(|e| e.kind);
            built.marks.push(Mark {
                x: px((xs[run.start] + xs[run.end - 1]) / 2.),
                events,
            });
        }
        let mut asleep = None;
        for e in self.events.iter() {
            match e.kind {
                Kind::Suspend => asleep = Some(e.t as f64),
                Kind::Resume => {
                    let from = asleep.take().unwrap_or(self.from).max(self.from);
                    let to = (e.t as f64).min(self.to);
                    if to > from {
                        built.sleeps.push((self.x_of(&plot, from), self.x_of(&plot, to)));
                    }
                }
                _ => {}
            }
        }

        for rule in self.rules.iter().filter(|r| r.value >= lo && r.value <= hi) {
            let y = px(y_of(rule.value));
            let mut dash = PathBuilder::stroke(px(1.)).dash_array(&[px(4.), px(3.)]);
            dash.move_to(point(plot.left(), y));
            dash.line_to(point(plot.right(), y));
            if let Ok(path) = dash.build() {
                built.over.push((path, rule.color.opacity(0.4).into()));
            }
            built.rule_labels.push((y, rule.label.clone(), rule.color));
        }
        built
    }
}

/// Splits sorted positions into runs no wider than `within`, so a burst of events reads as one marker.
fn clusters(xs: &[f32], within: f32) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for (i, &x) in xs.iter().enumerate() {
        match out.last_mut() {
            Some(run) if x - xs[run.start] < within => run.end = i + 1,
            _ => out.push(i..i + 1),
        }
    }
    out
}

fn trace(path: &mut PathBuilder, p: &[(f32, f32)], start: bool) {
    let at = |(x, y): (f32, f32)| point(px(x), px(y));
    if start {
        path.move_to(at(p[0]));
    } else {
        path.line_to(at(p[0]));
    }
    for [c1, c2, end] in monotone(p) {
        path.cubic_bezier_to(at(end), at(c1), at(c2));
    }
}

/// Theme values copied out, since painting needs `&mut App`.
struct Ink {
    font: Font,
    text: Hsla,
    secondary: Hsla,
    grid: Hsla,
    border: Hsla,
    tooltip: Hsla,
    axis: Pixels,
    caption: Pixels,
    line: Pixels,
}

impl Ink {
    fn new(t: &Theme) -> Self {
        let mut font = gpui::font(t.font.clone());
        font.features = t.numbers.clone();
        Self {
            font,
            text: t.text,
            secondary: t.text_secondary,
            grid: t.faint.opacity(0.22),
            border: t.faint.opacity(0.33),
            tooltip: t.tooltip,
            axis: t.axis,
            caption: t.caption,
            line: t.scaled(line(AXIS)),
        }
    }
}

pub(crate) fn shape(
    window: &mut Window,
    font: &Font,
    text: SharedString,
    size: Pixels,
    color: Hsla,
) -> gpui::ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(text, size, &[run], None)
}

fn paint_text(window: &mut Window, cx: &mut App, text: &gpui::ShapedLine, origin: Point<Pixels>) {
    text.paint(origin, theme(cx).scaled(line(AXIS)), TextAlign::Left, None, window, cx)
        .ok();
}

impl TrendChart {
    fn ensure_built(&self, bounds: Bounds<Pixels>, rem: Pixels) {
        let mut state = self.state.borrow_mut();
        if state
            .built
            .as_ref()
            .is_none_or(|b| b.key != (self.version, bounds, rem))
        {
            state.built = Some(self.build(bounds, rem));
        }
    }

    /// Grid, lines and labels: everything but the hover cursor, which `paint_cursor_layer` draws over it.
    fn paint(self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let ink = Ink::new(theme(cx));
        self.ensure_built(bounds, window.rem_size());
        let state = self.state.borrow();
        let built = state.built.as_ref().expect("built above");
        let plot = built.plot;

        for (y, _) in &built.y_ticks {
            window.paint_quad(fill(
                Bounds::new(point(plot.left(), *y - px(0.25)), size(plot.size.width, px(0.5))),
                ink.grid,
            ));
        }
        for (x, _) in &built.x_ticks {
            window.paint_quad(fill(
                Bounds::new(point(*x - px(0.25), plot.top()), size(px(0.5), plot.size.height)),
                ink.grid,
            ));
        }
        let mark_colors: Vec<Hsla> = built.marks.iter().map(|m| m.events[0].kind.color(theme(cx))).collect();
        window.with_content_mask(Some(ContentMask { bounds: plot }), |window| {
            // Drawn first and faint, so the data line always reads over them.
            for &(x0, x1) in &built.sleeps {
                window.paint_quad(fill(
                    Bounds::from_corners(point(x0, plot.top()), point(x1, plot.bottom())),
                    ink.secondary.opacity(0.07),
                ));
            }
            for (mark, &color) in built.marks.iter().zip(&mark_colors) {
                let below = plot.top() + GLYPH + px(5.);
                window.paint_quad(fill(
                    Bounds::new(point(mark.x - px(0.5), below), size(px(1.), plot.bottom() - below)),
                    color.opacity(0.3),
                ));
                let count = (mark.events.len() > 1).then(|| {
                    shape(
                        window,
                        &ink.font,
                        mark.events.len().to_string().into(),
                        ink.axis,
                        theme(cx).ink(color),
                    )
                });
                let count_w = count.as_ref().map_or(px(1.), |c| c.width + px(3.));
                let Some(centre) = glyph_centre(mark.x, plot.left(), plot.right(), count_w) else {
                    continue;
                };
                let glyph = Bounds::centered_at(point(centre, plot.top() + px(3.) + GLYPH / 2.), size(GLYPH, GLYPH));
                let path = mark.events[0].kind.icon().path();
                window
                    .paint_svg(glyph, path, None, TransformationMatrix::unit(), color.opacity(0.85), cx)
                    .ok();
                if let Some(count) = count {
                    paint_text(window, cx, &count, point(glyph.right() + px(1.), glyph.top() - px(1.)));
                }
            }
            for (path, bg) in built.under.iter().chain(&built.over) {
                window.paint_path(path.clone(), *bg);
            }
            for (at, color) in &built.dots {
                window.paint_quad(dot(*at, px(1.5), *color));
            }
            for (at, color) in &built.markers {
                window.paint_quad(dot(*at, px(4.), *color));
            }
        });
        window.paint_quad(outline(plot, ink.border, BorderStyle::Solid).border_widths(px(0.5)));
        let empty = self.empty.filter(|_| built.over.is_empty() && built.dots.is_empty());
        if let Some(words) = empty {
            let line = shape(window, &ink.font, words.into(), ink.caption, ink.secondary);
            let centre = plot.center();
            paint_text(
                window,
                cx,
                &line,
                point(centre.x - line.width / 2., centre.y - ink.line / 2.),
            );
        }

        for (y, label) in built.y_ticks.iter().filter(|_| empty.is_none()) {
            let line = shape(window, &ink.font, label.clone(), ink.axis, ink.secondary);
            let origin = point(plot.left() - px(6.) - line.width, *y - ink.line / 2.);
            paint_text(window, cx, &line, origin);
        }
        for (x, label) in &built.x_ticks {
            let line = shape(window, &ink.font, label.clone(), ink.axis, ink.secondary);
            let left = (*x - line.width / 2.).min(plot.right() - line.width).max(plot.left());
            let origin = point(left, plot.bottom() + px(3.));
            paint_text(window, cx, &line, origin);
        }
        for (y, label, color) in &built.rule_labels {
            let line = shape(window, &ink.font, label.clone(), ink.axis, theme(cx).ink(*color));
            paint_text(window, cx, &line, point(plot.left() + px(4.), *y - ink.line / 2.));
        }
    }

    fn paint_cursor_layer(self, bounds: Bounds<Pixels>, hitbox: Hitbox, window: &mut Window, cx: &mut App) {
        let ink = Ink::new(theme(cx));
        self.ensure_built(bounds, window.rem_size());
        let state = self.state.borrow();
        let built = state.built.as_ref().expect("built above");
        let plot = built.plot;
        let pinned = state.pin.as_ref().and_then(|p| p.get());
        let mark = state.mark.and_then(|i| built.marks.get(i));
        #[cfg(debug_assertions)]
        let mark = mark.or_else(|| {
            std::env::var_os("SYSMAN_DEV_MARK").and_then(|_| built.marks.iter().min_by_key(|m| m.events[0].kind))
        });
        // A pin marks every chart in the group; only the chart under the pointer adds a tooltip to it.
        let dragged = self.scope.and_then(|scope| range::dragged(scope, cx));
        let tooltip = (pinned.is_none() || state.hovering) && mark.is_none() && dragged.is_none();
        if let Some(at) = pinned
            .or(state.cursor.get())
            .filter(|t| *t >= self.from && *t <= self.to)
        {
            self.paint_cursor(at, built, &ink, tooltip, window, cx);
        }
        if let Some(mark) = mark {
            self.paint_mark_tip(mark, plot, &ink, window, cx);
            window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
        } else if self.scope.is_some() {
            window.set_cursor_style(CursorStyle::Crosshair, &hitbox);
        }
        if let Some(ends) = dragged {
            self.paint_dragged(ends, plot, state.dragging, &ink, window, cx);
        }
        let marks: Vec<(Pixels, u64)> = built.marks.iter().map(|m| (m.x, m.events[0].t_us())).collect();
        drop(state);

        let state = self.state.clone();
        let (from, to) = (self.from, self.to);
        // Only the view drawing this chart, and the views around it, redraw; cached charts elsewhere are replayed.
        let owner = window.current_view();
        if !marks.is_empty() {
            let (state, hitbox, marks) = (state.clone(), hitbox.clone(), marks.clone());
            window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || e.button != MouseButton::Left || !hitbox.is_hovered(window) {
                    return;
                }
                let Some(&(_, t_us)) = state.borrow().mark.and_then(|i| marks.get(i)) else {
                    return;
                };
                cx.stop_propagation();
                navigate(Tab::Logs, View::Main, Link::at(t_us), cx);
            });
        }
        let at = move |x: Pixels| {
            let f = f64::from((x - plot.left()) / plot.size.width).clamp(0., 1.);
            from + f * (to - from)
        };
        if let Some(scope) = self.scope {
            let (pressed, released, hitbox) = (state.clone(), state.clone(), hitbox.clone());
            window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                let mut state = pressed.borrow_mut();
                if phase == DispatchPhase::Bubble
                    && e.button == MouseButton::Left
                    && state.mark.is_none()
                    && hitbox.is_hovered(window)
                    && plot.contains(&e.position)
                {
                    state.dragging = true;
                    range::drag(scope, at(e.position.x), at(e.position.x), cx);
                }
            });
            window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                if phase != DispatchPhase::Bubble
                    || e.button != MouseButton::Left
                    || !std::mem::take(&mut released.borrow_mut().dragging)
                {
                    return;
                }
                if let Some((a, b)) = range::dropped(cx)
                    && (b - a).abs() * f64::from(plot.size.width) >= f64::from(DRAG_MIN) * (to - from)
                {
                    range::pick_between(scope, a, b, cx);
                }
                cx.notify(owner);
            });
        }
        let scope = self.scope;
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let mut state = state.borrow_mut();
            if state.dragging {
                match scope.and_then(|scope| Some((scope, range::dragged(scope, cx)?.0))) {
                    Some((scope, start)) if e.pressed_button == Some(MouseButton::Left) => {
                        range::drag(scope, start, at(e.position.x), cx);
                    }
                    // Escape took it back, or the button came up outside the window
                    _ => {
                        state.dragging = false;
                        range::dropped(cx);
                    }
                }
                cx.notify(owner);
                return;
            }
            if hitbox.is_hovered(window) && plot.contains(&e.position) {
                state.cursor.set(Some(at(e.position.x)));
                state.hovering = true;
                state.mark = marks
                    .iter()
                    .enumerate()
                    .map(|(i, &(x, _))| (i, (x - e.position.x).abs()))
                    .filter(|&(_, d)| d <= MARK_REACH)
                    .min_by(|a, b| f32::from(a.1).total_cmp(&f32::from(b.1)))
                    .map(|(i, _)| i);
                cx.notify(owner);
            } else if state.hovering {
                state.hovering = false;
                state.mark = None;
                state.cursor.set(None);
                cx.notify(owner);
            }
        });
    }

    fn paint_dragged(
        &self,
        (a, b): (f64, f64),
        plot: Bounds<Pixels>,
        named: bool,
        ink: &Ink,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (from, to) = (a.min(b).max(self.from), a.max(b).min(self.to));
        if to <= from {
            return;
        }
        let (left, right) = (self.x_of(&plot, from), self.x_of(&plot, to));
        let accent = theme(cx).blue;
        window.paint_quad(
            fill(
                Bounds::from_corners(point(left, plot.top()), point(right, plot.bottom())),
                accent.opacity(0.16),
            )
            .border_widths(px(1.))
            .border_color(accent.opacity(0.8)),
        );
        if named {
            let time = Period::Exact(from as i64, to as i64).label();
            paint_tip(&[(None, time.into(), ink.text)], right, plot, ink, window, cx);
        }
    }

    fn paint_mark_tip(&self, mark: &Mark, plot: Bounds<Pixels>, ink: &Ink, window: &mut Window, cx: &mut App) {
        let pattern = if self.to - self.from > 6. * 3600. {
            "%a %H:%M"
        } else {
            "%H:%M:%S"
        };
        let mut rows: Vec<(Option<Hsla>, SharedString, Hsla)> = mark
            .events
            .iter()
            .take(TIP_EVENTS)
            .flat_map(|e| {
                let mut lines = e.summary.lines();
                let first = format!("{}  {}", clock(e.t as f64, pattern), lines.next().unwrap_or_default());
                let first = (Some(e.kind.color(theme(cx))), first.into(), ink.text);
                let more = lines.map(|line| (None, SharedString::from(line.to_owned()), ink.secondary));
                std::iter::once(first).chain(more).collect::<Vec<_>>()
            })
            .collect();
        if mark.events.len() > TIP_EVENTS {
            let more = format!("{} more", mark.events.len() - TIP_EVENTS);
            rows.push((None, more.into(), ink.secondary));
        }
        rows.push((None, "Click to open in Logs".into(), ink.secondary));
        paint_tip(&rows, mark.x, plot, ink, window, cx);
    }

    /// The hover box for the moment `at`, and where its dots go on the lines.
    fn cursor_rows(&self, at: f64, time: String, built: &Built, ink: &Ink) -> (TipRows, Vec<(Point<Pixels>, Hsla)>) {
        let plot = built.plot;
        let x = self.x_of(&plot, at);
        let mut dots = Vec::new();
        let mut rows = vec![(None, SharedString::from(time), ink.secondary)];
        let span = (built.hi - built.lo).max(f64::EPSILON);
        let reach = self.gap_s.max(self.width_s) / 2. + 1.;
        for line in &self.lines {
            let near = line
                .data
                .iter()
                .min_by(|a, b| (self.center(a) - at).abs().total_cmp(&(self.center(b) - at).abs()));
            let value = match near.filter(|b| (self.center(b) - at).abs() <= reach) {
                Some(b) => {
                    let y = plot.bottom() - plot.size.height * ((b.avg - built.lo) / span).clamp(0., 1.) as f32;
                    dots.push((point(self.x_of(&plot, self.center(b)), y), line.color));
                    self.unit.format(b.avg)
                }
                None => "no data".into(),
            };
            let label = if line.label.is_empty() {
                value
            } else {
                format!("{}  {value}", line.label)
            };
            rows.push((Some(line.color), label.into(), ink.text));
        }
        if built.sleeps.iter().any(|&(x0, x1)| (x0..=x1).contains(&x)) {
            rows.push((None, "The computer was asleep".into(), ink.secondary));
        }
        (rows, dots)
    }

    fn paint_cursor(&self, at: f64, built: &Built, ink: &Ink, tooltip: bool, window: &mut Window, cx: &mut App) {
        let plot = built.plot;
        let x = self.x_of(&plot, at);
        window.paint_quad(fill(
            Bounds::new(point(x - px(0.5), plot.top()), size(px(1.), plot.size.height)),
            ink.secondary.opacity(0.6),
        ));
        let pattern = if self.to - self.from > 6. * 3600. {
            "%a %H:%M"
        } else {
            "%H:%M:%S"
        };
        let (rows, dots) = self.cursor_rows(at, clock(at, pattern), built, ink);
        for (at, color) in dots {
            window.paint_quad(dot(at, px(3.), color));
        }
        if tooltip {
            paint_tip(&rows, x, plot, ink, window, cx);
        }
    }
}

type TipRows = Vec<(Option<Hsla>, SharedString, Hsla)>;

/// A tooltip beside `x`: rows of text, each led by a coloured dot when it names a line or an event.
fn paint_tip(
    rows: &[(Option<Hsla>, SharedString, Hsla)],
    x: Pixels,
    plot: Bounds<Pixels>,
    ink: &Ink,
    window: &mut Window,
    cx: &mut App,
) {
    let shaped: Vec<_> = rows
        .iter()
        .map(|(_, text, color)| shape(window, &ink.font, text.clone(), ink.caption, *color))
        .collect();
    let row_h = theme(cx).scaled(line(CAPTION) + 1.);
    let pad = px(8.);
    let text_w = shaped.iter().map(|l| l.width).fold(px(0.), |a, b| a.max(b));
    let box_size = size(text_w + pad * 2. + px(12.), row_h * shaped.len() as f32 + pad * 2.);
    let left = if x + px(10.) + box_size.width > plot.right() {
        x - px(10.) - box_size.width
    } else {
        x + px(10.)
    };
    // a small chart is narrower than some tips, and what lies left of it would cut them off
    let left = left.max(plot.left());
    let tip = Bounds::new(point(left, plot.top() + px(4.)), box_size);
    window.paint_quad(
        fill(tip, ink.tooltip)
            .corner_radii(px(6.))
            .border_widths(px(0.5))
            .border_color(ink.border),
    );
    for (i, ((color, _, _), line)) in rows.iter().zip(&shaped).enumerate() {
        let y = tip.top() + pad + row_h * i as f32;
        let mut x = tip.left() + pad;
        if let Some(color) = color {
            window.paint_quad(dot(point(x + px(3.), y + row_h / 2.), px(3.), *color));
            x += px(12.);
        }
        line.paint(point(x, y), row_h, TextAlign::Left, None, window, cx).ok();
    }
}

pub(crate) fn dot(center: Point<Pixels>, r: Pixels, color: Hsla) -> gpui::PaintQuad {
    fill(Bounds::centered_at(center, size(r * 2., r * 2.)), color).corner_radii(r)
}

impl TrendChart {
    /// Each line in words: its newest reading, and the lowest and highest of the time shown.
    pub fn sentence(&self) -> String {
        let lines = self.lines.iter().filter_map(|line| {
            let data = || self.visible(line);
            let now = data().last()?.avg;
            let low = data().map(|b| b.min).fold(f64::INFINITY, f64::min);
            let high = data().map(|b| b.max).fold(f64::NEG_INFINITY, f64::max);
            let say = |v| self.unit.format(v);
            let (label, now, low, high) = (&line.label, say(now), say(low), say(high));
            Some(format!("{label} chart: now {now}, lowest {low}, highest {high}"))
        });
        let said = lines.collect::<Vec<_>>().join(". ");
        match self.empty {
            _ if !said.is_empty() => said,
            Some(why) => format!("Chart: {why}"),
            None => "Chart with no readings".to_owned(),
        }
    }

    fn canvas(self) -> AnyElement {
        canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| self.paint(bounds, window, cx),
        )
        .size_full()
        .into_any_element()
    }
}

/// Holds a chart for the frame its view renders in, so a chart whose data has not changed is replayed.
struct ChartView(Option<TrendChart>);

impl Render for ChartView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0
            .take()
            .map_or_else(|| div().into_any_element(), TrendChart::canvas)
    }
}

impl RenderOnce for TrendChart {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = ElementId::Integer(Rc::as_ptr(&self.state) as usize as u64);
        let view = window.use_keyed_state(id, cx, |_, _| ChartView(None));
        let changed = self.state.borrow_mut().shown.replace(self.version) != Some(self.version);
        let height = theme(cx).scaled(self.height / px(1.));
        let cursor = self.clone();
        // A changed chart is painted in its parent's view: its cached view would replay the old picture.
        let base = if changed {
            view.update(cx, |v, _| v.0 = None);
            self.canvas()
        } else {
            view.update(cx, |v, _| v.0 = Some(self));
            AnyView::from(view)
                .cached(StyleRefinement::default().size_full())
                .into_any_element()
        };
        let said = cursor.sentence();
        let described = div().id("chart").role(Role::Image).aria_label(SharedString::from(said));
        let chart = div().relative().w_full().h(height);
        chart
            .child(described.absolute().top_0().left_0().size_full().test_support())
            .child(base)
            .child(
                canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |bounds, hitbox, window, cx| cursor.paint_cursor_layer(bounds, hitbox, window, cx),
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Modifiers, TestAppContext, VisualTestContext};

    use super::*;
    use crate::ui::theme::{self, Appearance, TextSize};
    use crate::ui::widgets::range::period;

    /// A chart of the seconds 1000 to 2000 over the whole window.
    struct Alone(Rc<RefCell<ChartState>>);

    impl Render for Alone {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            TrendChart::new(self.0.clone(), 0, (1000., 2000.), 10., 25.).picks(Scope::Disk)
        }
    }

    fn alone(cx: &mut TestAppContext) -> (Bounds<Pixels>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            theme::install(Appearance::Dark, TextSize::default(), cx);
        });
        let state = Rc::new(RefCell::new(ChartState::default()));
        let (_, cx) = cx.add_window_view(|_, _| Alone(state.clone()));
        cx.run_until_parked();
        let plot = state.borrow().built.as_ref().expect("the chart was drawn").plot;
        (plot, cx)
    }

    fn drag_across(plot: Bounds<Pixels>, (a, b): (f32, f32), cx: &mut VisualTestContext) {
        let at = |f: f32| point(plot.left() + plot.size.width * f, plot.center().y);
        cx.simulate_mouse_down(at(a), MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(at(b), MouseButton::Left, Modifiers::default());
    }

    #[gpui::test]
    fn the_hover_box_says_that_the_computer_slept(cx: &mut TestAppContext) {
        alone(cx);
        let at = |t: f64, kind| Event {
            t: t as i64,
            kind,
            summary: "".into(),
            alert: Default::default(),
            behind: Default::default(),
            port: Default::default(),
        };
        let events = [at(1200., Kind::Suspend), at(1600., Kind::Resume)];
        let chart = TrendChart::new(ChartState::new(), 0, (1000., 2000.), 10., 25.).events(Rc::from(events));
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(600.), px(100.)));
        let built = chart.build(bounds, px(16.));
        let ink = cx.update(|cx| Ink::new(theme(cx)));
        let says = |t| {
            let (rows, _) = chart.cursor_rows(t, "now".into(), &built, &ink);
            rows.iter().any(|(_, text, _)| text == "The computer was asleep")
        };
        assert!(says(1400.));
        assert!(!says(1100.) && !says(1800.));
    }

    #[test]
    fn a_chart_says_what_it_shows_to_one_who_cannot_see_it() {
        let data = [(900, 0., 1., 99.), (1100, 10., 20., 30.), (1900, 5., 42., 90.)];
        let data = data.map(|(t, min, avg, max)| Bucket { t, min, avg, max });
        let chart = TrendChart::new(ChartState::new(), 0, (1000., 2000.), 10., 25.);
        let chart = chart.line(Rc::from(data), gpui::red(), "CPU");
        assert_eq!(chart.sentence(), "CPU chart: now 42%, lowest 5%, highest 90%");
    }

    #[gpui::test]
    fn dragging_over_a_chart_shows_the_time_dragged_out_on_every_linked_screen(cx: &mut TestAppContext) {
        let (plot, cx) = alone(cx);
        drag_across(plot, (0.75, 0.25), cx);
        cx.update(|_, cx| {
            assert!(
                period(Scope::Disk, cx).live(),
                "nothing changes until the button comes up"
            )
        });
        cx.simulate_mouse_up(plot.center(), MouseButton::Left, Modifiers::default());
        cx.update(|_, cx| {
            let Period::Exact(from, to) = period(Scope::Disk, cx) else {
                panic!("a drag leaves live");
            };
            assert!(
                (from - 1250).abs() <= 1 && (to - 1750).abs() <= 1,
                "{from} to {to}, though dragged leftwards"
            );
            assert_eq!(period(Scope::Dashboard, cx), Period::Exact(from, to));
        });
    }

    #[gpui::test]
    fn a_click_on_a_chart_is_not_a_drag_and_escape_takes_one_back(cx: &mut TestAppContext) {
        let (plot, cx) = alone(cx);
        drag_across(plot, (0.5, 0.5), cx);
        cx.simulate_mouse_up(plot.center(), MouseButton::Left, Modifiers::default());
        cx.update(|_, cx| assert_eq!(period(Scope::Disk, cx), Period::Last(range::Range::H1)));
        drag_across(plot, (0.2, 0.8), cx);
        cx.update(|_, cx| assert!(range::leave_exact(Tab::Disk, View::Main, cx)));
        cx.simulate_mouse_up(plot.center(), MouseButton::Left, Modifiers::default());
        cx.update(|_, cx| assert_eq!(period(Scope::Disk, cx), Period::Last(range::Range::H1)));
    }

    /// Deterministic pseudo-random values, so a failure reproduces.
    fn noise(seed: &mut u64) -> f32 {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (*seed >> 40) as f32 / (1u64 << 24) as f32
    }

    fn bezier(p0: (f32, f32), [c1, c2, p1]: [(f32, f32); 3], t: f32) -> (f32, f32) {
        let u = 1. - t;
        let f =
            |a: f32, b: f32, c: f32, d: f32| u * u * u * a + 3. * u * u * t * b + 3. * u * t * t * c + t * t * t * d;
        (f(p0.0, c1.0, c2.0, p1.0), f(p0.1, c1.1, c2.1, p1.1))
    }

    #[test]
    fn the_curve_never_leaves_the_range_of_the_two_points_it_joins() {
        let mut seed = 7;
        for case in 0..400 {
            let n = 2 + case % 30;
            let mut x = 0.;
            let p: Vec<(f32, f32)> = (0..n)
                .map(|i| {
                    x += 0.5 + noise(&mut seed) * 20.;
                    // Every fourth case has plateaus and spikes, where natural splines overshoot most.
                    let y = if case % 4 == 0 && i % 3 != 0 {
                        50.
                    } else {
                        noise(&mut seed) * 100.
                    };
                    (x, y)
                })
                .collect();
            for (k, seg) in monotone(&p).into_iter().enumerate() {
                let (lo, hi) = (p[k].1.min(p[k + 1].1), p[k].1.max(p[k + 1].1));
                for s in 0..=32 {
                    let (_, y) = bezier(p[k], seg, s as f32 / 32.);
                    assert!(
                        y >= lo - 1e-3 && y <= hi + 1e-3,
                        "case {case}, segment {k}: {y} outside [{lo}, {hi}]"
                    );
                }
            }
        }
    }

    #[test]
    fn a_step_stays_flat_on_both_sides() {
        let p = [(0., 0.), (1., 0.), (2., 10.), (3., 10.)];
        let segs = monotone(&p);
        for s in 0..=10 {
            assert!(
                bezier(p[0], segs[0], s as f32 / 10.).1.abs() < 1e-4,
                "no dip before the step"
            );
            assert!(
                (bezier(p[2], segs[2], s as f32 / 10.).1 - 10.).abs() < 1e-4,
                "no bump after it"
            );
        }
    }

    #[test]
    fn missing_buckets_split_the_line() {
        assert_eq!(runs(&[], 15.), Vec::<Range<usize>>::new());
        assert_eq!(runs(&[0, 15, 30], 22.5), [Range { start: 0, end: 3 }]);
        assert_eq!(runs(&[0, 15, 60, 75, 90, 300], 22.5), [0..2, 2..5, 5..6]);
    }

    #[test]
    fn a_marker_stays_inside_the_plot_and_a_plot_too_narrow_for_it_shows_none() {
        // wide side panels in a small window leave the charts almost no width
        let centre = |x: f32, right: f32| glyph_centre(px(x), px(0.), px(right), px(1.));
        assert_eq!(centre(50., 100.), Some(px(50.)));
        assert_eq!(centre(100., 100.), Some(px(100.) - GLYPH / 2. - px(1.)));
        assert_eq!(centre(0., 100.), Some(GLYPH / 2.));
        for right in [0., 5., 11.9, -20.] {
            assert_eq!(centre(3., right), None, "{right}");
        }
        assert!(centre(3., 12.).is_some());
    }

    #[test]
    fn events_a_few_pixels_apart_share_a_marker_but_a_steady_stream_does_not_merge_into_one() {
        assert_eq!(clusters(&[], 8.), Vec::<Range<usize>>::new());
        assert_eq!(clusters(&[10., 13., 40.], 8.), [0..2, 2..3]);
        assert_eq!(
            clusters(&[0., 5., 10., 15., 20.], 8.),
            [0..2, 2..4, 4..5],
            "each marker spans under 8 px from its first event, so chained neighbours do not swallow the chart"
        );
    }

    #[test]
    fn value_ticks_are_round_and_cover_the_data() {
        for (lo, hi) in [
            (0., 1.),
            (0., 7.3),
            (0., 100.),
            (0., 18.6),
            (45., 120.),
            (0., 95.4),
            (3., 3.),
            (0., 0.01),
        ] {
            let ticks = nice_ticks(lo, hi);
            assert!((2..=6).contains(&ticks.len()), "{lo}..{hi}: {ticks:?}");
            assert!(ticks[0] <= lo && *ticks.last().unwrap() >= hi, "{lo}..{hi}: {ticks:?}");
            let step = ticks[1] - ticks[0];
            let mantissa = step / 10f64.powf(step.log10().floor());
            assert!(
                [1., 2., 2.5, 5.].iter().any(|m| (m - mantissa).abs() < 1e-6),
                "{step} is not a round step"
            );
        }
        assert_eq!(nice_ticks(0., 100.), [0., 20., 40., 60., 80., 100.]);
        for hi in 1..2000 {
            let n = nice_ticks(0., f64::from(hi) / 10.).len();
            assert!((4..=6).contains(&n), "0..{}: {n} ticks", f64::from(hi) / 10.);
        }
    }

    #[test]
    fn time_ticks_land_on_round_local_minutes() {
        let from = 1_700_000_123.;
        let ticks = time_ticks(from, from + 1800., 6, 0);
        assert!(ticks.iter().all(|t| *t as i64 % 300 == 0), "{ticks:?}");
        assert_eq!(ticks.len(), 6);
        let shifted = time_ticks(from, from + 86400., 8, 3600);
        assert!(shifted.iter().all(|t| (*t as i64 + 3600) % 10800 == 0), "{shifted:?}");
    }

    #[test]
    fn relative_labels_count_back_from_now() {
        let labels: Vec<String> = relative_ticks(1800., 4).into_iter().map(ago_label).collect();
        assert_eq!(labels, ["now", "10m", "20m", "30m"]);
        let labels: Vec<String> = relative_ticks(7. * 86400., 5).into_iter().map(ago_label).collect();
        assert_eq!(labels, ["now", "2d", "4d", "6d"]);
    }

    #[test]
    fn a_zero_based_byte_axis_steps_in_whole_units_of_its_maximum() {
        let gib = 1024f64.powi(3);
        let (lo, hi, ticks) = domain(YScale::Zero, Unit::Bytes, 0., 18.6 * gib);
        assert_eq!(lo, 0.);
        assert!(hi >= 18.6 * gib);
        assert!(ticks.iter().all(|t| (t / gib).fract() == 0.), "{ticks:?}");
        let (_, _, ticks) = domain(YScale::Fixed(0., 4. * gib), Unit::Bytes, 0., 0.);
        assert_eq!(
            ticks,
            [0., gib, 2. * gib, 3. * gib, 4. * gib],
            "a fixed byte axis steps in whole GB too"
        );
        let (_, hi, _) = domain(YScale::Zero, Unit::BytesPerSec, f64::INFINITY, f64::NEG_INFINITY);
        assert_eq!(hi, 1024., "an empty chart still has an axis");
        let (lo, hi, _) = domain(YScale::Fit(10.), Unit::Celsius, 60., 61.);
        assert!(hi - lo >= 10.);
    }

    #[test]
    fn explicit_ticks_sit_on_the_thresholds_instead_of_round_steps() {
        let fixed = YScale::Fixed(0., 100.);
        let (_, _, auto) = axis(fixed, Unit::Index, 0., 50., None);
        assert_eq!(auto, [0., 20., 40., 60., 80., 100.]);
        let (lo, hi, ticks) = axis(fixed, Unit::Index, 0., 50., Some(&[0., 34., 67., 100.]));
        assert_eq!((lo, hi), (0., 100.), "the ticks label the axis; they do not rescale it");
        assert_eq!(ticks, [0., 34., 67., 100.]);
        let (_, _, ticks) = axis(fixed, Unit::Percent, 0., 50., Some(&[100., 85., 60., 0.]));
        assert_eq!(ticks, [100., 85., 60., 0.], "given order is kept, not re-sorted");
        let (_, _, ticks) = axis(
            YScale::Fixed(0., 80.),
            Unit::Percent,
            0.,
            50.,
            Some(&[0., 60., 85., 100.]),
        );
        assert_eq!(ticks, [0., 60.], "a tick outside the axis would be drawn off the plot");
    }
}
