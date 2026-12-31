use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

type Words = BTreeSet<String>;

#[derive(Debug, PartialEq)]
struct Listed {
    global: Words,
    commands: BTreeMap<String, Words>,
}

fn shipped(file: &str) -> String {
    let path = format!("{}/../../dist/{file}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn help(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_sysmanctl"))
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn options(text: &str) -> Words {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .filter(|w| w.starts_with("--") && w.len() > 2)
        .map(str::to_owned)
        .collect()
}

fn asked() -> Listed {
    let top = help(&["--help"]);
    let commands = top
        .lines()
        .take_while(|l| !l.starts_with("Options"))
        .filter_map(|l| l.strip_prefix("  ")?.split_whitespace().next())
        .map(|name| {
            let mut own = options(&help(&[name, "--help"]));
            own.insert("--help".into());
            (name.to_owned(), own)
        })
        .collect();
    // the command list above it shows examples with options of one command
    Listed {
        global: options(&top[top.find("Options").unwrap()..]),
        commands,
    }
}

/// The options the completions get, from all places of the line where the command takes some.
fn completed(command: &str) -> Words {
    let subs: &[&str] = match command {
        "case" => &["", "list", "show", "add", "note", "tried", "close", "remove"],
        "agent" => &["", "setup"],
        "assistants" => &["", "list", "connect", "update", "check", "remove", "first"],
        _ => &[""],
    };
    let mut all = Words::new();
    for sub in subs {
        let mut line = vec!["sysmanctl", command, sub, "-"];
        line.retain(|w| !w.is_empty());
        let at = (line.len() - 1).to_string();
        let mut args = vec!["complete", "sysmanctl", &at, "--"];
        args.extend(line);
        all.extend(options(&help(&args)));
    }
    all
}

#[test]
fn the_completions_are_offered_the_options_the_help_has() {
    for (command, listed) in asked().commands {
        assert_eq!(completed(&command), listed, "{command}");
    }
}

#[test]
fn every_completion_asks_the_program() {
    for program in ["sysmanctl", "sysman", "sysmand"] {
        for file in [
            format!("{program}.bash"),
            format!("_{program}"),
            format!("{program}.fish"),
        ] {
            let text = shipped(&format!("completions/{file}"));
            assert!(text.contains(&format!("sysmanctl complete {program} ")), "{file}");
        }
    }
}

#[test]
fn the_manual_page_has_what_the_help_has() {
    let page = shipped("sysmanctl.1").replace("\\-", "-");
    let section = |name: &str| {
        let from = page.split_once(&format!(".SH {name}\n")).unwrap().1;
        from.split("\n.SH ").next().unwrap()
    };
    let asked = asked();
    // The tag line of a command names only the options that are its own.
    let tags: BTreeMap<String, Words> = section("COMMANDS")
        .split(".TP\n")
        .skip(1)
        .map(|entry| {
            let tag = entry.lines().next().unwrap().replace("\\fB", " ").replace("\\fR", " ");
            let name = tag.split_whitespace().next().unwrap().to_owned();
            (name, options(&tag))
        })
        .collect();
    let own: BTreeMap<String, Words> = asked
        .commands
        .iter()
        .map(|(name, all)| (name.clone(), all - &asked.global))
        .collect();
    assert_eq!(tags, own);

    let tags: Words = section("OPTIONS")
        .split(".TP\n")
        .skip(1)
        .flat_map(|entry| options(&entry.lines().next().unwrap().replace("\\fB", " ").replace("\\fR", " ")))
        .collect();
    let all: Words = asked
        .commands
        .values()
        .flatten()
        .chain(&asked.global)
        .cloned()
        .collect();
    assert_eq!(tags, all);
}
