use std::sync::{Arc, OnceLock};

use super::Ways;
use crate::data::agent::local::{Chosen, Context, Kind, Lack, Local, Model, NAME, Server, Why};
use crate::data::agent::need::{Assistant, State, made_up};
use crate::data::agent::{Agent, Launch, Missing};
use crate::data::assist::Choice;

const SCENES: [&str; 11] = [
    "none",
    "connect",
    "waiting",
    "node",
    "done",
    "ready",
    "all",
    "old",
    "local",
    "local-none",
    "local-gone",
];
const OLLAMA: &str = "http://127.0.0.1:11434";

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
    use State::{Absent, Connected, NotConnected, TooOld};
    let [claude, codex, antigravity, opencode, goose] = match scene {
        "none" => [Absent; 5],
        "ready" => [Connected, Connected, Absent, Absent, Absent],
        "done" => [Connected, Absent, Absent, Absent, Absent],
        "all" | "old" => [NotConnected, NotConnected, Connected, TooOld("2.5"), Connected],
        "local" | "local-none" | "local-gone" => [Connected, Absent, Connected, Connected, Absent],
        _ => [NotConnected, Absent, Absent, Absent, Absent],
    };
    let node = scene != "node";
    [
        ("Claude", claude),
        ("Codex", codex),
        ("Antigravity", antigravity),
        ("OpenCode", opencode),
        ("goose", goose),
    ]
    .map(|(name, state)| made_up(name, state, node))
    .into()
}

fn model(name: &str, bytes: u64, context: Option<u64>, usable: Result<(), Why>) -> Model {
    Model {
        id: name.into(),
        name: name.into(),
        bytes: Some(bytes),
        tools: Some(usable != Err(Why::NoTools)),
        sees_pictures: None,
        context: Context {
            most: Some(262_144),
            given: context,
        },
        usable,
    }
}

pub fn three_models() -> Vec<Server> {
    vec![Server {
        kind: Kind::Ollama,
        address: OLLAMA.into(),
        on_this_computer: true,
        models: vec![
            model("gemma4:12b", 8_100_000_000, Some(20_000), Ok(())),
            model("qwen3.5:9b", 6_600_000_000, Some(64_000), Ok(())),
            model("llama2:13b", 7_400_000_000, None, Err(Why::NoTools)),
        ],
    }]
}

fn without(lack: Missing, chosen: Option<&Chosen>) -> Local {
    Local {
        agent: Agent {
            name: NAME,
            program: "/home/robin/.local/bin/opencode".into(),
            version: None,
            hosting: Err(lack),
        },
        servers: vec![],
        chosen: chosen.cloned(),
    }
}

/// OpenCode is here. Without a choice it is the last that can be used.
pub fn with(servers: Vec<Server>, chosen: Option<&Chosen>) -> Local {
    let all = || servers.iter().flat_map(|s| s.models.iter().map(move |m| (s, m)));
    let of = |(server, model): (&Server, &Model)| Chosen {
        server: server.address.clone(),
        model: model.id.clone(),
    };
    let best = || all().rfind(|(_, model)| model.usable.is_ok()).map(of);
    let chosen = chosen.cloned().or_else(best);
    let found = all().find(|both| Some(of(*both)) == chosen);
    let hosting = match (found, &chosen) {
        _ if servers.is_empty() => Err(Lack::NoServer),
        (None, None) => Err(Lack::NoModel(servers[0].models.iter().find_map(|m| m.usable.err()))),
        (None, Some(_)) => Err(Lack::Gone),
        (Some((_, model)), _) => model.usable.map(|()| Launch::nowhere()).map_err(Lack::Unusable),
    };
    let mut local = without(Missing::Model(Lack::Host), chosen.as_ref());
    (local.agent.hosting, local.servers) = (hosting.map_err(Missing::Model), servers);
    local
}

pub fn local(scene: &str, chosen: Option<&Chosen>) -> Local {
    match scene {
        "local" => with(three_models(), chosen),
        "local-none" => with(vec![], chosen),
        "local-gone" => {
            let gone = Chosen {
                server: OLLAMA.into(),
                model: "mistral-small4:24b".into(),
            };
            with(three_models(), chosen.or(Some(&gone)))
        }
        "all" | "old" => without(Missing::Newer("2.5"), None),
        _ => {
            let mut local = without(Missing::Model(Lack::Host), None);
            local.agent.program = "".into();
            local
        }
    }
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

/// Also while `SYSMAN_DEV_ASK_SCENE` shows made-up answers, beside which no real assistant is looked for.
pub fn ways() -> Option<Ways> {
    let scene = scene().or(std::env::var_os("SYSMAN_DEV_ASK_SCENE").map(|_| "none"))?;
    Some(Ways {
        look: Arc::new(move || found(scene)),
        there: Arc::new(|_| false),
        local: Arc::new(move |chosen| local(scene, chosen)),
    })
}
