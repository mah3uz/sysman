use gpui::{AnyElement, App, Div, IntoElement, ParentElement, SharedString, Styled, div, prelude::FluentBuilder};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::spinner::Spinner;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::shell::resting;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::named;
use crate::ui::widgets::hairline_bottom;
use crate::ui::widgets::text::{said, to_select};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Nothing,
    NotPermitted,
    Unavailable,
    Failed,
}

impl State {
    fn icon(self) -> IconName {
        match self {
            State::Nothing => IconName::Inbox,
            State::NotPermitted => IconName::Lock,
            State::Unavailable => IconName::CircleSlash,
            State::Failed => IconName::TriangleAlert,
        }
    }
}

fn panel() -> Div {
    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .items_center()
        .justify_center()
        .gap(rem_px(8.))
}

pub fn state(state: State, title: impl Into<SharedString>, detail: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    let detail = detail.into();
    panel()
        .flex_col()
        .px(rem_px(24.))
        .child(Icon::new(state.icon()).size_6().text_color(t.faint))
        .child(
            div()
                .text_center()
                .text_size(t.panel_title)
                .font_weight(t.weight_semibold)
                .child(said(title)),
        )
        .when(!detail.is_empty(), |d| {
            d.child(
                div()
                    .max_w(rem_px(520.))
                    .text_center()
                    .text_size(t.caption)
                    .text_color(t.text_secondary)
                    .child(said(detail)),
            )
        })
}

pub fn reading(what: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    panel()
        .flex_row()
        .text_size(t.caption)
        .text_color(t.text_secondary)
        .child(spinner(cx))
        .child(said(what))
}

pub fn spinner(cx: &App) -> AnyElement {
    let t = theme(cx);
    if resting(cx) {
        Icon::new(gpui_component::IconName::Loader)
            .small()
            .text_color(t.text_tertiary)
            .into_any_element()
    } else {
        Spinner::new().small().color(t.text_tertiary).into_any_element()
    }
}

pub fn banner(icon: IconName, text: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    hairline_bottom(
        div()
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .gap(rem_px(8.))
            .px(rem_px(14.))
            .py(rem_px(6.))
            .bg(t.orange.opacity(0.08))
            .text_size(t.body),
        t,
    )
    .child(Icon::new(icon).small().text_color(t.ink(t.orange)).flex_shrink_0())
    .child(div().min_w_0().child(said(text)))
}

pub const RESTART: &str = "systemctl --user restart sysmand";

pub fn needs_newer(what: &str) -> String {
    format!(
        "{what} need the sysmand that comes with sysman {}. After an update it keeps running as it was until it is \
         restarted:",
        env!("CARGO_PKG_VERSION")
    )
}

/// A command to run in a terminal, with a button that copies it.
pub fn command(text: impl Into<SharedString>, cx: &App) -> [AnyElement; 2] {
    let t = theme(cx);
    let text = text.into();
    let copied = text.to_string();
    [
        div()
            .min_w_0()
            .px(rem_px(6.))
            .py(rem_px(1.))
            .rounded(rem_px(4.))
            .bg(t.card)
            .font_family(t.mono.clone())
            .text_size(t.caption)
            .child(to_select(text.clone(), cx))
            .into_any_element(),
        named(Button::new(text.clone()), "Copy the command")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Copy))
            .on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(copied.clone())))
            .into_any_element(),
    ]
}

/// [`command`] as a line of its own.
pub fn to_copy(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(4.))
        .children(command(text, cx))
}

#[cfg(test)]
mod tests {
    use gpui::AssetSource;

    use super::*;

    #[test]
    fn every_state_has_an_icon_the_app_carries() {
        for state in [State::Nothing, State::NotPermitted, State::Unavailable, State::Failed] {
            let icon = crate::ui::Assets.load(&state.icon().path());
            assert!(matches!(icon, Ok(Some(_))), "{state:?} would show an empty space");
        }
    }
}
