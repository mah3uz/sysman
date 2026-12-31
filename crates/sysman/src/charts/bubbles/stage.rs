use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, Background, Bounds, ContentMask, CursorStyle, DispatchPhase, FontWeight, Hitbox, HitboxBehavior, Hsla,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, SharedString, Styled, TextAlign,
    TransformationMatrix, Window, canvas, fill, linear_color_stop, linear_gradient, point, px, size, transparent_black,
};
use gpui_kit_assets::IconName;

use super::label::{Label, Words, label};
use super::{Bubble, Bubbles, Circle, Placed, REST, hit, place, settle};
use crate::charts::trend::shape;
use crate::ui::theme::theme;
use crate::ui::widgets::folder;

const ZOOM: Duration = Duration::from_millis(340);
const SHIFT: Duration = Duration::from_millis(280);
/// Sizes that grow arrive about this far apart, so one step ends as the next begins.
const GROW: Duration = Duration::from_millis(480);
const SPECKS: usize = 160;
const GOLDEN_ANGLE: f32 = 2.399_963;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Way {
    In(u32),
    Out(u32),
}

pub struct Show {
    /// With how often its smaller items were opened.
    pub folder: (PathBuf, usize),
    pub items: Bubbles,
    pub growing: bool,
    pub pointed: Option<u32>,
    pub selected: Option<u32>,
    pub ticked: Vec<u32>,
    /// Nothing moves: the desktop asks for that, or nobody is looking.
    pub still: bool,
}

struct Scene {
    folder: (PathBuf, usize),
    items: Bubbles,
    placed: Placed,
    labels: Vec<Label>,
}

impl Scene {
    fn circle_of(&self, key: u32) -> Option<Circle> {
        let at = |key| self.items.iter().position(|b| b.key == key);
        at(key).or_else(|| at(REST)).map(|i| self.placed.circles[i])
    }
}

#[derive(Default)]
enum Motion {
    #[default]
    Still,
    /// `link` is the open folder's circle among those of `outer`; at 1 it has grown to all of the frame.
    Zoom {
        outer: Rc<Scene>,
        inner: Rc<Scene>,
        link: Circle,
        from: f32,
        to: f32,
        since: Instant,
    },
    Shift {
        from: Vec<Circle>,
        gone: Vec<(Bubble, Circle)>,
        since: Instant,
        over: Duration,
    },
}

#[derive(Default)]
pub struct Stage {
    scene: Option<Rc<Scene>>,
    size: (i32, i32, i32),
    motion: Motion,
    way: Option<Way>,
    under_pointer: bool,
}

fn stretched(over: Duration) -> Duration {
    #[cfg(debug_assertions)]
    if let Some(times) = std::env::var("SYSMAN_DEV_SLOW").ok().and_then(|v| v.parse().ok()) {
        return over.mul_f32(times);
    }
    over
}

fn eased(since: Instant, now: Instant, over: Duration) -> f32 {
    let t = now.saturating_duration_since(since).as_secs_f32() / stretched(over).as_secs_f32();
    1. - (1. - t.min(1.)).powi(3)
}

fn ramp(k: f32, from: f32, to: f32) -> f32 {
    ((k - from) / (to - from)).clamp(0., 1.)
}

fn grown(link: Circle, frame: Circle, k: f32) -> Circle {
    let r = link.r * (frame.r / link.r.max(1.)).powf(k);
    let along = if (frame.r - link.r).abs() < 1. {
        k
    } else {
        (r - link.r) / (frame.r - link.r)
    };
    Circle {
        r,
        ..link.towards(frame, along)
    }
}

impl Stage {
    pub fn go(&mut self, way: Way) {
        self.way = Some(way);
    }

    pub(super) fn moving(&self, now: Instant) -> bool {
        match &self.motion {
            Motion::Still => false,
            Motion::Zoom { since, .. } => now.saturating_duration_since(*since) < stretched(ZOOM),
            Motion::Shift { since, over, .. } => now.saturating_duration_since(*since) < stretched(*over),
        }
    }

    pub(super) fn circles(&self, now: Instant) -> Vec<Circle> {
        let Some(scene) = &self.scene else {
            return Vec::new();
        };
        let rest = &scene.placed.circles;
        match &self.motion {
            Motion::Zoom {
                link, from, to, since, ..
            } => {
                let k = from + (to - from) * eased(*since, now, ZOOM);
                let frame = scene.placed.frame;
                let open = grown(*link, frame, k);
                let was = if *to > 0.5 { frame } else { *link };
                rest.iter().map(|c| c.carried(was, open)).collect()
            }
            Motion::Shift { from, since, over, .. } => {
                let k = eased(*since, now, *over);
                from.iter().zip(rest).map(|(a, b)| a.towards(*b, k)).collect()
            }
            Motion::Still => rest.clone(),
        }
    }

    pub(super) fn show(
        &mut self,
        show: &Show,
        (w, h, k): (f32, f32, f32),
        now: Instant,
        label: impl Fn(&Bubble, f32) -> Label,
    ) {
        let size = (w as i32, h as i32, (k * 100.) as i32);
        let resized = size != self.size;
        let same = |s: &Rc<Scene>| s.folder == show.folder;
        if !resized
            && self
                .scene
                .as_ref()
                .is_some_and(|s| same(s) && Rc::ptr_eq(&s.items, &show.items))
        {
            return;
        }
        let before = self.circles(now);
        let old = self.scene.take();
        let was = |b: &Bubble| {
            let old = old.as_ref().filter(|s| same(s))?;
            let i = old.items.iter().position(|o| o.key == b.key || o.name == b.name)?;
            Some(before[i])
        };
        let values: Vec<u64> = show.items.iter().map(|b| b.value).collect();
        #[cfg(debug_assertions)]
        let started = Instant::now();
        let placed = if show.growing {
            let from: Vec<Option<Circle>> = show.items.iter().map(was).collect();
            settle(&from, &values, w, h)
        } else {
            place(&values, w, h)
        };
        #[cfg(debug_assertions)]
        dev::placed(values.len(), started.elapsed());
        let labels = show.items.iter().zip(&placed.circles).map(|(b, c)| label(b, c.r));
        let scene = Rc::new(Scene {
            folder: show.folder.clone(),
            items: show.items.clone(),
            labels: labels.collect(),
            placed,
        });
        let way = self.way.take();
        self.motion = match &old {
            Some(old) if !resized && !show.still => {
                if same(old) {
                    self.shift(old, &before, &scene, was, show.growing, now)
                } else {
                    self.zoom(old, &scene, way, now)
                }
            }
            _ => Motion::Still,
        };
        self.size = size;
        self.scene = Some(scene);
    }

    fn shift(
        &self,
        old: &Scene,
        before: &[Circle],
        scene: &Scene,
        was: impl Fn(&Bubble) -> Option<Circle>,
        growing: bool,
        now: Instant,
    ) -> Motion {
        let to = &scene.placed.circles;
        // a newcomer grows out of its own middle
        let from: Vec<Circle> = scene
            .items
            .iter()
            .zip(to)
            .map(|(b, c)| was(b).unwrap_or(Circle { r: 0., ..*c }))
            .collect();
        if from == *to {
            return Motion::Still;
        }
        let kept = |o: &Bubble| scene.items.iter().any(|b| b.key == o.key || b.name == o.name);
        let gone = old.items.iter().zip(before).filter(|(b, _)| !kept(b));
        Motion::Shift {
            from,
            gone: gone.map(|(b, c)| (b.clone(), *c)).collect(),
            since: now,
            over: if growing { GROW } else { SHIFT },
        }
    }

    fn zoom(&self, old: &Rc<Scene>, scene: &Rc<Scene>, way: Option<Way>, now: Instant) -> Motion {
        // turned back before it arrived, so it goes back from where it is
        if let Motion::Zoom {
            outer,
            inner,
            link,
            from,
            to,
            since,
        } = &self.motion
            && self.moving(now)
        {
            let k = from + (to - from) * eased(*since, now, ZOOM);
            let back = *to > 0.5 && outer.folder == scene.folder;
            let on = *to < 0.5 && inner.folder == scene.folder;
            if back || on {
                return Motion::Zoom {
                    outer: if back { scene } else { outer }.clone(),
                    inner: if on { scene } else { inner }.clone(),
                    link: *link,
                    from: k,
                    to: if back { 0. } else { 1. },
                    since: now,
                };
            }
        }
        let (outer, inner, key, from) = match way {
            Some(Way::In(key)) => (old, scene, key, 0.),
            Some(Way::Out(key)) => (scene, old, key, 1.),
            None => return Motion::Still,
        };
        let Some(link) = outer.circle_of(key) else {
            return Motion::Still;
        };
        Motion::Zoom {
            outer: outer.clone(),
            inner: inner.clone(),
            link,
            from,
            to: 1. - from,
            since: now,
        }
    }
}

/// The bubbles of one folder in the circle that is the folder. `on_press` gets `None` for a press beside them all.
pub fn bubbles(
    stage: Rc<RefCell<Stage>>,
    show: Show,
    on_point: impl Fn(Option<u32>, &mut App) + 'static,
    on_press: impl Fn(Option<u32>, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, cx| {
            #[cfg(debug_assertions)]
            let started = Instant::now();
            paint(&stage, &show, bounds, window, cx);
            #[cfg(debug_assertions)]
            dev::painted(started.elapsed());
            listen(stage, show.pointed, bounds, hitbox, on_point, on_press, window);
        },
    )
    .size_full()
}

fn listen(
    stage: Rc<RefCell<Stage>>,
    pointed: Option<u32>,
    bounds: Bounds<Pixels>,
    hitbox: Hitbox,
    on_point: impl Fn(Option<u32>, &mut App) + 'static,
    on_press: impl Fn(Option<u32>, &mut Window, &mut App) + 'static,
    window: &mut Window,
) {
    if pointed.is_some() {
        window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
    }
    let under = move |stage: &RefCell<Stage>, at: Point<Pixels>| {
        let stage = stage.borrow();
        let at = at - bounds.origin;
        let i = hit(&stage.circles(Instant::now()), f32::from(at.x), f32::from(at.y))?;
        Some(stage.scene.as_ref()?.items[i].key)
    };
    let (moved, over) = (stage.clone(), hitbox.clone());
    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let inside = over.is_hovered(window);
        let was_inside = std::mem::replace(&mut moved.borrow_mut().under_pointer, inside);
        let now = if inside { under(&moved, e.position) } else { None };
        if (inside || was_inside) && now != pointed {
            on_point(now, cx);
        }
    });
    window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
        // the second press of a double click would land in the folder the first one opened
        let first = e.button == MouseButton::Left && e.click_count == 1;
        if phase == DispatchPhase::Bubble && first && hitbox.is_hovered(window) {
            on_press(under(&stage, e.position), window, cx);
        }
    });
}

/// The theme as the painter needs it, read once so the window can be borrowed.
struct Ink {
    dark: bool,
    wash: Hsla,
    text: Hsla,
    secondary: Hsla,
    blue: Hsla,
    surface: Hsla,
    edge: Hsla,
    font: gpui::Font,
    numbers: gpui::FontFeatures,
    medium: FontWeight,
    caption: f32,
}

impl Ink {
    fn of(cx: &App) -> Self {
        let t = theme(cx);
        Self {
            dark: t.mode.is_dark(),
            wash: t.wash,
            text: t.text,
            secondary: t.text_secondary,
            blue: t.blue,
            surface: t.tooltip,
            edge: t.control_border,
            font: gpui::font(t.font.clone()),
            numbers: t.numbers.clone(),
            medium: t.weight_medium,
            caption: f32::from(t.caption),
        }
    }

    fn bubble(&self, b: &Bubble, pointed: bool) -> (Hsla, Hsla, Hsla) {
        let (base, mut a): (Hsla, [f32; 3]) = match (b.colour, b.key, self.dark) {
            (_, REST, true) => (self.wash, [0.06, 0.03, 0.12]),
            (_, REST, false) => (self.wash, [0.04, 0.02, 0.12]),
            (Some(c), _, true) => (c, [0.34, 0.16, 0.42]),
            (Some(c), _, false) => (c, [0.26, 0.14, 0.42]),
            (None, _, true) => (self.wash, [0.13, 0.07, 0.14]),
            (None, _, false) => (self.wash, [0.085, 0.045, 0.12]),
        };
        if b.counting {
            a = a.map(|a| a * 0.6);
        }
        if pointed {
            a = [a[0] * 1.35, a[1] * 1.6, (a[2] * 1.8).min(1.)];
        }
        (base.opacity(a[0]), base.opacity(a[1]), base.opacity(a[2]))
    }

    fn mark(&self, b: &Bubble) -> Hsla {
        match b.colour {
            Some(c) if self.dark => Hsla {
                l: c.l + (1. - c.l) * 0.35,
                ..c
            },
            Some(c) => Hsla {
                l: c.l * 0.75,
                s: c.s * 0.8,
                ..c
            },
            None => self.secondary,
        }
    }
}

fn square(c: Circle, origin: Point<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        origin + point(px(c.x - c.r), px(c.y - c.r)),
        size(px(c.r * 2.), px(c.r * 2.)),
    )
}

fn disc(window: &mut Window, bounds: Bounds<Pixels>, inside: Background, edge: Hsla, width: f32) {
    window.paint_quad(
        fill(bounds, inside)
            .corner_radii(bounds.size.width / 2.)
            .border_widths(px(width))
            .border_color(edge),
    );
}

fn shaded(top: Hsla, bottom: Hsla) -> Background {
    linear_gradient(180., linear_color_stop(top, 0.), linear_color_stop(bottom, 1.))
}

struct Painter<'a> {
    ink: Ink,
    origin: Point<Pixels>,
    scale: f32,
    window: &'a mut Window,
    cx: &'a mut App,
}

impl Painter<'_> {
    fn folder(&mut self, c: Circle, alpha: f32) {
        let a = if self.ink.dark {
            [0.045, 0.015, 0.09]
        } else {
            [0.035, 0.012, 0.1]
        };
        let [top, bottom, edge] = a.map(|a| self.ink.wash.opacity(a * alpha));
        disc(self.window, square(c, self.origin), shaded(top, bottom), edge, 1.);
    }

    fn bubble(&mut self, b: &Bubble, label: Option<&Label>, c: Circle, pointed: bool, alpha: f32) {
        if c.r < 0.5 || alpha <= 0. {
            return;
        }
        let (top, bottom, edge) = self.ink.bubble(b, pointed);
        disc(
            self.window,
            square(c, self.origin),
            shaded(top.opacity(alpha), bottom.opacity(alpha)),
            edge.opacity(alpha),
            1.,
        );
        if b.many > 0 {
            self.specks(b.many, label, c, alpha);
        }
    }

    fn specks(&mut self, many: usize, label: Option<&Label>, c: Circle, alpha: f32) {
        let count = many.min(SPECKS);
        let r = c.r * (0.42 / count as f32).sqrt();
        if c.r < 20. || r < 0.7 {
            return;
        }
        let colour = self.ink.wash.opacity(0.055 * alpha);
        for i in 0..count {
            let out = (c.r - r - 2.) * ((i as f32 + 0.5) / count as f32).sqrt();
            let (sin, cos) = (i as f32 * GOLDEN_ANGLE).sin_cos();
            if label.is_some_and(|l| l.covers(out * cos, out * sin, r)) {
                continue;
            }
            let speck = Circle {
                x: c.x + out * cos,
                y: c.y + out * sin,
                r,
            };
            let bounds = square(speck, self.origin);
            self.window
                .paint_quad(fill(bounds, colour).corner_radii(bounds.size.width / 2.));
        }
    }

    fn ring(&mut self, c: Circle, alpha: f32) {
        let out = Circle { r: c.r + 2.5, ..c };
        let blue = self.ink.blue.opacity(alpha);
        disc(
            self.window,
            square(out, self.origin),
            transparent_black().into(),
            blue,
            2.,
        );
    }

    fn check(&mut self, c: Circle, alpha: f32) {
        let out = (c.r + 2.) * std::f32::consts::FRAC_1_SQRT_2;
        let badge = Circle {
            x: c.x + out,
            y: c.y - out,
            r: 8.5 * self.scale,
        };
        let (bounds, blue) = (square(badge, self.origin), self.ink.blue.opacity(alpha));
        disc(self.window, bounds, blue.into(), blue, 1.);
        let sign = square(
            Circle {
                r: badge.r * 0.65,
                ..badge
            },
            self.origin,
        );
        let (path, white) = (IconName::Check.path(), gpui::white().opacity(alpha));
        self.window
            .paint_svg(sign, path, None, TransformationMatrix::unit(), white, self.cx)
            .ok();
    }

    fn label(&mut self, b: &Bubble, label: &Label, c: Circle, alpha: f32) {
        if alpha <= 0.01 {
            return;
        }
        let middle = self.origin + point(px(c.x), px(c.y));
        if let Some(mark) = &label.icon {
            let side = px(mark.side);
            let at = Bounds::new(middle + point(-side / 2., px(mark.y)), size(side, side));
            if b.icon == IconName::Folder.path() {
                folder::paint(at, b.colour, alpha, self.window, self.cx);
            } else {
                let colour = self.ink.mark(b);
                self.window
                    .paint_svg(
                        at,
                        b.icon.clone(),
                        None,
                        TransformationMatrix::unit(),
                        colour.opacity(alpha),
                        self.cx,
                    )
                    .ok();
            }
        }
        for line in &label.lines {
            let shaped = self.line(line.text.clone(), line.words, line.size, alpha);
            let at = middle + point(-shaped.width / 2., px(line.y));
            self.write(&shaped, at, line.size);
        }
    }

    fn line(&mut self, text: SharedString, words: Words, size: f32, alpha: f32) -> gpui::ShapedLine {
        let mut font = self.ink.font.clone();
        let colour = match words {
            Words::Name => {
                font.weight = self.ink.medium;
                self.ink.text
            }
            Words::Size => {
                font.features = self.ink.numbers.clone();
                // the secondary ink is too faint on the stronger tints
                self.ink.text.opacity(0.78)
            }
        };
        shape(self.window, &font, text, px(size), colour.opacity(alpha))
    }

    fn write(&mut self, line: &gpui::ShapedLine, at: Point<Pixels>, size: f32) {
        line.paint(at, px(size * 1.3), TextAlign::Left, None, self.window, self.cx)
            .ok();
    }

    fn tag(&mut self, b: &Bubble, c: Circle, room: Bounds<Pixels>) {
        let text = self.ink.caption;
        let name = self.line(short(&b.name), Words::Name, text, 1.);
        let value = self.line(b.size.clone(), Words::Size, text, 1.);
        let (pad, gap) = (px(9. * self.scale), px(8. * self.scale));
        let high = px(text * 1.3) + pad;
        let wide = pad * 2. + name.width + gap + value.width;
        let under = self.origin.y + px(c.y + c.r) + pad * 0.7;
        let y = if under + high > room.bottom() {
            self.origin.y + px(c.y - c.r) - pad * 0.7 - high
        } else {
            under
        };
        let left = self.origin.x + px(c.x) - wide / 2.;
        let x = left.min(room.right() - wide).max(room.left());
        let tag = Bounds::new(point(x, y), size(wide, high));
        self.window.paint_quad(
            fill(tag, self.ink.surface)
                .corner_radii(px(6. * self.scale))
                .border_widths(px(1.))
                .border_color(self.ink.edge),
        );
        let y = y + pad / 2.;
        self.write(&name, point(x + pad, y), text);
        self.write(&value, point(x + pad + name.width + gap, y), text);
    }

    fn stage(&mut self, stage: &Stage, show: &Show, room: Bounds<Pixels>, now: Instant) {
        let Some(scene) = &stage.scene else { return };
        let circles = stage.circles(now);
        let moving = stage.moving(now);
        match &stage.motion {
            Motion::Zoom {
                outer,
                inner,
                link,
                from,
                to,
                since,
            } if moving => {
                let k = from + (to - from) * eased(*since, now, ZOOM);
                let frame = scene.placed.frame;
                let open = grown(*link, frame, k);
                self.folder(outer.placed.frame.carried(*link, open), 1. - k);
                for ((b, rest), label) in outer.items.iter().zip(&outer.placed.circles).zip(&outer.labels) {
                    let c = rest.carried(*link, open);
                    let alpha = if rest == link { 1. - k } else { 1. - ramp(k, 0., 0.75) };
                    self.bubble(b, None, c, false, alpha);
                    self.label(b, label, c, 1. - ramp(k, 0., 0.35));
                }
                self.folder(open, k);
                let circles: Vec<Circle> = inner.placed.circles.iter().map(|c| c.carried(frame, open)).collect();
                self.scene(inner, &circles, show, ramp(k, 0.15, 1.));
                return;
            }
            Motion::Shift { gone, since, over, .. } if moving => {
                let k = eased(*since, now, *over);
                self.folder(scene.placed.frame, 1.);
                for (b, c) in gone {
                    self.bubble(
                        b,
                        None,
                        Circle {
                            r: c.r * (1. - k),
                            ..*c
                        },
                        false,
                        1. - k,
                    );
                }
            }
            _ => self.folder(scene.placed.frame, 1.),
        }
        self.scene(scene, &circles, show, 1.);
        // two tags on top of each other could not be read, and the pointer is where one looks
        let tagged = show.pointed.or(show.selected);
        if let Some(i) = scene.items.iter().position(|b| Some(b.key) == tagged)
            && !scene.labels[i].whole
            && (show.pointed.is_some() || scene.labels[i].lines.is_empty())
        {
            self.tag(&scene.items[i], circles[i], room);
        }
    }

    fn scene(&mut self, scene: &Scene, circles: &[Circle], show: &Show, alpha: f32) {
        for ((b, c), label) in scene.items.iter().zip(circles).zip(&scene.labels) {
            self.bubble(b, Some(label), *c, show.pointed == Some(b.key), alpha);
            let ticked = show.ticked.contains(&b.key);
            if ticked || show.selected == Some(b.key) {
                self.ring(*c, alpha);
            }
            if ticked && c.r > 12. {
                self.check(*c, alpha);
            }
        }
        for (((b, c), rest), label) in scene
            .items
            .iter()
            .zip(circles)
            .zip(&scene.placed.circles)
            .zip(&scene.labels)
        {
            // words keep their size, so they wait until the bubble has nearly all of its own
            let ready = ramp(c.r / rest.r.max(1.), 0.7, 0.95);
            self.label(b, label, *c, alpha * ready);
        }
    }
}

/// The middle of a long name says least.
fn short(name: &SharedString) -> SharedString {
    const MOST: usize = 48;
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= MOST {
        return name.clone();
    }
    let (head, tail) = (&chars[..MOST - 17], &chars[chars.len() - 16..]);
    head.iter().chain(&['…']).chain(tail).collect::<String>().into()
}

fn paint(stage: &RefCell<Stage>, show: &Show, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let now = Instant::now();
    let scale = window.rem_size() / px(16.);
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    if w < 24. || h < 24. {
        return;
    }
    let ink = Ink::of(cx);
    let mut font = ink.font.clone();
    font.weight = ink.medium;
    {
        let window = RefCell::new(&mut *window);
        let wide = |text: &str, size: f32| {
            let line = shape(
                &mut window.borrow_mut(),
                &font,
                text.to_owned().into(),
                px(size),
                ink.text,
            );
            f32::from(line.width)
        };
        let label = |b: &Bubble, r: f32| label(&b.name, &b.size, !b.icon.is_empty(), r, scale, theme(cx), wide);
        stage.borrow_mut().show(show, (w, h, scale), now, label);
    }
    let stage = stage.borrow();
    if stage.moving(now) {
        window.request_animation_frame();
    }
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        let origin = bounds.origin;
        Painter {
            ink,
            origin,
            scale,
            window,
            cx,
        }
        .stage(&stage, show, bounds, now);
    });
}

#[cfg(debug_assertions)]
mod dev {
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    thread_local! {
        static STATS: RefCell<Option<(Instant, u32, Duration, Duration)>> =
            RefCell::new(std::env::var_os("SYSMAN_DEV_FRAMES").map(|_| (Instant::now(), 0, Duration::ZERO, Duration::ZERO)));
    }

    pub fn painted(took: Duration) {
        STATS.with_borrow_mut(|stats| {
            let Some((since, frames, total, most)) = stats else {
                return;
            };
            (*frames, *total, *most) = (*frames + 1, *total + took, took.max(*most));
            if since.elapsed() >= Duration::from_secs(5) {
                eprintln!(
                    "SYSMAN_DEV_FRAMES bubbles: {frames} in {:.1} s, {:.0?} each, {most:.0?} at most",
                    since.elapsed().as_secs_f64(),
                    *total / *frames
                );
                *stats = Some((Instant::now(), 0, Duration::ZERO, Duration::ZERO));
            }
        });
    }

    pub fn placed(count: usize, took: Duration) {
        if std::env::var_os("SYSMAN_DEV_FRAMES").is_some() {
            eprintln!("SYSMAN_DEV_FRAMES bubbles: {count} placed in {took:.0?}");
        }
    }
}
