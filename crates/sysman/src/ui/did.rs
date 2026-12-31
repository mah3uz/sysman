use gpui::{App, AppContext as _, ElementId};
use gpui_component::button::Button;
use gpui_component::menu::PopupMenuItem;
use gpui_component::notification::Notification;
use gpui_component::{Icon, WindowExt};
use gpui_kit_assets::IconName;

use crate::data::activity::Subject as Whose;
use crate::data::logs::user_id;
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

/// Of an account known by its name, whose number is looked up when it is asked for.
pub fn person(id: impl Into<ElementId>, name: &str) -> Option<Button> {
    // what a journal line says instead of a name has a space or none of this
    let named = !name.is_empty() && !name.contains(char::is_whitespace);
    let name = name.to_owned();
    named.then(|| {
        inspector::action(id, ICON, THEIRS).on_click(move |_, window, cx| {
            let asked = name.clone();
            let found = cx.background_spawn(async move { user_id(&asked) });
            let name = name.clone();
            window
                .spawn(cx, async move |cx| {
                    let found = found.await;
                    cx.update(|window, cx| match found {
                        Some(uid) => show(Whose::User(uid), cx),
                        None => window.push_notification(
                            Notification::info(format!(
                                "This computer has no account named {name} now, so what it did cannot be told apart"
                            )),
                            cx,
                        ),
                    })
                    .ok();
                })
                .detach();
        })
    })
}
