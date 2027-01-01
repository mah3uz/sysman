use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Div, ElementId, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};
use gpui_base::TestSupportExt as _;
use gpui_component::tooltip::Tooltip;

use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::text::said;

pub use crate::data::insights::Tone;

pub trait ToneColour {
    fn colour(self, t: &Theme) -> Hsla;
}

impl ToneColour for Tone {
    fn colour(self, t: &Theme) -> Hsla {
        match self {
            Self::Bad => t.red,
            Self::Warning => t.orange,
            Self::Notice => t.blue,
            Self::Good => t.green,
            Self::Quiet => t.text_tertiary,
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

/// A mark that says `words` when pointed at, and by the same words to a screen reader.
pub fn tipped(d: Div, words: impl Into<SharedString>) -> Stateful<Div> {
    let words = words.into();
    d.id(ElementId::Name(words.clone()))
        .role(Role::Label)
        .aria_label(words.clone())
        .tooltip(move |window, cx| Tooltip::new(words.clone()).build(window, cx))
}

/// [`row_mark`] of a log line, naming its level; the room around the thin stripe is there to point at.
pub fn row_mark_said<I: Into<ElementId>>(id: I, tone: Tone, t: &Theme) -> impl IntoElement + Styled + use<I> {
    let level = match tone {
        Tone::Bad => Some("Error"),
        Tone::Warning => Some("Warning"),
        Tone::Notice => Some("Notice"),
        Tone::Good | Tone::Quiet => None,
    };
    div()
        .id(id)
        .flex_shrink_0()
        .flex()
        .justify_center()
        .w(px(11.))
        .mx(px(-4.))
        .child(row_mark(tone, t))
        .when_some(level, |d, level| {
            d.role(Role::Label)
                .aria_label(level)
                .tooltip(move |window, cx| Tooltip::new(level).build(window, cx))
        })
        .test_support()
}

/// A dot that says `words`, with more room to point at than it takes.
pub fn dot_said<S: Into<SharedString>>(colour: Hsla, words: S) -> impl IntoElement + use<S> {
    tipped(div().flex_shrink_0().p(px(3.)).m(px(-3.)).child(dot(colour, 6.)), words).test_support()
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

/// [`count`] that says what it counts.
pub fn count_said(text: impl Into<SharedString>, words: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    tipped(count(text, cx), words)
}

/// [`badge`] that says what it means.
pub fn badge_said(
    text: impl Into<SharedString>,
    words: impl Into<SharedString>,
    colour: Hsla,
    cx: &App,
) -> Stateful<Div> {
    tipped(badge(text, colour, cx), words)
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, TestAppContext, Window};

    use super::*;
    use crate::ui::theme::{Appearance, TextSize, install};
    use crate::ui::widgets::met;

    struct Marks;

    impl Render for Marks {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let t = theme(cx);
            div()
                .child(row_mark_said("bad", Tone::Bad, t))
                .child(row_mark_said("quiet", Tone::Quiet, t))
                .child(count_said("×2", "The same message 2 times in a row", cx).test_support())
                .child(badge_said("chain", "The end of the start waited for this", t.blue, cx).test_support())
                .child(dot_said(t.green, "in use"))
        }
    }

    #[gpui::test]
    fn a_mark_says_what_it_means_and_an_ordinary_row_says_nothing(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install(Appearance::Dark, TextSize::default(), cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| Marks);
        let mut said: Vec<String> = met(cx).iter().filter_map(|e| e.label().map(str::to_owned)).collect();
        said.sort();
        assert_eq!(
            said,
            [
                "Error",
                "The end of the start waited for this",
                "The same message 2 times in a row",
                "in use"
            ]
        );
    }
}
