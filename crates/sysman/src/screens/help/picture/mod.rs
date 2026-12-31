use std::sync::OnceLock;

use crate::data::assist::made_up::SCENES;
use crate::ui::shell::Tab;
use crate::ui::views::View;

/// An answer without an assistant on this computer, and with one that was not asked yet.
const BARE: [&str; 2] = ["none", "answer"];

/// `SYSMAN_DEV_HELP=<scene>` follows the answer to `SYSMAN_DEV_ASK` with a made-up assistant.
pub fn scene() -> Option<&'static str> {
    static SCENE: OnceLock<Option<&'static str>> = OnceLock::new();
    *SCENE.get_or_init(|| {
        let name = std::env::var("SYSMAN_DEV_HELP").ok()?;
        let mut all = SCENES.iter().chain(&BARE);
        let scene = all.find(|s| **s == name).copied();
        if scene.is_none() {
            eprintln!("SYSMAN_DEV_HELP: no scene {name:?}; known are {SCENES:?} and {BARE:?}");
        }
        scene
    })
}

pub fn place() -> Option<(Tab, View)> {
    scene().map(|_| (Tab::Help, View::Main))
}
