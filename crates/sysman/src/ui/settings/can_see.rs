use std::time::Instant;

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;

use super::{POLL, ROW_LABEL, Settings, Tab, Target, group, group_title, revealed};
use crate::data::live::Conn;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::answer::bullet;
use crate::ui::widgets::button::button;
use crate::ui::widgets::mark::status;
use crate::ui::widgets::state;
use crate::ui::widgets::text::{caption, caption_said};

mod facts;
#[cfg(any(test, debug_assertions))]
mod made_up;
#[cfg(not(test))]
mod reading;
mod rows;
#[cfg(test)]
mod tests;

use facts::{Facts, Read, Systemd};
use rows::{Kept, NOT_KEPT, OWN, Place, Row, STAYS, State, Step, TO_ASSISTANT};

const INTRO: &str = "What sysman reads on this computer, what is missing and how to change that. Opening this page \
                     starts nothing and asks for no rights.";

pub(super) struct CanSee {
    read: Option<Read>,
    asked: Option<Instant>,
    asking: bool,
    /// Whether the collector was there when it was read.
    connected: bool,
    reader: fn() -> Read,
    #[cfg(any(test, debug_assertions))]
    scene: Option<fn() -> Facts>,
}

impl Default for CanSee {
    fn default() -> Self {
        Self {
            read: None,
            asked: None,
            asking: false,
            connected: false,
            #[cfg(not(test))]
            reader: reading::read,
            #[cfg(test)]
            reader: made_up::read,
            #[cfg(any(test, debug_assertions))]
            scene: std::env::var("SYSMAN_DEV_SEES")
                .ok()
                .and_then(|name| made_up::named(&name)),
        }
    }
}

impl From<Place> for Target {
    fn from(place: Place) -> Self {
        match place {
            Place::Collector => Self::Page(Tab::Collector),
            Place::Connections => Self::Connections,
            Place::Storage => Self::Page(Tab::Storage),
            Place::Modules => Self::Page(Tab::Modules),
            Place::Alerts => Self::Page(Tab::Alerts),
            Place::Helper => Self::Helper,
            Place::Assistants => Self::Page(Tab::Assistants),
        }
    }
}

impl Settings {
    /// Again after a while, and at once when the collector comes or goes.
    fn look_again(&mut self, cx: &mut Context<Self>) {
        let connected = self.live.read(cx).conn == Conn::Connected;
        let see = &mut self.can_see;
        let due = see.asked.is_none_or(|at| at.elapsed() >= POLL) || see.connected != connected;
        if see.asking || !due {
            return;
        }
        (see.asking, see.connected, see.asked) = (true, connected, Some(Instant::now()));
        let reader = see.reader;
        let task = cx.background_executor().spawn(async move { reader() });
        cx.spawn(async move |this, cx| {
            let read = task.await;
            this.update(cx, |this, cx| {
                this.can_see.asking = false;
                this.can_see.read = Some(read);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn facts(&self, cx: &Context<Self>) -> Facts {
        #[cfg(any(test, debug_assertions))]
        if let Some(scene) = self.can_see.scene {
            return scene();
        }
        Facts::of(
            self.live.read(cx),
            Systemd::of(&self.collector),
            Systemd::of(&self.helper),
            self.can_see.read.clone(),
        )
    }

    pub(super) fn can_see_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.look_again(cx);
        let facts = self.facts(cx);
        let kept = match rows::kept(&facts) {
            Some(kept) => kept.iter().map(|kept| self.kept_row(kept, cx)).collect(),
            None => {
                let text = facts.read.as_ref().map_or(State::Checking.word(), |_| rows::UNREAD);
                vec![padded(cx).child(caption_said(text, cx)).into_any_element()]
            }
        };
        let mut not = padded(cx).gap(rem_px(4.));
        for text in NOT_KEPT {
            not = not.child(bullet(text, cx));
        }
        vec![
            group_title("What sysman can see", cx).into_any_element(),
            note(INTRO, cx),
            group(
                rows::rows(&facts).iter().map(|row| self.seen_row(row, cx)).collect(),
                cx,
            )
            .into_any_element(),
            note(TO_ASSISTANT, cx),
            group_title("What it keeps", cx).into_any_element(),
            note(STAYS, cx),
            group(kept, cx).into_any_element(),
            note(OWN, cx),
            group_title("What it never records", cx).into_any_element(),
            group(vec![not.into_any_element()], cx).into_any_element(),
        ]
    }

    fn seen_row(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let (green, orange, quiet, text) = (t.green, t.orange, t.text_tertiary, t.text);
        let dot = match row.state {
            state if state.full() => green,
            // the one part that is not optional
            State::Off if row.known_as == rows::COLLECTOR => orange,
            _ => quiet,
        };
        let state = div().text_color(t.text_secondary).child(status(dot, row.state.word()));
        let mut steps = Vec::new();
        for step in &row.change {
            steps.push(match step {
                Step::Say(text) => caption_said(text.clone(), cx).into_any_element(),
                Step::Run(command) => div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(4.))
                    .children(state::command(command.clone(), cx))
                    .into_any_element(),
                Step::Open(label, place) => self.way(label, format!("{label}: {}", row.name), *place, cx),
            });
        }
        let content = padded(cx)
            .gap(rem_px(4.))
            .child(heading(row.name, row.known_as, state, cx))
            .child(caption(row.about.clone(), cx))
            .when_some(row.missing.clone(), |d, missing| {
                d.child(caption_said(missing, cx).text_color(text))
            })
            .when(!steps.is_empty(), |d| {
                d.child(div().flex().flex_col().items_start().gap(rem_px(5.)).children(steps))
            });
        spoken(
            row.name,
            format!("{}: {}. {}", row.name, row.state.word(), row.about),
            content,
        )
    }

    fn kept_row(&self, kept: &Kept, cx: &mut Context<Self>) -> AnyElement {
        let size = div().text_color(theme(cx).text_secondary).child(kept.size());
        let content = padded(cx)
            .gap(rem_px(4.))
            .child(heading(kept.name, "", size, cx))
            .child(caption(kept.what.clone(), cx))
            .child(div().flex().child(self.way(
                "Change",
                format!("Change what is kept: {}", kept.name),
                kept.change,
                cx,
            )));
        let said = format!("{}: {} Space: {}", kept.name, kept.what, kept.size());
        spoken(&format!("kept-{}", kept.name), said, content)
    }

    fn way(&self, label: &'static str, name: String, place: Place, cx: &mut Context<Self>) -> AnyElement {
        button(SharedString::from(name.clone()), label, cx)
            .accessibility_label(name)
            .on_click(cx.listener(move |this, _, window, cx| this.go_to(place.into(), window, cx)))
            .into_any_element()
    }
}

pub(super) fn note(text: &'static str, cx: &gpui::App) -> AnyElement {
    div().px(rem_px(4.)).child(caption_said(text, cx)).into_any_element()
}

pub(super) fn padded(cx: &gpui::App) -> Div {
    div()
        .flex()
        .flex_col()
        .px(rem_px(12.))
        .py(rem_px(9.))
        .text_color(theme(cx).text)
}

/// A name with its value at the right, and small beside it what it is called by those who know such things.
pub(super) fn heading(name: &'static str, known_as: &'static str, value: Div, cx: &gpui::App) -> Div {
    let t = theme(cx);
    let known_as = div()
        .text_size(t.small_caption)
        .text_color(t.text_tertiary)
        .child(known_as);
    let name = div()
        .flex_1()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_x(rem_px(7.))
        .child(name)
        .child(known_as);
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(rem_px(7.))
        .text_size(rem_px(ROW_LABEL))
        .child(name)
        .child(value.flex_shrink_0())
}

pub(super) fn spoken(id: &str, name: String, content: Div) -> AnyElement {
    let id = SharedString::from(id.to_owned());
    let row = div()
        .id(id.clone())
        .role(Role::Group)
        .aria_label(name)
        .child(content)
        .test_support();
    revealed(id, row)
}
