use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Div, ElementId, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseUpEvent, ParentElement, Pixels, PlatformInput, Point, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, UniformListScrollHandle, Window, canvas, div, prelude::FluentBuilder,
    uniform_list,
};
use gpui_component::scroll::ScrollableElement;

use crate::ui::theme::sizes::{BODY, line};
use crate::ui::theme::{rem_px, theme};

pub const ROW: f32 = line(BODY) + 5.;

pub fn rows(
    id: &'static str,
    count: usize,
    scroll: &UniformListScrollHandle,
    build: impl Fn(Range<usize>, &mut Window, &mut App) -> Vec<AnyElement> + 'static,
    cx: &App,
) -> Div {
    let t = theme(cx);
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .text_size(t.body)
        .font_features(t.numbers.clone())
        .child(
            uniform_list(id, count, build)
                .track_scroll(scroll)
                .size_full()
                .pt(rem_px(2.))
                .pb(rem_px(8.)),
        )
        .vertical_scrollbar(scroll)
}

pub fn row(id: impl Into<ElementId>, selected: bool, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    div()
        .id(id)
        .role(Role::Row)
        .aria_selected(selected)
        .w_full()
        .h(rem_px(ROW))
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(10.))
        .px(rem_px(14.))
        .cursor_pointer()
        .when(selected, |d| d.bg(t.row_selected))
        .when(!selected, |d| d.hover(|d| d.bg(t.card)))
        .when(selected, |d| d.child(menu_anchor()))
}

thread_local! {
    static MENU_WANTED: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Opens the menu of the selected row, the same one a right click on it opens.
pub fn open_menu(window: &mut Window) {
    MENU_WANTED.set(Some(Instant::now()));
    window.refresh();
}

fn right_click(position: Point<Pixels>, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| {
        let button = MouseButton::Right;
        let down = MouseDownEvent {
            button,
            position,
            click_count: 1,
            ..MouseDownEvent::default()
        };
        window.dispatch_event(PlatformInput::MouseDown(down), cx);
        let up = MouseUpEvent {
            button,
            position,
            click_count: 1,
            ..MouseUpEvent::default()
        };
        window.dispatch_event(PlatformInput::MouseUp(up), cx);
    });
}

/// For a card or line with a right-click menu of its own: the menu key or Shift+F10 opens it while it has the keys.
pub fn menu_by_key(element: Stateful<Div>) -> Stateful<Div> {
    let at = Rc::new(Cell::new(None));
    let seen = at.clone();
    element
        .on_key_down(move |e, window, cx| {
            if list_key(e) == Some(ListKey::Menu)
                && let Some(position) = at.get()
            {
                cx.stop_propagation();
                right_click(position, window, cx);
            }
        })
        .child(
            canvas(move |bounds, _, _| seen.set(Some(bounds.center())), |_, _, _, _| {})
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
        )
}

/// Goes into the selected row, the only one that knows where it stands.
pub fn menu_anchor() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |bounds, (), window, cx| {
            // a row that was out of sight when asked must not open a menu later
            let asked = MENU_WANTED.take();
            if asked.is_some_and(|at| at.elapsed() < Duration::from_secs(1)) {
                right_click(bounds.center(), window, cx);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

pub fn cell(text: impl Into<SharedString>, width: f32, cx: &App) -> Div {
    div()
        .flex_shrink_0()
        .w(rem_px(width))
        .text_color(theme(cx).text_secondary)
        .child(text.into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKey {
    Step(isize),
    Open,
    Copy,
    Close,
    Menu,
}

const PAGE: isize = 20;

/// The key context of a screen that has a list, so its keys are told only there.
pub const LIST_CONTEXT: &str = "List";

pub const LIST_KEYS: [(&str, ListKey, &str); 10] = [
    ("up", ListKey::Step(-1), "Row above"),
    ("down", ListKey::Step(1), "Row below"),
    ("pageup", ListKey::Step(-PAGE), "A page up"),
    ("pagedown", ListKey::Step(PAGE), "A page down"),
    ("home", ListKey::Step(isize::MIN), "First row"),
    ("end", ListKey::Step(isize::MAX), "Last row"),
    ("enter", ListKey::Open, "Open the details"),
    ("ctrl-c", ListKey::Copy, "Copy the row"),
    ("shift-f10", ListKey::Menu, "Open the row's menu"),
    (
        "escape",
        ListKey::Close,
        "Back to the list, unselect, then leave an exact time",
    ),
];

pub fn list_key(e: &KeyDownEvent) -> Option<ListKey> {
    let pressed = |keys: &str| match keys.strip_prefix("ctrl-") {
        Some(key) => e.keystroke.modifiers.control && key == e.keystroke.key,
        None => match keys.strip_prefix("shift-") {
            Some(key) => e.keystroke.modifiers.shift && key == e.keystroke.key,
            None => keys == e.keystroke.key,
        },
    };
    if e.keystroke.key == "menu" {
        return Some(ListKey::Menu);
    }
    LIST_KEYS
        .iter()
        .find(|(keys, ..)| pressed(keys))
        .map(|(_, key, _)| *key)
}

pub fn step(from: Option<usize>, count: usize, by: isize, selectable: impl Fn(usize) -> bool) -> Option<usize> {
    let rows = by.unsigned_abs();
    let next = match by {
        isize::MIN => (0..count).find(|&i| selectable(i)),
        isize::MAX => (0..count).rev().find(|&i| selectable(i)),
        _ if by < 0 => {
            let above = (0..from.unwrap_or(count).min(count)).rev();
            above.filter(|&i| selectable(i)).take(rows).last()
        }
        _ => {
            let below = from.map_or(0, |at| at + 1)..count;
            below.filter(|&i| selectable(i)).take(rows).last()
        }
    };
    next.or(from)
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, ScrollStrategy, TestAppContext};

    use super::*;
    use crate::ui::theme::{Appearance, TextSize, install};

    #[test]
    fn a_step_skips_dividers_and_stops_at_the_ends() {
        let entry = |i: usize| i != 2;
        assert_eq!(step(Some(1), 5, 1, entry), Some(3), "a divider cannot be selected");
        assert_eq!(step(Some(3), 5, -1, entry), Some(1));
        assert_eq!(step(Some(0), 5, -1, entry), Some(0), "the ends hold, they do not wrap");
        assert_eq!(step(Some(4), 5, 1, entry), Some(4));
    }

    #[test]
    fn a_first_step_enters_from_the_side_it_comes_from() {
        assert_eq!(
            step(None, 5, -1, |_| true),
            Some(4),
            "up starts at the newest, which is last"
        );
        assert_eq!(step(None, 5, 1, |_| true), Some(0));
        assert_eq!(step(None, 0, 1, |_| true), None);
        assert_eq!(step(None, 3, -1, |_| false), None);
    }

    #[test]
    fn a_page_goes_as_far_as_there_are_rows_and_home_and_end_go_all_the_way() {
        let entry = |i: usize| i != 0 && i != 5;
        assert_eq!(
            step(Some(1), 50, 5, entry),
            Some(7),
            "what cannot be selected is not counted"
        );
        assert_eq!(
            step(Some(48), 50, 20, entry),
            Some(49),
            "a short page still ends on the last row"
        );
        assert_eq!(step(Some(3), 50, -20, entry), Some(1));
        assert_eq!(step(Some(30), 50, isize::MIN, entry), Some(1));
        assert_eq!(step(None, 50, isize::MAX, entry), Some(49));
        assert_eq!(
            step(None, 50, isize::MIN, entry),
            Some(1),
            "Home is the top with nothing selected too"
        );
    }

    struct Long(UniformListScrollHandle, Rc<Cell<(usize, usize)>>);

    impl Render for Long {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let built = self.1.clone();
            let build = move |range: Range<usize>, _: &mut Window, cx: &mut App| {
                let (most, last) = built.get();
                built.set((most.max(range.len()), last.max(range.end)));
                range
                    .map(|i| row(i, false, cx).child(cell("a", 40., cx)).into_any_element())
                    .collect()
            };
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(rows("long", COUNT, &self.0, build, cx))
        }
    }

    struct Menus(gpui::FocusHandle);

    impl Render for Menus {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            use gpui_component::menu::ContextMenuExt;
            let line = div().id("line").track_focus(&self.0).w(gpui::px(200.)).h(gpui::px(30.));
            let line = menu_by_key(line).context_menu(|menu, _, _| menu.label("Ask"));
            let selected = row("row", true, cx).on_mouse_down(MouseButton::Right, |_, _, cx| cx.set_global(Asked));
            div().size_full().child(line).child(selected)
        }
    }

    struct Asked;

    impl gpui::Global for Asked {}

    #[gpui::test]
    fn what_is_only_in_a_right_click_menu_is_reached_by_keys(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install(Appearance::Dark, TextSize::default(), cx);
        });
        let (view, cx) = cx.add_window_view(|_, cx| Menus(cx.focus_handle()));
        let keys = view.read_with(cx, |view, _| view.0.clone());
        cx.update(|window, cx| keys.focus(window, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("shift-f10");
        cx.run_until_parked();
        let focused = cx.update(|window, cx| window.focused(cx));
        assert!(focused.is_some_and(|f| f != keys), "the line's menu has the keys");
        cx.update(|window, _| open_menu(window));
        cx.run_until_parked();
        assert!(cx.has_global::<Asked>(), "the selected row was right clicked");
    }

    const COUNT: usize = 2_000_000;

    #[gpui::test]
    fn a_list_of_millions_builds_only_the_rows_on_screen(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install(Appearance::Dark, TextSize::default(), cx);
        });
        let scroll = UniformListScrollHandle::new();
        let built = Rc::new(Cell::new((0, 0)));
        let (_, cx) = cx.add_window_view(|_, _| Long(scroll.clone(), built.clone()));
        cx.run_until_parked();
        scroll.scroll_to_item(COUNT - 1, ScrollStrategy::Bottom);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let (most, last) = built.get();
        assert_eq!(last, COUNT, "the end was reached");
        let height = cx.update(|window, _| f32::from(window.viewport_size().height));
        assert!(
            most as f32 <= height / ROW + 3.,
            "{most} rows built for a {height} px window"
        );
    }
}
