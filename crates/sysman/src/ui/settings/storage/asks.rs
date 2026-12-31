use gpui::{AnyElement, App, Context, IntoElement, Styled, WeakEntity, Window};
use gpui_component::switch::Switch;

use super::{Storage, footnote, group, group_title, row, value};
use crate::charts::format::{bytes, plural};
use crate::data::asks::{DAYS_MAX, on, remove_all, set_on};
use crate::screens::help;
use crate::ui::theme::theme;
use crate::ui::widgets::button::button;
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::mark::{Tone, ToneColour as _};

impl Storage {
    /// What was asked in Ask, kept to be opened again.
    pub(super) fn asks(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let kept = self.files.as_ref().map(|f| f.asks);
        let size = match kept {
            None => "Reading…".into(),
            Some((0, _)) => "None is kept".into(),
            Some((count, size)) => format!(
                "{} of {}",
                bytes(size as f64),
                plural(count, "conversation", "conversations")
            ),
        };
        let keep = Switch::new("storage-asks-keep")
            .accessibility_label("Keep conversations")
            .color(theme(cx).blue)
            .checked(on())
            .on_click(cx.listener(|_, keep: &bool, _, cx| {
                set_on(*keep);
                cx.notify();
            }));
        let mut rows = vec![row("Keep conversations", keep, cx), row("Size", value(size, cx), cx)];
        if kept.is_some_and(|(count, _)| count > 0) {
            let this = cx.weak_entity();
            let delete =
                button("storage-asks", "Delete…", cx).on_click(move |_, window, cx| ask(this.clone(), window, cx));
            rows.push(row("Delete all conversations", delete, cx));
        }
        let mut out = vec![
            group_title("Conversations in Ask", cx).into_any_element(),
            group(rows, cx).into_any_element(),
        ];
        out.extend(self.not_removed.clone().map(|why| {
            let t = theme(cx);
            footnote(why, cx)
                .text_color(t.ink(Tone::Bad.colour(t)))
                .into_any_element()
        }));
        let about = format!(
            "What you ask, and what sysman and an assistant answered, is kept on this computer only, so that you can \
             open it again. Passwords and keys are taken out. Each goes by itself after {DAYS_MAX} days without a new \
             question. Turned off, nothing new is kept; what is there stays until you delete it."
        );
        out.push(footnote(about, cx).into_any_element());
        out
    }

    fn remove_asks(&mut self, cx: &mut Context<Self>) {
        self.not_removed = None;
        let task = cx.background_executor().spawn(async { remove_all() });
        cx.spawn(async move |this, cx| {
            let done = task.await;
            this.update(cx, |this, cx| {
                this.not_removed = done.err();
                this.read_files(cx);
                help::conversations_removed(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

pub(super) fn ask(storage: WeakEntity<Storage>, window: &mut Window, cx: &mut App) {
    let question = Confirm {
        title: "Delete all conversations?".into(),
        explain: "Every conversation kept from Ask is removed. Your cases stay. It cannot be undone.".into(),
        action: "Delete conversations",
        danger: true,
    };
    question.ask(
        move |_, cx| drop(storage.update(cx, |this, cx| this.remove_asks(cx))),
        window,
        cx,
    );
}
