use std::collections::BTreeSet;

use gpui::{
    AnyElement, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;

use super::can_see::{heading, note, padded, spoken};
use super::{Settings, footnote, group, group_title, row};
use crate::charts::format::bytes;
use crate::data::agent::setup::{Offer, Step};
use crate::data::assist::none_found;
use crate::data::desktop::Program;
use crate::data::marks::clock;
use crate::screens::processes::Icons;
use crate::ui::assistants::{
    Assistants, Came, Next, assistants, came_of_it, fetches, is_here, is_ready, next_step, progress, removing, state,
};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::app_icon::app_icon;
use crate::ui::widgets::button::{button, named};
use crate::ui::widgets::inspector::{fact, facts_card};
use crate::ui::widgets::mark::{Tone, ToneColour as _, status};
use crate::ui::widgets::permission;
use crate::ui::widgets::state::reading;
use crate::ui::widgets::text::caption_said;

const INTRO: &str = "An assistant can look further than sysman does by itself, and you can talk with it in Ask. Nothing \
                     is sent to it before you agree. sysman works without one.";
const OWN_FOLDER: &str = "What is added here is for you only and stays in a folder of sysman. It comes from the maker, \
                          changes no other program and no settings, and can be removed again. Some assistants need an \
                          account with their maker.";
const CARD: f32 = 24.;
const LABEL: f32 = 96.;

pub(super) struct Page {
    all: Entity<Assistants>,
    looked: bool,
    open: BTreeSet<&'static str>,
}

impl Page {
    pub fn new(cx: &mut Context<Settings>) -> Self {
        Icons::want(cx);
        let all = assistants(cx);
        cx.observe(&all, |_, _, cx| cx.notify()).detach();
        #[cfg(debug_assertions)]
        let open = std::env::var_os("SYSMAN_DEV_HELP_OPEN").map(|_| "Claude");
        #[cfg(not(debug_assertions))]
        let open = None;
        Self {
            all,
            looked: false,
            open: open.into_iter().collect(),
        }
    }
}

impl Settings {
    pub(super) fn assistants_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if !std::mem::replace(&mut self.assistants.looked, true) {
            self.assistants.all.update(cx, |all, cx| all.look(cx));
        }
        let mut out = vec![note(INTRO, cx)];
        let all = self.assistants.all.read(cx);
        let Some(offers) = all.offers().map(<[Offer]>::to_vec) else {
            out.push(
                div()
                    .py(rem_px(20.))
                    .child(reading("Looking which assistants there are…", cx))
                    .into_any_element(),
            );
            return out;
        };
        let (here, more): (Vec<_>, Vec<_>) = offers.iter().partition(|o| is_here(o));
        let mut again = Some(self.check_again(cx));
        if offers.is_empty() {
            let text = padded(cx).child(caption_said(none_found().text, cx));
            out.push(titled("Assistants", again.take(), cx));
            out.push(group(vec![text.into_any_element()], cx).into_any_element());
        }
        for (title, some) in [("On this computer", here), ("Can be added", more)] {
            if !some.is_empty() {
                out.push(titled(title, again.take(), cx));
                let rows = some.into_iter().map(|offer| self.entry(offer, cx)).collect();
                out.push(group(rows, cx).into_any_element());
            }
        }
        let ready: Vec<_> = offers.iter().filter(|o| is_ready(o)).map(|o| o.name).collect();
        if ready.len() > 1 {
            out.push(group_title("In Ask", cx).into_any_element());
            out.push(group(vec![row("Use first", self.first(ready, cx), cx)], cx).into_any_element());
        }
        out.push(footnote(OWN_FOLDER, cx).into_any_element());
        out
    }

    fn check_again(&self, cx: &Context<Self>) -> Div {
        let all = self.assistants.all.read(cx);
        let (checked, checking, busy) = (all.checked, all.checking(), all.busy());
        let press = self.assistants.all.clone();
        let button = Button::new("assistants-check")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::RefreshCw))
            .label("Check again")
            .accessibility_label("Check again which assistants are ready")
            .debug_selector(|| "assistants-check".into())
            .loading(checking)
            .disabled(checking || busy)
            .on_click(move |_, _, cx| press.update(cx, |all, cx| all.check(cx)));
        let checked = checked.map(|at| caption_said(format!("Checked at {}", clock(at, "%H:%M")), cx));
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(6.))
            .children(checked)
            .child(button)
    }

    fn first(&self, ready: Vec<&'static str>, cx: &Context<Self>) -> impl IntoElement + use<> {
        let first = self.assistants.all.read(cx).first();
        let first = ready
            .iter()
            .find(|name| first.as_deref() == Some(**name))
            .or(ready.first());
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
                for name in ready.clone() {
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

    fn entry(&self, offer: &Offer, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let entity = &self.assistants.all;
        let all = entity.read(cx);
        let name = offer.name;
        let (tone, word) = state(all, offer);
        let works = all.at_work() == Some(name);
        let step = (!works && !all.removes(name))
            .then(|| next_step("settings", entity, offer, cx))
            .flatten();
        let value = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(10.))
            .text_color(t.text_secondary)
            .child(status(tone.colour(t), word))
            .children(step)
            .children(self.unfold(offer, cx));
        let mut said = format!("{name}: {word}.");
        let mut lines: Vec<AnyElement> = Vec::new();
        if let Some(going) = progress("settings", entity, cx).filter(|_| works) {
            let phase = all.progress().map(|now| now.phase.text()).unwrap_or_default();
            said = format!("{said} {phase}.");
            lines.push(going.into_any_element());
        } else {
            let came = all.came(name).map(|came| (came_of_it(name, came), came));
            if let Some(((icon, tone, text), _)) = &came {
                said = format!("{said} {text}");
                let tint = (*tone != Tone::Quiet).then(|| tone.colour(t));
                lines.push(permission::note(*icon, tint, text.clone(), cx).into_any_element());
            }
            let failed = matches!(came, Some((_, Came::Failed(_) | Came::Silent(_))));
            if let Some(text) = about(all, offer).filter(|_| !failed) {
                said = format!("{said} {text}");
                lines.push(caption_said(text, cx).into_any_element());
            }
        }
        let text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(rem_px(4.))
            .child(heading(name, offer.maker, value, cx).min_h(rem_px(CARD)))
            .children(lines)
            .children(self.details(offer, cx));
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
        spoken(&format!("assistant-{name}"), said, content)
    }

    fn unfold(&self, offer: &Offer, cx: &Context<Self>) -> Option<Button> {
        let name = offer.name;
        let open = self.assistants.open.contains(name);
        let icon = if open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let press = named(
            Button::new(format!("assistant-details-{name}")).ghost().xsmall(),
            format!("Details of {name}"),
        );
        let press = press
            .icon(Icon::new(icon))
            .toggled(open)
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.assistants.open.remove(name) {
                    this.assistants.open.insert(name);
                }
                cx.notify();
            }));
        (!facts(offer).is_empty()).then_some(press)
    }

    fn details(&self, offer: &Offer, cx: &Context<Self>) -> Option<Div> {
        self.assistants.open.contains(offer.name).then(|| {
            let facts = facts(offer)
                .into_iter()
                .map(|(label, value)| fact(label, value, LABEL, cx));
            facts_card(cx).children(facts).children(self.take_away(offer, cx))
        })
    }

    fn take_away(&self, offer: &Offer, cx: &Context<Self>) -> Option<Div> {
        let installed = offer.installed.clone()?;
        let name = offer.name;
        let all = self.assistants.all.clone();
        let label = if installed.connector_only {
            "Disconnect…"
        } else {
            "Remove…"
        };
        let press = button(format!("assistant-remove-{name}"), label, cx)
            .accessibility_label(format!("{} {name}", label.trim_end_matches('…')))
            .debug_selector(move || format!("assistant-remove-{name}"))
            .disabled(all.read(cx).busy())
            .on_click(move |_, window: &mut Window, cx| {
                let all = all.clone();
                removing(name, &installed).ask(move |_, cx| all.update(cx, |all, cx| all.remove(name, cx)), window, cx);
            });
        Some(div().flex().pt(px(2.)).child(press))
    }
}

fn titled(title: &'static str, end: Option<Div>, cx: &gpui::App) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_end()
        .justify_between()
        .child(group_title(title, cx))
        .when_some(end, |d, end| d.child(end))
        .into_any_element()
}

/// The folders and parts, which most people never need.
fn facts(offer: &Offer) -> Vec<(&'static str, String)> {
    let path = |path: &std::path::Path| path.display().to_string();
    let mut facts = Vec::new();
    facts.extend(offer.program.as_deref().map(|p| ("Your own", path(p))));
    if let Some(own) = &offer.installed {
        let what = if own.connector_only { "Connector" } else { "Installed" };
        facts.push((what, format!("Version {}, in {}", own.version, path(&own.folder))));
    }
    if let Some(download) = &offer.download {
        for part in &download.parts {
            let size = bytes(part.bytes as f64);
            facts.push(("Fetches", format!("{} from {}, {size}", part.what, part.from)));
        }
        facts.push(("Into", path(&download.into)));
    }
    facts
}

/// What the button beside it will do, or why there is none.
fn about(all: &Assistants, offer: &Offer) -> Option<String> {
    if let Step::Problem(why) = &offer.step {
        return Some(why.text());
    }
    match all.next(offer)? {
        Next::SignIn => Some(format!("It needs your account with {}.", offer.maker)),
        _ => offer.download.as_ref().map(fetches),
    }
}

#[cfg(test)]
mod tests;
