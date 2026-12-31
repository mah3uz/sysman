use std::collections::BTreeMap;

use gpui::{App, Global, SharedString};

use crate::ui::widgets::confirm::Confirm;

/// What would be lost with the window.
pub struct Loss {
    pub question: Confirm,
    pub end: fn(&mut App),
    /// Whether it has ended, which can take a moment after `end`.
    pub over: fn(&App) -> bool,
    /// Its progress may be shown in a dialog, in whose place the question comes.
    pub in_dialog: bool,
}

type Look = fn(&mut App) -> Option<Loss>;

/// One question is asked before sysman closes, so all that have something to lose share it.
#[derive(Default)]
struct Looks(BTreeMap<&'static str, Look>);

impl Global for Looks {}

pub fn look_before_closing(name: &'static str, look: Look, cx: &mut App) {
    cx.default_global::<Looks>().0.insert(name, look);
}

pub fn losses(cx: &mut App) -> Vec<Loss> {
    let looks: Vec<Look> = cx.default_global::<Looks>().0.values().copied().collect();
    looks.into_iter().filter_map(|look| look(cx)).collect()
}

pub fn one(mut losses: Vec<Loss>) -> Option<Confirm> {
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
