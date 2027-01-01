use gpui::{App, Div, ElementId, SharedString, Stateful};
use gpui_component::Icon;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit_assets::IconName;

use crate::ui::widgets::chip::button_on_hover;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dismiss {
    /// What has happened so far.
    UntilNext,
    /// What lasts, for as long as it is as it is now.
    UntilChanged,
    Never,
    TakeBack,
}

impl Dismiss {
    pub fn label(self) -> &'static str {
        match self {
            Dismiss::UntilNext => "Dismiss until it happens again",
            Dismiss::UntilChanged => "Dismiss until it changes",
            Dismiss::Never => "Never show this again",
            Dismiss::TakeBack => "Show again",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Dismiss::UntilNext | Dismiss::UntilChanged => IconName::X,
            Dismiss::Never => IconName::EyeOff,
            Dismiss::TakeBack => IconName::Undo2,
        }
    }
}

/// A [`button_on_hover`] for the first choice of the menu.
pub fn button(id: impl Into<ElementId>, how: Dismiss, group: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let name = match how {
        Dismiss::TakeBack => how.label(),
        _ => "Dismiss",
    };
    button_on_hover(id, how.icon(), name, group, cx)
}

pub fn choices(
    menu: PopupMenu,
    offered: &[Dismiss],
    choose: impl Fn(Dismiss, &mut App) + Clone + 'static,
) -> PopupMenu {
    offered.iter().fold(menu, |menu, &how| {
        let choose = choose.clone();
        let item = PopupMenuItem::new(how.label()).icon(Icon::new(how.icon()));
        menu.item(item.on_click(move |_, _, cx| choose(how, cx)))
    })
}
