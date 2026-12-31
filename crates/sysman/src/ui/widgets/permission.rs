use gpui::{
    AnyElement, App, Div, InteractiveElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled,
    div, prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::callout::{tile, tinted};
use crate::ui::widgets::inspector::{copyable, facts_card};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::text::{body, caption, footnote, mono, said};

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
        // entering it says what is asked before the answers are reached
        div()
            .id(p.id)
            .role(Role::Group)
            .aria_label(p.what)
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
                    .child(caption("", cx).child(said(who)))
                    .child(
                        div()
                            .text_size(t.card_value)
                            .font_weight(t.weight_semibold)
                            .child(said(p.what)),
                    )
                    .child(footnote("", cx).child(said(p.why))),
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
            )
            .test_support(),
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
                    .child(div().text_color(colour).child(sign))
                    .child(div().min_w_0().child(said(text)))
            };
            facts_card(cx)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(rem_px(4.))
                        .child(caption("", cx).child(said("What changes in")).flex_shrink_0())
                        .child(
                            mono("", cx)
                                .child(said(file))
                                .text_size(t.small_caption)
                                .min_w_0()
                                .truncate(),
                        ),
                )
                .children(out.iter().enumerate().map(|(i, l)| {
                    line("−", l, Tone::Bad)
                        .id(("out", i))
                        .role(Role::Label)
                        .aria_label(format!("Taken out: {l}"))
                }))
                .children(put.iter().enumerate().map(|(i, l)| {
                    line("+", l, Tone::Good)
                        .id(("put", i))
                        .role(Role::Label)
                        .aria_label(format!("Put in: {l}"))
                }))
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
                .text_color(colour)
                .flex_shrink_0()
                .mt(rem_px(3.)),
        )
        .child(
            body("", cx)
                .child(said(text))
                .min_w_0()
                .when(p.take_back.is_err(), |d| {
                    d.text_color(colour).font_weight(t.weight_medium)
                }),
        )
}

#[cfg(test)]
mod tests {
    use gpui::{Context, IntoElement, Render, TestAppContext, Window};
    use gpui_component::button::Button;

    use super::*;
    use crate::ui::theme::{Appearance, TextSize, install};
    use crate::ui::widgets::met;

    const ASKED: Permission = Permission {
        id: "stop",
        what: "Stop the print service",
        why: "It uses all of one core.",
        change: Change::Command("systemctl stop cups"),
        take_back: Ok("Start it again."),
    };

    struct Card;

    impl Render for Card {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let yes = Button::new("yes").label("Allow once").into_any_element();
            permission(&ASKED, "sysman asks", [yes], cx)
        }
    }

    #[gpui::test]
    fn what_is_asked_is_heard_before_the_answer_can_be_given(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install(Appearance::Dark, TextSize::default(), cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| Card);
        let all = met(cx);
        let group = all.iter().find(|e| e.label() == Some(ASKED.what)).expect("named");
        assert_eq!(group.role(), Some(Role::Group));
        let yes = all.iter().find(|e| e.label() == Some("Allow once")).expect("an answer");
        assert!(
            yes.path().starts_with(group.path()),
            "the answer is inside what says what is asked"
        );
    }
}
