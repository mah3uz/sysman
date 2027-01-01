use std::cmp::Reverse;
use std::env;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;
use sysman_config::xdg;

use super::{Model, Server, Why, servers};
use crate::agent::find::{self, Agent, Launch, Missing, OPENCODE, VERSION_TAKES, asking};

/// Of the assistant that is a model on this computer, hosted by the user's own OpenCode.
pub const NAME: &str = "Local model";
/// The key in the app's settings for a [`Chosen`].
pub const CHOSEN: &str = "ask.local_model";
/// The assistant that runs it.
pub(crate) const HOST: &str = "OpenCode";

const PROVIDER: &str = "sysman";
const MODEL: &str = "chosen";
/// Where a server does not say how much it gives, more than this may be cut off without a word.
const SAFE_CONTEXT: u64 = 32_000;

/// The user's choice. It may be gone by the time it is used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chosen {
    /// [`Server::address`].
    pub server: String,
    /// [`Model::id`].
    pub model: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lack {
    /// OpenCode is not here.
    Host,
    NoServer,
    /// None that can be used. Why not, where there is only one or more context would help.
    NoModel(Option<Why>),
    /// The chosen model is not there, or its server does not run.
    Gone,
    Unusable(Why),
}

impl Lack {
    pub fn title(&self) -> &'static str {
        match self {
            Self::Host => "A local model needs OpenCode",
            Self::NoServer => "No model server is running",
            Self::NoModel(_) => "No model on this computer can be used",
            Self::Gone => "The model that you chose is not there",
            Self::Unusable(_) => "This model can't be used",
        }
    }

    pub fn text(&self) -> String {
        match self {
            Self::Host => {
                "sysman talks to a model on this computer through OpenCode. Install it, then come back.".into()
            }
            Self::NoServer => "Start Ollama, LM Studio or llama.cpp on this computer, then try again.".into(),
            Self::NoModel(None) => "Download one that can use tools, such as qwen3.5:9b or gemma4:12b.".into(),
            Self::Gone => {
                "It was removed, or its server is not running. Start the server, or choose another model.".into()
            }
            Self::NoModel(Some(why)) | Self::Unusable(why) => why.text(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    /// Named [`NAME`]; its program is OpenCode.
    pub agent: Agent,
    /// Only those on this computer.
    pub servers: Vec<Server>,
    /// What the user chose, also when it is gone, or else the best there is.
    pub chosen: Option<Chosen>,
}

impl Local {
    pub fn model(&self) -> Option<&Model> {
        self.chosen.as_ref()?.among(&self.servers).map(|(_, model)| model)
    }
}

impl Chosen {
    fn among<'a>(&self, servers: &'a [Server]) -> Option<(&'a Server, &'a Model)> {
        let server = servers.iter().find(|server| server.address == self.server)?;
        let model = server.models.iter().find(|model| model.id == self.model)?;
        Some((server, model))
    }
}

/// Blocks, for seconds on a slow computer: asks the servers, and OpenCode for its version.
pub fn find(chosen: Option<&Chosen>) -> Local {
    find_in(&find::usual(), servers(), chosen, memory())
}

pub(in crate::agent) fn find_in(
    folders: &[PathBuf],
    mut servers: Vec<Server>,
    chosen: Option<&Chosen>,
    memory: Option<u64>,
) -> Local {
    servers.retain(|server| server.on_this_computer);
    let chosen = chosen.cloned().or_else(|| best(&servers, memory));
    let host = find::one(HOST, folders, Some(VERSION_TAKES));
    let hosting = match host.as_ref().map(|host| host.hosting.clone()) {
        None => Err(Missing::Model(Lack::Host)),
        Some(Err(missing)) => Err(missing),
        Some(Ok(launch)) => usable(&servers, chosen.as_ref())
            .map(|(server, model)| hosted(launch, server, model))
            .map_err(Missing::Model),
    };
    let (program, version) = host.map(|host| (host.program, host.version)).unwrap_or_default();
    Local {
        agent: Agent {
            name: NAME,
            program,
            version,
            hosting,
        },
        servers,
        chosen,
    }
}

fn usable<'a>(servers: &'a [Server], chosen: Option<&Chosen>) -> Result<(&'a Server, &'a Model), Lack> {
    if servers.is_empty() {
        return Err(Lack::NoServer);
    }
    let Some(chosen) = chosen else {
        let mut all = servers.iter().flat_map(|server| &server.models);
        let mut reasons = all.clone().filter_map(|model| model.usable.err());
        let starved = reasons.find(|why| matches!(why, Why::SmallContext(..)));
        let only = all.next().filter(|_| all.next().is_none());
        return Err(Lack::NoModel(
            starved.or_else(|| only.and_then(|model| model.usable.err())),
        ));
    };
    let found = chosen.among(servers).ok_or(Lack::Gone)?;
    found.1.usable.map_err(Lack::Unusable)?;
    Ok(found)
}

/// Without a warning, then the largest that leaves half of the memory free, as one that does not fit takes minutes to answer.
fn best(servers: &[Server], memory: Option<u64>) -> Option<Chosen> {
    let all = servers
        .iter()
        .flat_map(|server| server.models.iter().map(move |model| (server, model)))
        .filter(|(_, model)| model.usable.is_ok());
    let (server, model) = all.min_by_key(|(_, model)| {
        let bytes = model.bytes.unwrap_or(0);
        let fits = memory.is_none_or(|memory| bytes <= memory / 2);
        let size = if fits { Ok(Reverse(bytes)) } else { Err(bytes) };
        (model.warning().is_some(), size)
    })?;
    Some(Chosen {
        server: server.address.clone(),
        model: model.id.clone(),
    })
}

fn memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find_map(|line| line.strip_prefix("MemTotal:"))?;
    Some(line.trim().strip_suffix(" kB")?.parse::<u64>().ok()? * 1024)
}

fn hosted(mut launch: Launch, server: &Server, model: &Model) -> Launch {
    let folder = xdg("XDG_STATE_HOME", ".local/state").join("sysman/local-model");
    let proxied = |name| env::var(name).ok().filter(|set| !set.is_empty());
    let set = proxied("NO_PROXY").into_iter().chain(proxied("no_proxy"));
    launch.env.extend(own_env(&folder, server, model, set.collect()));
    launch.only = Some(format!("{PROVIDER}/{MODEL}"));
    launch
}

fn own_env(folder: &Path, server: &Server, model: &Model, direct: Vec<String>) -> [(String, String); 12] {
    let host = server.address.split("://").nth(1).unwrap_or_default();
    let host = host.split('/').next().unwrap_or_default();
    let host = host
        .rsplit_once(':')
        .map_or(host, |(host, _)| host)
        .trim_matches(['[', ']']);
    let direct = direct
        .into_iter()
        .chain([host.to_owned()])
        .collect::<Vec<_>>()
        .join(",");
    [
        ("OPENCODE_CONFIG_DIR", folder.to_string_lossy().into_owned()),
        (OPENCODE, settings(server, model)),
        ("OPENCODE_CONFIG", String::new()),
        ("OPENCODE_CONFIG_PROJECT_DISABLE", "1".into()),
        ("OPENCODE_DISABLE_CLAUDE_CODE", "1".into()),
        // Not a file, as OpenCode fills a new one with the sign-ins of the user.
        ("OPENCODE_DB", ":memory:".into()),
        ("OPENCODE_DISABLE_MODELS_FETCH", "1".into()),
        ("OPENCODE_DISABLE_AUTOUPDATE", "1".into()),
        ("OPENCODE_API_KEY", String::new()),
        ("OTEL_EXPORTER_OTLP_ENDPOINT", String::new()),
        ("NO_PROXY", direct.clone()),
        ("no_proxy", direct),
    ]
    .map(|(name, value)| (name.to_owned(), value))
}

fn settings(server: &Server, model: &Model) -> String {
    let policy = |action: &str, resource: &str, effect: &str| json!({ "action": action, "resource": resource, "effect": effect });
    let mut policies = vec![
        policy("provider.use", "*", "deny"),
        policy("provider.use", PROVIDER, "allow"),
        policy("websearch.use", "*", "deny"),
        policy("mcp.use", "*", "deny"),
        policy("plugin.use", "*", "deny"),
        policy("tool.use", "webfetch:*", "deny"),
    ];
    policies.extend(asking());
    let mut input = vec!["text"];
    input.extend((model.sees_pictures == Some(true)).then_some("image"));
    let most = model.context.most.unwrap_or(SAFE_CONTEXT).min(SAFE_CONTEXT);
    let settings = json!({
        "model": format!("{PROVIDER}/{MODEL}"),
        "providers": { PROVIDER: {
            "name": "This computer",
            "package": "@opencode/ai/providers/openai-compatible",
            "settings": { "baseURL": format!("{}/v1", server.address), "apiKey": "" },
            "models": { MODEL: {
                "modelID": model.id,
                "name": model.name,
                "capabilities": { "tools": true, "input": input, "output": ["text"] },
                "limit": { "context": model.context.given.unwrap_or(most) },
            } },
        } },
        "policies": policies,
        // Each of them may ask its maker for models by itself, and the one of Ollama asks about cloud models.
        "plugins": ["-opencode.provider.*"],
        "agents": { "title": { "disabled": true } },
        "update": "disable",
        "share": "disabled",
        "automations": false,
    });
    // OpenCode puts a file or a variable in place of these, also where they stand in the name of a model.
    let text = settings.to_string();
    text.replace("{file:", "\\u007bfile:").replace("{env:", "\\u007benv:")
}

#[cfg(test)]
mod tests;
