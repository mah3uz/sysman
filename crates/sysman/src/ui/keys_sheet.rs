use gpui::{
    App, AppContext, Context, Div, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div,
};
use gpui_component::WindowExt;

use crate::ui::actions::{Binding, OpenTab, bindings};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::keys::keys;
use crate::ui::widgets::rows::{LIST_CONTEXT, LIST_KEYS};

const WIDTH: f32 = 800.;

struct Row {
    keys: Vec<SharedString>,
    label: &'static str,
}

struct KeysSheet(Vec<(&'static str, Vec<Row>)>);

fn groups(bindings: &[Binding], can: impl Fn(&Binding) -> bool, listed: bool) -> Vec<(&'static str, Vec<Row>)> {
    let (mut everywhere, mut screens): (Vec<Row>, Vec<Row>) = Default::default();
    for (i, b) in bindings.iter().enumerate() {
        if bindings[..i]
            .iter()
            .any(|other| other.action.partial_eq(b.action.as_ref()))
            || !can(b)
        {
            continue;
        }
        let same = bindings
            .iter()
            .filter(|other| other.action.partial_eq(b.action.as_ref()));
        let row = Row {
            keys: same.map(|b| b.keys.clone()).collect(),
            label: b.label,
        };
        let screen = b.action.as_any().is::<OpenTab>();
        if screen { &mut screens } else { &mut everywhere }.push(row);
    }
    let list = LIST_KEYS.iter().filter(|_| listed).map(|&(keys, _, label)| Row {
        keys: vec![keys.into()],
        label,
    });
    let mut groups = vec![
        ("Everywhere", everywhere),
        ("In a list", list.collect()),
        ("Screens", screens),
    ];
    groups.retain(|(_, rows)| !rows.is_empty());
    groups
}

/// What works where the focus is.
fn here(window: &Window, cx: &App) -> Vec<(&'static str, Vec<Row>)> {
    let listed = window.context_stack().iter().any(|c| c.contains(LIST_CONTEXT));
    let can = |b: &Binding| !b.on_screen || window.is_action_available(b.action.as_ref(), cx);
    groups(&bindings(), can, listed)
}

pub fn open(window: &mut Window, cx: &mut App) {
    let groups = here(window, cx);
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
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::data::logs::fake;
    use crate::screens::logs::testing::{crashing, entries};
    use crate::ui::shell::{Tab, navigate, settle, test_window};
    use crate::ui::views::View;

    #[test]
    fn the_sheet_lists_every_key_there_is() {
        let listed: Vec<SharedString> = groups(&bindings(), |_| true, true)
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

    fn listed(cx: &mut VisualTestContext) -> Vec<&'static str> {
        cx.update(|window, cx| here(window, cx))
            .into_iter()
            .filter(|(title, _)| *title != "Screens")
            .flat_map(|(_, rows)| rows)
            .map(|r| r.label)
            .collect()
    }

    #[gpui::test]
    fn each_screen_is_told_its_own_keys_and_no_other(cx: &mut TestAppContext) {
        let everywhere: Vec<&str> = bindings()
            .iter()
            .filter(|b| !b.on_screen && !b.action.as_any().is::<OpenTab>())
            .map(|b| b.label)
            .fold(Vec::new(), |mut all, label| {
                if !all.contains(&label) {
                    all.push(label);
                }
                all
            });
        fake::install(crashing());
        let (_shell, cx) = test_window(cx);
        cx.update(|_, cx| navigate(Tab::Gpu, View::Main, Default::default(), cx));
        settle(cx);
        assert_eq!(listed(cx), everywhere, "a screen without a list has no list keys");

        cx.update(|_, cx| navigate(Tab::Logs, View::Main, Default::default(), cx));
        settle(cx);
        cx.simulate_keystrokes("home");
        settle(cx);
        let mut logs = everywhere.clone();
        logs.extend([
            "Go to a time",
            "Follow new entries, or stop",
            "Next error",
            "Previous error",
            "Next finding",
            "Previous finding",
        ]);
        logs.extend([
            "Hide this app",
            "Show only this app",
            "Select this row too, or not",
            "Bookmark this row, or not",
            "Select every row",
            "Select the row above too",
            "Select the row below too",
        ]);
        logs.extend(LIST_KEYS.iter().map(|(.., label)| *label));
        assert_eq!(listed(cx), logs);
    }

    #[gpui::test]
    fn a_log_without_findings_is_not_told_their_keys(cx: &mut TestAppContext) {
        fake::install(entries());
        let (_shell, cx) = test_window(cx);
        cx.update(|_, cx| navigate(Tab::Logs, View::Main, Default::default(), cx));
        settle(cx);
        let keys = listed(cx);
        assert!(
            keys.contains(&"Next error") && !keys.contains(&"Next finding"),
            "{keys:?}"
        );
    }
}
