use std::collections::BTreeMap;

use gpui::{App, Global, SharedString, Window};
use gpui_component::WindowExt;

use crate::ui::widgets::confirm::Confirm;

/// What would be lost with the window.
pub struct Loss {
    pub question: Confirm,
    pub end: fn(&mut App),
}

type Look = fn(&mut App) -> Option<Loss>;

/// A window asks one question before it closes, so all that have something to lose share it.
#[derive(Default)]
struct Looks(BTreeMap<&'static str, Look>);

impl Global for Looks {}

pub fn ask_before_closing(name: &'static str, look: Look, window: &mut Window, cx: &mut App) {
    cx.default_global::<Looks>().0.insert(name, look);
    window.on_window_should_close(cx, |window, cx| {
        let looks: Vec<Look> = cx.default_global::<Looks>().0.values().copied().collect();
        let losses: Vec<Loss> = looks.into_iter().filter_map(|look| look(cx)).collect();
        let ends: Vec<_> = losses.iter().map(|loss| loss.end).collect();
        let Some(question) = one(losses) else {
            return true;
        };
        if !window.has_active_dialog(cx) {
            question.ask(
                move |window, cx| {
                    ends.iter().for_each(|end| end(cx));
                    window.remove_window();
                },
                window,
                cx,
            );
        }
        false
    });
}

fn one(mut losses: Vec<Loss>) -> Option<Confirm> {
    if losses.len() < 2 {
        return losses.pop().map(|loss| loss.question);
    }
    let all: Vec<SharedString> = losses.into_iter().map(|loss| loss.question.explain).collect();
    Some(Confirm {
        title: "Close sysman?".into(),
        explain: all.join(" ").into(),
        action: "Close",
        danger: false,
    })
}
