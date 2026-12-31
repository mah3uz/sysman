use gpui::{App, Div, Hsla, ParentElement, Styled, div, px, relative};

use crate::ui::theme::{rem_px, theme};

/// A thin track with a part for each of `parts` of the `whole`; what is not filled is what is left.
pub fn meter(parts: impl IntoIterator<Item = (Hsla, u64)>, whole: u64, cx: &App) -> Div {
    let filled = parts.into_iter().filter(|p| p.1 > 0).map(|(colour, bytes)| {
        div()
            .h_full()
            .min_w(px(3.))
            .bg(colour)
            .w(relative((bytes as f64 / whole.max(1) as f64) as f32))
    });
    div()
        .flex()
        .flex_row()
        .gap(px(2.))
        .h(rem_px(6.))
        .w_full()
        .rounded_full()
        .overflow_hidden()
        .bg(theme(cx).text.opacity(0.08))
        .children(filled)
}
