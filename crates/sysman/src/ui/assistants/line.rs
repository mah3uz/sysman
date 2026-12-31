use gpui::{AnyElement, App, Div, Entity, InteractiveElement, ParentElement, Styled, div, prelude::FluentBuilder, px};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::{Assistants, Came, came_of_it, fetches, next_step, progress};
use crate::ui::settings;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::button;
use crate::ui::widgets::mark::{Tone, ToneColour as _};
use crate::ui::widgets::text::{body_said, caption_said, footnote_said};

/// The way to an assistant from a place outside Settings.
pub struct Line<'a> {
    pub place: &'static str,
    pub all: &'a Entity<Assistants>,
    /// What to do once one is ready, where that is still to be said here.
    pub ready: Option<&'static str>,
    pub close: Option<AnyElement>,
    /// Among the steps below an answer, which have no icons.
    pub as_step: bool,
}

/// `None` where one is ready, and as long as it is not known which there are.
pub fn line(line: Line, cx: &App) -> Option<Div> {
    let Line {
        place,
        all,
        ready,
        close,
        as_step,
    } = line;
    let t = theme(cx);
    let this = all.read(cx);
    let row = |icon: IconName, tone: Tone, texts: Div| {
        let tint = match tone {
            Tone::Quiet => t.text_secondary,
            tone => t.ink(tone.colour(t)),
        };
        let icon = Icon::new(icon).small().flex_shrink_0().mt(px(3.)).text_color(tint);
        let said = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_start()
            .gap(rem_px(8.))
            .children((!as_step || tone != Tone::Quiet).then_some(icon))
            .child(texts.flex_1().min_w_0());
        div()
            .debug_selector(move || place.into())
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(8.))
            .child(said)
    };
    let texts = |title: String, detail: Option<String>| {
        let detail = detail.map(|text| match as_step {
            true => footnote_said(text, cx),
            false => caption_said(text, cx),
        });
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(body_said(title, cx).when(as_step, |d| d.font_weight(t.weight_medium)))
            .children(detail)
    };
    if let Some(name) = this.at_work() {
        let texts = texts(format!("Setting up {name}"), None).children(progress(place, all, cx));
        return Some(row(IconName::Bot, Tone::Quiet, texts));
    }
    if !this.none_ready() {
        let name = this.just_ready()?;
        let texts = texts(format!("{name} is ready. {}", ready?), None);
        return Some(row(IconName::CircleCheck, Tone::Good, texts).children(close));
    }
    let Some(offer) = this.to_connect() else {
        let choose = button(place, "Choose", cx)
            .accessibility_label("Choose an assistant in Settings")
            .debug_selector(|| "assistant-choose".into())
            .on_click(|_, _, cx| settings::open_assistants(cx));
        let texts = texts("Add an assistant to look further.".into(), None);
        return Some(row(IconName::Bot, Tone::Quiet, texts).child(choose).children(close));
    };
    let name = offer.name;
    let press = next_step(place, all, offer, cx);
    let (icon, tone, texts) = match this.came(name) {
        Some(came @ (Came::Failed(_) | Came::Stopped)) => {
            let (icon, tone, text) = came_of_it(name, came);
            let title = match came {
                Came::Stopped => format!("{name} is not connected yet."),
                _ => format!("{name} could not be connected."),
            };
            (icon, tone, texts(title, Some(text)))
        }
        _ => {
            let title = format!("{name} is on this computer. Connect it to let it look further.");
            (
                IconName::Bot,
                Tone::Quiet,
                texts(title, offer.download.as_ref().map(fetches)),
            )
        }
    };
    Some(row(icon, tone, texts).children(press).children(close))
}
