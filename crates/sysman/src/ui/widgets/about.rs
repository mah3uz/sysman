use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Context, Div, ParentElement, Styled, div};
use gpui_kit_assets::IconName;

use crate::data::about::{self, About, Target};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::inspector::{facts_card, section};
use crate::ui::widgets::text::{caption, footnote};

const SETTLE: Duration = Duration::from_millis(300);
/// Tall enough for a usual answer, so it arriving moves nothing below it.
const ROOM: f32 = 76.;

/// Reads about `target` once it has stayed selected a moment, off the UI thread.
pub fn ask<V: 'static>(
    target: Target,
    still: impl Fn(&V) -> bool + 'static,
    put: impl FnOnce(&mut V, Arc<About>) + 'static,
    cx: &mut Context<V>,
) {
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(SETTLE).await;
        if !this.update(cx, |this, _| still(this)).unwrap_or(false) {
            return;
        }
        let answer = cx
            .background_executor()
            .spawn(async move { about::read(&target) })
            .await;
        this.update(cx, |this, cx| {
            if still(this) {
                put(this, answer);
                cx.notify();
            }
        })
        .ok();
    })
    .detach();
}

/// The section of an inspector; `units` is what systemd says about who asks for a service.
pub fn what_is_it(answer: Option<&About>, units: Option<String>, cx: &App) -> Div {
    let t = theme(cx);
    let card = facts_card(cx).min_h(rem_px(ROOM));
    let card = match answer {
        None => card.child(caption("Looking it up…", cx)),
        Some(a) => card
            .children(
                a.title
                    .clone()
                    .map(|title| div().text_size(t.caption).font_weight(t.weight_semibold).child(title)),
            )
            .children(a.package.clone().map(|p| footnote(format!("Package {p}"), cx)))
            .children(a.notes.iter().map(|n| footnote(n.clone(), cx)))
            .child(div().text_size(t.caption).child(a.answer.clone()))
            .children(units.map(|u| div().text_size(t.caption).child(u))),
    };
    section(IconName::Info, "What is this, and do I need it?", cx).child(card)
}
