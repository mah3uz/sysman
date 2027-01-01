use gpui::{App, ElementId, IntoElement, ParentElement, SharedString, Styled, div};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::settings;
use crate::ui::theme::{rem_px, theme};

/// One line saying the privileged helper would provide this, and a button that opens Settings.
pub fn helper_hint<I: Into<ElementId>, T: Into<SharedString>>(
    id: I,
    text: T,
    cx: &App,
) -> impl IntoElement + use<I, T> {
    hint(id, IconName::Lock, text, "Enable…", settings::open_helper, cx)
}

/// One line saying what is missing, and a button that leads to where it can be had.
pub fn hint<I: Into<ElementId>, T: Into<SharedString>>(
    id: I,
    icon: IconName,
    text: T,
    label: &'static str,
    open: fn(&mut App),
    cx: &App,
) -> impl IntoElement + use<I, T> {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(7.))
        .text_size(t.caption)
        .text_color(t.text_secondary)
        .child(Icon::new(icon).xsmall().text_color(t.text_tertiary).flex_shrink_0())
        .child(div().flex_1().min_w_0().child(text.into()))
        .child(
            Button::new(id)
                .ghost()
                .xsmall()
                .label(label)
                .on_click(move |_, _, cx| open(cx)),
        )
}
