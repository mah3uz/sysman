use std::fmt::Write as _;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use jiff::tz::TimeZone;
use serde::Serialize;
use sysman_data::agent::local;
use sysman_data::agent::need::{self, Assistant, FIRST, State};
use sysman_data::prefs::{self, Prefs};

use crate::common::{self, Options, Report, outside};

pub const HELP: &str = "sysmanctl assistants [list|first NAME]
The assistants that Ask in sysman can use, as in Settings, Assistants.
  list            each one, with the command that connects it or where to get it
  first NAME      the one that Ask uses first
It installs nothing: run the command it shows yourself. --json for both.
To teach your own AI agents about this computer: sysmanctl agent
Example: sysmanctl assistants first claude";

/// Everything the command looks at and changes, so that all of it can be made up.
struct World<'a> {
    look: &'a dyn Fn() -> Vec<Assistant>,
    prefs: PathBuf,
    root: bool,
}

#[derive(Serialize)]
struct Item {
    name: &'static str,
    maker: &'static str,
    state: &'static str,
    first: bool,
    program: Option<String>,
    command: Option<String>,
    page: Option<&'static str>,
}

#[derive(Serialize)]
struct Listed {
    assistants: Vec<Item>,
}

#[derive(Serialize)]
struct Chosen {
    first: Option<&'static str>,
    problem: Option<String>,
    #[serde(skip)]
    said: String,
}

fn id(state: State) -> &'static str {
    match state {
        State::Connected => "connected",
        State::NotConnected => "not_connected",
        State::NeedsNode => "needs_node",
        State::TooOld(_) => "too_old",
        State::Absent => "not_installed",
    }
}

fn path(path: &Path) -> String {
    outside(&path.display().to_string())
}

fn render<T: Serialize>(options: &Options, data: &T, text: impl FnOnce() -> String) -> String {
    let at = (common::now_us(), &TimeZone::system());
    common::render(options, "assistants", at, data, text)
}

fn list(options: &Options, world: &World) -> Report {
    let found = (world.look)();
    let first: Option<String> = Prefs::load(world.prefs.clone()).get(FIRST);
    let item = |a: &Assistant| Item {
        name: a.name,
        maker: a.maker,
        state: id(a.state),
        first: first.as_deref() == Some(a.name),
        program: a.program.as_deref().map(path),
        command: a.step.as_ref().and_then(|step| step.command.clone()),
        page: a.step.as_ref().and_then(|step| step.page),
    };
    let data = Listed {
        assistants: found.iter().map(item).collect(),
    };
    let text = || {
        let mut out = String::new();
        for (item, found) in data.assistants.iter().zip(&found) {
            let first = if item.first { ", goes first" } else { "" };
            let _ = writeln!(out, "{} ({}): {}{first}", item.name, item.maker, found.state.word());
            let Some(step) = &found.step else { continue };
            match (&step.command, step.page) {
                (None, Some(page)) => _ = writeln!(out, "  {}: {page}", step.words.trim_end_matches('.')),
                (command, _) => {
                    let _ = writeln!(out, "  {}", step.words);
                    if let Some(command) = command {
                        let _ = writeln!(out, "  {command}");
                    }
                }
            }
        }
        out
    };
    Report {
        answered: true,
        text: render(options, &data, text),
    }
}

/// A file that can't be read as settings is left alone, as saving would replace all that is in it.
fn save_first(file: &Path, name: &str) -> Result<(), String> {
    let why = |why: &str| Err(format!("{} {why}; nothing was changed.", path(file)));
    match std::fs::read_to_string(file) {
        Ok(text) if toml::from_str::<toml::Table>(&text).is_err() => return why("has a mistake in it"),
        Err(e) if e.kind() != ErrorKind::NotFound => return why("can't be read"),
        _ => {}
    }
    Prefs::load(file.to_owned()).set(FIRST, &name);
    match Prefs::load(file.to_owned()).get::<String>(FIRST) {
        Some(saved) if saved == name => Ok(()),
        _ => why("could not be written"),
    }
}

fn first(options: &Options, typed: &str, world: &World) -> Result<Report, String> {
    let refused = |why: String| Chosen {
        first: None,
        said: why.clone(),
        problem: Some(why),
    };
    let data = if world.root {
        refused("assistants first is for you, not for root: run it without sudo.".into())
    } else {
        let found = (world.look)();
        let named = named(&found, typed)?;
        match save_first(&world.prefs, named.name) {
            Err(why) => refused(why),
            Ok(()) => {
                let mut said = format!("Ask uses {} first.", named.name);
                if named.state != State::Connected {
                    said.push_str("\nIt is not connected yet: sysmanctl assistants tells how.");
                }
                Chosen {
                    first: Some(named.name),
                    problem: None,
                    said,
                }
            }
        }
    };
    Ok(Report {
        answered: data.problem.is_none(),
        text: render(options, &data, || data.said.clone()),
    })
}

fn named<'a>(found: &'a [Assistant], typed: &str) -> Result<&'a Assistant, String> {
    let same = |a: &&Assistant| a.name.to_lowercase() == typed.to_lowercase();
    found.iter().find(same).ok_or_else(|| {
        let names: Vec<&str> = found.iter().map(|a| a.name).collect();
        format!("There is no assistant {typed:?}; there are {}.", names.join(", "))
    })
}

fn run_with(options: &Options, world: &World) -> Result<Report, String> {
    let words: Vec<&str> = options.words.iter().map(String::as_str).collect();
    match words[..] {
        [] | ["list"] => Ok(list(options, world)),
        ["first", _, ..] => first(options, &words[1..].join(" "), world),
        _ => Err("assistants takes list or first NAME.".into()),
    }
}

pub fn run(options: &Options) -> Result<Report, String> {
    let prefs = prefs::default_path();
    let chosen: Option<local::Chosen> = Prefs::load(prefs.clone()).get(local::CHOSEN);
    let look = || {
        let mut all = need::look();
        all.push(need::of_local(&local::host(chosen.as_ref())));
        all
    };
    let world = World {
        look: &look,
        prefs,
        root: rustix::process::geteuid().is_root(),
    };
    run_with(options, &world)
}

#[cfg(test)]
mod tests;
