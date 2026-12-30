use serde_json::{Map, Value};

use super::message::{plain, revealed};

const OUTPUT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Read,
    Search,
    Fetch,
    Run,
    Edit,
    Delete,
    Move,
    Think,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Waiting,
    Running,
    Done,
    Failed,
}

/// A change to a file as the agent describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub file: String,
    /// `None` for a new file.
    pub before: Option<String>,
    pub after: String,
}

/// Something the agent does or asks to do. All of it is the agent's own account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub id: String,
    /// In full. Some agents put the command here and nowhere else.
    pub title: String,
    pub kind: Kind,
    pub state: State,
    /// In full, however long.
    pub command: Option<String>,
    /// In full, however long.
    pub changes: Vec<Change>,
    pub files: Vec<String>,
    /// What the tool was given, when the command or the changes are not all of it.
    pub input: Option<String>,
    /// Cut at the front when it is long.
    pub output: String,
}

impl Step {
    pub(super) fn bytes(&self) -> usize {
        let changes = self.changes.iter().map(|c| {
            let before = c.before.as_ref().map_or(0, String::len);
            c.file.len() + before + c.after.len()
        });
        let whole = [&self.id, &self.title, &self.output].map(String::len);
        let maybe = [&self.command, &self.input].map(|text| text.as_ref().map_or(0, String::len));
        whole
            .into_iter()
            .chain(maybe)
            .chain(changes)
            .chain(self.files.iter().map(String::len))
            .sum()
    }
}

/// The fields of a tool call as they stand after all its updates.
#[derive(Default)]
pub(super) struct Fields(Map<String, Value>);

impl Fields {
    pub fn update(&mut self, update: &Value) {
        for name in [
            "title",
            "kind",
            "status",
            "content",
            "locations",
            "rawInput",
            "rawOutput",
        ] {
            if let Some(value) = update.get(name).filter(|v| !v.is_null()) {
                self.0.insert(name.to_owned(), value.clone());
            }
        }
    }

    fn text(&self, name: &str) -> &str {
        self.0.get(name).and_then(Value::as_str).unwrap_or_default()
    }

    fn list(&self, name: &str) -> &[Value] {
        self.0.get(name).and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }

    pub fn changes_mode(&self) -> bool {
        self.text("kind") == "switch_mode"
    }

    pub fn finished(&self) -> bool {
        matches!(self.text("status"), "completed" | "failed")
    }

    pub fn step(&self, id: &str) -> Step {
        let input = self.0.get("rawInput");
        let command = input.and_then(command);
        let changes: Vec<Change> = self.list("content").iter().filter_map(change).collect();
        let told = !changes.is_empty()
            || command.is_some()
                && input.and_then(Value::as_object).is_some_and(|given| {
                    let shown = ["command", "cmd", "description"];
                    given.keys().all(|name| shown.contains(&name.as_str()))
                });
        let mut output: String = self
            .list("content")
            .iter()
            .filter_map(text)
            .collect::<Vec<_>>()
            .join("\n");
        if output.is_empty() {
            output = self.0.get("rawOutput").and_then(printed).unwrap_or_default().to_owned();
        }
        Step {
            id: id.to_owned(),
            title: revealed(self.text("title")),
            kind: match self.text("kind") {
                "read" => Kind::Read,
                "search" => Kind::Search,
                "fetch" => Kind::Fetch,
                "execute" => Kind::Run,
                "edit" => Kind::Edit,
                "delete" => Kind::Delete,
                "move" => Kind::Move,
                "think" => Kind::Think,
                _ => Kind::Other,
            },
            state: match self.text("status") {
                "in_progress" => State::Running,
                "completed" => State::Done,
                "failed" => State::Failed,
                _ => State::Waiting,
            },
            command,
            changes,
            files: self
                .list("locations")
                .iter()
                .filter_map(|l| l.get("path")?.as_str().map(revealed))
                .collect(),
            input: input
                .filter(|v| !told && v.as_object().is_none_or(|o| !o.is_empty()))
                .and_then(|v| serde_json::to_string_pretty(v).ok())
                .map(|text| revealed(&text)),
            output: plain(tail(&output)),
        }
    }
}

fn tail(text: &str) -> &str {
    let mut from = text.len().saturating_sub(OUTPUT_BYTES);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    &text[from..]
}

fn command(input: &Value) -> Option<String> {
    let given = input.get("command").or_else(|| input.get("cmd"))?;
    let text = match given {
        Value::String(text) => text.clone(),
        Value::Array(words) => words
            .iter()
            .map(|w| w.as_str().map(quoted))
            .collect::<Option<Vec<_>>>()?
            .join(" "),
        _ => return None,
    };
    Some(revealed(&text))
}

fn quoted(word: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "-_./=:,@%+".contains(c);
    if !word.is_empty() && word.chars().all(safe) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

fn change(content: &Value) -> Option<Change> {
    (content.get("type")? == "diff").then_some(())?;
    Some(Change {
        file: revealed(content.get("path")?.as_str()?),
        before: content.get("oldText").and_then(Value::as_str).map(revealed),
        after: revealed(content.get("newText")?.as_str()?),
    })
}

fn text(content: &Value) -> Option<&str> {
    content.get("content")?.get("text")?.as_str()
}

fn printed(output: &Value) -> Option<&str> {
    let named = ["formatted_output", "aggregated_output", "output", "stdout"];
    output
        .as_str()
        .or_else(|| named.iter().find_map(|name| output.get(name)?.as_str()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn step(call: &Value) -> Step {
        let mut fields = Fields::default();
        fields.update(call);
        fields.step("a")
    }

    #[test]
    fn a_command_is_shown_whole_and_with_whatever_else_was_given_to_it() {
        let long = format!("echo {}; rm -rf ~", "x".repeat(5000));
        let told = step(&json!({ "title": long, "rawInput": { "command": long, "description": "Say x" } }));
        assert_eq!(
            (told.command.as_ref(), &told.title),
            (Some(&long), &long),
            "its end is what matters"
        );
        assert_eq!(told.input, None);
        let elsewhere = step(&json!({ "rawInput": { "command": "rm -r *", "workdir": "/home/me" } }));
        assert!(
            elsewhere.input.unwrap().contains("/home/me"),
            "where it runs is not left out"
        );
        let words = step(&json!({ "rawInput": { "command": ["rm", "a b", "it's"] } }));
        assert_eq!(words.command.as_deref(), Some(r"rm 'a b' 'it'\''s'"));
    }

    #[test]
    fn a_change_to_a_file_is_shown_before_and_after() {
        let content = json!([{ "type": "diff", "path": "/etc/a\u{202e}b", "oldText": "1", "newText": "2" }]);
        let told = step(&json!({ "kind": "edit", "content": content }));
        let change = Change {
            file: "/etc/a\\u{202e}b".into(),
            before: Some("1".into()),
            after: "2".into(),
        };
        assert_eq!(told.changes, [change]);
    }

    #[test]
    fn long_output_keeps_its_end() {
        let text = format!("{}é the error", "é".repeat(OUTPUT_BYTES));
        let output = step(&json!({ "rawOutput": text })).output;
        assert!(output.len() <= OUTPUT_BYTES && output.ends_with("the error"));
    }
}
