use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use super::act::Command;
use super::card::Ground;
use super::rights::{self, name};
use super::run;
use super::shell::{Part, SHELLS, Script, Word};

const WORDS_LOOKED_AT: usize = 1000;
/// Options and variables name files behind their first letters.
const ENDS_A_NAME: [char; 2] = ['=', ':'];
const FOLDERS: usize = 16;
const LONGEST_PATH: usize = libc::PATH_MAX as usize;
/// They run what a file holds.
const INTERPRETERS: &[&str] = &[
    "source", ".", "perl", "ruby", "node", "nodejs", "deno", "bun", "php", "tclsh", "wish", "expect", "Rscript",
    "pwsh", "java",
];
/// With `-f` and `-C` they are told of a file or a folder that says what to run.
const TOLD_WHAT_TO_RUN: &[&str] = &["awk", "gawk", "mawk", "sed", "make", "ninja", "git"];
/// What a process has open or runs, which can be a file that only lives in its memory.
const OF_A_PROCESS: &[&str] = &["fd", "root", "cwd", "exe", "map_files", "task"];
/// A process chooses these texts itself, so they can be commands.
const SAID_BY_A_PROCESS: &[&str] = &["cmdline", "environ", "comm"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Doubt {
    /// It uses a file that the agent can write, which the card can't show.
    OwnFiles,
    /// It uses what another process has open, which can be a file that only lives in memory.
    OfProcess,
    /// It has more words than are looked at.
    TooLong,
    /// It can't be told which file it would run.
    Unknown,
}

pub(super) fn doubt(command: &Command, text: &str, script: &Script, ground: &Ground) -> Option<Doubt> {
    let places = Places::of(script, command.folder.as_ref(), &ground.home);
    let words = words(text, script);
    let names = |word: &String| 1 + word.matches(ENDS_A_NAME).count();
    if words.iter().map(names).sum::<usize>() > WORDS_LOOKED_AT {
        Some(Doubt::TooLong)
    } else if uses_own_files(command, text, &words, &places, ground) {
        Some(Doubt::OwnFiles)
    } else if opens_process(&words, script, &places) {
        Some(Doubt::OfProcess)
    } else if script.unclear || places.lost || script.runs.iter().any(|run| runs_unknown(run, &places)) {
        Some(Doubt::Unknown)
    } else {
        None
    }
}

/// The folders that a part of the command may run in.
pub(super) struct Places {
    pub all: Vec<PathBuf>,
    /// There may be others.
    unknown: bool,
    /// It goes to a folder that only the shell can name, where settings could have any program run another.
    lost: bool,
}

impl Places {
    pub fn of(script: &Script, start: Option<&PathBuf>, home: &Path) -> Self {
        let mut places = Self {
            all: start.into_iter().cloned().collect(),
            unknown: script.moves,
            lost: false,
        };
        let goes = script.runs.iter().filter(|run| run.words[0].text == "cd");
        for words in goes.map(|run| &run.words[1..]) {
            let to = match words {
                [] => home.to_owned(),
                [word] if !is_open(word) && !word.text.starts_with('-') => from_home(&word.text, home),
                _ => {
                    places.unknown = true;
                    places.lost |= words.iter().any(is_open);
                    continue;
                }
            };
            if to.is_absolute() {
                places.all.extend([without_links(&to), to]);
            } else {
                places.unknown |= script.loops || places.all.is_empty() && to.starts_with("..");
                let below: Vec<_> = places.all.iter().map(|place| place.join(&to)).collect();
                places.all.extend(below.iter().map(|place| without_links(place)));
                places.all.extend(below);
            }
            places.all.sort();
            places.all.dedup();
            if places.all.len() > FOLDERS {
                places.unknown = true;
                break;
            }
        }
        places
    }
}

/// Where `cd` goes with `..` in it, although a link on the way would lead a program elsewhere.
fn without_links(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        if part == Component::ParentDir {
            plain.pop();
        } else {
            plain.push(part);
        }
    }
    plain
}

pub(super) fn from_home(word: &str, home: &Path) -> PathBuf {
    let below = ["~", "$HOME"].iter().find_map(|start| word.strip_prefix(start));
    match below {
        Some("") => home.to_owned(),
        Some(below) if below.starts_with('/') => home.join(below.trim_start_matches('/')),
        _ => word.into(),
    }
}

/// `~name` is the home of somebody, and `{}` is filled in by `find` or `xargs`.
fn is_open(word: &Word) -> bool {
    let somebody = word.text.starts_with('~') && !word.text[1..].is_empty() && !word.text.starts_with("~/");
    word.open || word.glob || somebody || word.text.contains("{}")
}

fn runs_unknown(run: &Part, places: &Places) -> bool {
    let (program, mut args) = (&run.words[0], &run.words[1..]);
    let relative = |word: &Word| places.unknown && !word.text.starts_with(['/', '~', '$', '-']);
    let is_path = program.text.contains('/');
    if is_open(program) && (is_path || !program.glob) || is_path && relative(program) {
        return true;
    }
    let name = name(&program.text);
    if TOLD_WHAT_TO_RUN.contains(&name) {
        return args.iter().enumerate().any(|(at, word)| match word.text.as_str() {
            "-f" | "-C" => args.get(at + 1).is_none_or(|file| is_open(file) || relative(file)),
            text => (text.starts_with("-f") || text.starts_with("-C")) && is_open(word),
        });
    }
    if !interprets(name) {
        return false;
    }
    if let [only] = args
        && ["--version", "-version", "-V", "-v", "--help", "-h"].contains(&only.text.as_str())
    {
        return false;
    }
    if args.first().is_some_and(|word| word.text == "run") {
        args = &args[1..];
    }
    let unknown = |word: &Word| is_open(word) || relative(word) || word.text.starts_with("/dev/");
    let input = args.iter().any(|word| word.text == "-");
    match args.first() {
        Some(first) if !first.text.starts_with('-') || first.open => unknown(first),
        _ if input || args.iter().all(|word| word.text.starts_with('-')) => run.fed.as_ref().is_none_or(|fed| fed.open),
        _ => args.iter().any(unknown),
    }
}

fn words(text: &str, script: &Script) -> BTreeSet<String> {
    let known = script.parts.iter().chain(&script.runs).flat_map(|part| &part.words);
    rights::parts(text)
        .into_iter()
        .flatten()
        .chain(known.map(|word| word.text.clone()))
        .collect()
}

fn uses_own_files(command: &Command, text: &str, words: &BTreeSet<String>, places: &Places, ground: &Ground) -> bool {
    let written = ground.writable.iter().chain([&ground.talk]);
    // Some systems keep the homes behind a link, and then each file has two names.
    let all: Vec<_> = written
        .flat_map(|place| [Some(place.clone()), place.canonicalize().ok()])
        .flatten()
        .collect();
    let plain = text.replace("\\\n", "").replace(['\'', '"', '\\'], "");
    let own = ground.writable.iter().filter(|place| !place.starts_with(&ground.talk));
    let names = own
        .chain([&ground.talk])
        .filter_map(|place| place.file_name()?.to_str());
    let ends = words
        .iter()
        .flat_map(|word| word.match_indices(ENDS_A_NAME).map(|(at, _)| &word[at + 1..]));
    let named: Vec<_> = words.iter().map(String::as_str).chain(ends).collect();
    let leads_there = |word: &&str| {
        let word = from_home(word, &ground.home);
        if word.is_absolute() {
            return run::within(&word, &all);
        }
        places.all.iter().any(|folder| run::within(&folder.join(&word), &all))
            || ground
                .around
                .folders
                .iter()
                .map(|folder| folder.join(&word))
                .any(|program| program.exists() && run::within(&program, &all))
    };
    names.into_iter().any(|name| holds_name(&plain, name))
        || command.folder.as_ref().is_some_and(|f| run::within(f, &all))
        || named.iter().filter(|word| word.len() < LONGEST_PATH).any(leads_there)
}

/// A hidden name is looked for anywhere, any other only as a part of a path, since it can be a word like any other.
fn holds_name(text: &str, own: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || "-_.".contains(c);
    text.match_indices(own).any(|(at, _)| {
        let (before, after) = (text[..at].chars().next_back(), text[at + own.len()..].chars().next());
        let whole = !before.is_some_and(part) && !after.is_some_and(part);
        whole && (own.starts_with('.') || before == Some('/') || after == Some('/'))
    })
}

fn opens_process(words: &BTreeSet<String>, script: &Script, places: &Places) -> bool {
    let interprets = script.runs.iter().any(|run| interprets(name(&run.words[0].text)));
    let paths = words
        .iter()
        .filter_map(|word| word.find('/').map(|at| Path::new(&word[at..])));
    let of_a_process = |path: &Path| {
        let named = |part: Component| {
            let part = part.as_os_str().to_str().unwrap_or_default();
            OF_A_PROCESS.contains(&part) || interprets && SAID_BY_A_PROCESS.contains(&part)
        };
        path.starts_with("/dev/fd") || path.starts_with("/proc") && path.components().any(named)
    };
    paths.into_iter().any(of_a_process) || places.all.iter().any(|place| place.starts_with("/proc"))
}

pub(super) fn interprets(name: &str) -> bool {
    let versioned = name.starts_with("python") || name.starts_with("lua");
    versioned || SHELLS.contains(&name) || INTERPRETERS.contains(&name)
}
