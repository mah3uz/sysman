use sysman_data::agent::need::{NEEDS_NODE, made_up};

use super::*;
use crate::common::Format;

fn found() -> Vec<Assistant> {
    vec![
        made_up("Claude", State::Connected, true),
        made_up("Codex", State::NotConnected, false),
        made_up("OpenCode", State::TooOld("2.5"), true),
        made_up("goose", State::Absent, true),
    ]
}

fn run(prefs: &Path, root: bool, format: Format, line: &str) -> Result<Report, String> {
    let options = Options {
        format,
        words: line.split_whitespace().map(str::to_owned).collect(),
        ..Options::default()
    };
    let world = World {
        look: &found,
        prefs: prefs.to_owned(),
        root,
    };
    run_with(&options, &world)
}

fn said(line: &str) -> String {
    run("/dev/null/ui.toml".as_ref(), false, Format::Text, line)
        .unwrap()
        .text
}

#[test]
fn the_list_has_the_command_or_the_page_for_each_that_is_not_connected() {
    let text = said("list");
    assert_eq!(text, said(""));
    let step = |name| made_up(name, State::NotConnected, true).step.unwrap();
    assert!(text.contains("Claude (Anthropic): Connected\nCodex (OpenAI): Not connected\n"));
    assert!(
        text.contains(&format!("\n  {}\n", step("Codex").command.unwrap())),
        "{text}"
    );
    assert!(text.contains(NEEDS_NODE), "the command alone would fail: {text}");
    let page = made_up("goose", State::Absent, true).step.unwrap().page.unwrap();
    assert!(text.contains(&format!(
        "goose (Agentic AI Foundation): Not installed\n  How to install: {page}"
    )));
}

#[test]
fn what_would_install_or_remove_is_no_command_here() {
    for line in [
        "connect codex",
        "install codex",
        "update",
        "check claude",
        "remove claude",
    ] {
        assert!(
            run("/dev/null/ui.toml".as_ref(), false, Format::Text, line).is_err(),
            "{line}"
        );
    }
}

#[test]
fn a_wrong_name_is_answered_with_the_right_ones() {
    for (line, typed) in [("first gemini", "gemini"), ("first local modle", "local modle")] {
        let Err(why) = run("/dev/null/ui.toml".as_ref(), false, Format::Text, line) else {
            panic!();
        };
        let right = format!("no assistant {typed:?}; there are Claude, Codex, OpenCode, goose.");
        assert!(why.ends_with(&right), "{why}");
    }
}

#[test]
fn choosing_the_first_one_keeps_the_other_settings_and_leaves_a_broken_file_alone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("ui.toml");
    std::fs::write(&file, "\"app.refresh\" = 7\n").unwrap();
    let first = |name: &str| run(&file, false, Format::Text, &format!("first {name}")).unwrap();
    assert!(first("CODEX").text.contains("not connected yet"));
    assert!(first("claude").answered);
    let saved = Prefs::load(file.clone());
    assert_eq!(saved.get::<String>(FIRST).as_deref(), Some("Claude"));
    assert_eq!(saved.get::<u64>("app.refresh"), Some(7));
    let list = run(&file, false, Format::Text, "list").unwrap().text;
    assert!(list.contains("Claude (Anthropic): Connected, goes first"), "{list}");

    std::fs::write(&file, "\"app.refresh\" = 7\n[[[").unwrap();
    assert!(!first("claude").answered);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "\"app.refresh\" = 7\n[[[");
}

#[test]
fn root_does_not_choose_for_the_user() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("ui.toml");
    let did = run(&file, true, Format::Text, "first claude").unwrap();
    assert!(!did.answered && did.text.contains("without sudo") && !file.exists());
}

#[test]
fn json_has_a_stable_name_for_every_state_and_what_to_do() {
    let text = run("/dev/null/ui.toml".as_ref(), false, Format::Json, "list")
        .unwrap()
        .text;
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    let all = json["assistants"].as_array().unwrap();
    let states: Vec<&str> = all.iter().map(|a| a["state"].as_str().unwrap()).collect();
    assert_eq!(states, ["connected", "not_connected", "too_old", "not_installed"]);
    let keys: Vec<&String> = all[0].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["name", "maker", "state", "first", "program", "command", "page"]);
    assert!(all[1]["command"].as_str().unwrap().starts_with("npm "));
    assert!(all[3]["page"].as_str().unwrap().starts_with("https://"));
}

#[test]
fn the_model_on_this_computer_says_what_it_lacks_and_can_go_first() {
    use sysman_data::agent::{Agent, Missing};
    let look = |lack| {
        let hosting = Err(Missing::Model(lack));
        let agent = Agent {
            name: local::NAME,
            program: PathBuf::new(),
            version: None,
            hosting,
        };
        let local = local::Local {
            agent,
            servers: vec![],
            chosen: None,
        };
        vec![need::of_local(&local)]
    };
    let dir = tempfile::tempdir().unwrap();
    let run = |lack, line: &str| {
        let options = Options {
            words: line.split_whitespace().map(str::to_owned).collect(),
            ..Options::default()
        };
        let world = World {
            look: &|| look(lack),
            prefs: dir.path().join("ui.toml"),
            root: false,
        };
        run_with(&options, &world).unwrap().text
    };
    let host = run(local::Lack::Host, "list");
    assert!(host.contains("Local model (this computer): Not installed") && host.contains("OpenCode"));
    assert!(host.contains("https://opencode.ai/"), "{host}");
    let gone = run(local::Lack::Gone, "list");
    assert!(
        gone.contains("Not connected") && gone.contains("choose another model"),
        "{gone}"
    );
    assert!(run(local::Lack::Gone, "first local model").contains("Ask uses Local model first"));
    assert!(run(local::Lack::Gone, "list").contains("goes first"));
}
