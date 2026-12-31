use std::sync::{Arc, OnceLock};

use super::Ways;
use crate::data::agent::need::{Assistant, State, made_up};
use crate::data::agent::{Agent, Launch, Missing};
use crate::data::assist::Choice;

const SCENES: [&str; 8] = ["none", "connect", "waiting", "node", "done", "ready", "all", "old"];

/// `SYSMAN_DEV_ASSISTANTS=<scene>` shows made-up assistants, and nothing is looked for or started.
pub fn scene() -> Option<&'static str> {
    static SCENE: OnceLock<Option<&'static str>> = OnceLock::new();
    *SCENE.get_or_init(|| {
        let name = std::env::var("SYSMAN_DEV_ASSISTANTS").ok()?;
        let scene = SCENES.into_iter().find(|s| *s == name);
        if scene.is_none() {
            eprintln!("SYSMAN_DEV_ASSISTANTS: no scene {name:?}; known are {SCENES:?}");
        }
        Some(scene.unwrap_or("none"))
    })
}

pub fn found(scene: &str) -> Vec<Assistant> {
    use State::{Absent, CannotBeHeld, Connected, NotConnected, TooOld};
    let [claude, codex, opencode, goose] = match scene {
        "none" => [Absent; 4],
        "ready" => [Connected, Connected, Absent, Absent],
        "done" => [Connected, Absent, Absent, Absent],
        "all" | "old" => [NotConnected, CannotBeHeld, TooOld("2.5"), Connected],
        _ => [NotConnected, Absent, Absent, Absent],
    };
    let node = scene != "node";
    [
        ("Claude", claude),
        ("Codex", codex),
        ("OpenCode", opencode),
        ("goose", goose),
    ]
    .map(|(name, state)| made_up(name, state, node))
    .into()
}

pub fn choices() -> Vec<Choice> {
    let here = found(scene().unwrap_or("none")).into_iter().filter(Assistant::is_here);
    let agent = here.map(|found| Agent {
        name: found.name,
        program: "/nonexistent".into(),
        version: None,
        hosting: match found.state {
            State::Connected => Ok(Launch::nowhere()),
            _ => Err(Missing::Adapter("a connector")),
        },
    });
    agent.map(Choice::of).collect()
}

/// Also while `SYSMAN_DEV_HELP` shows made-up answers, beside which no real assistant is looked for.
pub fn ways() -> Option<Ways> {
    let scene = scene().or(std::env::var_os("SYSMAN_DEV_HELP").map(|_| "none"))?;
    Some(Ways {
        look: Arc::new(move || found(scene)),
        there: Arc::new(|_| false),
    })
}
