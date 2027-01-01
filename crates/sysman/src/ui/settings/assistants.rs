use gpui::{
    AnyElement, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement, Styled, Subscription, Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::DropdownMenu;
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;

use super::can_see::{heading, note as said_above, padded, spoken};
use super::{Settings, group, group_title, row};
use crate::data::agent::local::{Local, NAME, more_context};
use crate::data::agent::need::{self, Assistant, State};
use crate::data::desktop::Program;
use crate::data::marks::clock;
use crate::screens::processes::Icons;
use crate::ui::assistants::local as model;
use crate::ui::assistants::{Assistants, Connecting, assistants, how_to, one_of, press, steps};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::app_icon::{app_icon, no_app_icon};
use crate::ui::widgets::button::button;
use crate::ui::widgets::fold::fold;
use crate::ui::widgets::mark::{Tone, ToneColour as _, status};
use crate::ui::widgets::permission::note;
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
    /// Whether how to give Ollama more context is shown.
    context: bool,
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
            context: false,
            active: None,
        }
    }

    /// Another page is shown: nothing is waited for that nobody sees.
    pub fn leave(&mut self) {
        self.connecting.close();
        self.looked = false;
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
                if shown {
                    this.assistants.all.update(cx, |all, cx| all.look(cx));
                }
            })
        });
        let mut out = vec![said_above(INTRO, cx)];
        let known = self.assistants.all.read(cx);
        let Some((all, local)) = known.all().map(<[Assistant]>::to_vec).zip(known.local().cloned()) else {
            let looks = reading("Looking which assistants there are…", cx);
            out.push(div().py(rem_px(20.)).child(looks).into_any_element());
            return out;
        };
        let model = need::of_local(&local);
        let (here, mut absent): (Vec<_>, Vec<_>) = all.iter().partition(|a| a.is_here());
        let title = div()
            .flex()
            .flex_row()
            .items_end()
            .justify_between()
            .child(group_title("On this computer", cx))
            .child(self.check_again(cx));
        out.push(title.into_any_element());
        let mut rows: Vec<_> = here.into_iter().map(|found| self.entry(found, cx)).collect();
        if model.is_here() {
            rows.push(self.local(&local, &model, cx));
        } else {
            absent.push(&model);
        }
        if rows.is_empty() {
            let none = padded(cx).child(caption_said("There is no assistant on this computer.", cx));
            rows.push(none.into_any_element());
        }
        out.push(group(rows, cx).into_any_element());
        let connected = all.iter().filter(|a| a.state == State::Connected);
        let mut connected: Vec<_> = connected.map(|a| a.name).collect();
        let first = self.assistants.all.read(cx).first();
        // also while it can't be used, as Ask takes no other in its place
        if model.state == State::Connected || first.as_deref() == Some(NAME) {
            connected.push(NAME);
        }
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

    fn first(&self, names: Vec<&'static str>, cx: &Context<Self>) -> AnyElement {
        let first = self.assistants.all.read(cx).first();
        let first = names
            .iter()
            .find(|name| first.as_deref() == Some(**name))
            .or(names.first());
        let all = self.assistants.all.clone();
        one_of(
            "assistants-first",
            "Use first",
            first.copied().unwrap_or_default(),
            names,
            move |name, cx| all.update(cx, |all, cx| all.set_first(name, cx)),
        )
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
        let below = said.map(|text| caption_said(text, cx).into_any_element());
        let steps = open.then(|| steps(found, cx)).flatten();
        let below = below.into_iter().chain(steps.map(IntoElement::into_any_element));
        let icon = app_icon(Program::new(&name.to_lowercase(), ""), &Icons::index(cx), CARD);
        laid_out(found, icon, value, below.collect(), spoken_as, cx)
    }

    fn local(&self, local: &Local, found: &Assistant, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let all = &self.assistants.all;
        let choosing = all.read(cx).choosing();
        let (tone, word) = match found.state {
            _ if choosing => (Tone::Quiet, "Checking…"),
            State::Connected => (Tone::Good, found.state.word()),
            _ => (Tone::Quiet, found.state.word()),
        };
        let value = div().text_color(t.text_secondary).child(status(tone.colour(t), word));
        let words = found.step.as_ref().filter(|_| !choosing);
        let words = words.map(|step| model::lacks(&step.words));
        let spoken_as = format!(
            "{}: {word}. {} {}",
            found.name,
            model::STAYS,
            words.as_deref().unwrap_or_default()
        );
        let models = local.servers.iter().any(|server| !server.models.is_empty());
        let models = models.then(|| {
            let (local, all) = (local.clone(), all.clone());
            let now = model::called(&local).unwrap_or_else(|| "None can be used".into());
            let choice = button("assistants-model", now.clone(), cx)
                .accessibility_label(format!("Model: {now}"))
                .debug_selector(|| "assistants-model".into())
                .dropdown_caret(true)
                .dropdown_menu_with_anchor(gpui::Anchor::TopLeft, move |menu, _, _| model::menu(&local, &all, menu));
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(8.))
                .child(caption_said("Model", cx))
                .child(choice)
                .into_any_element()
        });
        let warning = model::said(local).filter(|_| !choosing).map(|(tone, text)| {
            let (icon, tint) = match tone {
                Tone::Warning => (IconName::TriangleAlert, Some(tone.colour(t))),
                _ => (IconName::Info, None),
            };
            note(icon, tint, text, cx).into_any_element()
        });
        let context = (!choosing && model::wants_context(local)).then(|| {
            let (open, this) = (self.assistants.context, cx.entity().downgrade());
            let line = fold("assistants-context", "Give Ollama more context", open, move |_, cx| {
                this.update(cx, |this, cx| {
                    this.assistants.context = !this.assistants.context;
                    cx.notify();
                })
                .ok();
            });
            let how = open.then(|| caption_said(more_context(), cx));
            div()
                .flex()
                .flex_col()
                .gap(rem_px(4.))
                .child(line.ml_0())
                .children(how)
                .into_any_element()
        });
        let words = words.map(|words| caption_said(words, cx).text_color(t.text).into_any_element());
        let way = found.step.as_ref().and_then(|_| how_to(found, cx));
        let below = [
            Some(caption_said(model::STAYS, cx).into_any_element()),
            words,
            way.map(IntoElement::into_any_element),
            models,
            warning,
            context,
        ];
        let icon = no_app_icon(IconName::Monitor, CARD);
        laid_out(found, icon, value, below.into_iter().flatten().collect(), spoken_as, cx)
    }

    fn absent(&self, found: &Assistant, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let is_local = found.name == NAME;
        let why = found.step.as_ref().filter(|step| step.page.is_none() || is_local);
        let why = why.map(|step| match is_local {
            true => format!("{} {}", model::STAYS, step.words),
            false => step.words.clone(),
        });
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
        all.children(why.map(|why| caption_said(why, cx).px(rem_px(4.))))
            .into_any_element()
    }
}

fn laid_out(
    found: &Assistant,
    icon: AnyElement,
    value: Div,
    below: Vec<AnyElement>,
    spoken_as: String,
    cx: &Context<Settings>,
) -> AnyElement {
    let text = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(rem_px(6.))
        .child(heading(found.name, found.maker, value, cx).min_h(rem_px(CARD)))
        .children(below);
    let content = padded(cx).child(
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(rem_px(12.))
            .child(icon)
            .child(text),
    );
    let id = format!("assistant-{}", found.name);
    spoken(&id, spoken_as.trim_end().to_owned(), content)
}

#[cfg(test)]
mod tests;
