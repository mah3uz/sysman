use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, Context, CursorStyle, Entity, EntityId, EventEmitter, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Pixels, Render, Role, SharedString, StatefulInteractiveElement, Styled, Window, canvas,
    deferred, div, prelude::FluentBuilder, px, relative,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;
use serde::{Deserialize, Serialize};

use crate::data::prefs::{Prefs, prefs};
use crate::ui::shell::paused;
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::layout::{Pane, Place};

const ANIMATION: Duration = Duration::from_millis(150);
/// What a collapsed sidebar leaves behind: a strip that brings it back.
const STRIP: f32 = 14.;
const SASH: f32 = 6.;
const GUTTER: f32 = 22.;
const OUTSIDE: f32 = 14.;
const UNDER_SHARE: f32 = 0.45;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Widths {
    pub default: f32,
    pub min: f32,
    pub max: f32,
}

impl Widths {
    pub const fn new(default: f32, min: f32, max: f32) -> Self {
        Self { default, min, max }
    }

    fn clamp(self, width: f32) -> f32 {
        if width.is_finite() {
            width.clamp(self.min, self.max)
        } else {
            self.default
        }
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Stored {
    width: f32,
    collapsed: bool,
}

/// Emitted when a sidebar collapses or expands, not while it is dragged.
pub struct Toggled;

/// A side panel's width and collapsed state, persisted under its key.
pub struct Sidebar {
    key: &'static str,
    side: Side,
    widths: Widths,
    /// As it is at the default text size, and kept so.
    width: f32,
    scale: f32,
    collapsed: bool,
    /// The width shown when the running collapse or expand began.
    from: Option<(f32, Instant)>,
    dragging: bool,
    /// Collapses to nothing rather than to a strip, as the caller shows it only when it has content.
    on_demand: bool,
    /// Lies under the list in a narrow window rather than beside it.
    under: bool,
    /// Where the window has room for it, once it was placed.
    place: Option<Place>,
    /// The width it is laid out at: the stored one, or less in a narrow window.
    laid: f32,
    /// The widest a drag may make it without another part giving way.
    limit: f32,
    /// Since when it lies over the main column because it was asked for where it has no room.
    lifted: Option<Instant>,
}

impl EventEmitter<Toggled> for Sidebar {}

impl Sidebar {
    /// `key` names it in the preferences, as `<screen>.<side>`.
    pub fn new(key: &'static str, side: Side, widths: Widths) -> Self {
        #[allow(unused_mut)]
        let mut this = Self::load(key, side, widths, &prefs().lock().unwrap_or_else(|e| e.into_inner()));
        #[cfg(debug_assertions)]
        if std::env::var("SYSMAN_DEV_COLLAPSE").is_ok_and(|keys| keys.split(',').any(|k| k == key)) {
            this.collapsed = true;
        }
        this
    }

    /// Starts hidden and leaves no strip; the caller shows it, so only its width is restored.
    pub fn on_demand(key: &'static str, side: Side, widths: Widths) -> Self {
        Self {
            collapsed: true,
            on_demand: true,
            ..Self::new(key, side, widths)
        }
    }

    /// Collapsed until the user opened it for the first time.
    pub fn closed_at_first(key: &'static str, side: Side, widths: Widths) -> Self {
        let this = Self::new(key, side, widths);
        this.unless_known(&prefs().lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn unless_known(mut self, prefs: &Prefs) -> Self {
        self.collapsed |= prefs.get::<Stored>(self.key).is_none();
        self
    }

    pub fn or_under(mut self) -> Self {
        self.under = true;
        self
    }

    fn load(key: &'static str, side: Side, widths: Widths, prefs: &Prefs) -> Self {
        let stored = prefs.get::<Stored>(key);
        let width = stored.as_ref().map_or(widths.default, |s| widths.clamp(s.width));
        Self {
            key,
            side,
            widths,
            width,
            collapsed: stored.is_some_and(|s| s.collapsed),
            from: None,
            dragging: false,
            on_demand: false,
            under: false,
            place: None,
            scale: 1.,
            laid: width,
            limit: f32::INFINITY,
            lifted: None,
        }
    }

    fn save(&self, prefs: &mut Prefs) {
        prefs.set(
            self.key,
            &Stored {
                width: self.width,
                collapsed: self.collapsed,
            },
        );
    }

    fn persist(&self) {
        self.save(&mut prefs().lock().unwrap_or_else(|e| e.into_inner()));
    }

    pub fn collapsed(&self) -> bool {
        self.collapsed
    }

    pub fn set_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        if collapsed == self.collapsed {
            return;
        }
        self.from = Some((self.shown(Instant::now()), Instant::now()));
        self.collapsed = collapsed;
        // an on-demand panel always starts hidden, so its shown state is not worth a write per selection
        if !self.on_demand {
            self.persist();
        }
        cx.emit(Toggled);
        cx.notify();
    }

    /// Whether it is on screen, which it may not be for lack of room.
    pub fn open(&self) -> bool {
        !self.collapsed && (self.place != Some(Place::Folded) || self.lifted.is_some())
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.open() { self.hide(cx) } else { self.show(cx) }
    }

    /// Asked for where there is no room, it lies over the main column until it is hidden.
    fn show(&mut self, cx: &mut Context<Self>) {
        self.lift(true, cx);
        self.set_collapsed(false, cx);
    }

    fn hide(&mut self, cx: &mut Context<Self>) {
        if self.lifted.is_some() {
            self.lift(false, cx);
        } else {
            self.set_collapsed(true, cx);
        }
    }

    fn lift(&mut self, up: bool, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.from = Some((self.shown(now), now));
        self.lifted = up.then_some(now);
        cx.emit(Toggled);
        cx.notify();
    }

    pub fn lifted(&self) -> Option<Instant> {
        self.lifted
    }

    pub fn lower(&mut self) {
        self.lifted = None;
    }

    pub fn is_under(&self) -> bool {
        !self.collapsed && self.place == Some(Place::Under)
    }

    pub fn scale_to(&mut self, scale: f32) {
        self.scale = scale;
    }

    pub fn pane(&self) -> Pane {
        Pane {
            width: self.width * self.scale,
            min: self.widths.min * self.scale,
            folded: self.folded(),
            open: !self.collapsed,
            on_demand: self.on_demand,
            under: self.under,
        }
    }

    pub fn put(&mut self, place: Place, limit: f32, window: f32) {
        if self.collapsed {
            return;
        }
        let now = Instant::now();
        let before = self.shown(now);
        let was = self.place.replace(place);
        match place {
            Place::Beside(width) | Place::Over(width) => {
                (self.laid, self.lifted) = (width, None);
                self.limit = if matches!(place, Place::Over(_)) { window } else { limit };
            }
            Place::Folded => {
                self.laid = (self.width * self.scale).min(window - STRIP).max(0.);
                self.limit = window - STRIP;
            }
            Place::Under => {}
        }
        let folds = |p: Place| p == Place::Folded;
        if self.lifted.is_none() && was.is_some_and(|was| folds(was) != folds(place)) {
            self.from = Some((before, now));
        }
    }

    /// The width of what is in it, also while it opens or closes.
    pub fn laid(&self) -> Pixels {
        px(self.laid)
    }

    /// The room it takes in the layout now, mid-animation included.
    pub fn width(&self) -> Pixels {
        px(match self.place {
            Some(Place::Over(_) | Place::Under) => 0.,
            Some(Place::Folded) if self.lifted.is_some() => self.folded(),
            _ => self.shown(Instant::now()),
        })
    }

    fn folded(&self) -> f32 {
        if self.on_demand { 0. } else { STRIP }
    }

    fn target(&self) -> f32 {
        if self.open() { self.laid } else { self.folded() }
    }

    fn shown(&self, now: Instant) -> f32 {
        let target = self.target();
        match self.from {
            Some((from, start)) => {
                let t = (now.saturating_duration_since(start).as_secs_f32() / ANIMATION.as_secs_f32()).min(1.);
                from + (target - from) * ease_out(t)
            }
            None => target,
        }
    }

    fn animating(&self, now: Instant) -> bool {
        self.from
            .is_some_and(|(_, start)| now.saturating_duration_since(start) < ANIMATION)
    }

    fn resize(&mut self, width: f32, cx: &mut Context<Self>) {
        let width = self.widths.clamp(width.min(self.limit) / self.scale);
        if width != self.width {
            (self.width, self.laid) = (width, width * self.scale);
            self.from = None;
            cx.notify();
        }
    }
}

fn ease_out(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}

/// The value a resize drag carries; the sidebar it belongs to.
struct Resize(EntityId);

struct DragGhost;

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// The sidebar at its current width. `content` fills it and is laid out at the full width,
/// so a collapse or expand only clips it; it may be `None` while [`showing`] is false.
pub fn sidebar(state: &Entity<Sidebar>, content: Option<AnyElement>, window: &mut Window, cx: &App) -> AnyElement {
    let t = theme(cx);
    let s = state.read(cx);
    let now = Instant::now();
    let animating = s.animating(now);
    if animating && !paused(cx) {
        window.request_animation_frame();
    }
    let (key, side) = (s.key, s.side);
    if s.is_under() {
        return div()
            .id(key)
            .w_full()
            .h(relative(UNDER_SHARE))
            .flex_shrink_0()
            .overflow_hidden()
            .children(content)
            .into_any_element();
    }
    if !s.open() && !animating {
        if s.on_demand {
            return div().into_any_element();
        }
        return strip(state, key, side, t);
    }
    let id = state.entity_id();
    let width = s.laid;
    let over = matches!(s.place, Some(Place::Over(_))) || s.lifted.is_some();
    let resizing = state.downgrade();
    let frame = div()
        .id(key)
        .relative()
        .flex_shrink_0()
        .h_full()
        .w(px(s.shown(now)))
        .on_drag_move::<Resize>(move |e, _, cx| {
            if e.drag(cx).0 != id {
                return;
            }
            let x = e.event.position.x;
            let w = match side {
                Side::Left => x - e.bounds.left(),
                Side::Right => e.bounds.right() - x,
            };
            resizing.update(cx, |s, cx| s.resize(f32::from(w), cx)).ok();
        })
        .child(
            div()
                .size_full()
                .overflow_hidden()
                .flex()
                .flex_row()
                .when(side == Side::Right, |d| d.justify_end())
                .child(div().flex_shrink_0().w(px(width)).h_full().children(content)),
        )
        // the sash's own cursor is lost as soon as the pointer outruns it
        .when(s.dragging, |d| {
            d.child(
                canvas(
                    |_, _, _| {},
                    |_, _, window, _| window.set_window_cursor_style(CursorStyle::ResizeLeftRight),
                )
                .absolute(),
            )
        });
    let frame = frame.when(s.open(), |d| d.child(gutter(state, key, side, over, t)));
    if !over {
        return frame.into_any_element();
    }
    let lifted = frame
        .absolute()
        .top_0()
        .bottom_0()
        .map(|d| match side {
            Side::Left => d.left_0(),
            Side::Right => d.right_0(),
        })
        .bg(t.window)
        .shadow_lg()
        .occlude();
    div()
        .relative()
        .flex_shrink_0()
        .h_full()
        .w(s.width())
        .child(deferred(lifted))
        .into_any_element()
}

/// Whether the content is on screen, so a caller can skip building it while collapsed.
pub fn showing(state: &Entity<Sidebar>, cx: &App) -> bool {
    let s = state.read(cx);
    s.open() || s.animating(Instant::now())
}

/// The inner edge: a resize handle, and a hide button that shows on hover.
fn gutter(state: &Entity<Sidebar>, key: &'static str, side: Side, over: bool, t: &Theme) -> impl IntoElement + use<> {
    let (start, release, release_out, toggle) = (
        state.downgrade(),
        state.downgrade(),
        state.downgrade(),
        state.downgrade(),
    );
    let id = state.entity_id();
    let end_drag = |s: &mut Sidebar, cx: &mut Context<Sidebar>| {
        if std::mem::take(&mut s.dragging) {
            s.persist();
            cx.notify();
        }
    };
    let sash = div()
        .id("sidebar-sash")
        .absolute()
        .top_0()
        .bottom_0()
        .w(px(SASH))
        .map(|d| match side {
            Side::Left => d.right_0(),
            Side::Right => d.left_0(),
        })
        .cursor_col_resize()
        .hover(|d| d.bg(t.hairline))
        .on_drag(Resize(id), move |_, _, _, cx| {
            start
                .update(cx, |s, cx| {
                    s.dragging = true;
                    cx.notify();
                })
                .ok();
            cx.new(|_| DragGhost)
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            release.update(cx, end_drag).ok();
        })
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            release_out.update(cx, end_drag).ok();
        });
    let toggle = div()
        .id("sidebar-hide")
        .role(Role::Button)
        .aria_label("Hide sidebar")
        .tab_index(0)
        .focus_visible(|d| d.opacity(1.).border_color(t.blue))
        .w(rem_px(12.))
        .h(rem_px(36.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(rem_px(6.))
        .bg(if over { t.window.blend(t.control) } else { t.control })
        .border_1()
        .border_color(t.control_border)
        .text_color(t.text_secondary)
        .opacity(if over { 1. } else { 0. })
        // always seen there, so it stands outside the edge and not on the words
        .when(over, |d| match side {
            Side::Left => d.ml(rem_px(OUTSIDE)).occlude(),
            Side::Right => d.mr(rem_px(OUTSIDE)).occlude(),
        })
        .group_hover(SharedString::from(key), |d| d.opacity(1.))
        .hover(|d| d.text_color(t.text))
        .cursor_pointer()
        .child(
            Icon::new(match side {
                Side::Left => IconName::ChevronLeft,
                Side::Right => IconName::ChevronRight,
            })
            .xsmall(),
        )
        .tooltip(|window, cx| Tooltip::new("Hide sidebar").build(window, cx))
        .on_click(move |_, _, cx| {
            toggle.update(cx, |s, cx| s.hide(cx)).ok();
        });
    // Half the sash overhangs the edge, so it is as easy to grab from either side.
    let overhang = px(-SASH / 2.);
    div()
        .group(key)
        .absolute()
        .top_0()
        .bottom_0()
        .w(px(GUTTER))
        .map(|d| match side {
            Side::Left => d.right(overhang).items_start().pl(rem_px(2.)),
            Side::Right => d.left(overhang).items_end().pr(rem_px(2.)),
        })
        .flex()
        .flex_col()
        .justify_center()
        .child(toggle)
        .child(sash)
}

fn strip(state: &Entity<Sidebar>, key: &'static str, side: Side, t: &Theme) -> AnyElement {
    let expand = state.downgrade();
    let mut d = div()
        .id(key)
        .role(Role::Button)
        .aria_label("Show sidebar")
        .tab_index(0)
        .focus_visible(|d| d.border_1().border_color(t.blue))
        .flex_shrink_0()
        .h_full()
        .w(px(STRIP))
        .flex()
        .flex_col()
        .items_center()
        .pt(rem_px(12.))
        .bg(t.panel.opacity(0.5))
        .text_color(t.text_tertiary)
        .hover(|d| d.bg(t.card_hover).text_color(t.text))
        .cursor_pointer()
        .border_color(t.hairline)
        .child(
            Icon::new(match side {
                Side::Left => IconName::ChevronRight,
                Side::Right => IconName::ChevronLeft,
            })
            .xsmall(),
        )
        .tooltip(|window, cx| Tooltip::new("Show sidebar").build(window, cx))
        .on_click(move |_, _, cx| {
            expand.update(cx, |s, cx| s.show(cx)).ok();
        });
    let edges = &mut d.style().border_widths;
    let hairline = Some(t.hairline_width.into());
    match side {
        Side::Left => edges.right = hairline,
        Side::Right => edges.left = hairline,
    }
    d.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: Widths = Widths::new(280., 220., 420.);

    #[test]
    fn a_width_stays_between_its_bounds() {
        // a drag past either end, or a hand-edited file, must not hide the panel or swallow the screen
        assert_eq!(W.clamp(100.), 220.);
        assert_eq!(W.clamp(9000.), 420.);
        assert_eq!(W.clamp(300.), 300.);
        assert_eq!(W.clamp(f32::NAN), 280.);
        assert_eq!(W.clamp(f32::INFINITY), 280.);
    }

    #[test]
    fn width_and_collapsed_state_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.toml");
        let mut prefs = Prefs::load(path.clone());
        let mut left = Sidebar::load("explorer.left", Side::Left, W, &prefs);
        assert_eq!(
            (left.width, left.collapsed),
            (280., false),
            "an unknown key starts at the default"
        );
        left.width = 350.;
        left.collapsed = true;
        left.save(&mut prefs);

        let prefs = Prefs::load(path);
        let left = Sidebar::load("explorer.left", Side::Left, W, &prefs);
        assert_eq!((left.width, left.collapsed), (350., true));
        let right = Sidebar::load("explorer.right", Side::Right, W, &prefs);
        assert_eq!(
            (right.width, right.collapsed),
            (280., false),
            "each side keeps its own state"
        );
    }

    #[test]
    fn one_that_starts_closed_stays_open_once_the_user_opened_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut prefs = Prefs::load(dir.path().join("ui.toml"));
        let small = |prefs: &Prefs| Sidebar::load("ask.small.left", Side::Left, W, prefs).unless_known(prefs);
        Sidebar::load("ask.left", Side::Left, W, &prefs).save(&mut prefs);
        let mut left = small(&prefs);
        assert!(
            left.collapsed,
            "the one of the large window is open, which says nothing of this one"
        );
        left.collapsed = false;
        left.save(&mut prefs);
        assert!(!small(&prefs).collapsed);
    }

    #[test]
    fn a_stored_width_outside_new_bounds_is_clamped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.toml");
        std::fs::write(&path, "[\"groups.left\"]\nwidth = 900.0\ncollapsed = false\n").unwrap();
        let s = Sidebar::load("groups.left", Side::Left, W, &Prefs::load(path));
        assert_eq!(s.width, 420.);
    }

    #[test]
    fn a_collapse_eases_to_the_strip_and_then_stops_asking_for_frames() {
        let mut s = Sidebar::load("t.left", Side::Left, W, &Prefs::load(Default::default()));
        let start = Instant::now();
        s.from = Some((280., start));
        s.collapsed = true;
        assert_eq!(s.shown(start), 280.);
        let early = s.shown(start + ANIMATION / 4);
        let late = s.shown(start + ANIMATION * 3 / 4);
        assert!(early < 280. && late < early && late > STRIP);
        // ease-out: most of the distance is covered in the first half
        assert!(280. - early > (280. - STRIP) / 4.);
        assert!(s.animating(start + ANIMATION / 2));
        assert!(!s.animating(start + ANIMATION));
        assert_eq!(s.shown(start + ANIMATION * 2), STRIP);
    }

    #[test]
    fn an_on_demand_sidebar_slides_all_the_way_out_and_keeps_its_width() {
        // it is hidden whenever there is nothing to show, so a strip would only waste room
        let mut s = Sidebar::load("t.right", Side::Right, W, &Prefs::load(Default::default()));
        s.on_demand = true;
        (s.width, s.laid) = (350., 350.);
        let start = Instant::now();
        s.from = Some((350., start));
        s.collapsed = true;
        assert!(s.shown(start + ANIMATION / 2) > 0.);
        assert_eq!(s.shown(start + ANIMATION), 0.);
        s.from = Some((0., start));
        s.collapsed = false;
        assert_eq!(
            s.shown(start + ANIMATION),
            350.,
            "it comes back at the width it was dragged to"
        );
    }
}
