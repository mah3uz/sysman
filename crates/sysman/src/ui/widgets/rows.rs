use std::ops::Range;

use gpui::{
    AnyElement, App, Div, ElementId, InteractiveElement, KeyDownEvent, ParentElement, SharedString, Stateful, Styled,
    UniformListScrollHandle, Window, div, prelude::FluentBuilder, uniform_list,
};
use gpui_component::scroll::ScrollableElement;

use crate::ui::theme::{rem_px, theme};

pub const ROW: f32 = 22.;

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
        .text_size(t.caption)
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
    Close,
}

pub fn list_key(e: &KeyDownEvent) -> Option<ListKey> {
    match e.keystroke.key.as_str() {
        "up" => Some(ListKey::Step(-1)),
        "down" => Some(ListKey::Step(1)),
        "escape" => Some(ListKey::Close),
        _ => None,
    }
}

pub fn step(from: Option<usize>, count: usize, by: isize, selectable: impl Fn(usize) -> bool) -> Option<usize> {
    let next = if by < 0 {
        (0..from.unwrap_or(count).min(count)).rev().find(|&i| selectable(i))
    } else {
        (from.map_or(0, |at| at + 1)..count).find(|&i| selectable(i))
    };
    next.or(from)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{Context, IntoElement, Render, ScrollStrategy, TestAppContext};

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
