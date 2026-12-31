use std::path::PathBuf;

use serde_json::Value;

use crate::data::agent::step::quoted;
use crate::data::agent::{Change, Given};

const COMMAND_BYTES: usize = 64 * 1024;
const FILES: usize = 20;

pub(super) const UNCLEAR: &str = "The request does not say exactly what would be done.";
pub(super) const TOO_LONG: &str = "It is too long to check.";
const TOO_MANY: &str = "It changes too many files at once to check them.";
const TWO_WAYS: &str = "The request says two different things about what would be done.";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Line {
    Shell(String),
    Words(Vec<String>),
}

impl Line {
    /// Read by a shell, it does the same.
    pub fn text(&self) -> String {
        match self {
            Self::Shell(text) => text.clone(),
            Self::Words(words) => words.iter().map(|w| quoted(w)).collect::<Vec<_>>().join(" "),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Command {
    pub line: Line,
    pub folder: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Wanted {
    pub file: String,
    pub before: Option<String>,
    pub after: String,
    /// `before` is a part of the file and not all of it.
    pub part: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Wish {
    Command(Command),
    /// All that are said about it. Those about one file must come to the same.
    Files(Vec<Wanted>),
    /// Neither a command nor a change to a file.
    Other,
}

#[derive(Default)]
struct Parts {
    commands: Vec<Value>,
    folders: Vec<String>,
    files: Vec<String>,
    before: Vec<String>,
    after: Vec<String>,
    unknown: bool,
}

impl Parts {
    fn of(input: Option<&str>) -> Result<Self, &'static str> {
        let mut parts = Self::default();
        let Some(input) = input else {
            return Ok(parts);
        };
        let Ok(Value::Object(input)) = serde_json::from_str(input) else {
            parts.unknown = true;
            return Ok(parts);
        };
        for (name, value) in input {
            let text = value.as_str().map(str::to_owned);
            let list = match name.as_str() {
                "command" | "cmd" => {
                    parts.commands.push(value);
                    continue;
                }
                "description" if text.is_some() => continue,
                "timeout" | "timeout_ms" | "timeout_secs" if value.is_number() || value.is_null() => continue,
                "run_in_background" | "replace_all" | "replaceAll" if value == false || value.is_null() => continue,
                "cwd" | "workdir" => &mut parts.folders,
                "file_path" | "filePath" | "path" => &mut parts.files,
                "old_string" | "oldString" | "old_text" | "oldText" => &mut parts.before,
                "new_string" | "newString" | "new_text" | "newText" | "content" => &mut parts.after,
                _ => {
                    parts.unknown = true;
                    continue;
                }
            };
            match text {
                Some(text) => list.push(text),
                None => parts.unknown = true,
            }
        }
        Ok(parts)
    }
}

/// From what the agent gave and never from the text on the screen, which is escaped or may be a mere title.
pub(super) fn read(given: &Given) -> Result<Wish, &'static str> {
    let parts = Parts::of(given.input.as_deref())?;
    if !parts.commands.is_empty() {
        let edits = [&parts.files, &parts.before, &parts.after]
            .iter()
            .any(|p| !p.is_empty());
        if edits || !given.changes.is_empty() || parts.commands.len() > 1 {
            return Err(TWO_WAYS);
        }
        if parts.unknown || parts.folders.len() > 1 {
            return Err(UNCLEAR);
        }
        let line = line(&parts.commands[0]).ok_or(UNCLEAR)?;
        if line.text().len() > COMMAND_BYTES {
            return Err(TOO_LONG);
        }
        let folder = parts.folders.into_iter().next().map(PathBuf::from);
        if folder.as_ref().is_some_and(|f| !f.is_absolute()) {
            return Err(UNCLEAR);
        }
        return Ok(Wish::Command(Command { line, folder }));
    }
    if parts.after.is_empty() && parts.before.is_empty() && given.changes.is_empty() {
        return Ok(Wish::Other);
    }
    if parts.unknown || !parts.folders.is_empty() {
        return Err(UNCLEAR);
    }
    let mut wanted = vec![];
    if parts.after.is_empty() && parts.before.is_empty() {
        if parts
            .files
            .iter()
            .any(|file| given.changes.iter().any(|c| c.file != *file))
        {
            return Err(TWO_WAYS);
        }
    } else {
        let ([file], [after], [] | [_]) = (&parts.files[..], &parts.after[..], &parts.before[..]) else {
            return Err(UNCLEAR);
        };
        let edit = Wanted {
            file: file.clone(),
            before: parts.before.first().cloned(),
            after: after.clone(),
            part: parts.before.first().is_some_and(|b| !b.is_empty()),
        };
        if given.changes.iter().any(|c| c.file != edit.file) {
            return Err(TWO_WAYS);
        }
        wanted.push(edit);
    }
    for change in &given.changes {
        if !wanted.iter().any(|w| says_the_same(w, change)) {
            wanted.push(Wanted {
                file: change.file.clone(),
                before: change.before.clone(),
                after: change.after.clone(),
                part: false,
            });
        }
    }
    if wanted.len() > FILES {
        return Err(TOO_MANY);
    }
    if wanted.iter().any(|w| w.file.contains('\0') || !w.file.starts_with('/')) {
        return Err(UNCLEAR);
    }
    Ok(Wish::Files(wanted))
}

fn says_the_same(wanted: &Wanted, change: &Change) -> bool {
    wanted.file == change.file && wanted.before == change.before && wanted.after == change.after
}

fn line(given: &Value) -> Option<Line> {
    let line = match given {
        Value::String(text) if !text.trim().is_empty() => Line::Shell(text.clone()),
        Value::Array(words) => {
            let words: Vec<_> = words
                .iter()
                .map(|w| w.as_str().map(str::to_owned))
                .collect::<Option<_>>()?;
            words.first().filter(|program| !program.is_empty())?;
            Line::Words(words)
        }
        _ => return None,
    };
    (!line.text().contains('\0')).then_some(line)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn given(input: &Value) -> Result<Wish, &'static str> {
        read(&Given {
            input: Some(input.to_string()),
            changes: vec![],
        })
    }

    fn change(file: &str, before: Option<&str>, after: &str) -> Change {
        Change {
            file: file.into(),
            before: before.map(str::to_owned),
            after: after.into(),
        }
    }

    #[test]
    fn a_command_is_taken_from_the_arguments_byte_for_byte() {
        let raw = "printf '\u{202e}\u{a0}' \\u{202e}\n";
        let wish = given(&json!({ "command": raw, "description": "Say", "timeout": 5, "cwd": "/home" }));
        let command = Command {
            line: Line::Shell(raw.into()),
            folder: Some("/home".into()),
        };
        assert_eq!(wish, Ok(Wish::Command(command)));
        let words = given(&json!({ "command": ["ls", "a b", "$HOME"] }));
        let Ok(Wish::Command(command)) = words else {
            panic!("{words:?}")
        };
        assert_eq!(
            command.line,
            Line::Words(vec!["ls".into(), "a b".into(), "$HOME".into()])
        );
        assert_eq!(command.line.text(), "ls 'a b' '$HOME'");
    }

    #[test]
    fn a_request_that_does_not_say_exactly_what_would_run_is_not_guessed_at() {
        for input in [
            json!({ "command": "ls", "cmd": "rm -rf ~" }),
            json!({ "command": "ls", "stdin": "rm -rf ~" }),
            json!({ "command": "ls", "env": { "PATH": "/tmp" } }),
            json!({ "command": "ls", "run_in_background": true }),
            json!({ "command": "ls", "cwd": "here" }),
            json!({ "command": "ls", "cwd": 5 }),
            json!({ "command": "ls", "file_path": "/a" }),
            json!({ "command": ["ls", 5] }),
            json!({ "command": [] }),
            json!({ "command": " \n" }),
            json!({ "command": "ls\0rm" }),
            json!({ "command": "x".repeat(COMMAND_BYTES + 1) }),
            json!({ "file_path": "/a", "old_string": "x" }),
            json!({ "file_path": "/a", "path": "/b", "content": "x" }),
            json!({ "file_path": "/a", "old_string": "x", "new_string": "y", "replace_all": true }),
            json!({ "file_path": "/a", "content": "x", "mode": "777" }),
            json!({ "file_path": "a", "content": "x" }),
        ] {
            assert!(given(&input).is_err(), "{input}");
        }
        assert_eq!(read(&Given::default()), Ok(Wish::Other), "a title is no command");
        assert_eq!(given(&json!({ "path": "/a", "pattern": "x" })), Ok(Wish::Other));
    }

    #[test]
    fn a_change_beside_other_arguments_must_be_about_the_same_file() {
        let both = |file: &str| {
            read(&Given {
                input: Some(json!({ "file_path": file, "old_string": "1", "new_string": "2" }).to_string()),
                changes: vec![change("/a", Some("1"), "2")],
            })
        };
        let Ok(Wish::Files(wanted)) = both("/a") else { panic!() };
        assert_eq!(wanted.len(), 1);
        assert!(wanted[0].part, "the arguments say that it is a part of the file");
        assert_eq!(both("/b"), Err(TWO_WAYS));
        let with = |input: Value| {
            read(&Given {
                input: Some(input.to_string()),
                changes: vec![change("/a", None, "2")],
            })
        };
        assert_eq!(with(json!({ "command": "rm" })), Err(TWO_WAYS));
        assert_eq!(with(json!({ "then": "rm" })), Err(UNCLEAR));
        assert_eq!(with(json!({ "path": "/b" })), Err(TWO_WAYS));
        assert!(matches!(with(json!({ "path": "/a" })), Ok(Wish::Files(_))));
    }
}
