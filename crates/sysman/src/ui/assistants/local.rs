use gpui::{Entity, SharedString};
use gpui_component::menu::{PopupMenu, PopupMenuItem};

use super::Assistants;
use crate::data::agent::Missing;
use crate::data::agent::local::{self, Chosen, Kind, Lack, Local, Model, Server, Why};
use crate::data::format::bytes;
use crate::ui::widgets::mark::Tone;

pub const STAYS: &str = "Your questions stay on this computer.";

const UNKNOWN: &str = "How much context Ollama gives this model is not known yet. With little, long questions may lose \
                       their beginning.";
const NAME_START: usize = 24;
const NAME_END: usize = 15;

/// Both ends of a long name tell models apart.
fn short(name: &str) -> String {
    let count = name.chars().count();
    if count <= NAME_START + NAME_END + 1 {
        return name.to_owned();
    }
    let start: String = name.chars().take(NAME_START).collect();
    let end: String = name.chars().skip(count - NAME_END).collect();
    format!("{start}…{end}")
}

/// The name of the chosen model, also of one that is gone.
pub fn called(local: &Local) -> Option<String> {
    let chosen = local.chosen.as_ref()?;
    Some(short(local.model().map_or(&chosen.model, |model| &model.name)))
}

fn why(why: Why) -> &'static str {
    match why {
        Why::Cloud => "runs on the servers of Ollama",
        Why::Embedding => "is only for searching",
        Why::NoTools => "can't look into the computer",
        Why::SmallModel(_) => "can't hold enough at once",
        Why::SmallContext(..) => "gets too little context",
    }
}

fn line(model: &Model) -> String {
    let here = model.usable != Err(Why::Cloud);
    let size = model.bytes.filter(|_| here).map(|n| bytes(n as f64));
    let why = model.usable.err().map(|reason| why(reason).to_owned());
    let parts = [Some(short(&model.name)), size, why];
    parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

fn title(server: &Server, all: &[&Server]) -> String {
    let name = match server.kind {
        Kind::Ollama => "Ollama",
        Kind::LmStudio => "LM Studio",
        Kind::LlamaCpp => "llama.cpp",
    };
    if all.iter().filter(|other| other.kind == server.kind).count() < 2 {
        return name.to_owned();
    }
    let place = server.address.split("://").last().unwrap_or_default();
    format!("{name}, {place}")
}

pub fn menu(local: &Local, all: &Entity<Assistants>, menu: PopupMenu) -> PopupMenu {
    let servers: Vec<_> = local.servers.iter().filter(|s| !s.models.is_empty()).collect();
    let mut menu = menu.scrollable(true);
    for server in &servers {
        if servers.len() > 1 {
            menu = menu.item(PopupMenuItem::label(title(server, &servers)));
        }
        for model in &server.models {
            let this = Chosen {
                server: server.address.clone(),
                model: model.id.clone(),
            };
            let item = PopupMenuItem::new(line(model))
                .checked(local.chosen.as_ref() == Some(&this))
                .disabled(model.usable.is_err());
            let all = all.clone();
            menu = menu.item(item.on_click(move |_, _, cx| {
                all.update(cx, |all, cx| all.choose_model(this.clone(), cx));
            }));
        }
    }
    menu
}

pub fn said(local: &Local) -> Option<(Tone, SharedString)> {
    let model = local.model()?;
    model.usable.ok()?;
    if let Some(warning) = model.warning() {
        return Some((Tone::Warning, warning.into()));
    }
    let unknown = is_ollama(local) && model.context.given.is_none();
    unknown.then(|| (Tone::Quiet, UNKNOWN.into()))
}

fn is_ollama(local: &Local) -> bool {
    let chosen = local.chosen.as_ref().map(|chosen| &chosen.server);
    let server = local.servers.iter().find(|server| Some(&server.address) == chosen);
    server.is_some_and(|server| server.kind == Kind::Ollama)
}

/// Whether more context from Ollama would help, or may.
pub fn wants_context(local: &Local) -> bool {
    let starved = |model: &Model| matches!(model.usable, Err(Why::SmallContext(Kind::Ollama, _)));
    let Some(model) = local.model() else {
        let none = matches!(local.agent.hosting, Err(Missing::Model(Lack::NoModel(_))));
        return none && local.servers.iter().flat_map(|s| &s.models).any(starved);
    };
    if model.usable.is_err() || !is_ollama(local) {
        return starved(model);
    }
    let with_tools = Model {
        tools: Some(true),
        ..model.clone()
    };
    model.context.given.is_none() || with_tools.warning().is_some()
}

/// Without the long part about Ollama, which [`wants_context`] puts out of the way.
pub fn lacks(words: &str) -> String {
    words
        .strip_suffix(local::more_context())
        .unwrap_or(words)
        .trim_end()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::super::scene::{three_models, with};
    use super::*;

    fn one(change: impl FnOnce(&mut Server)) -> Local {
        let mut servers = three_models();
        servers[0].models.truncate(1);
        change(&mut servers[0]);
        with(servers, None)
    }

    #[test]
    fn more_context_is_offered_only_where_ollama_could_give_it() {
        let given = |tokens| one(|server| server.models[0].context.given = tokens);
        let tone = |local: &Local| said(local).map(|(tone, _)| tone);

        let little = given(Some(20_000));
        assert!(tone(&little) == Some(Tone::Warning) && wants_context(&little));
        let unknown = given(None);
        assert!(tone(&unknown) == Some(Tone::Quiet) && wants_context(&unknown));
        let enough = given(Some(64_000));
        assert!(said(&enough).is_none() && !wants_context(&enough));

        let other = one(|server| {
            server.kind = Kind::LmStudio;
            server.models[0].context.given = None;
        });
        assert!(said(&other).is_none() && !wants_context(&other));
    }

    #[test]
    fn where_ollama_starves_each_model_that_is_said_once() {
        let mut servers = three_models();
        for model in &mut servers[0].models {
            model.usable = Err(Why::SmallContext(Kind::Ollama, 4096));
        }
        let local = with(servers, None);
        assert!(wants_context(&local), "the way out of it is not shown");
        let words = Why::SmallContext(Kind::Ollama, 4096).text();
        let short = lacks(&words);
        assert!(words.contains("OLLAMA_CONTEXT_LENGTH") && !short.contains("OLLAMA_CONTEXT_LENGTH"));
        assert!(short.ends_with("are needed."), "{short}");
    }

    #[test]
    fn a_long_name_keeps_the_end_that_tells_it_from_the_others() {
        let name = |tail: &str| short(&format!("hf.co/unsloth/Qwen3-Coder-30B-A3B-Instruct-GGUF:{tail}"));
        assert_ne!(name("Q4_K_M"), name("Q8_0"));
        assert!(name("Q4_K_M").chars().count() <= 40);
    }
}
