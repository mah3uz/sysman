use gpui::{AnyElement, App, Context, IntoElement, Styled, WeakEntity, Window};
use gpui_component::switch::Switch;

use super::{Storage, footnote, group, group_title, row, value};
use crate::charts::format::{bytes, plural};
use crate::data::asks::{DAYS_MAX, on, set_on};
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
            .on_click(cx.listener(|this, keep: &bool, _, cx| this.keep_asks(*keep, cx)));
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
        out.extend(self.not_chosen.iter().chain(&self.not_removed).cloned().map(|why| {
            let t = theme(cx);
            footnote(why, cx)
                .text_color(t.ink(Tone::Bad.colour(t)))
                .into_any_element()
        }));
        out.push(footnote(about(), cx).into_any_element());
        out
    }

    pub(super) fn keep_asks(&mut self, keep: bool, cx: &mut Context<Self>) {
        let only_now = |why| format!("This could not be saved, so it holds only until sysman is closed: {why}.");
        self.not_chosen = set_on(keep).err().map(only_now);
        cx.notify();
    }

    fn remove_asks(&mut self, cx: &mut Context<Self>) {
        self.not_removed = None;
        let removed = help::remove_conversations(cx);
        cx.spawn(async move |this, cx| {
            let Ok(done) = removed.recv().await else { return };
            this.update(cx, |this, cx| {
                this.not_removed = done.err();
                this.read_files(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

pub(super) fn about() -> String {
    format!(
        "What you ask, and what sysman and an assistant answered, is kept on this computer only, so that you can open it \
         again. The lines of the log that an answer shows are kept with it. Of what a command printed, only the first \
         line is. Passwords and keys are taken out, as far as sysman recognises them. Each goes by itself after \
         {DAYS_MAX} days without a new question. Turned off, nothing new is kept. What is there goes after its \
         {DAYS_MAX} days, or when you delete it."
    )
}

pub(super) fn question() -> Confirm {
    Confirm {
        title: "Delete all conversations?".into(),
        explain: "Every conversation kept from Ask is removed. Your cases and the old texts of files that Ask changed \
                  stay. It cannot be undone."
            .into(),
        action: "Delete conversations",
        danger: true,
    }
}

pub(super) fn ask(storage: WeakEntity<Storage>, window: &mut Window, cx: &mut App) {
    question().ask(
        move |_, cx| drop(storage.update(cx, |this, cx| this.remove_asks(cx))),
        window,
        cx,
    );
}
