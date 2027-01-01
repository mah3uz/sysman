use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, App, ClickEvent, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Task, div,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::{Assistants, assistants};
use crate::data::agent::local::NAME as LOCAL;
use crate::data::agent::need::{Assistant, State};
use crate::ui::theme::rem_px;
use crate::ui::widgets::button::button;
use crate::ui::widgets::state::{spinner, to_copy};
use crate::ui::widgets::text::{caption, caption_said};

pub const EVERY: Duration = Duration::from_secs(2);

/// What one place shows of connecting. The looking ends when it is closed or dropped.
#[derive(Default)]
pub struct Connecting {
    open: Option<(&'static str, Task<()>)>,
    came: Option<&'static str>,
}

impl Connecting {
    pub fn at_first() -> Self {
        #[cfg(debug_assertions)]
        if let Some(scene) = super::scene::scene() {
            let open = match scene {
                "waiting" | "node" => Some("Claude"),
                "old" => Some("OpenCode"),
                _ => None,
            };
            return Self {
                open: open.map(|name| (name, Task::ready(()))),
                came: (scene == "done").then_some("Claude"),
            };
        }
        Self::default()
    }

    pub fn any(&self) -> bool {
        self.open.is_some()
    }

    pub fn is_open(&self, name: &str) -> bool {
        self.open.as_ref().is_some_and(|(open, _)| *open == name)
    }

    /// The one that was connected while it was open here.
    pub fn came(&self) -> Option<&'static str> {
        self.came
    }

    pub fn turn(&mut self, name: &'static str, cx: &mut App) {
        let was_open = self.is_open(name);
        self.close();
        if !was_open {
            self.open = Some((name, wait(name, cx)));
        }
    }

    pub fn close(&mut self) {
        (self.open, self.came) = (None, None);
    }

    /// To be called whenever `all` changed.
    pub fn follow(&mut self, all: &Assistants) {
        let Some((name, _)) = self.open else { return };
        match all.state(name) {
            Some(State::Connected) => (self.open, self.came) = (None, Some(name)),
            Some(State::Absent) | None => self.close(),
            Some(_) => {}
        }
    }
}

/// Only that one file is looked for; what is there is judged as at any other time.
fn wait(name: &'static str, cx: &mut App) -> Task<()> {
    let all = assistants(cx);
    if all.read(cx).state(name) != Some(State::NotConnected) {
        return Task::ready(());
    }
    let there = all.read(cx).ways.there.clone();
    cx.spawn(async move |cx| {
        let mut before = false;
        loop {
            let there = there.clone();
            let now = cx.background_executor().spawn(async move { there(name) }).await;
            if now && !before {
                all.update(cx, |all, cx| all.look(cx));
            }
            before = now;
            cx.background_executor().timer(EVERY).await;
        }
    })
}

/// The name of the one that is used, which opens a menu of all.
pub fn one_of(
    id: &'static str,
    what: &str,
    now: &'static str,
    all: Vec<&'static str>,
    pick: impl Fn(&'static str, &mut App) + 'static,
) -> AnyElement {
    let pick = Rc::new(pick);
    Button::new(id)
        .ghost()
        .small()
        .label(now)
        .accessibility_label(format!("{what}: {now}"))
        .debug_selector(move || id.into())
        .child(Icon::new(IconName::ChevronDown).xsmall())
        .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
            all.iter().fold(menu, |menu, &name| {
                let pick = pick.clone();
                let item = PopupMenuItem::new(name).checked(name == now);
                menu.item(item.on_click(move |_, _, cx| pick(name, cx)))
            })
        })
        .into_any_element()
}

/// Opens and closes [`steps`].
pub fn press(place: &str, name: &'static str, open: bool, turn: impl Fn(&mut App) + 'static, cx: &App) -> Button {
    let (label, said) = match open {
        true => ("Cancel", format!("Cancel connecting {name}")),
        false => ("Connect", format!("Connect {name}")),
    };
    button(SharedString::from(format!("{place}-{name}")), label, cx)
        .accessibility_label(said)
        .debug_selector(move || format!("assistant-{name}"))
        .on_click(move |click: &ClickEvent, _, cx| {
            // the second click of two must not close what the first one opened
            if click.click_count() < 2 {
                turn(cx);
            }
        })
}

/// What the user does to connect it, and that sysman waits for that.
pub fn steps(found: &Assistant, cx: &App) -> Option<impl IntoElement + use<>> {
    let step = found.step.as_ref()?;
    let waiting = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(7.))
        .child(spinner(cx))
        .child(caption_said("Waiting for it…", cx));
    let all = div()
        .id("assistant-steps")
        .debug_selector(|| "assistant-steps".into())
        .role(Role::Group)
        .aria_label(step.words.clone())
        .flex()
        .flex_col()
        .items_start()
        .gap(rem_px(6.))
        .child(caption_said(step.words.clone(), cx))
        .children(step.command.clone().map(|command| to_copy(command, cx).max_w_full()))
        .children(how_to(found, cx))
        .children((found.state == State::NotConnected).then_some(waiting));
    Some(all.test_support())
}

/// The page of its maker, opened in the browser.
pub fn how_to(found: &Assistant, cx: &App) -> Option<Button> {
    let page = found.step.as_ref()?.page?;
    let name = found.name;
    let (label, of) = match name {
        LOCAL => ("How to install OpenCode", "OpenCode"),
        _ => ("How to install", name),
    };
    let link = Button::new(SharedString::from(format!("assistant-page-{name}")))
        .ghost()
        .xsmall()
        .icon(Icon::new(IconName::ExternalLink))
        .child(caption(label, cx))
        .accessibility_label(format!("How to install {of}, in the browser"))
        .debug_selector(move || format!("assistant-page-{name}"))
        .on_click(move |_, _, cx| cx.open_url(page));
    Some(link)
}
