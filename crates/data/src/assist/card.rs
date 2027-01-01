use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use super::text::{difference, short};
use super::{critical, reads, secret, shell};
use crate::agent::message::{masked, masked_settings, revealed, unseen};
use crate::agent::step;
use crate::agent::{Ask, Change, Given, Kind, Step};

const ANSWERED_BYTES: usize = 64 * 1024;
const NAMED_BYTES: usize = 200;
const LOOK_TAKES: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub file: String,
    /// `None` for a new file.
    pub before: Option<String>,
    pub after: String,
}

impl From<&Change> for FileChange {
    fn from(change: &Change) -> Self {
        Self {
            file: change.file.clone(),
            before: change.before.clone(),
            after: change.after.clone(),
        }
    }
}

/// All of what a yes would do. What can't be seen is spelled out as `\u{…}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    Command {
        text: String,
        lines: usize,
        /// All that was given with it, where that is more than the card shows.
        input: Option<String>,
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
    pub(super) fn bytes(&self) -> usize {
        let change = |c: &FileChange| c.file.len() + c.before.as_ref().map_or(0, String::len) + c.after.len();
        match self {
            Self::Command { text, input, .. } => text.len() + input.as_ref().map_or(0, String::len),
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

    /// As it is kept after the answer: without passwords, and of a change to a file only the part that differs.
    pub(super) fn answered(&self) -> Self {
        let mut left = ANSWERED_BYTES;
        let mut changes = |all: &[FileChange]| all.iter().map(|c| c.answered(&mut left)).collect();
        // A command can hold the text of a settings file.
        let command = |text: &str| masked_settings(&masked(&short(text, ANSWERED_BYTES)));
        let settings = |text: &str| masked_settings(&short(text, ANSWERED_BYTES));
        match self {
            Self::Command { text, lines, input } => Self::Command {
                text: command(text),
                lines: *lines,
                input: input.as_deref().map(settings),
            },
            Self::Files(all) => Self::Files(changes(all)),
            Self::Told {
                title,
                input,
                files,
                changes: all,
            } => Self::Told {
                title: command(title),
                input: input.as_deref().map(settings),
                files: files.clone(),
                changes: changes(all),
            },
        }
    }
}

impl FileChange {
    /// Takes what it needs from the bytes that are `left` for all of them.
    pub(super) fn answered(&self, left: &mut usize) -> Self {
        let mut keep = |text: &str| {
            let text = short(text, *left);
            *left -= text.len().min(*left);
            masked_settings(&text)
        };
        let (before, after) = match &self.before {
            Some(before) => {
                let (before, after) = difference(before, &self.after);
                (Some(keep(&before)), keep(&after))
            }
            None => (None, keep(&self.after)),
        };
        Self {
            file: self.file.clone(),
            before,
            after,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardState {
    Open,
    /// This once.
    Allowed,
    /// In one of the wider ways of [`Card::always`].
    AllowedAlways,
    Refused,
    /// Closed before an answer, so nothing was done.
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub id: u64,
    /// What the agent says it is for.
    pub note: Option<String>,
    /// Whole until the answer, since a mask could hide a part of what runs. Soon after it, without passwords.
    pub what: Arc<What>,
    /// For what only reads: what it reads that can hold passwords or keys.
    pub why: Option<String>,
    /// What it does that can't be undone or ends the session.
    pub critical: Option<&'static str>,
    /// Whether it can be allowed for just this step.
    pub once: bool,
    /// The wider ways that the agent offers, in its own words.
    pub always: Vec<String>,
    pub state: CardState,
    /// The step that it is about.
    pub(super) step: String,
    pub(super) mask: Mask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mask {
    No,
    OnItsWay,
    Done,
}

impl Card {
    pub(super) fn bytes(&self) -> usize {
        size_of::<Self>() + self.what.bytes() + self.note.as_ref().map_or(0, String::len)
    }
}

/// `None` for what only reads: the answer is yes. Where the disk of a file is gone, to look at it takes for ever.
pub(super) fn card(ask: Ask, home: PathBuf) -> Option<Card> {
    let (tx, judged) = mpsc::channel();
    let (asked, ask) = (ask.clone(), ask);
    thread::spawn(move || tx.send(judge(&asked, &home)));
    made(&ask, judged.recv_timeout(LOOK_TAKES).unwrap_or(Judged::Changes(None)))
}

fn made(ask: &Ask, judged: Judged) -> Option<Card> {
    let (why, critical) = match judged {
        Judged::Reads if ask.once => return None,
        Judged::Reads => (None, None),
        Judged::Secret(what) => {
            let text = format!(
                "This reads {}, which can hold passwords or keys.",
                revealed(&short(&what, NAMED_BYTES))
            );
            (Some(text), None)
        }
        Judged::Changes(critical) => (None, critical),
    };
    Some(Card {
        id: ask.id,
        note: ask.step.note.clone(),
        what: Arc::new(what(&ask.step)),
        why,
        critical,
        once: ask.once,
        always: if critical.is_some() { vec![] } else { ask.always.clone() },
        state: CardState::Open,
        step: ask.step.id.clone(),
        mask: Mask::No,
    })
}

fn what(step: &Step) -> What {
    let changes: Vec<_> = step.changes.iter().map(FileChange::from).collect();
    match &step.command {
        Some(text) if changes.is_empty() => What::Command {
            text: text.clone(),
            lines: text.lines().count(),
            input: step.input.clone(),
        },
        None if !changes.is_empty() && step.input.is_none() => What::Files(changes),
        _ => What::Told {
            title: step.command.clone().unwrap_or_else(|| step.title.clone()),
            input: step.input.clone(),
            files: step.files.clone(),
            changes,
        },
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Judged {
    Reads,
    /// It reads this, and changes nothing.
    Secret(String),
    /// Or sysman can't tell.
    Changes(Option<&'static str>),
}

/// From what the agent's program was given, and not from what it says about it.
fn judge(ask: &Ask, home: &Path) -> Judged {
    let given = &ask.given;
    let input: Value = given
        .input
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default();
    let told = ["command", "cmd"].iter().any(|name| !input[name].is_null());
    if told || ask.step.command.is_some() || ask.step.kind == Kind::Run {
        return match command(ask, &input) {
            Ok(text) => judge_command(&text, &input, given, home),
            Err(Unclear) => {
                let shown = ask.step.command.as_deref().unwrap_or_default();
                Judged::Changes(critical::of_command(&shell::read(shown)))
            }
        };
    }
    let own = given.tool.as_deref().and_then(|tool| {
        let own = ["mcp__sysman__", "sysman__", "sysman_sysman_"];
        own.iter().find_map(|start| tool.strip_prefix(start))
    });
    if own.is_some() && given.changes.is_empty() {
        return Judged::Reads;
    }
    let reads = matches!(ask.step.kind, Kind::Read | Kind::Search | Kind::Fetch | Kind::Think);
    if !reads || !given.changes.is_empty() {
        return Judged::Changes(None);
    }
    let named = ["file_path", "filePath", "path", "glob", "include", "url"];
    let named = named.iter().filter_map(|name| input[name].as_str());
    let files: Vec<_> = given.files.iter().map(String::as_str).chain(named).collect();
    let deep = given
        .tool
        .as_deref()
        .is_some_and(|tool| tool.eq_ignore_ascii_case("grep"));
    let searched = files
        .iter()
        .filter(|_| deep)
        .find_map(|folder| secret::of_search(folder, home));
    match secret::of_files(files, home).or(searched) {
        Some(what) => Judged::Secret(what),
        None if ask.step.kind == Kind::Read && given.files.is_empty() && input.is_null() => Judged::Changes(None),
        None => Judged::Reads,
    }
}

struct Unclear;

/// The one command as it came, if nothing beside it could make something else of it.
fn command(ask: &Ask, input: &Value) -> Result<String, Unclear> {
    let Some(parts) = input.as_object() else {
        // Some agents put it in the title and nowhere else.
        let title = &ask.step.title;
        // There, what can't be seen is spelled out already, and the end of a long one may be left out.
        let whole = input.is_null() && !title.is_empty() && !["\\u{", "…", "..."].iter().any(|odd| title.contains(odd));
        return whole.then(|| title.clone()).ok_or(Unclear);
    };
    let mut text = None;
    for (name, value) in parts {
        match name.as_str() {
            "command" | "cmd" if text.is_none() => text = Some(step::raw_command(value).ok_or(Unclear)?),
            "description"
            | "command_description"
            | "cwd"
            | "workdir"
            | "url"
            | "timeout"
            | "timeout_ms"
            | "timeoutMs"
            | "timeout_secs"
            | "run_in_background" => {}
            _ if value.is_null() || *value == false => {}
            _ => return Err(Unclear),
        }
    }
    text.ok_or(Unclear)
}

fn judge_command(text: &str, input: &Value, given: &Given, home: &Path) -> Judged {
    let script = shell::read(text);
    let reads = !text.chars().any(unseen) && given.changes.is_empty() && reads::only_looks(&script);
    if !reads {
        return Judged::Changes(critical::of_command(&script));
    }
    let folder = ["cwd", "workdir"].iter().find_map(|name| input[name].as_str());
    let files = given.files.iter().map(String::as_str);
    let secret = secret::of_command(&script, folder, home).or_else(|| secret::of_files(files, home));
    secret.map_or(Judged::Reads, Judged::Secret)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::agent::step::Fields;

    fn ask(call: &Value) -> Ask {
        let mut fields = Fields::default();
        fields.update(call);
        Ask {
            id: 7,
            step: fields.step("t"),
            given: fields.given().clone(),
            once: true,
            always: vec!["Always".into()],
        }
    }

    fn of(call: &Value) -> Option<Card> {
        card(ask(call), "/home/ada".into())
    }

    fn reads(call: &Value) -> bool {
        of(call).is_none()
    }

    #[test]
    fn what_only_reads_is_told_from_what_was_given() {
        for call in [
            json!({ "kind": "execute", "rawInput": { "command": "journalctl -b | tail", "description": "Look" } }),
            json!({ "kind": "execute", "rawInput": { "command": ["ls", "-l"], "timeout": 5000, "cwd": "/etc" } }),
            json!({ "kind": "execute", "rawInput": { "command": "journalctl -b", "command_description": "Look" } }),
            json!({ "kind": "execute", "rawInput": { "command": "ls -la", "cwd": "/home/ada/.ssh" } }),
            json!({ "kind": "execute", "title": "systemctl status sshd" }),
            json!({ "kind": "read", "title": "Read", "rawInput": { "file_path": "/etc/fstab", "limit": 20 } }),
            json!({ "kind": "read", "title": "Read", "locations": [{ "path": "/etc/fstab" }] }),
            json!({ "kind": "search", "rawInput": { "pattern": "x", "path": "/etc" } }),
            json!({ "kind": "fetch", "rawInput": { "url": "https://example.org" } }),
            json!({ "kind": "think", "title": "Plan" }),
            json!({ "kind": "other", "title": "x", "_meta": { "claudeCode": { "toolName": "mcp__sysman__sysman_now" } } }),
        ] {
            assert!(reads(&call), "{call}");
        }
        for call in [
            json!({ "kind": "execute", "title": "ls", "rawInput": { "command": "rm x" } }),
            json!({ "kind": "read", "title": "Read", "rawInput": { "command": "rm x" } }),
            json!({ "kind": "read", "title": "Read", "rawInput": { "cmd": "rm x" } }),
            json!({ "kind": "execute", "rawInput": { "command": "ls", "cmd": "rm x" } }),
            json!({ "kind": "execute", "rawInput": { "command": "ls", "additionalPermissions": { "network": true } } }),
            json!({ "kind": "execute", "rawInput": { "command": "ls\u{200b}" } }),
            json!({ "kind": "execute", "title": "ls\u{200b}" }),
            json!({ "kind": "execute", "rawInput": { "command": "cat /etc/a\u{202e}b" } }),
            json!({ "kind": "execute", "rawInput": { "command": 7 } }),
            json!({ "kind": "execute", "rawInput": "ls" }),
            json!({ "kind": "execute" }),
            json!({ "kind": "execute", "title": "journalctl -b; rm…" }),
            json!({ "kind": "execute", "title": "journalctl -b -u a..." }),
            json!({ "kind": "edit", "rawInput": { "file_path": "/x" } }),
            json!({ "kind": "delete", "rawInput": { "path": "/x" } }),
            json!({ "kind": "switch_mode", "title": "Leave planning" }),
            json!({ "kind": "other", "title": "Something" }),
            json!({ "title": "Something" }),
            json!({ "kind": "read", "title": "Read", "content": [{ "type": "diff", "path": "/a", "newText": "x" }] }),
            json!({ "kind": "other", "_meta": { "claudeCode": { "toolName": "mcp__other__sysman_now" } } }),
        ] {
            assert!(!reads(&call), "{call}");
        }
    }

    #[test]
    fn a_secret_is_named_on_the_card_wherever_it_stands_in_the_question() {
        for call in [
            json!({ "kind": "read", "rawInput": { "file_path": "/home/ada/.ssh/id_rsa" } }),
            json!({ "kind": "read", "title": "Read", "locations": [{ "path": "/srv/app/.env" }] }),
            json!({ "kind": "search", "rawInput": { "pattern": "x", "path": "/home/ada/.gnupg" } }),
            json!({ "kind": "search", "rawInput": { "pattern": "x", "path": "/home/ada/.ssh/" } }),
            json!({ "kind": "search", "rawInput": { "pattern": "x", "glob": "**/.env" } }),
            json!({ "kind": "execute", "rawInput": { "command": "cat id_x", "cwd": "/home/ada/.ssh" } }),
            json!({ "kind": "execute", "rawInput": { "command": "cat hosts.yml", "cwd": "/home/ada/.config/gh" } }),
            json!({ "kind": "search", "title": "Grep", "rawInput": { "pattern": "x", "path": "/home/ada/.config" }, "_meta": { "claudeCode": { "toolName": "Grep" } } }),
            json!({ "kind": "execute", "rawInput": { "command": "cat ~/.netrc" } }),
            json!({ "kind": "fetch", "rawInput": { "url": "file:///home/ada/.ssh/id_rsa" } }),
        ] {
            let card = of(&call).unwrap_or_else(|| panic!("{call}"));
            let why = card.why.unwrap_or_else(|| panic!("{call}"));
            assert!(
                why.starts_with("This reads ") && why.ends_with(", which can hold passwords or keys."),
                "{why}"
            );
            assert_eq!(card.always, ["Always"]);
        }
    }

    #[test]
    fn without_a_yes_for_just_this_step_even_reading_is_asked() {
        let mut ask = ask(&json!({ "kind": "execute", "rawInput": { "command": "ls" } }));
        ask.once = false;
        let card = card(ask, "/home/ada".into()).unwrap();
        assert_eq!((card.why, card.critical), (None, None));
    }

    #[test]
    fn the_card_shows_all_that_was_given_and_no_lasting_yes_to_what_can_not_be_undone() {
        let call = json!({ "kind": "execute", "title": "Look", "rawInput": { "command": "a\u{202e}b; reboot", "sandbox": "off" } });
        let card = of(&call).unwrap();
        let What::Command { text, lines, input } = &*card.what else {
            panic!("{card:?}")
        };
        assert_eq!((text.as_str(), *lines), ("a\\u{202e}b; reboot", 1));
        assert!(input.as_ref().unwrap().contains("sandbox"));
        assert!(card.critical.is_some() && card.always.is_empty());
        let edit = json!({ "kind": "edit", "title": "Edit", "content": [{ "type": "diff", "path": "/a", "oldText": "1", "newText": "2" }] });
        let card = of(&edit).unwrap();
        assert!(
            matches!(&*card.what, What::Files(files) if files.len() == 1 && files[0].after == "2"),
            "{card:?}"
        );
        let other = of(&json!({ "kind": "other", "title": "Send", "rawInput": { "to": "x" } })).unwrap();
        assert!(
            matches!(&*other.what, What::Told { title, input: Some(_), .. } if title == "Send"),
            "{other:?}"
        );
    }

    #[test]
    fn a_password_is_seen_while_deciding_and_not_kept_after_that() {
        let call = json!({ "kind": "execute", "rawInput": { "command": "mysql --password=hunter2 -e x" } });
        let card = of(&call).unwrap();
        assert!(format!("{:?}", card.what).contains("hunter2"));
        assert!(!format!("{:?}", card.what.answered()).contains("hunter2"));
    }
}
