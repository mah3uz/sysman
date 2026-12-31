use gpui::{AnyElement, App, Div, ParentElement, SharedString, Styled, div, prelude::FluentBuilder};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::callout::{tile, tinted};
use crate::ui::widgets::inspector::{copyable, facts_card};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::text::{body, caption, footnote, mono};

pub enum Change {
    Command(&'static str),
    /// Lines taken out of a file and the ones put in their place.
    Edit {
        file: &'static str,
        out: &'static [&'static str],
        put: &'static [&'static str],
    },
}

pub struct Permission {
    pub id: &'static str,
    /// What happens, in one sentence.
    pub what: &'static str,
    pub why: &'static str,
    pub change: Change,
    /// How it is undone, or what is lost.
    pub take_back: Result<&'static str, &'static str>,
}

/// One change waiting for a yes. Callers add the answers: there is deliberately no lasting one.
pub fn permission(
    p: &Permission,
    who: impl Into<SharedString>,
    answers: impl IntoIterator<Item = AnyElement>,
    cx: &App,
) -> Div {
    let t = theme(cx);
    let tone = if p.take_back.is_ok() { Tone::Notice } else { Tone::Bad };
    let tint = tone.colour(t);
    tinted(tint, cx).child(tile(IconName::Hand, tint)).child(
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(rem_px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rem_px(3.))
                    .child(caption(who, cx))
                    .child(
                        div()
                            .text_size(t.card_value)
                            .font_weight(t.weight_semibold)
                            .child(p.what),
                    )
                    .child(footnote(p.why, cx)),
            )
            .child(change(p, cx))
            .child(take_back(p, cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(rem_px(8.))
                    .children(answers),
            ),
    )
}

pub fn change(p: &Permission, cx: &App) -> Div {
    let t = theme(cx);
    match p.change {
        Change::Command(command) => {
            facts_card(cx).child(copyable(p.id, "What will run", Some(command.to_owned()), "", cx))
        }
        Change::Edit { file, out, put } => {
            let line = |sign: &'static str, text: &'static str, tone: Tone| {
                let colour = tone.colour(t);
                mono("", cx)
                    .flex()
                    .flex_row()
                    .gap(rem_px(8.))
                    .px(rem_px(6.))
                    .rounded(rem_px(4.))
                    .bg(colour.opacity(0.12))
                    .child(div().text_color(t.ink(colour)).child(sign))
                    .child(div().min_w_0().child(text))
            };
            facts_card(cx)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(rem_px(4.))
                        .child(caption("What changes in", cx).flex_shrink_0())
                        .child(mono(file, cx).text_size(t.small_caption).min_w_0().truncate()),
                )
                .children(out.iter().map(|l| line("−", l, Tone::Bad)))
                .children(put.iter().map(|l| line("+", l, Tone::Good)))
        }
    }
}

fn take_back(p: &Permission, cx: &App) -> Div {
    let t = theme(cx);
    let (icon, tone, text) = match p.take_back {
        Ok(text) => (IconName::Undo2, Tone::Good, text),
        Err(text) => (IconName::TriangleAlert, Tone::Bad, text),
    };
    let colour = tone.colour(t);
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(rem_px(7.))
        .child(
            Icon::new(icon)
                .small()
                .text_color(t.ink(colour))
                .flex_shrink_0()
                .mt(rem_px(3.)),
        )
        .child(body(text, cx).min_w_0().when(p.take_back.is_err(), |d| {
            d.text_color(t.ink(colour)).font_weight(t.weight_medium)
        }))
}
