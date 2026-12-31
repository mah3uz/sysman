use gpui::{
    AnyElement, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement, Styled, Subscription, Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;

use super::can_see::{heading, note, padded, spoken};
use super::{Settings, group, group_title, row};
use crate::data::agent::need::{Assistant, State};
use crate::data::desktop::Program;
use crate::data::marks::clock;
use crate::screens::processes::Icons;
use crate::ui::assistants::{Assistants, Connecting, assistants, how_to, press, steps};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::app_icon::app_icon;
use crate::ui::widgets::mark::{Tone, ToneColour as _, status};
use crate::ui::widgets::state::reading;
use crate::ui::widgets::text::{announced, caption_said};

const INTRO: &str = "An assistant can look further than sysman does by itself, and you can talk with it in Ask. Nothing \
                     is sent to it before you agree. sysman works without one.";
const READY: &str = "Ready to use in Ask.";
const CARD: f32 = 24.;

pub(super) struct Page {
    all: Entity<Assistants>,
    looked: bool,
    connecting: Connecting,
    active: Option<Subscription>,
}

impl Page {
    pub fn new(cx: &mut Context<Settings>) -> Self {
        Icons::want(cx);
        let all = assistants(cx);
        cx.observe(&all, |this: &mut Settings, all, cx| {
            this.assistants.connecting.follow(all.read(cx));
            cx.notify();
        })
        .detach();
        Self {
            all,
            looked: false,
            connecting: Connecting::at_first(),
            active: None,
        }
    }

    /// Another page is shown: nothing is waited for that nobody sees.
    pub fn leave(&mut self) {
        self.connecting.close();
    }
}

impl Settings {
    pub(super) fn assistants_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if !std::mem::replace(&mut self.assistants.looked, true) {
            self.assistants.all.update(cx, |all, cx| all.look(cx));
        }
        self.assistants.active.get_or_insert_with(|| {
            cx.observe_window_activation(window, |this, window, cx| {
                let shown = this.tab == super::Tab::Assistants && window.is_window_active();
                let all = this.assistants.all.read(cx).all().unwrap_or_default();
                if shown && all.iter().any(|a| a.state != State::Connected) {
                    this.assistants.all.update(cx, |all, cx| all.look(cx));
                }
            })
        });
        let mut out = vec![note(INTRO, cx)];
        let Some(all) = self.assistants.all.read(cx).all().map(<[Assistant]>::to_vec) else {
            let looks = reading("Looking which assistants there are…", cx);
            out.push(div().py(rem_px(20.)).child(looks).into_any_element());
            return out;
        };
        let (here, absent): (Vec<_>, Vec<_>) = all.iter().partition(|a| a.is_here());
        let title = div()
            .flex()
            .flex_row()
            .items_end()
            .justify_between()
            .child(group_title("On this computer", cx))
            .child(self.check_again(cx));
        out.push(title.into_any_element());
        let mut rows: Vec<_> = here.into_iter().map(|found| self.entry(found, cx)).collect();
        if rows.is_empty() {
            let none = padded(cx).child(caption_said("There is no assistant on this computer.", cx));
            rows.push(none.into_any_element());
        }
        out.push(group(rows, cx).into_any_element());
        let connected = all.iter().filter(|a| a.state == State::Connected);
        let connected: Vec<_> = connected.map(|a| a.name).collect();
        if connected.len() > 1 {
            out.push(group_title("In Ask", cx).into_any_element());
            out.push(group(vec![row("Use first", self.first(connected, cx), cx)], cx).into_any_element());
        }
        if !absent.is_empty() {
            out.push(group_title("Not on this computer", cx).into_any_element());
            out.extend(absent.into_iter().map(|found| self.absent(found, cx)));
        }
        let came = self.assistants.connecting.came();
        out.extend(
            came.map(|name| {
                announced("assistants-announce", format!("{name} is connected. {READY}")).into_any_element()
            }),
        );
        out
    }

    fn check_again(&self, cx: &Context<Self>) -> Div {
        let all = self.assistants.all.read(cx);
        let press = self.assistants.all.clone();
        let button = Button::new("assistants-check")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::RefreshCw))
            .label("Check again")
            .accessibility_label("Check again which assistants are connected")
            .debug_selector(|| "assistants-check".into())
            .loading(all.checking())
            .disabled(all.checking())
            .on_click(move |_, _, cx| press.update(cx, |all, cx| all.check(cx)));
        let checked = all
            .checked
            .map(|at| caption_said(format!("Checked at {}", clock(at, "%H:%M")), cx));
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(6.))
            .children(checked)
            .child(button)
    }

    fn first(&self, connected: Vec<&'static str>, cx: &Context<Self>) -> impl IntoElement + use<> {
        let first = self.assistants.all.read(cx).first();
        let first = connected
            .iter()
            .find(|name| first.as_deref() == Some(**name))
            .or(connected.first());
        let first = first.copied().unwrap_or_default();
        let all = self.assistants.all.clone();
        Button::new("assistants-first")
            .ghost()
            .small()
            .label(first)
            .accessibility_label(format!("Use first: {first}"))
            .debug_selector(|| "assistants-first".into())
            .child(Icon::new(IconName::ChevronDown).xsmall())
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |mut menu, _, _| {
                for name in connected.clone() {
                    let all = all.clone();
                    menu = menu.item(
                        PopupMenuItem::new(name)
                            .checked(name == first)
                            .on_click(move |_, _, cx| all.update(cx, |all, cx| all.set_first(name, cx))),
                    );
                }
                menu
            })
    }

    fn entry(&self, found: &Assistant, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let connecting = &self.assistants.connecting;
        let (name, open) = (found.name, connecting.is_open(found.name));
        let tone = match found.state {
            State::Connected => Tone::Good,
            _ => Tone::Quiet,
        };
        let this = cx.entity().downgrade();
        let turn = move |cx: &mut gpui::App| {
            this.update(cx, |this, cx| {
                this.assistants.connecting.turn(name, cx);
                cx.notify();
            })
            .ok();
        };
        let value = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(10.))
            .text_color(t.text_secondary)
            .child(status(tone.colour(t), found.state.word()))
            .children(
                found
                    .can_be_connected()
                    .then(|| press("settings", name, open, turn, cx)),
            );
        let why = found.step.as_ref().filter(|_| !found.can_be_connected());
        let why = why.map(|step| step.words.clone());
        let said = why.or((connecting.came() == Some(name)).then(|| READY.to_owned()));
        let spoken_as = format!(
            "{name}: {}. {}",
            found.state.word(),
            said.as_deref().unwrap_or_default()
        );
        let text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(rem_px(6.))
            .child(heading(name, found.maker, value, cx).min_h(rem_px(CARD)))
            .children(said.map(|text| caption_said(text, cx)))
            .children(open.then(|| steps(found, cx)).flatten());
        let icon = app_icon(Program::new(&name.to_lowercase(), ""), &Icons::index(cx), CARD);
        let content = padded(cx).child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(rem_px(12.))
                .child(icon)
                .child(text),
        );
        spoken(&format!("assistant-{name}"), spoken_as.trim_end().to_owned(), content)
    }

    fn absent(&self, found: &Assistant, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let why = found.step.as_ref().filter(|step| step.page.is_none());
        let line = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(7.))
            .px(rem_px(4.))
            .child(caption_said(found.name, cx).text_color(t.text))
            .child(caption_said(found.maker, cx))
            .child(div().flex_1())
            .children(how_to(found, cx));
        let all = div().child(line);
        all.children(why.map(|step| caption_said(step.words.clone(), cx).px(rem_px(4.))))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;
