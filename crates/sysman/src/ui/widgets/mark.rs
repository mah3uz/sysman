use gpui::{App, Div, Hsla, ParentElement, SharedString, Styled, div, px};

use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::text::said;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Bad,
    Warning,
    Notice,
    Good,
    Quiet,
}

impl Tone {
    pub fn colour(self, t: &Theme) -> Hsla {
        match self {
            Self::Bad => t.red,
            Self::Warning => t.orange,
            Self::Notice => t.blue,
            Self::Good => t.green,
            Self::Quiet => t.text_tertiary,
        }
    }

    /// The colour in words, for what says it by colour alone.
    pub fn word(self) -> Option<&'static str> {
        match self {
            Self::Bad => Some("Problem"),
            Self::Warning => Some("Warning"),
            Self::Notice => Some("Note"),
            Self::Good | Self::Quiet => None,
        }
    }
}

pub fn dot(colour: Hsla, size: f32) -> Div {
    div().flex_shrink_0().size(rem_px(size)).rounded_full().bg(colour)
}

/// The mark that starts a list row; an ordinary row keeps its room without one.
pub fn row_mark(tone: Tone, t: &Theme) -> Div {
    let bar = div().flex_shrink_0().w(px(3.)).h(rem_px(12.)).rounded(px(1.5));
    match tone {
        Tone::Quiet => bar,
        tone => bar.bg(tone.colour(t)),
    }
}

pub fn status(colour: Hsla, text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(5.))
        .child(dot(colour, 6.))
        .child(text.into())
}

/// [`status`] for where no row name already says it.
#[track_caller]
pub fn status_said(colour: Hsla, text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(5.))
        .child(dot(colour, 6.))
        .child(said(text))
}

pub fn badge(text: impl Into<SharedString>, colour: Hsla, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .px(rem_px(6.))
        .rounded_full()
        .bg(colour.opacity(0.16))
        .text_color(t.ink(colour))
        .text_size(t.small_caption)
        .font_weight(t.weight_medium)
        .child(text.into())
}

pub fn count(text: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex_shrink_0()
        .px(rem_px(6.))
        .rounded_full()
        .bg(t.card_hover)
        .text_size(t.small_caption)
        .text_color(t.text_secondary)
        .font_features(t.numbers.clone())
        .child(text.into())
}
