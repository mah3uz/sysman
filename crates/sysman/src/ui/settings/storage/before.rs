use gpui::{AnyElement, App, Context, IntoElement, Styled, WeakEntity, Window};

use super::{Storage, footnote, group, group_title, row, value};
use crate::charts::format::{bytes, plural};
use crate::data::assist::forget_texts;
use crate::ui::theme::theme;
use crate::ui::widgets::button::button;
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::mark::{Tone, ToneColour as _};

impl Storage {
    /// The old texts of the files that Ask changed.
    pub(super) fn before(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let kept = self.files.as_ref().map(|f| f.before);
        let size = match kept {
            None => "Reading…".into(),
            Some((0, _)) => "None is kept".into(),
            Some((count, size)) => format!("{} of {}", bytes(size as f64), plural(count, "change", "changes")),
        };
        let mut rows = vec![row("Size", value(size, cx), cx)];
        if kept.is_some_and(|(count, _)| count > 0) {
            let this = cx.weak_entity();
            let delete =
                button("storage-before", "Delete…", cx).on_click(move |_, window, cx| ask(this.clone(), window, cx));
            rows.push(row("Delete old texts", delete, cx));
        }
        let mut out = vec![
            group_title("Files changed by Ask", cx).into_any_element(),
            group(rows, cx).into_any_element(),
        ];
        out.extend(self.not_forgotten.clone().map(|why| {
            let t = theme(cx);
            footnote(why, cx)
                .text_color(t.ink(Tone::Bad.colour(t)))
                .into_any_element()
        }));
        let about = "Before Ask changes a file, sysman keeps its old text here, so that the change can be taken back. \
                     Each goes by itself some time after 30 days. Without it, the change can no longer be taken back.";
        out.push(footnote(about, cx).into_any_element());
        out
    }

    fn forget(&mut self, cx: &mut Context<Self>) {
        self.not_forgotten = None;
        let task = cx.background_executor().spawn(async { forget_texts() });
        cx.spawn(async move |this, cx| {
            let done = task.await;
            this.update(cx, |this, cx| {
                this.not_forgotten = done.err();
                this.read_files(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

pub(super) fn ask(storage: WeakEntity<Storage>, window: &mut Window, cx: &mut App) {
    let question = Confirm {
        title: "Delete the old texts?".into(),
        explain: "The files stay as they are now, but what Ask changed in them can then not be taken back. \
                  It cannot be undone."
            .into(),
        action: "Delete old texts",
        danger: true,
    };
    question.ask(
        move |_, cx| drop(storage.update(cx, |this, cx| this.forget(cx))),
        window,
        cx,
    );
}
