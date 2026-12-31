use gpui::{App, ElementId};
use gpui_component::Icon;
use gpui_component::button::Button;
use gpui_component::menu::PopupMenuItem;
use gpui_kit_assets::IconName;

use crate::data::activity::Subject as Whose;
use crate::ui::context::{Link, Subject};
use crate::ui::shell::{Tab, navigate};
use crate::ui::views::View;
use crate::ui::widgets::inspector;

pub const LABEL: &str = "What it did";
/// For a person.
pub const THEIRS: &str = "What they did";
pub const ICON: IconName = IconName::ChartGantt;

pub fn way(whose: Whose) -> (Tab, View, Link) {
    (Tab::Logs, View::Security, Subject::Activity(whose).into())
}

pub fn show(whose: Whose, cx: &mut App) {
    let (tab, view, link) = way(whose);
    navigate(tab, view, link, cx);
}

fn label(whose: &Whose) -> &'static str {
    match whose {
        Whose::User(_) => THEIRS,
        _ => LABEL,
    }
}

pub fn menu_item(whose: Whose) -> PopupMenuItem {
    PopupMenuItem::new(label(&whose))
        .icon(Icon::new(ICON))
        .on_click(move |_, _, cx| show(whose.clone(), cx))
}

pub fn action(id: impl Into<ElementId>, whose: Whose) -> Button {
    inspector::action(id, ICON, label(&whose)).on_click(move |_, _, cx| show(whose.clone(), cx))
}
