use gpui::{
    AnyElement, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, WeakEntity, Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::InputState;
use gpui_component::{Disableable, Sizable, WindowExt};
use jiff::tz::TimeZone;

use super::question::{DAYS, WIDTH, for_good, line, older, older_than};
use super::{Storage, footnote, group, group_title, row, value};
use crate::charts::format::{bytes, plural};
use crate::data::cases;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::{button, labelled};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::range::now_s;
use crate::ui::widgets::segmented::segmented_full;
use crate::ui::widgets::sheet::titled;
use crate::ui::widgets::text::footnote_said;

const STAY: &str = "Open cases stay, and so do files that sysman cannot read. A case that is deleted no longer shows what \
                    helped when the same comes back.";

#[derive(Clone, Default)]
pub struct Use {
    bytes: u64,
    count: usize,
    /// When each case that is closed was.
    pub(super) closed_us: Vec<u64>,
    problem: Option<String>,
}

impl Use {
    pub fn read() -> Self {
        match cases::list() {
            Ok(all) => Self {
                bytes: cases::size(),
                count: all.cases.len() + all.broken.len(),
                closed_us: all.cases.iter().filter_map(|c| c.closed_us).collect(),
                problem: None,
            },
            Err(why) => Self {
                problem: Some(why),
                ..Self::default()
            },
        }
    }
}

impl Storage {
    pub(super) fn cases(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let size = match self.files.as_ref().map(|f| &f.cases) {
            None => "Reading…".into(),
            Some(Use { problem: Some(why), .. }) => why.clone(),
            Some(Use { count: 0, .. }) => "No case is kept yet".into(),
            Some(kept) => format!(
                "{} in {}",
                bytes(kept.bytes as f64),
                plural(kept.count, "case", "cases")
            ),
        };
        let mut rows = vec![row("Size", value(size, cx), cx)];
        let closed = self
            .files
            .as_ref()
            .map(|f| f.cases.closed_us.clone())
            .unwrap_or_default();
        if !closed.is_empty() {
            let delete = button("storage-cases", "Delete…", cx).on_click(cx.listener(move |_, _, window, cx| {
                ask(cx.weak_entity(), closed.clone(), window, cx);
            }));
            rows.push(row("Delete closed cases", delete, cx));
        }
        vec![
            group_title("Cases", cx).into_any_element(),
            group(rows, cx).into_any_element(),
            footnote(
                "Problems you kept in Ask, with what was tried and what helped. They are on this computer only and are \
                 not part of the history or its limit. Open cases are not deleted here.",
                cx,
            )
            .into_any_element(),
        ]
    }
}

struct Closed {
    storage: WeakEntity<Storage>,
    closed_us: Vec<u64>,
    all: bool,
    days: Entity<InputState>,
    sending: bool,
    refused: Option<String>,
}

pub(super) fn ask(storage: WeakEntity<Storage>, closed_us: Vec<u64>, window: &mut Window, cx: &mut Context<Storage>) {
    let view = cx.new(|cx| {
        let days = cx.new(|cx| InputState::new(window, cx).default_value(DAYS.to_string()));
        cx.observe(&days, |_, _, cx| cx.notify()).detach();
        Closed {
            storage,
            closed_us,
            all: false,
            days,
            sending: false,
            refused: None,
        }
    });
    window.open_dialog(cx, move |dialog, window, cx| {
        // the library takes Enter for a yes, wherever the focus is
        titled(dialog, "Delete closed cases", view.clone(), WIDTH, window, cx).on_ok(|_, _, _| false)
    });
}

impl Closed {
    fn delete(&mut self, before_us: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.sending = true;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { cases::clear_before(before_us) });
        cx.spawn_in(window, async move |this, cx| {
            let cleared = task.await;
            this.update_in(cx, |this, window, cx| {
                this.sending = false;
                this.storage.update(cx, |storage, cx| storage.read_files(cx)).ok();
                match cleared {
                    Ok(_) => window.close_dialog(cx),
                    Err(why) => this.refused = Some(why),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for Closed {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = now_s();
        let to = match self.all {
            true => Ok(now + 1),
            false => older_than(&self.days, now, &TimeZone::system(), cx),
        };
        let this = cx.entity().downgrade();
        let which = segmented_full(
            "storage-cases-which",
            [(true, "All that are closed"), (false, "Older than…")],
            &self.all,
            move |all, _, cx| {
                this.update(cx, |this, cx| {
                    this.all = all;
                    cx.notify();
                })
                .ok();
            },
            cx,
        );
        let days = (!self.all).then(|| older(&self.days, to.as_ref().ok().copied(), now, cx));
        let before_us = to.as_ref().map_or(0, |to| to.max(&0).unsigned_abs() * 1_000_000);
        let count = self.closed_us.iter().filter(|us| **us < before_us).count();
        let t = theme(cx);
        let red = t.ink(Tone::Bad.colour(t));
        let wrong = to.err().or(self.refused.clone());
        let nothing = (count == 0 && wrong.is_none()).then(|| footnote_said("No case was closed before that.", cx));
        let label = match count {
            0 => "Delete".to_owned(),
            n => format!("Delete {}", plural(n, "case", "cases")),
        };
        let delete = labelled(Button::new("storage-cases-now").danger().small(), label, cx)
            .loading(self.sending)
            .disabled(count == 0 || self.sending)
            .on_click(cx.listener(move |this, _, window, cx| this.delete(before_us, window, cx)));
        let cancel = button("storage-cases-cancel", "Cancel", cx).on_click(|_, window, cx| window.close_dialog(cx));
        div()
            .flex()
            .flex_col()
            .gap(rem_px(12.))
            .pb(rem_px(4.))
            .child(which)
            .children(days)
            .children(nothing)
            .child(footnote_said(STAY, cx))
            .children(wrong.map(|why| footnote_said(why, cx).text_color(red)))
            .child(line().justify_end().child(for_good(cx)).child(cancel).child(delete))
    }
}
