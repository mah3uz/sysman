use std::time::Instant;

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, div};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::{Icon, Selectable, Sizable};
use gpui_kit_assets::IconName;

use super::model::{self, GAPS_KEY, GapsPref, Item};
use super::{Logs, line_key};
use crate::data::logs::time::Stamp;
use crate::data::prefs::prefs;

/// The first line of an entry, and its boot's own clock, which the index does not hold.
pub(super) struct Text {
    pub line: SharedString,
    pub boot: Option<(u128, u64)>,
    pub at: Instant,
}

/// The entry other rows are measured from.
pub(super) struct Measured {
    from: Stamp,
}

impl Logs {
    /// `None` until the row's entry is read.
    pub(super) fn stamp(&self, row: u32) -> Option<Stamp> {
        let r = *self.scan.index().row(row)?;
        let boot = match r.package {
            true => None,
            false => self.lines.get(&line_key(&r))?.boot,
        };
        Some(Stamp { t_us: r.t_us, boot })
    }

    /// The entry the one at `ix` follows in the list: the last of a folded row, and not the end of a boot.
    pub(super) fn above(items: &[Item], ix: usize) -> Option<u32> {
        items[..ix].iter().rev().find_map(|i| match i {
            Item::Entry(v) => Some(v.last),
            Item::BootEnd(_) => None,
        })
    }

    /// The time since the row above, or since the entry measured from.
    pub(super) fn gap(&self, items: &[Item], ix: usize, row: u32) -> Option<String> {
        let me = self.stamp(row)?;
        match &self.measured {
            Some(m) => Some(m.from.to(me).signed()),
            None => Some(self.stamp(Self::above(items, ix)?)?.to(me).text()),
        }
    }

    fn set_gaps(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.gaps = shown;
        self.measured = None;
        let mut prefs = prefs().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        prefs.set(GAPS_KEY, &GapsPref { shown });
        cx.notify();
    }

    pub(super) fn measure_from(&mut self, row: u32, cx: &mut Context<Self>) {
        if let Some(from) = self.stamp(row) {
            self.gaps = true;
            self.measured = Some(Measured { from });
            cx.notify();
        }
    }

    pub(super) fn gaps_buttons(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let shown = self.gaps;
        let from = self.measured.as_ref().map(|m| {
            let label = format!("From {}", model::clock(m.from.t_us, "%H:%M:%S%.3f", &self.tz));
            Button::new("logs-measured")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::X))
                .label(label)
                .tooltip("Show the time since the row above again")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.measured = None;
                    cx.notify();
                }))
        });
        let toggle = Button::new("logs-gaps")
            .ghost()
            .small()
            .icon(Icon::new(IconName::Timer))
            .selected(shown)
            .tooltip(if shown { "Hide the time between rows" } else { "Show the time between rows" })
            .on_click(cx.listener(move |this, _, _, cx| this.set_gaps(!shown, cx)));
        div().flex().flex_row().flex_shrink_0().items_center().children(from).child(toggle)
    }

    pub(super) fn measure_item(menu: PopupMenu, logs: gpui::WeakEntity<Logs>, row: u32) -> PopupMenu {
        let item = PopupMenuItem::new("Measure from here").icon(Icon::new(IconName::Timer));
        menu.item(item.on_click(move |_, _, cx| {
            logs.update(cx, |l, cx| l.measure_from(row, cx)).ok();
        }))
    }
}
