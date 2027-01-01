use std::sync::Arc;

use gpui::{
    App, AvailableSpace, Bounds, Div, InteractiveElement, IntoElement, ParentElement, Pixels, Role, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, canvas, div, point, prelude::FluentBuilder, px, relative,
    size,
};
use gpui_base::TestSupportExt as _;
use gpui_component::tooltip::Tooltip;

use super::store::Store;
use crate::data::find_files::shown;
use crate::data::free_space::Thrown;
use crate::data::free_space::clear::Ask;
use crate::ui::theme::sizes::{BODY, line};
use crate::ui::theme::{rem_px, theme};

const ROW: f32 = line(BODY) + 5.;
/// Where the words of an entry begin.
const INSET: f32 = 41.;

pub(super) fn counted(n: usize) -> String {
    format!("{n} thing{}", if n == 1 { "" } else { "s" })
}

/// What sysman said can be put back and is in a Trash that is to be emptied.
pub(super) fn promise(asks: &[Ask], store: &Store) -> Option<String> {
    let thrown = asks.iter().flat_map(|a| a.thrown.iter().flat_map(|all| all.iter()));
    let them = match thrown.filter(|t| store.promised(t)).count() {
        0 => return None,
        1 => "it".into(),
        n => format!("these {n}"),
    };
    Some(format!(
        "It said that you can put {them} back. Once the Trash is emptied, you no longer can."
    ))
}

/// All that is in a Trash, by the names it had. Only the rows in sight are made, as there may be very many.
pub(super) fn names(id: &str, thrown: Arc<[Thrown]>, store: &Store) -> Stateful<Div> {
    let count = thrown.len();
    let told: Arc<[bool]> = thrown.iter().map(|t| store.promised(t)).collect();
    let rows = canvas(
        move |bounds: Bounds<Pixels>, window, cx| {
            let row = rem_px(ROW).to_pixels(window.rem_size());
            let sight = window.content_mask().bounds;
            let at = |y: Pixels| ((y - bounds.top()) / row).max(0.);
            let first = at(sight.top()).floor() as usize;
            let last = (at(sight.bottom()).ceil() as usize).min(thrown.len());
            let shown = (first..last).map(|i| one(i, &thrown[i], told[i], cx));
            let mut shown = div().w(bounds.size.width).children(shown).into_any_element();
            let origin = point(bounds.left(), bounds.top() + row * first as f32);
            let room = size(AvailableSpace::Definite(bounds.size.width), AvailableSpace::MinContent);
            shown.prepaint_as_root(origin, room, window, cx);
            shown
        },
        |_, mut shown, window: &mut Window, cx: &mut App| shown.paint(window, cx),
    );
    div()
        .id(SharedString::from(format!("names-{id}")))
        .role(Role::List)
        .aria_label(format!("{} in it", counted(count)))
        .my(rem_px(7.))
        .h(rem_px(ROW * count as f32))
        .child(rows.size_full())
}

fn one(i: usize, thrown: &Thrown, promised: bool, cx: &App) -> impl IntoElement + use<> {
    let t = theme(cx);
    let before = thrown.from.as_deref();
    let name = shown(before.and_then(|p| p.file_name()).unwrap_or(&thrown.name));
    let from = before.and_then(|p| p.parent()).map(|p| format!("from {}", shown(p)));
    let mark = promised.then_some("moved here by sysman");
    let parts = [Some(name.clone()), from.clone(), mark.map(String::from)];
    let whole = SharedString::from(parts.into_iter().flatten().collect::<Vec<_>>().join(", "));
    let tip = whole.clone();
    div()
        .id(("thrown", i))
        .role(Role::ListItem)
        .aria_label(whole)
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .h(rem_px(ROW))
        .pl(rem_px(INSET))
        .pr(rem_px(14.))
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(8.))
        .text_size(t.body)
        .child(div().flex_shrink_0().max_w(relative(0.6)).truncate().child(name))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_color(t.text_secondary)
                .children(from),
        )
        .when_some(mark, |d, mark| {
            d.child(div().flex_shrink_0().text_color(t.ink(t.orange)).child(mark))
        })
        .test_support()
}
