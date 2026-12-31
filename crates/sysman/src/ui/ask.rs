use gpui::{App, ElementId};
use gpui_component::button::Button;
use gpui_component::menu::PopupMenuItem;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::context::{Link, Subject};
use crate::ui::shell::{Tab, navigate};
use crate::ui::views::View;
use crate::ui::widgets::{button, inspector};

pub const LABEL: &str = "Ask about this";
pub const ICON: IconName = IconName::MessageCircleQuestionMark;

/// Only this says where a question is asked.
const SCREEN: Tab = Tab::Help;

pub fn ask_about(subject: impl Into<Option<Subject>>, at_us: Option<u64>, cx: &mut App) {
    let link = Link {
        range: None,
        at_us,
        subject: subject.into(),
    };
    navigate(SCREEN, View::Main, link, cx);
}

/// A way that leads to an answer, for what also leads to other screens.
pub fn way(link: Link) -> (Tab, Link) {
    (SCREEN, link)
}

pub fn asks(tab: Tab) -> bool {
    tab == SCREEN
}

pub fn follow((tab, link): (Tab, Link), cx: &mut App) {
    if asks(tab) {
        ask_about(link.subject, link.at_us, cx);
    } else {
        navigate(tab, View::Main, link, cx);
    }
}

pub fn menu_item(subject: Subject, at_us: Option<u64>) -> PopupMenuItem {
    PopupMenuItem::new(LABEL)
        .icon(Icon::new(ICON))
        .on_click(move |_, _, cx| ask_about(subject.clone(), at_us, cx))
}

/// In an inspector's row of actions.
pub fn action(id: impl Into<ElementId>, subject: Subject, at_us: Option<u64>) -> Button {
    inspector::action(id, ICON, LABEL).on_click(move |_, _, cx| ask_about(subject.clone(), at_us, cx))
}

/// For what has failed, where asking is the next thing to do.
pub fn button(id: impl Into<ElementId>, subject: Subject, at_us: Option<u64>, cx: &App) -> Button {
    button::button(id, LABEL, cx)
        .xsmall()
        .icon(Icon::new(ICON))
        .on_click(move |_, _, cx| ask_about(subject.clone(), at_us, cx))
}
