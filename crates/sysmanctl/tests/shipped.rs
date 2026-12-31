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

#[test]
fn the_bash_completion_has_what_the_help_has() {
    let mut listed = Listed {
        global: Words::new(),
        commands: BTreeMap::new(),
    };
    for line in shipped("completions/sysmanctl.bash").lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("local global=") {
            listed.global = options(rest);
        } else if let Some((name, rest)) = line.strip_prefix('[').and_then(|l| l.split_once("]=")) {
            listed.commands.insert(name.into(), options(rest));
        }
    }
    assert_eq!(listed, asked());
}

#[test]
fn the_zsh_completion_has_what_the_help_has() {
    let text = shipped("completions/_sysmanctl");
    let table = text
        .split_once("local -a table=(\n")
        .unwrap()
        .1
        .split_once("\n)")
        .unwrap()
        .0;
    let commands = table
        .lines()
        .filter(|l| !l.trim().starts_with('#'))
        .map(|l| (l.split_whitespace().next().unwrap().to_owned(), options(l)))
        .collect();
    let global = text.lines().find_map(|l| l.strip_prefix("local -a global=")).unwrap();
    let listed = Listed {
        global: options(global),
        commands,
    };
    assert_eq!(listed, asked());
}

#[test]
fn the_fish_completion_has_what_the_help_has() {
    let long = |words: &str| words.split_whitespace().map(|w| format!("--{w}")).collect();
    let mut listed = Listed {
        global: Words::new(),
        commands: BTreeMap::new(),
    };
    for line in shipped("completions/sysmanctl.fish").lines() {
        if let Some(rest) = line.strip_prefix("for option in ") {
            listed.global = long(rest);
        } else if let Some(rest) = line.strip_prefix("__sysmanctl_command ") {
            let (name, rest) = rest.split_once(" '").unwrap();
            let (_, own) = rest.split_once('\'').unwrap();
            listed.commands.insert(name.into(), long(own));
        }
    }
    assert_eq!(listed, asked());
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
