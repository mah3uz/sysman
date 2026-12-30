use gpui::{
    App, AppContext, Context, Div, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use gpui_component::WindowExt;

use crate::ui::actions::{Binding, OpenTab, bindings};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::keys::keys;
use crate::ui::widgets::rows::LIST_KEYS;
use crate::ui::widgets::text::footnote;

const WIDTH: f32 = 800.;

struct Row {
    keys: Vec<SharedString>,
    label: &'static str,
    works: bool,
}

struct KeysSheet(Vec<(&'static str, Vec<Row>)>);

fn groups(bindings: &[Binding], can: impl Fn(&Binding) -> bool) -> Vec<(&'static str, Vec<Row>)> {
    let (mut everywhere, mut screens): (Vec<Row>, Vec<Row>) = Default::default();
    for (i, b) in bindings.iter().enumerate() {
        if bindings[..i]
            .iter()
            .any(|other| other.action.partial_eq(b.action.as_ref()))
        {
            continue;
        }
        let same = bindings
            .iter()
            .filter(|other| other.action.partial_eq(b.action.as_ref()));
        let row = Row {
            keys: same.map(|b| b.keys.clone()).collect(),
            label: b.label,
            works: can(b),
        };
        let screen = b.action.as_any().is::<OpenTab>();
        if screen { &mut screens } else { &mut everywhere }.push(row);
    }
    let list = LIST_KEYS.iter().map(|&(keys, _, label)| Row {
        keys: vec![keys.into()],
        label,
        works: true,
    });
    vec![
        ("Everywhere", everywhere),
        ("In a list", list.collect()),
        ("Screens", screens),
    ]
}

pub fn open(window: &mut Window, cx: &mut App) {
    let groups = groups(&bindings(), |b| {
        !b.on_screen || window.is_action_available(b.action.as_ref(), cx)
    });
    let view = cx.new(|_| KeysSheet(groups));
    window.open_dialog(cx, move |dialog, window, cx| {
        let t = theme(cx);
        let rem = window.rem_size();
        dialog
            .title("Keyboard shortcuts")
            .w(rem_px(WIDTH).to_pixels(rem))
            .margin_top(rem_px(40.).to_pixels(rem))
            .bg(t.window)
            .border_color(t.control_border)
            .rounded(rem_px(12.))
            .child(view.clone())
    });
}

fn group((title, rows): &(&'static str, Vec<Row>), cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_col()
        .gap(rem_px(7.))
        .child(
            div()
                .text_size(t.caption)
                .font_weight(t.weight_semibold)
                .text_color(t.text_secondary)
                .child(*title),
        )
        .children(rows.iter().map(|row| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(12.))
                .text_size(t.caption)
                .when(!row.works, |d| d.text_color(t.text_tertiary))
                .child(div().flex_1().min_w_0().child(row.label))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_shrink_0()
                        .gap(rem_px(8.))
                        .children(row.keys.iter().map(|k| keys(k, cx))),
                )
        }))
}

impl Render for KeysSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let grey = self.0.iter().flat_map(|(_, rows)| rows).any(|r| !r.works);
        let room = window.viewport_size().height - rem_px(150.).to_pixels(window.rem_size());
        div()
            .id("keys-sheet")
            .max_h(room)
            .overflow_y_scroll()
            .pt(rem_px(6.))
            .flex()
            .flex_col()
            .gap(rem_px(16.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(rem_px(32.))
                    .children(self.0.iter().map(|g| group(g, cx).flex_1().min_w_0())),
            )
            .when(grey, |d| {
                d.child(footnote("What is grey does nothing on the screen that is open.", cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sheet_lists_every_key_there_is() {
        let listed: Vec<SharedString> = groups(&bindings(), |_| true)
            .into_iter()
            .flat_map(|(_, rows)| rows)
            .flat_map(|r| r.keys)
            .collect();
        let bound = bindings().into_iter().map(|b| b.keys);
        let all: Vec<SharedString> = bound.chain(LIST_KEYS.iter().map(|(k, ..)| (*k).into())).collect();
        for keys in &all {
            assert!(listed.contains(keys), "{keys} works and is not in the list");
        }
        assert_eq!(listed.len(), all.len(), "and nothing else is");
    }
}
