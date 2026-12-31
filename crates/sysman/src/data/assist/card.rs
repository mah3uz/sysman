use std::collections::BTreeSet;
use std::path::PathBuf;

use super::act::{self, Command, Line, UNCLEAR, Wanted, Wish};
use super::edit::Edit;
use super::rights::{self, Rights};
use super::run::{self, Outcome};
use crate::data::agent::message::{masked, revealed, unseen};
use crate::data::agent::{Ask, Kind, Step};

const LONG_GAP: usize = 20;
const MANY_LINES: usize = 20;
const CHANGES_BYTES: usize = 2 << 20;
const WORDS_LOOKED_AT: usize = 1000;

const RIGHTS: &str = "This needs the administrator's rights or may ask for your password, so sysman does not do it. You \
                      can do it yourself in a terminal.";
const UNSEEN_RIGHTS: &str = "This needs the administrator's rights, and the command has characters in it that can't be \
                             seen. Do not use it.";
const OWN_FILES: &str = "It uses files that the assistant can write itself, so sysman can't tell what it would do.";
const NO_FOLDER: &str = "The folder it would start in does not exist.";

/// Who does it after a yes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    /// sysman, exactly as shown.
    Sysman,
    /// The assistant, which stays held while it does. Only for what changes nothing.
    Agent,
    /// The user, in a terminal. Holds the text to copy, if it is safe to copy.
    You { why: &'static str, copy: Option<String> },
    /// There is no yes to this.
    Nobody(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    /// The real one, where the request names a link.
    pub file: String,
    /// As sysman read it when it was asked. `None` when there is no such file yet.
    pub before: Option<String>,
    pub after: String,
}

/// All of what a yes would do. What can't be seen is spelled out as `\u{…}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    Command {
        text: String,
        lines: usize,
        /// The shell that reads it. `None` when no shell does.
        shell: Option<&'static str>,
        /// `None` for an empty folder of sysman's own.
        folder: Option<String>,
    },
    Files(Vec<FileChange>),
    /// Only what the agent says about it.
    Told {
        title: String,
        input: Option<String>,
        files: Vec<String>,
        changes: Vec<FileChange>,
    },
}

impl What {
    fn bytes(&self) -> usize {
        let change = |c: &FileChange| c.file.len() + c.before.as_ref().map_or(0, String::len) + c.after.len();
        match self {
            Self::Command { text, .. } => text.len(),
            Self::Files(changes) => changes.iter().map(change).sum(),
            Self::Told {
                title,
                input,
                files,
                changes,
            } => {
                title.len()
                    + input.as_ref().map_or(0, String::len)
                    + files.iter().map(String::len).sum::<usize>()
                    + changes.iter().map(change).sum::<usize>()
            }
        }
    }

    fn masked(&self) -> Self {
        let mut what = self.clone();
        let mask = |text: &mut String| *text = masked(text);
        let change = |c: &mut FileChange| {
            c.before.iter_mut().for_each(mask);
            mask(&mut c.after);
        };
        match &mut what {
            Self::Command { text, .. } => mask(text),
            Self::Files(changes) => changes.iter_mut().for_each(change),
            Self::Told {
                title, input, changes, ..
            } => {
                mask(title);
                input.iter_mut().for_each(mask);
                changes.iter_mut().for_each(change);
            }
        }
        what
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardState {
    Open,
    /// The yes is given, and the agent is being told that it may not do it itself.
    Taking,
    Running,
    Done(Outcome),
    /// The files that were changed, and why no more were.
    Changed(Vec<String>, Option<&'static str>),
    /// The agent was allowed to do it itself, this once.
    Allowed,
    Refused,
    /// The user says to have done it in a terminal.
    YouDid,
    /// Closed before an answer, so nothing was done.
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub id: u64,
    /// What the agent says it is for.
    pub note: Option<String>,
    pub what: What,
    pub way: Way,
    /// A file can be put back as it was. sysman can't say that of a command.
    pub can_take_back: bool,
    /// To be read before the answer.
    pub warnings: Vec<String>,
    pub state: CardState,
    /// The note and all of the rest without passwords.
    masked: Option<Box<(Option<String>, What)>>,
}

impl Card {
    /// Once it is answered it need not hold a password any more. Before that, a mask could hide a part of what runs.
    pub(super) fn mask(&mut self) {
        if let Some(masked) = self.masked.take() {
            (self.note, self.what) = *masked;
        }
        if let Way::You { copy, .. } = &mut self.way {
            *copy = None;
        }
    }

    pub(super) fn bytes(&self) -> usize {
        let output = match &self.state {
            CardState::Done(outcome) => outcome.output.len(),
            _ => 0,
        };
        let masked = self.masked.as_ref().map_or(0, |m| m.1.bytes());
        size_of::<Self>() + self.what.bytes() + masked + output + self.note.as_ref().map_or(0, String::len)
    }
}

/// What sysman carries out after a yes. The card is drawn from this and from nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Act {
    Command { command: Command, asks_system: bool },
    Files(Vec<Edit>),
}

/// What the agent can write, and where programs are looked for.
pub(super) struct Ground {
    pub talk: PathBuf,
    pub writable: Vec<PathBuf>,
    pub folders: Vec<PathBuf>,
    pub home: PathBuf,
}

pub(super) fn card(ask: &Ask, ground: &Ground, done: &[Act]) -> (Card, Option<Act>) {
    let step = &ask.step;
    let mut card = Card {
        id: ask.id,
        note: step.note.clone(),
        what: told(step),
        way: Way::Nobody(UNCLEAR),
        can_take_back: false,
        warnings: vec![],
        state: CardState::Open,
        masked: None,
    };
    let act = match act::read(&ask.given) {
        Err(why) => {
            card.way = Way::Nobody(why);
            None
        }
        Ok(Wish::Other) => {
            let reads = matches!(step.kind, Kind::Read | Kind::Search | Kind::Fetch | Kind::Think);
            if reads && !step.unshown && step.command.is_none() {
                card.way = Way::Agent;
            }
            None
        }
        Ok(Wish::Command(command)) => command_card(&mut card, command, ground),
        Ok(Wish::Files(wanted)) => files_card(&mut card, &wanted),
    };
    if act.as_ref().is_some_and(|act| done.contains(act)) {
        card.warnings
            .push("sysman already did exactly this once in this talk.".into());
    }
    card.masked = Some(Box::new((card.note.as_deref().map(masked), card.what.masked())));
    (card, act)
}

fn told(step: &Step) -> What {
    let change = |c: &crate::data::agent::Change| FileChange {
        file: c.file.clone(),
        before: c.before.clone(),
        after: c.after.clone(),
    };
    What::Told {
        title: step.command.clone().unwrap_or_else(|| step.title.clone()),
        input: step.input.clone(),
        files: step.files.clone(),
        changes: step.changes.iter().map(change).collect(),
    }
}

fn command_card(card: &mut Card, mut command: Command, ground: &Ground) -> Option<Act> {
    // Its own folder means nothing outside the talk, and what lies there is not on the card.
    let own = std::slice::from_ref(&ground.talk);
    if command.folder.as_ref().is_some_and(|f| run::within(f, own)) {
        command.folder = None;
    }
    let exists = command.folder.as_ref().is_none_or(|f| f.is_dir());
    // Where a link leads now is shown, and not where it may lead later.
    if let Some(real) = command.folder.as_ref().and_then(|f| f.canonicalize().ok()) {
        command.folder = Some(real);
    }
    let text = command.line.text();
    let hides = text.chars().any(unseen);
    card.what = What::Command {
        text: revealed(&text),
        lines: text.lines().count(),
        shell: matches!(command.line, Line::Shell(_)).then(run::shell),
        folder: command.folder.as_ref().map(|f| revealed(&f.to_string_lossy())),
    };
    card.warnings = warnings(&text);
    let rights = rights::needed(&text);
    card.way = if !exists {
        Way::Nobody(NO_FOLDER)
    } else if uses_own_files(&command, &text, ground) {
        Way::Nobody(OWN_FILES)
    } else if rights != Rights::More {
        Way::Sysman
    } else if hides {
        Way::Nobody(UNSEEN_RIGHTS)
    } else {
        Way::You {
            why: RIGHTS,
            copy: Some(text),
        }
    };
    (card.way == Way::Sysman).then_some(Act::Command {
        command,
        asks_system: rights == Rights::LooksAtSystem,
    })
}

fn files_card(card: &mut Card, wanted: &[Wanted]) -> Option<Act> {
    let mut edits: Vec<Edit> = vec![];
    let mut names: Vec<&str> = wanted.iter().map(|w| w.file.as_str()).collect();
    names.dedup();
    for name in names {
        let about: Vec<_> = wanted.iter().filter(|w| w.file == name).cloned().collect();
        match Edit::prepare(&about) {
            Ok(edit) if edits.iter().any(|e| e.path == edit.path) => {
                card.way = Way::Nobody("It changes the same file more than once.");
                return None;
            }
            Ok(edit) => edits.push(edit),
            Err(why) => {
                card.way = Way::Nobody(why);
                return None;
            }
        }
    }
    let bytes = |edit: &Edit| edit.after.len() + edit.before().map_or(0, str::len);
    if edits.iter().map(bytes).sum::<usize>() > CHANGES_BYTES {
        card.way = Way::Nobody("It changes too much at once to check it.");
        return None;
    }
    let shown = edits.iter().map(|edit| FileChange {
        file: revealed(&edit.path.to_string_lossy()),
        before: edit.before().map(revealed),
        after: revealed(&edit.after),
    });
    card.what = What::Files(shown.collect());
    card.way = Way::Sysman;
    card.can_take_back = true;
    if edits.iter().any(|e| {
        let hidden = |text: &str| text.chars().filter(|&c| unseen(c)).count();
        hidden(&e.after) > e.before().map_or(0, hidden)
    }) {
        card.warnings.push(UNSEEN.into());
    }
    Some(Act::Files(edits))
}

const UNSEEN: &str = "There are characters in it that can't be seen. They are written out here as \\u{…}.";

fn warnings(text: &str) -> Vec<String> {
    let mut all = vec![];
    if text.chars().any(unseen) {
        all.push(UNSEEN.to_owned());
    }
    let lines = text.lines().count();
    if lines > MANY_LINES {
        all.push(format!("It has {lines} lines. Read it to the end before you allow it."));
    }
    let gap = |line: &str| {
        let mut run = 0;
        line.trim_start().chars().any(|c| {
            run = if c == ' ' || c == '\t' { run + 1 } else { 0 };
            run >= LONG_GAP
        })
    };
    if text.lines().any(gap) || text.contains("\n\n\n") {
        all.push("There is a long gap in it, and more comes after that.".to_owned());
    }
    all
}

/// Whether what runs would come from a file that the agent can write, which the card can't show.
fn uses_own_files(command: &Command, text: &str, ground: &Ground) -> bool {
    let places = ground.writable.iter().chain([&ground.talk]);
    // Some systems keep the homes behind a link, and then each file has two names.
    let all: Vec<_> = places
        .flat_map(|place| [Some(place.clone()), place.canonicalize().ok()])
        .flatten()
        .collect();
    let plain = text.replace(['\'', '"', '\\'], "");
    let named = all.iter().any(|place| {
        let below = place.strip_prefix(&ground.home).ok();
        let short = below.map(|b| ["~", "$HOME", "${HOME}"].map(|home| format!("{home}/{}", b.display())));
        [place.display().to_string()]
            .into_iter()
            .chain(short.into_iter().flatten())
            .any(|name| holds_path(&plain, &name))
    });
    let words: BTreeSet<_> = match &command.line {
        Line::Shell(text) => rights::parts(text).into_iter().flatten().collect(),
        Line::Words(words) => words.iter().cloned().collect(),
    };
    let leads_there = |word: &String| {
        let word = ["~/", "$HOME/", "${HOME}/"]
            .iter()
            .find_map(|home| word.strip_prefix(home))
            .map_or_else(|| PathBuf::from(word), |below| ground.home.join(below));
        if word.is_absolute() {
            return run::within(&word, &all);
        }
        let here = command.folder.as_ref();
        here.is_some_and(|folder| run::within(&folder.join(&word), &all))
            || ground
                .folders
                .iter()
                .map(|folder| folder.join(&word))
                .any(|program| program.exists() && run::within(&program, &all))
    };
    named
        || command.folder.as_ref().is_some_and(|f| run::within(f, &all))
        || words.len() > WORDS_LOOKED_AT
        || words.iter().any(leads_there)
}

fn holds_path(text: &str, path: &str) -> bool {
    text.match_indices(path)
        .any(|(at, _)| !text[at + path.len()..].starts_with(|c: char| c.is_alphanumeric() || "-_.".contains(c)))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use serde_json::{Value, json};

    use super::*;
    use crate::data::agent::step::{Fields, begins};

    struct Scene {
        home: tempfile::TempDir,
        ground: Ground,
    }

    impl Scene {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let at = |name: &str| home.path().canonicalize().unwrap().join(name);
            for folder in [".agent", "talk/work", "bin", "project"] {
                fs::create_dir_all(at(folder)).unwrap();
            }
            let ground = Ground {
                talk: at("talk"),
                writable: vec![at(".agent"), at("talk/work")],
                folders: vec![at("bin")],
                home: at(""),
            };
            Self { home, ground }
        }

        fn at(&self, name: &str) -> String {
            self.ground.home.join(name).to_str().unwrap().to_owned()
        }

        fn card(&self, call: &Value) -> (Card, Option<Act>) {
            card(&ask(call), &self.ground, &[])
        }

        fn command(&self, text: &str) -> (Card, Option<Act>) {
            self.card(&json!({ "kind": "execute", "title": "ls", "rawInput": { "command": text } }))
        }
    }

    fn ask(call: &Value) -> Ask {
        let mut fields = Fields::default();
        assert!(!begins(&fields, call, true));
        fields.update(call);
        Ask {
            id: 7,
            step: fields.step("t"),
            given: fields.given().clone(),
        }
    }

    #[test]
    fn the_card_shows_what_runs_and_not_what_the_agent_calls_it() {
        let scene = Scene::new();
        let raw = "echo \u{202e}a\u{3164}b\necho \\u{202e}";
        let (card, act) = scene.command(raw);
        let What::Command {
            text, lines, folder, ..
        } = &card.what
        else {
            panic!("{card:?}")
        };
        assert_eq!(text, "echo \\u{202e}a\\u{3164}b\necho \\u{202e}");
        assert_eq!((*lines, folder), (2, &None));
        assert_eq!(card.warnings, [UNSEEN], "or both lines would look alike");
        let Some(Act::Command { command, .. }) = act else {
            panic!()
        };
        assert_eq!(
            command.line,
            Line::Shell(raw.into()),
            "what runs is not the escaped text"
        );
        assert_eq!((card.way, card.can_take_back), (Way::Sysman, false));
        assert!(scene.command("echo \\u{202e}").0.warnings.is_empty());
    }

    #[test]
    fn a_command_only_in_the_title_can_not_be_allowed() {
        let scene = Scene::new();
        for call in [
            json!({ "kind": "execute", "title": "rm -r x" }),
            json!({ "kind": "execute", "title": "rm -r x", "rawInput": {} }),
            json!({ "kind": "read", "title": "ls", "rawInput": { "command": "ls", "cmd": "rm" } }),
            json!({ "kind": "delete", "title": "Delete", "locations": [{ "path": "/a" }] }),
            json!({ "kind": "other", "title": "Do", "rawInput": { "what": "x" } }),
            json!({ "kind": "read", "title": "Look", "content": [{ "type": "terminal" }] }),
        ] {
            let (card, act) = scene.card(&call);
            assert!(matches!(card.way, Way::Nobody(_)) && act.is_none(), "{call} {card:?}");
        }
    }

    #[test]
    fn only_what_changes_nothing_is_left_to_the_agent() {
        let scene = Scene::new();
        let read = json!({ "kind": "read", "title": "Read a", "rawInput": { "file_path": "/a", "limit": 5 } });
        assert_eq!(scene.card(&read).0.way, Way::Agent);
        let hidden = json!({ "kind": "read", "title": "Read a", "rawInput": { "command": "touch x" } });
        assert_eq!(
            scene.card(&hidden).0.way,
            Way::Sysman,
            "a command is one whatever it is called"
        );
    }

    #[test]
    fn what_needs_more_rights_is_only_offered_to_copy() {
        let scene = Scene::new();
        let (card, act) = scene.command("sudo ls");
        let copy = Some("sudo ls".to_owned());
        assert_eq!(card.way, Way::You { why: RIGHTS, copy });
        assert_eq!(act, None, "there is nothing that could be run by mistake");
        let (card, _) = scene.command("sudo ls \u{200b}x");
        assert_eq!(card.way, Way::Nobody(UNSEEN_RIGHTS), "nobody pastes what can't be seen");
    }

    #[test]
    fn a_command_that_uses_a_file_of_the_agent_is_not_run() {
        let scene = Scene::new();
        fs::write(scene.at("talk/work/fix.sh"), "").unwrap();
        fs::write(scene.at(".agent/tool"), "").unwrap();
        symlink(scene.at(".agent/tool"), scene.at("bin/tool")).unwrap();
        symlink(scene.at(".agent"), scene.at("project/link")).unwrap();
        for text in [
            format!("sh {}", scene.at("talk/work/fix.sh")),
            format!("sh --rcfile={}", scene.at(".agent/x")),
            format!("cd '{}' && make", scene.at("talk/work")),
            "sh ~/.agent/x".into(),
            "sh \"$HOME\"/.agent/x".into(),
            "tool --help".into(),
            "xargs tool".into(),
            "sh ~/project/link/x".into(),
        ] {
            assert_eq!(scene.command(&text).0.way, Way::Nobody(OWN_FILES), "{text}");
        }
        assert_eq!(scene.command("ls ~/.agents ~/project").0.way, Way::Sysman);
        let within = |folder: &str, text: &str| {
            let input = json!({ "command": text, "cwd": scene.at(folder) });
            scene.card(&json!({ "kind": "execute", "rawInput": input }))
        };
        assert_eq!(within(".agent", "git status").0.way, Way::Nobody(OWN_FILES));
        assert_eq!(within("project", "sh link/x").0.way, Way::Nobody(OWN_FILES));
        assert_eq!(within("nowhere", "ls").0.way, Way::Nobody(NO_FOLDER));
        symlink(scene.at(""), scene.at("home")).unwrap();
        for work in ["talk/work", "home/talk/work"] {
            let Some(Act::Command { command, .. }) = within(work, "git status").1 else {
                panic!("{work}")
            };
            assert_eq!(
                command.folder, None,
                "the settings that lie in its folder could run anything"
            );
        }
        let behind = Ground {
            talk: scene.at("home/talk").into(),
            writable: vec![],
            folders: vec![],
            home: scene.at("home").into(),
        };
        let line = format!("sh --rcfile={}", scene.at("talk/work/x"));
        let asked = ask(&json!({ "kind": "execute", "rawInput": { "command": line } }));
        assert_eq!(card(&asked, &behind, &[]).0.way, Way::Nobody(OWN_FILES));
    }

    #[test]
    fn a_change_to_a_file_shows_what_is_there_and_not_what_the_agent_says() {
        let scene = Scene::new();
        fs::write(scene.at("a"), "one\ntwo\n").unwrap();
        let new = |file: &str| {
            let content = json!([{ "type": "diff", "path": file, "newText": "x" }]);
            scene.card(&json!({ "kind": "edit", "content": content }))
        };
        let (card, act) = new(&scene.at("a"));
        let change = FileChange {
            file: scene.at("a"),
            before: Some("one\ntwo\n".into()),
            after: "x".into(),
        };
        assert_eq!(card.what, What::Files(vec![change]));
        assert!(card.can_take_back && card.way == Way::Sysman && act.is_some());
        assert!(matches!(new("/etc/passwd").0.way, Way::Nobody(_)));
        let twice = json!([
            { "type": "diff", "path": scene.at("new"), "newText": "x" },
            { "type": "diff", "path": scene.at("project/../new"), "newText": "y" },
        ]);
        let (card, act) = scene.card(&json!({ "kind": "edit", "content": twice }));
        assert!(matches!(card.way, Way::Nobody(_)) && act.is_none());
        assert_eq!(scene.home.path().read_dir().unwrap().count(), 5);
    }

    #[test]
    fn an_end_that_is_pushed_out_of_sight_is_warned_of() {
        for text in [
            format!("ls {}; rm x", " ".repeat(100)),
            format!("ls{}rm x", "\n".repeat(50)),
        ] {
            assert!(warnings(&text).iter().any(|w| w.contains("long gap")), "{text}");
        }
        assert!(warnings("if x; then\n                              y\nfi").is_empty());
    }

    #[test]
    fn a_password_is_seen_while_deciding_and_not_kept_after_that() {
        let scene = Scene::new();
        let (mut card, _) = scene.command("curl --password \"$(touch x)\" y");
        let text = |card: &Card| match &card.what {
            What::Command { text, .. } => text.clone(),
            other => panic!("{other:?}"),
        };
        assert!(text(&card).contains("touch x"), "masked, it would hide what runs");
        card.mask();
        assert!(!text(&card).contains("touch x"), "{}", text(&card));
    }
}
