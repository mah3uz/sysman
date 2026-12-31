use gpui::prelude::FluentBuilder as _;
use gpui::{Anchor, AnyElement, Context, InteractiveElement, IntoElement, ParentElement, Styled, div};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::Logs;
use super::model::Span;
use crate::data::logs::{Command, Moment, journalctl, now_us};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::popover::{PRESSING, popover};
use crate::ui::widgets::state::command;

const WIDTH: f32 = 400.;

impl Logs {
    fn journalctl(&self) -> Command {
        let range = match &self.span {
            Span::Last(r) => {
                let ago = r.span_s() as u64 * 1_000_000;
                let since = Moment {
                    us: now_us().saturating_sub(ago),
                    ago_us: Some(ago),
                };
                (Some(since), None)
            }
            Span::ThisBoot => (None, Some(String::new())),
            Span::Boot(id) => (None, Some(id.clone())),
            Span::Exact { .. } => (None, None),
        };
        journalctl(&self.query, &self.text, range, &self.scan.index(), &self.tz)
    }

    pub(super) fn command_button(&self, cx: &Context<Self>) -> AnyElement {
        if !self.has_journal() {
            return div().into_any_element();
        }
        let me = cx.entity().downgrade();
        let button = Button::new("logs-command-open")
            .ghost()
            .small()
            .icon(Icon::new(IconName::SquareTerminal))
            .map(|b| crate::ui::widgets::button::named(b, "Copy as journalctl"));
        popover("logs-command", theme(cx))
            .anchor(Anchor::TopRight)
            .trigger(button)
            .content(move |_, _, cx| match me.upgrade() {
                Some(logs) => command_panel(logs.read(cx).journalctl(), cx),
                None => div().into_any_element(),
            })
            .into_any_element()
    }
}

fn command_panel(asked: Command, cx: &gpui::App) -> AnyElement {
    let t = theme(cx);
    let exact = asked.is_exact();
    let left = (!asked.leaves_out.is_empty()).then(|| format!("Leaves out {}.", asked.leaves_out.join(", ")));
    div()
        .w(rem_px(WIDTH))
        .key_context(PRESSING)
        .flex()
        .flex_col()
        .gap(rem_px(8.))
        .text_size(t.caption)
        .child(
            div()
                .font_weight(t.weight_semibold)
                .child("The same entries in a terminal"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(rem_px(6.))
                .children(command(asked.line, cx)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(rem_px(3.))
                .text_color(t.text_secondary)
                .child(if exact {
                    "Exact: it shows what this list shows."
                } else {
                    "Approximate: it differs from this list."
                })
                .children(left)
                .children(asked.notes),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use crate::screens::logs::testing::{entries, open};
    use crate::ui::shell::settle;
    use crate::ui::widgets::{met, press};

    #[gpui::test]
    fn the_command_is_copied_by_keys_alone(cx: &mut TestAppContext) {
        let (_, cx) = open(entries(), cx);
        cx.update(|window, _| window.activate_window());
        let button = met(cx)
            .into_iter()
            .find(|e| e.label() == Some("Copy as journalctl"))
            .expect("the button is named");
        cx.simulate_click(button.bounds().center(), gpui::Modifiers::default());
        settle(cx);
        press("tab", cx);
        press("enter", cx);
        let copied = cx.read_from_clipboard().and_then(|c| c.text());
        assert!(
            copied.is_some_and(|c| c.starts_with("journalctl")),
            "Enter only closed the panel"
        );
    }
}
