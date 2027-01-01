use std::sync::OnceLock;

use gpui::{App, Entity};

use super::AskScreen;
use super::assistant::Assistant;
use crate::data::asks;
use crate::data::assist::made_up::{self, SCENES};
use crate::ui::shell::Tab;
use crate::ui::views::View;

/// An answer without an assistant on this computer, and with one that was not asked yet.
const BARE: [&str; 4] = ["none", "answer", EARLIER, "earlier-before"];
/// The newest conversation of the history in place of an answer.
const EARLIER: &str = "earlier";

/// `SYSMAN_DEV_ASK_SCENE=<scene>` follows the answer to `SYSMAN_DEV_ASK` with a made-up assistant.
pub fn scene() -> Option<&'static str> {
    static SCENE: OnceLock<Option<&'static str>> = OnceLock::new();
    *SCENE.get_or_init(|| {
        let name = std::env::var("SYSMAN_DEV_ASK_SCENE").ok()?;
        let mut all = SCENES.iter().chain(&BARE);
        let scene = all.find(|s| **s == name).copied();
        if scene.is_none() {
            eprintln!("SYSMAN_DEV_ASK_SCENE: no scene {name:?}; known are {SCENES:?} and {BARE:?}");
        }
        scene
    })
}

/// How the assistant stands once that conversation is on the page.
pub fn earlier() -> Option<&'static str> {
    match scene()? {
        EARLIER => Some("answer"),
        scene => scene.strip_prefix("earlier-"),
    }
}

pub(super) fn show_earlier(assistant: &Entity<Assistant>, cx: &mut App) {
    let newest = earlier().and_then(|_| asks::list().ok()?.talks.into_iter().next());
    if let Some(newest) = newest {
        assistant.update(cx, |a, cx| a.show(&newest.id, cx));
    }
}

/// `SYSMAN_DEV_ASK_FILES=wait` has files at the question, and any other value a click on the clip.
pub(super) fn show_files(screen: &mut AskScreen, cx: &mut App) {
    match std::env::var("SYSMAN_DEV_ASK_FILES").as_deref() {
        Ok("wait") => screen
            .assistant
            .update(cx, |a, cx| a.wait_with(made_up::files().into(), cx)),
        Ok(_) => screen.explains = true,
        Err(_) => {}
    }
}

pub fn place() -> Option<(Tab, View)> {
    scene().map(|_| (Tab::Ask, View::Main))
}
