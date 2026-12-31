use gpui::App;

use crate::data::history::db_path;
use crate::request::{About, Request};
use crate::running::{Inbox, Message};
use crate::ui::views::View;
use crate::ui::windows::{self, Which};

pub fn listen(inbox: Inbox, cx: &mut App) {
    inbox.opened();
    cx.spawn(async move |cx| {
        while let Some(arrival) = inbox.next().await {
            cx.update(|cx| {
                // the last window is closed, and the program with it
                if cx.windows().is_empty() {
                    return;
                }
                if let Some(message) = arrival.take() {
                    carry_out(message, cx);
                }
            });
        }
    })
    .detach();
}

/// What is asked goes to the small window and a screen to the main one; says which of them it was.
pub fn carry_out(message: Message, cx: &mut App) -> Which {
    let token = message.token.as_ref().map(|t| t.as_str());
    let nothing = message.request == Request::Ask(About::Nothing);
    let asks = matches!(message.request, Request::Ask(_));
    let (place, missing) = message.request.arrive(&db_path());
    let which = if asks {
        let link = place.map(|(_, link)| link).unwrap_or_default();
        windows::show_ask(&link, token, cx);
        if nothing || missing.is_some() {
            windows::type_a_question(Which::Ask, cx);
        }
        Which::Ask
    } else {
        windows::show_main(place.map(|(tab, link)| (tab, View::Main, link)), token, cx);
        Which::Main
    };
    if let Some(missing) = missing {
        windows::tell(which, missing, cx);
    }
    which
}
