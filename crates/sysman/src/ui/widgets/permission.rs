use gpui::{
    AnyElement, App, Div, ElementId, Hsla, InteractiveElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::answer::headline;
use crate::ui::widgets::button::named;
use crate::ui::widgets::callout::tinted;
use crate::ui::widgets::inspector::facts_card;
use crate::ui::widgets::text::{body_to_select, caption_said, footnote_to_select, said};

/// Something that waits for an answer; callers add what it is and then the [`answers`].
pub fn permission(
    id: impl Into<ElementId>,
    icon: IconName,
    tint: Hsla,
    title: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let title = title.into();
    tinted(tint, cx)
        .flex_col()
        .items_stretch()
        // entering it says what is asked before the answers are reached
        .id(id)
        .role(Role::Group)
        .aria_label(title.clone())
        .child(headline(icon, tint, title, cx))
}

/// What somebody else says about it, set apart from what sysman knows.
pub fn words(who: impl Into<SharedString>, text: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .pl(rem_px(10.))
        .border_l_2()
        .border_color(t.blue.opacity(0.6))
        .child(caption_said(who, cx))
        .child(body_to_select(text, cx))
}

/// A box that holds exactly what is meant; `copy` is the text for its button.
pub fn exact(title: impl Into<SharedString>, copy: Option<String>, cx: &App) -> Div {
    facts_card(cx).child(exact_head(title, copy, cx))
}

/// The title of [`exact`], where what is meant is too long for one box.
pub fn exact_head(title: impl Into<SharedString>, copy: Option<String>, cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(8.))
        .min_h(rem_px(20.))
        .child(caption_said(title, cx).flex_1().min_w_0())
        .children(copy.map(|text| {
            named(Button::new("copy-exact"), "Copy")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Copy))
                .on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone())))
        }))
}

pub fn note(icon: IconName, tint: Option<Hsla>, text: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(rem_px(7.))
        .child(
            Icon::new(icon)
                .small()
                .flex_shrink_0()
                .mt(px(2.))
                .text_color(tint.map_or(t.text_secondary, |tint| t.ink(tint))),
        )
        .child(
            footnote_to_select(text, cx)
                .flex_1()
                .min_w_0()
                .when(tint.is_some(), |d| d.text_color(t.text)),
        )
}

pub fn warning(text: impl Into<SharedString>, cx: &App) -> Div {
    stressed(theme(cx).orange, text, cx)
}

/// A sentence that is not to be missed.
pub fn stressed(tint: Hsla, text: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(rem_px(8.))
        .px(rem_px(10.))
        .py(rem_px(8.))
        .rounded(t.card_radius)
        .bg(tint.opacity(0.14))
        .border_1()
        .border_color(tint.opacity(0.35))
        .child(
            Icon::new(IconName::TriangleAlert)
                .small()
                .flex_shrink_0()
                .mt(px(2.))
                .text_color(t.ink(tint)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(t.body)
                .font_weight(t.weight_medium)
                .child(said(text)),
        )
}

pub fn answers(note: Option<Div>, buttons: impl IntoIterator<Item = AnyElement>) -> Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap(rem_px(8.))
        .when_some(note, |d, note| d.child(note.flex_1().min_w(rem_px(120.))))
        .children(buttons)
}

/// A state of things with what can be done about it; `more` stands between the two.
pub fn notice(
    icon: IconName,
    tint: Hsla,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    more: impl IntoIterator<Item = AnyElement>,
    buttons: Vec<AnyElement>,
    cx: &App,
) -> Div {
    use crate::ui::widgets::callout::saying;
    tinted(tint, cx)
        .flex_col()
        .items_stretch()
        .child(saying(icon, tint, title, detail, cx))
        .children(more)
        .when(!buttons.is_empty(), |d| d.child(answers(None, buttons)))
}

#[cfg(test)]
mod tests {
    use gpui::{Context, IntoElement, Render, TestAppContext, Window};
    use gpui_base::TestSupportExt as _;

    use super::*;
    use crate::ui::theme::{Appearance, TextSize, install};
    use crate::ui::widgets::met;

    const ASKED: &str = "Marlo asks to run a command";

    struct Card;

    impl Render for Card {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let yes = Button::new("yes").label("Allow once").into_any_element();
            permission("card", IconName::Hand, theme(cx).blue, ASKED, cx)
                .child(answers(None, [yes]))
                .test_support()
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
        let group = all.iter().find(|e| e.role() == Some(Role::Group)).expect("a card");
        assert_eq!(group.label(), Some(ASKED));
        let yes = all.iter().find(|e| e.label() == Some("Allow once")).expect("an answer");
        assert!(
            yes.path().starts_with(group.path()),
            "the answer is inside what says what is asked"
        );
    }
}
