use gpui::{
    AnyElement, App, Div, Entity, InteractiveElement, IntoElement, ParentElement, Pixels, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::sidebar::Sidebar;

/// The least a main column keeps beside the panels, at the default text size.
pub const MAIN: f32 = 420.;
/// A window narrower than this has a panel that can lie under the list there, at the default text size.
const UNDER: f32 = 1000.;
/// A window narrower than this has no room for a name beside a text, at the default text size.
const BESIDE: f32 = 640.;
const SHORT: f32 = 40.;
const CARD: f32 = 130.;
const CARD_GAP: f32 = 10.;

/// Whether what stands side by side elsewhere goes one under the other.
pub fn stacked(window: &Window) -> bool {
    stacked_in(window.viewport_size().width, window)
}

/// [`stacked`] for a column beside a side pane, of which [`place`] tells the width.
pub fn stacked_in(room: Pixels, window: &Window) -> bool {
    room < rem_px(BESIDE).to_pixels(window.rem_size())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pane {
    pub width: f32,
    pub min: f32,
    /// What it takes when folded.
    pub folded: f32,
    pub open: bool,
    /// Shown for a selection, so it lies over the main column where others would fold.
    pub on_demand: bool,
    pub under: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Place {
    Beside(f32),
    Folded,
    Over(f32),
    Under,
}

impl Place {
    fn room(self, pane: Pane) -> f32 {
        match self {
            Self::Beside(width) => width,
            Self::Folded => pane.folded,
            Self::Over(_) | Self::Under => 0.,
        }
    }
}

/// Where both panels go: the right one shrinks, then the left one folds, then the right one leaves the row.
pub fn fit(window: f32, scale: f32, left: Option<Pane>, right: Option<Pane>) -> (Place, Place) {
    let main = MAIN * scale;
    let strip = left.map_or(0., |l| l.folded);
    let wide = left.map_or(0., |l| if l.open { l.width } else { l.folded });
    let holds = |taken: f32| window - taken >= main;
    let alone = |taken: f32| match left {
        Some(l) if l.open && holds(l.min + taken) => Place::Beside(wide.min(window - taken - main)),
        _ => Place::Folded,
    };
    let Some(r) = right else {
        return (alone(0.), Place::Folded);
    };
    if !r.open {
        return (alone(r.folded), Place::Folded);
    }
    if r.under && window < UNDER * scale {
        return (alone(0.), Place::Under);
    }
    let shrunk = |taken: f32| Place::Beside(r.width.min(window - taken - main));
    if holds(wide + r.min) {
        let beside = left.is_some_and(|l| l.open).then_some(Place::Beside(wide));
        (beside.unwrap_or(Place::Folded), shrunk(wide))
    } else if holds(strip + r.min) {
        (Place::Folded, shrunk(strip))
    } else if r.on_demand {
        (Place::Folded, Place::Over(r.width.min(window - strip).max(0.)))
    } else {
        (Place::Folded, Place::Folded)
    }
}

/// Fits the panels of a screen into the window, before they are drawn; the width left for the main column.
pub fn place(left: Option<&Entity<Sidebar>>, right: Option<&Entity<Sidebar>>, window: &Window, cx: &mut App) -> Pixels {
    let whole = f32::from(window.viewport_size().width);
    let scale = window.rem_size() / px(16.);
    for side in [left, right].into_iter().flatten() {
        side.update(cx, |s, _| s.scale_to(scale));
    }
    let pane = |s: Option<&Entity<Sidebar>>, cx: &App| s.map(|s| s.read(cx).pane());
    let (l, r) = (pane(left, cx), pane(right, cx));
    let places = fit(whole, scale, l, r);
    let spare = whole - MAIN * scale;
    let taken = |place: Place, pane: Option<Pane>| pane.map_or(0., |p| place.room(p));
    let least = r.map_or(0., |r| match places.1 {
        Place::Beside(_) => r.min,
        place => place.room(r),
    });
    if let Some(left) = left {
        left.update(cx, |s, _| s.put(places.0, spare - least, whole));
    }
    if let Some(right) = right {
        right.update(cx, |s, _| s.put(places.1, spare - taken(places.0, l), whole));
    }
    if let (Some(left), Some(right)) = (left, right) {
        let (l, r) = (left.read(cx).lifted(), right.read(cx).lifted());
        if let (Some(l), Some(r)) = (l, r) {
            let older = if l < r { left } else { right };
            older.update(cx, |s, _| s.lower());
        }
    }
    let beside = [left, right].into_iter().flatten().map(|s| s.read(cx).width());
    (window.viewport_size().width - beside.fold(px(0.), |a, b| a + b)).max(px(0.))
}

fn rail_fits(window: &Window, cx: &App) -> bool {
    let t = theme(cx);
    let rail = f32::from(t.rail_width + t.gap + t.page_padding);
    f32::from(window.viewport_size().width) >= rail + MAIN * (window.rem_size() / px(16.))
}

/// A page with a rail beside its main column, or after it in one scroll where both do not fit.
pub fn railed(main: Stateful<Div>, rail: Stateful<Div>, window: &Window, cx: &App) -> AnyElement {
    let t = theme(cx);
    if !rail_fits(window, cx) {
        return div()
            .id("page")
            .size_full()
            .overflow_y_scroll()
            .child(main.pr(t.page_padding))
            .child(rail.pl(t.page_padding - t.gap))
            .into_any_element();
    }
    div()
        .size_full()
        .flex()
        .flex_row()
        .child(main.flex_1().min_w_0().h_full().overflow_y_scroll())
        .child(t.rail(rail.flex_shrink_0()).h_full().overflow_y_scroll())
        .into_any_element()
}

/// The width of the main column's content in a [`railed`] page.
pub fn page_room(window: &Window, cx: &App) -> Pixels {
    let t = theme(cx);
    let rail = if rail_fits(window, cx) {
        t.rail_width + t.gap
    } else {
        px(0.)
    };
    window.viewport_size().width - rail - t.page_padding * 2.
}

/// Cards in one row, else three to a row, else two. Four and seven never leave one alone in a last row of three.
fn columns(count: usize, room: f32) -> usize {
    let fits = |n: &usize| room >= *n as f32 * (CARD + CARD_GAP) - CARD_GAP;
    let three = match count {
        4 => 2,
        7 => 4,
        _ => 3,
    };
    [count, three]
        .into_iter()
        .find(fits)
        .unwrap_or(2)
        .clamp(1, count.max(1))
}

/// Whether so many cards go in one row.
pub fn one_row(count: usize, room: Pixels, window: &Window) -> bool {
    columns(count, room / window.rem_size() * 16.) == count
}

/// The grid for so many cards, which the caller adds.
pub fn cards(count: usize, room: Pixels, window: &Window) -> Div {
    let columns = columns(count, room / window.rem_size() * 16.);
    div().grid().grid_cols(columns as u16).gap(rem_px(CARD_GAP))
}

/// A window with no height for more than a list and what names it.
pub fn short(window: &Window) -> bool {
    window.viewport_size().height < window.rem_size() * SHORT
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext, TestAppContext, VisualTestContext, size};

    use super::*;
    use crate::ui::widgets::sidebar::{Side, Widths};

    const STRIP: f32 = 14.;

    fn left(width: f32) -> Pane {
        Pane {
            width,
            min: 220.,
            folded: STRIP,
            open: true,
            on_demand: false,
            under: false,
        }
    }

    fn details(width: f32) -> Pane {
        Pane {
            min: 280.,
            folded: 0.,
            on_demand: true,
            ..left(width)
        }
    }

    fn main(window: f32, l: Pane, r: Pane) -> f32 {
        let (a, b) = fit(window, 1., Some(l), Some(r));
        window - a.room(l) - b.room(r)
    }

    #[test]
    fn with_room_for_all_both_keep_the_widths_they_were_given() {
        let at = fit(1280., 1., Some(left(324.)), Some(details(480.)));
        assert_eq!(at, (Place::Beside(324.), Place::Beside(480.)));
    }

    #[test]
    fn the_details_shrink_before_the_left_panel_folds_and_only_then_leave_the_row() {
        // filters are worth more folded away than the details of what was just clicked
        let at = |window| fit(window, 1., Some(left(324.)), Some(details(480.)));
        assert_eq!(at(1100.), (Place::Beside(324.), Place::Beside(356.)));
        assert_eq!(at(1024.), (Place::Beside(324.), Place::Beside(280.)));
        assert_eq!(at(1023.), (Place::Folded, Place::Beside(480.)));
        assert_eq!(at(860.), (Place::Folded, Place::Beside(426.)));
        assert_eq!(at(714.), (Place::Folded, Place::Beside(280.)));
        assert_eq!(at(713.), (Place::Folded, Place::Over(480.)));
    }

    #[test]
    fn the_main_column_keeps_its_least_width_as_long_as_the_window_has_it() {
        for window in (434..1600).map(|w| w as f32) {
            for (l, r) in [(220., 280.), (324., 480.), (420., 640.)] {
                let least = main(window, left(l), details(r));
                assert!(least >= MAIN, "{least} px left at {window} with {l} and {r}");
            }
        }
    }

    #[test]
    fn a_left_panel_with_no_details_beside_it_shrinks_before_it_folds() {
        // the list of groups is the page: gone for the lack of a few pixels, nothing would be left to choose from
        let at = |window| fit(window, 1., Some(left(460.)), None).0;
        assert_eq!(
            (at(880.), at(860.), at(640.)),
            (Place::Beside(460.), Place::Beside(440.), Place::Beside(220.))
        );
        assert_eq!(at(639.), Place::Folded);
        let closed = Pane {
            open: false,
            ..details(480.)
        };
        assert_eq!(fit(860., 1., Some(left(460.)), Some(closed)).0, Place::Beside(440.));
    }

    #[test]
    fn larger_text_needs_a_wider_main_column() {
        let at = |scale| fit(1030., scale, Some(left(324.)), Some(details(280.))).0;
        assert_eq!((at(1.), at(1.15)), (Place::Beside(324.), Place::Folded));
    }

    #[test]
    fn a_panel_that_is_always_there_folds_where_one_for_a_selection_lies_over() {
        // over the charts for good, it would hide what it explains
        let always = Pane {
            folded: STRIP,
            on_demand: false,
            ..details(480.)
        };
        assert_eq!(fit(700., 1., Some(left(324.)), Some(always)).1, Place::Folded);
    }

    #[test]
    fn details_under_the_list_take_nothing_from_its_width() {
        let logs = Pane {
            under: true,
            ..details(520.)
        };
        let at = |window| fit(window, 1., Some(left(320.)), Some(logs));
        assert_eq!(at(999.), (Place::Beside(320.), Place::Under));
        assert_eq!(at(1200.).1, Place::Beside(460.));
        assert_eq!(at(700.), (Place::Beside(280.), Place::Under));
        assert_eq!(at(639.), (Place::Folded, Place::Under));
    }

    #[test]
    fn a_window_with_no_room_at_all_is_no_crash() {
        for window in [0., 1., 14., 200., 433.] {
            for r in [
                details(640.),
                Pane {
                    on_demand: false,
                    ..details(640.)
                },
            ] {
                let (_, right) = fit(window, 1.15, Some(left(420.)), Some(r));
                assert!(
                    !matches!(right, Place::Beside(_) | Place::Over(f32::NEG_INFINITY..0.)),
                    "{right:?}"
                );
            }
            fit(window, 1., None, None);
        }
        for count in 0..8 {
            assert!(columns(count, 0.) >= 1 && columns(count, -40.) >= 1);
        }
    }

    #[test]
    fn cards_stay_wide_enough_for_their_values_and_none_stands_alone() {
        assert_eq!(columns(6, 830.), 6);
        assert_eq!(columns(6, 604.), 3);
        assert_eq!(columns(6, 380.), 2);
        assert_eq!(columns(4, 504.), 2, "three and one would look like a mistake");
        assert_eq!((columns(7, 876.), columns(7, 380.)), (4, 2));
        assert_eq!(columns(1, 300.), 1);
    }

    fn open_in(cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::ui::theme::install(Default::default(), Default::default(), cx);
        });
        cx.add_empty_window()
    }

    #[gpui::test]
    fn a_panel_folded_for_lack_of_room_returns_by_itself_and_one_the_user_folded_does_not(cx: &mut TestAppContext) {
        let cx = open_in(cx);
        let widths = Widths::new(324., 220., 420.);
        let l = cx.new(|_| Sidebar::new("test.left", Side::Left, widths));
        let r = cx.new(|_| Sidebar::new("test.right", Side::Right, Widths::new(480., 260., 480.)));
        let at = |width: f32, cx: &mut VisualTestContext| {
            cx.simulate_resize(size(px(width), px(520.)));
            cx.update(|window, cx| {
                place(Some(&l), Some(&r), window, cx);
                (l.read(cx).open(), l.read(cx).pane().width, r.read(cx).pane().width)
            })
        };
        assert_eq!(at(1280., cx), (true, 324., 480.));
        assert_eq!(
            at(860., cx),
            (false, 324., 480.),
            "what is stored is not what fits today"
        );
        assert_eq!(at(1280., cx), (true, 324., 480.));
        l.update(cx, |s, cx| s.set_collapsed(true, cx));
        assert!(!at(860., cx).0);
        assert!(!at(1280., cx).0, "room is no reason to undo what the user did");
    }

    #[gpui::test]
    fn panels_grow_with_the_text_and_shrink_back_to_what_was_chosen(cx: &mut TestAppContext) {
        let cx = open_in(cx);
        let l = cx.new(|_| Sidebar::new("test.left", Side::Left, Widths::new(200., 180., 420.)));
        cx.simulate_resize(size(px(1900.), px(900.)));
        let mut at = |rem: f32| {
            cx.update(|window, cx| {
                window.set_rem_size(px(rem));
                place(Some(&l), None, window, cx);
                l.read(cx).width()
            })
        };
        assert_eq!(at(16.), px(200.));
        assert_eq!(at(20.), px(250.), "its words are a quarter longer");
        assert_eq!(at(16.), px(200.));
    }

    #[gpui::test]
    fn a_folded_panel_can_be_asked_for_and_then_takes_nothing_from_the_main_column(cx: &mut TestAppContext) {
        // the filters are in it: without this they would be out of reach in a small window
        let cx = open_in(cx);
        let l = cx.new(|_| Sidebar::new("test.left", Side::Left, Widths::new(324., 220., 420.)));
        let r = cx.new(|_| Sidebar::new("test.right", Side::Right, Widths::new(480., 260., 480.)));
        cx.simulate_resize(size(px(640.), px(520.)));
        let room = |cx: &mut VisualTestContext| cx.update(|window, cx| place(Some(&l), Some(&r), window, cx));
        let before = room(cx);
        l.update(cx, |s, cx| s.toggle(cx));
        assert_eq!(room(cx), before);
        assert!(l.read_with(cx, |s, _| s.open()));
        r.update(cx, |s, cx| s.toggle(cx));
        room(cx);
        let open = |s: &Entity<Sidebar>, cx: &VisualTestContext| s.read_with(cx, |s, _| s.open());
        assert_eq!(
            (open(&l, cx), open(&r, cx)),
            (false, true),
            "two would lie over each other"
        );
        r.update(cx, |s, cx| s.toggle(cx));
        assert!(!open(&r, cx));
        assert!(
            !r.read_with(cx, |s, _| s.collapsed()),
            "hidden here, it still returns when there is room"
        );
    }
}
