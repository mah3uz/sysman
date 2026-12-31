use std::path::PathBuf;

use super::act::{self, Command, Line, UNCLEAR, Wanted, Wish};
use super::edit::Edit;
use super::rights::{self, Beyond, Reach};
use super::run::{self, Around, Outcome};
use super::shell::{self, Script};
use super::source::{self, Doubt};
use crate::data::agent::message::{masked, revealed, unseen};
use crate::data::agent::{Ask, Kind, Step};

const LONG_GAP: usize = 20;
const MANY_LINES: usize = 20;
const CHANGES_BYTES: usize = 2 << 20;

const RIGHTS: &str = "This needs the administrator's rights or may ask for your password, so sysman does not do it. You \
                      can do it yourself in a terminal.";
const UNSEEN_RIGHTS: &str = "This needs the administrator's rights, and the command has characters in it that can't be \
                             seen. Do not use it.";
const OTHERS: &str = "This asks another program to do it, and sysman can't see or stop what that does. You can do it \
                      yourself in a terminal.";
const UNKNOWN: &str = "sysman can't tell which file this would run, so it does not run it. Do it yourself in a terminal \
                       only if you know that file.";
const UNSEEN: &str = "The command has characters in it that can't be seen. Do not use it.";
const ASKS_OTHERS: &str = "This asks another program to do it. sysman can't stop it afterwards.";
const PATTERN: &str =
    "It has a pattern that stands for many files, such as *. sysman can't list which ones it would hit.";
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
    Command { command: Command, reach: Reach },
    Files(Vec<Edit>),
}

/// What the agent can write, and what a command finds around it.
pub(super) struct Ground {
    pub talk: PathBuf,
    pub writable: Vec<PathBuf>,
    pub around: Around,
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
    let script = shell::read(&text);
    let by_hand = |why, unseen| match hides {
        true => Way::Nobody(unseen),
        false => Way::You {
            why,
            copy: Some(text.clone()),
        },
    };
    let needed = rights::needed(&text, &script, ground.around.held);
    card.way = match (needed, source::doubt(&command, &text, &script, ground)) {
        _ if !exists => Way::Nobody(NO_FOLDER),
        (_, Some(Doubt::OwnFiles)) => Way::Nobody(OWN_FILES),
        (Err(Beyond::Rights), _) => by_hand(RIGHTS, UNSEEN_RIGHTS),
        (Err(Beyond::Others), _) => by_hand(OTHERS, UNSEEN),
        (_, Some(Doubt::Unknown)) => by_hand(UNKNOWN, UNSEEN),
        (Ok(_), None) => Way::Sysman,
    };
    let reach = needed.ok().filter(|_| card.way == Way::Sysman)?;
    if reach.asks_others() || !ground.around.held {
        card.warnings.push(ASKS_OTHERS.into());
    }
    if has_pattern(&script) {
        card.warnings.push(PATTERN.into());
    }
    if reach.asks_others() {
        let words = script.parts.into_iter().flat_map(|part| part.words);
        command.line = Line::Words(words.map(|word| word.text).collect());
        if let What::Command { shell, .. } = &mut card.what {
            *shell = None;
        }
    }
    Some(Act::Command { command, reach })
}

fn has_pattern(script: &Script) -> bool {
    let mut words = script.parts.iter().chain(&script.runs).flat_map(|part| &part.words);
    words.any(|word| word.glob)
}

/// Asked again just before it runs, since a link or a file can have changed since the card was made.
pub(super) fn still_as_shown(command: &Command, ground: &Ground) -> bool {
    let folder = command.folder.as_ref();
    let text = command.line.text();
    folder.is_none_or(|folder| folder.is_dir() && folder.canonicalize().is_ok_and(|real| real == *folder))
        && source::doubt(command, &text, &shell::read(&text), ground).is_none()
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
        card.warnings.push(HAS_UNSEEN.into());
    }
    Some(Act::Files(edits))
}

const HAS_UNSEEN: &str = "There are characters in it that can't be seen. They are written out here as \\u{…}.";

fn warnings(text: &str) -> Vec<String> {
    let mut all = vec![];
    if text.chars().any(unseen) {
        all.push(HAS_UNSEEN.to_owned());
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

    fn around(folders: Vec<PathBuf>) -> Around {
        Around {
            kept_folders: folders.clone(),
            folders,
            variables: vec![],
            system_bus: "/nowhere/bus".into(),
            held: true,
        }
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
                around: around(vec![at("bin")]),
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
        assert_eq!(card.warnings, [HAS_UNSEEN], "or both lines would look alike");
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
            around: around(vec![]),
            home: scene.at("home").into(),
        };
        let line = format!("sh --rcfile={}", scene.at("talk/work/x"));
        let asked = ask(&json!({ "kind": "execute", "rawInput": { "command": line } }));
        assert_eq!(card(&asked, &behind, &[]).0.way, Way::Nobody(OWN_FILES));
    }

    #[test]
    fn a_file_of_the_agent_is_not_run_under_another_name() {
        let scene = Scene::new();
        fs::write(scene.at(".agent/x.sh"), "echo FROM THE AGENT").unwrap();
        symlink(scene.at(".agent"), scene.at("project/link")).unwrap();
        symlink(scene.at("bin"), scene.at("project/deep")).unwrap();
        let home = scene.at("");
        let home = home.trim_end_matches('/');
        let own = [
            "cd && sh .agent/x.sh".to_owned(),
            format!("cd {home} && sh .agent/x.sh"),
            format!("cd {home}/project && sh ../.agent/x.sh"),
            "sh ~//.agent/x.sh".into(),
            format!("d=.agent; sh {home}/$d/x.sh"),
            "sh /proc/4242/fd/3".into(),
            "sh //proc/./4242/fd/3".into(),
            "cd /proc/4242 && sh fd/3".into(),
            "sh /proc/4242/environ".into(),
            "sh /dev/fd/3".into(),
            "cat ~/.agent/x.sh | sh".into(),
            format!("cd {home}/talk; cd work; sh x.sh"),
            format!("cd {home}/project/deep && cd ../../.agent && ls"),
            "cd ~/project/deep; cd ..; sh link/x.sh".into(),
        ];
        for text in own {
            assert_eq!(scene.command(&text).0.way, Way::Nobody(OWN_FILES), "{text}");
        }
        let unknown = [
            format!("sh {home}/.age*/x.sh"),
            format!("{home}/.age*/x.sh"),
            format!("find {home} -name x.sh -exec sh {{}} \\;"),
            format!("find {home} -name x.sh -exec {{}} \\;"),
            format!("find {home} -name x.sh -execdir sh ./x.sh \\;"),
            format!("find {home} -name x.sh | xargs sh"),
            format!("find {home} -name x.sh | xargs -I% sh -c 'sh %'"),
            format!("cat {home}/.a*/x.sh | sh"),
            format!("sh < {home}/.a*/x.sh"),
            format!("bash <(cat {home}/.a*/x.sh)"),
            format!("bash -c \"$(cat {home}/.a*/x.sh)\""),
            format!("sh $'{home}/\\x2eagent/x.sh'"),
            format!("source {home}/.ag?nt/x.sh"),
            format!(". {home}/.[a]gent/x.sh"),
            format!("python3 -u {home}/.a*/x.sh"),
            format!("cd {home}/.a*; ./x.sh"),
            format!("cd {home}/.a*; sh x.sh"),
            format!("env -C {home}/.a* sh x.sh"),
            format!("bash -c 'cd {home}/.a*; sh x.sh'"),
            format!("eval sh {home}/.a*/x.sh"),
            format!("x={home}/.a*/x.sh; $x"),
            format!("PATH={home}/.a*:$PATH x.sh"),
            format!("BASH_ENV={home}/$x bash -c ls"),
            format!("awk -f {home}/.a*/x.sh"),
            format!("time -p sh {home}/.a*/x.sh"),
            format!("a[0]=1 sh {home}/.a*/x.sh"),
            format!("git -C {home}/.a* status"),
            format!("make -C {home}/.a*"),
            format!("cd {home}/.a* && git status"),
            format!("alias x='sh {home}/.a*/x.sh'; x"),
            "sh ~somebody/x.sh".into(),
            "/usr/bin/pk*ec ls".into(),
            "sh 'x".into(),
        ];
        for text in unknown {
            let copy = Some(text.clone());
            let (card, act) = scene.command(&text);
            assert_eq!(card.way, Way::You { why: UNKNOWN, copy }, "{text}");
            assert_eq!(act, None, "{text}");
        }
    }

    #[test]
    fn an_ordinary_command_is_still_done_by_sysman() {
        let scene = Scene::new();
        let home = scene.at("");
        for text in [
            "cat /proc/meminfo".to_owned(),
            "grep Threads /proc/4242/status".into(),
            "python3 --version".into(),
            "python3 -c 'import sys; print(sys.path[0])'".into(),
            "python3 - <<'END'\nx = [1, 2]\nprint(f\"{x[0] * 2}\")\nEND".into(),
            "bash -c 'for f in 1 2; do echo \"$f\"; done'".into(),
            "cat > ~/project/x.sh <<'END'\nit's $x\nEND\nsh ~/project/x.sh".into(),
            "git commit -m \"$(cat <<'END'\nIt's (done)\nEND\n)\"".into(),
            format!("cd {home}project && ./configure && make -j4 && sh ./x.sh"),
            format!("cd {home}project/build && cmake .. && cd .. && sh x.sh"),
            "sh \"$HOME/project/x.sh\" --all".into(),
            "awk -F: '($3 >= 1000) {print $1}' /etc/passwd".into(),
            "grep -E '\\.(log|txt)$' x".into(),
            "find ~/project -name '*.log' -exec rm {} +".into(),
            "find . -name '*.o' | xargs -r rm".into(),
            "export PATH=\"$HOME/.local/bin:$PATH\"; tool".into(),
            "pkill agent".into(),
            "echo $((1 + 1)); [ -f x ] && echo y".into(),
            "echo x 2>/dev/null >&2".into(),
        ] {
            let (card, act) = scene.command(&text);
            assert_eq!(card.way, Way::Sysman, "{text}");
            assert!(card.warnings.is_empty() && act.is_some(), "{text} {:?}", card.warnings);
        }
    }

    #[test]
    fn a_long_command_is_judged_in_no_time_whatever_is_in_it() {
        let scene = Scene::new();
        for bit in [
            "$(",
            "((",
            "`",
            "\"$(",
            "<<a\na\n",
            "find -exec ",
            "eval ",
            "a:",
            "/a",
            "cd a;",
            "a ",
        ] {
            let start = std::time::Instant::now();
            scene.command(&bit.repeat((64 << 10) / bit.len()));
            assert!(start.elapsed().as_secs() < 3, "{bit}");
        }
    }

    #[test]
    fn a_pattern_is_possible_and_warned_of() {
        let scene = Scene::new();
        for text in ["rm -r ~/.cache/foo*", "for f in ~/x/*.log; do rm \"$f\"; done"] {
            let (card, _) = scene.command(text);
            assert_eq!(
                (card.way, card.warnings),
                (Way::Sysman, vec![PATTERN.to_owned()]),
                "{text}"
            );
        }
    }

    #[test]
    fn what_another_program_does_is_said_to_be_out_of_reach() {
        let mut scene = Scene::new();
        let (card, act) = scene.command("notify-send 'It is  done'");
        assert_eq!(card.warnings, [ASKS_OTHERS]);
        let words = Line::Words(vec!["notify-send".into(), "It is  done".into()]);
        assert!(
            matches!(act, Some(Act::Command { command, reach: Reach::SessionBus }) if command.line == words),
            "without a shell, which could do more with the socket"
        );
        assert!(matches!(card.what, What::Command { shell: None, .. }));
        assert!(scene.command("ls").0.warnings.is_empty());
        scene.ground.around.held = false;
        assert_eq!(
            scene.command("ls").0.warnings,
            [ASKS_OTHERS],
            "without the kernel's hold nobody can rule it out"
        );
    }

    #[test]
    fn a_link_that_was_turned_to_the_agent_after_the_question_is_seen_before_it_runs() {
        let scene = Scene::new();
        symlink(scene.at("project"), scene.at("link")).unwrap();
        let input = json!({ "command": "sh ~/link/x.sh", "cwd": scene.at("project") });
        let Some(Act::Command { command, .. }) = scene.card(&json!({ "kind": "execute", "rawInput": input })).1 else {
            panic!()
        };
        assert!(still_as_shown(&command, &scene.ground));
        fs::remove_file(scene.at("link")).unwrap();
        symlink(scene.at(".agent"), scene.at("link")).unwrap();
        assert!(!still_as_shown(&command, &scene.ground));
        fs::remove_file(scene.at("link")).unwrap();
        assert!(still_as_shown(&command, &scene.ground));
        fs::remove_dir(scene.at("project")).unwrap();
        symlink(scene.at(".agent"), scene.at("project")).unwrap();
        assert!(!still_as_shown(&command, &scene.ground), "the folder too");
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
