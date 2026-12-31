use gpui::{AnyWindowHandle, App, Window};
use gpui_component::WindowExt;
use gpui_component::notification::Notification;

use crate::data::history::db_path;
use crate::request::{About, Request};
use crate::running::{Inbox, Message};
use crate::ui::raise::raise;
use crate::ui::shell::{navigate, type_a_question};
use crate::ui::views::View;

pub fn listen(inbox: Inbox, notice: Option<String>, window: AnyWindowHandle, cx: &mut App) {
    inbox.opened();
    cx.spawn(async move |cx| {
        if let Some(notice) = notice {
            let said = Notification::warning(notice).autohide(false);
            window
                .update(cx, |_, window, cx| window.push_notification(said, cx))
                .ok();
        }
        while let Some(arrival) = inbox.next().await {
            let carried_out = window.update(cx, |_, window, cx| {
                if let Some(message) = arrival.take() {
                    carry_out(message, window, cx);
                }
            });
            if carried_out.is_err() {
                return;
            }
        }
    })
    .detach();
}

pub(crate) fn carry_out(message: Message, window: &mut Window, cx: &mut App) {
    let nothing = message.request == Request::Ask(About::Nothing);
    let (place, missing) = message.request.arrive(&db_path());
    let to_type = nothing || missing.is_some();
    if let Some((tab, link)) = place {
        navigate(tab, View::Main, link, cx);
    }
    if let Some(missing) = missing {
        window.push_notification(Notification::warning(missing).autohide(false), cx);
    }
    if to_type {
        window.defer(cx, type_a_question);
    }
    raise(message.token.as_ref().map(|t| t.as_str()), window, cx);
}
