use gpui::{AnyElement, Context, Div, InteractiveElement, ParentElement, Styled, div, prelude::FluentBuilder, px};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::AskScreen;
use crate::data::agent::need::State;
use crate::ui::assistants::{press, steps};
use crate::ui::settings;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::button;
use crate::ui::widgets::text::body_said;

impl AskScreen {
    /// `as_step`: among the steps below an answer, which have no icons.
    pub(super) fn way_to_one(
        &self,
        place: &'static str,
        as_step: bool,
        close: Option<AnyElement>,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let t = theme(cx);
        let all = self.assistants.read(cx);
        let row = |icon: IconName, tint, text: String| {
            let text = body_said(text, cx).when(as_step, |d| d.font_weight(t.weight_medium));
            div()
                .debug_selector(move || place.into())
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(8.))
                .children((!as_step).then(|| Icon::new(icon).small().flex_shrink_0().text_color(tint)))
                .child(text.flex_1().min_w_0())
        };
        if let Some(name) = self.connecting.came() {
            let text = format!("{name} is connected. Ask a question, then continue with it.");
            return Some(row(IconName::CircleCheck, t.ink(t.green), text).children(close));
        }
        if !all.none_connected() {
            return None;
        }
        let Some(found) = all.to_connect() else {
            let choose = button(place, "Choose", cx)
                .accessibility_label("Choose an assistant in Settings")
                .debug_selector(|| "assistant-choose".into())
                .on_click(|_, _, cx| settings::open_assistants(cx));
            let text = "Add an assistant to look further.".into();
            return Some(row(IconName::Bot, t.text_secondary, text).child(choose).children(close));
        };
        let (name, open) = (found.name, self.connecting.is_open(found.name));
        let text = match found.state {
            State::NotConnected => format!("{name} is on this computer. One command connects it."),
            _ => format!("{name} is on this computer, but can't be used yet."),
        };
        let this = cx.entity().downgrade();
        let turn = move |cx: &mut gpui::App| {
            this.update(cx, |this, cx| {
                this.connecting.turn(name, cx);
                cx.notify();
            })
            .ok();
        };
        let line = row(IconName::Bot, t.text_secondary, text)
            .child(press(place, name, open, turn, cx))
            .children(close);
        let steps = open.then(|| steps(found, cx)).flatten();
        let steps = steps.map(|steps| div().child(steps).when(!as_step, |d| d.pl(rem_px(22.))));
        Some(div().flex().flex_col().gap(px(6.)).child(line).children(steps))
    }
}
