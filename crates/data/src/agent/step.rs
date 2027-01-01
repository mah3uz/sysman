use serde_json::Value;

use super::message::{plain, revealed};

pub(crate) const OUTPUT_BYTES: usize = 64 * 1024;
/// Longer input is shown without line breaks, which could make it many times as long.
const PRETTY_BYTES: usize = 64 * 1024;
/// goose says of none of its tools that it only looks. Those of others have the name of the extension before theirs.
const GOOSE_LOOKS: &[&str] = &["tree", "read_image", "analyze"];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    Read,
    Search,
    Fetch,
    Run,
    Edit,
    Delete,
    Move,
    Think,
    #[default]
    Other,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Waiting,
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub file: String,
    pub before: Option<String>,
    pub after: String,
}

/// What a step was given, as it came. This is what is judged; a [`Step`] is what may be read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Given {
    /// As JSON.
    pub input: Option<String>,
    pub changes: Vec<Change>,
    pub files: Vec<String>,
    /// The name that the agent's program has for the tool.
    pub tool: Option<String>,
}

impl Given {
    fn bytes(&self) -> usize {
        let files = self.files.iter().map(|file| size_of::<String>() + file.len());
        let maybe = [&self.input, &self.tool].map(|text| text.as_ref().map_or(0, String::len));
        let changes = self.changes.iter().map(Change::bytes);
        maybe.into_iter().chain(changes).chain(files).sum()
    }
}

/// Something the agent does or asks to do. All of it is the agent's own account.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Step {
    pub id: String,
    /// In full. Some agents put the command here and nowhere else.
    pub title: String,
    pub kind: Kind,
    pub state: State,
    pub command: Option<String>,
    /// What the agent says the command is for.
    pub note: Option<String>,
    pub changes: Vec<Change>,
    pub files: Vec<String>,
    /// All that the tool was given, unless every part of it is in the fields above.
    pub input: Option<String>,
    /// Cut at the front when it is long.
    pub output: String,
}

impl Change {
    fn bytes(&self) -> usize {
        size_of::<Self>() + self.file.len() + self.before.as_ref().map_or(0, String::len) + self.after.len()
    }

    fn revealed(&self) -> Self {
        Self {
            file: revealed(&self.file),
            before: self.before.as_deref().map(revealed),
            after: revealed(&self.after),
        }
    }
}

impl Step {
    pub(super) fn bytes(&self) -> usize {
        let changes = self.changes.iter().map(Change::bytes);
        let whole = [&self.id, &self.title, &self.output].map(String::len);
        let maybe = [&self.command, &self.note, &self.input].map(|text| text.as_ref().map_or(0, String::len));
        size_of::<Self>()
            + whole
                .into_iter()
                .chain(maybe)
                .chain(changes)
                .chain(self.files.iter().map(|file| size_of::<String>() + file.len()))
                .sum::<usize>()
    }

    /// Whether a yes to one is a yes to the other. How far it is and what it printed do not count.
    pub(super) fn asks_the_same(&self, other: &Self) -> bool {
        let asked = |step: &Self| Self {
            state: State::default(),
            output: String::new(),
            ..step.clone()
        };
        asked(self) == asked(other)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Command,
    Note,
    File,
    Before,
    After,
}

fn part(name: &str) -> Option<Part> {
    Some(match name {
        "command" | "cmd" => Part::Command,
        "description" | "command_description" => Part::Note,
        "file_path" | "filePath" | "path" => Part::File,
        "old_string" | "oldString" | "old_text" | "oldText" => Part::Before,
        "new_string" | "newString" | "new_text" | "newText" | "content" => Part::After,
        _ => return None,
    })
}

/// How long it may take, and what is off: no reason to show all that it was given.
fn is_usual(name: &str, value: &Value) -> bool {
    value.is_null() || *value == false || name.starts_with("timeout") && value.is_number()
}

/// What a step was told to be so far. Only text that is shown is kept, never the whole message.
#[derive(Default)]
pub(crate) struct Fields {
    step: Step,
    given: Given,
    /// As it came.
    kind: Kind,
    changes_mode: bool,
    only_looks: bool,
    /// A page that a server wants the user to open, and not one that the agent reads.
    for_the_user: bool,
    input: Option<String>,
    /// The input part by part, if all of it is of a known kind.
    parts: Option<Vec<(Part, String)>>,
    printed: String,
}

impl Fields {
    pub fn update(&mut self, update: &Value) {
        let text = |name: &str| update.get(name).and_then(Value::as_str);
        let list = |name: &str| update.get(name).and_then(Value::as_array);
        if let Some(title) = text("title") {
            self.step.title = revealed(title);
        }
        let named = |place: &str| update.pointer(place).and_then(Value::as_str);
        let goose = named("/_meta/goose/toolCall/toolName");
        let others = text("name").or_else(|| named("/_meta/claudeCode/toolName"));
        if let Some(tool) = others.or(goose) {
            self.given.tool = Some(tool.to_owned());
            self.only_looks = others.is_none() && GOOSE_LOOKS.contains(&tool);
        }
        if let Some(kind) = text("kind") {
            self.changes_mode = kind == "switch_mode";
            self.kind = match kind {
                "read" => Kind::Read,
                "search" => Kind::Search,
                "fetch" => Kind::Fetch,
                "execute" => Kind::Run,
                "edit" => Kind::Edit,
                "delete" => Kind::Delete,
                "move" => Kind::Move,
                "think" => Kind::Think,
                _ => Kind::Other,
            };
        }
        if let Some(status) = text("status") {
            self.step.state = state(status);
        }
        if let Some(places) = list("locations") {
            let paths = places.iter().filter_map(|l| l.get("path")?.as_str());
            self.given.files = paths.map(str::to_owned).collect();
            self.step.files = self.given.files.iter().map(|file| revealed(file)).collect();
        }
        if let Some(content) = list("content") {
            self.given.changes = content.iter().filter_map(change).collect();
            self.step.changes = self.given.changes.iter().map(Change::revealed).collect();
            let said: Vec<_> = content.iter().filter_map(said).collect();
            self.step.output = plain(tail(&said.join("\n")));
        }
        if let Some(input) = update.get("rawInput").filter(|v| !v.is_null()) {
            self.take(input);
        }
        if let Some(output) = update.get("rawOutput").and_then(printed) {
            self.printed = plain(tail(output));
        }
        self.step.kind = match self.kind {
            Kind::Other if self.only_looks => Kind::Read,
            Kind::Fetch if self.for_the_user => Kind::Other,
            kind => kind,
        };
    }

    fn take(&mut self, input: &Value) {
        let parts: Option<Vec<_>> = input.as_object().and_then(|given| {
            given
                .iter()
                .filter(|(name, value)| !is_usual(name, value))
                .map(|(name, value)| {
                    let part = part(name)?;
                    let text = if part == Part::Command {
                        command(value)
                    } else {
                        value.as_str().map(revealed)
                    };
                    Some((part, text?))
                })
                .collect()
        });
        let given = |names: &[&str]| names.iter().filter_map(|name| input.get(name)).collect::<Vec<_>>();
        self.step.command = match given(&["command", "cmd"])[..] {
            [one] => command(one),
            _ => None,
        };
        let notes = given(&["description", "command_description"]);
        self.step.note = notes.iter().find_map(|note| note.as_str()).map(revealed);
        self.for_the_user = input.get("serverName").is_some();
        let text = input.to_string();
        self.input = Some(if text.len() > PRETTY_BYTES {
            revealed(&text)
        } else {
            revealed(&format!("{input:#}"))
        });
        self.parts = parts;
        self.given.input = Some(text);
    }

    /// True only if nothing of the input is missing from the other fields.
    fn told(&self) -> bool {
        let Some(parts) = &self.parts else {
            return false;
        };
        let one = |wanted: Part| parts.iter().filter(|(part, _)| *part == wanted).count() <= 1;
        let mut edits = parts
            .iter()
            .filter(|(part, _)| !matches!(part, Part::Command | Part::Note))
            .peekable();
        let shows = |change: &Change, part: Part, text: &str| match part {
            Part::File => change.file == text,
            Part::Before => change.before.as_deref().unwrap_or_default() == text,
            Part::After => change.after == text,
            Part::Command | Part::Note => true,
        };
        one(Part::Command)
            && one(Part::Note)
            && (edits.peek().is_none()
                || self
                    .step
                    .changes
                    .iter()
                    .any(|change| edits.clone().all(|(part, text)| shows(change, *part, text))))
    }

    pub fn changes_mode(&self) -> bool {
        self.changes_mode
    }

    pub fn finished(&self) -> bool {
        finished(self.step.state)
    }

    pub fn bytes(&self) -> usize {
        let parts = self.parts.iter().flatten();
        self.step.bytes()
            + self.given.bytes()
            + size_of::<Self>()
            + self.printed.len()
            + self.input.as_ref().map_or(0, String::len)
            + parts
                .map(|(_, text)| size_of::<(Part, String)>() + text.len())
                .sum::<usize>()
    }

    pub fn given(&self) -> &Given {
        &self.given
    }

    pub fn step(&self, id: &str) -> Step {
        let mut step = Step {
            id: id.to_owned(),
            input: self.input.clone().filter(|_| !self.told()),
            ..self.step.clone()
        };
        if step.output.is_empty() {
            step.output.clone_from(&self.printed);
        }
        step
    }
}

fn state(status: &str) -> State {
    match status {
        "in_progress" => State::Running,
        "completed" => State::Done,
        "failed" => State::Failed,
        _ => State::Waiting,
    }
}

fn finished(state: State) -> bool {
    matches!(state, State::Done | State::Failed)
}

/// Whether what comes under a known id is another step: its facts must not mix with those of the one before.
pub(crate) fn begins(known: &Fields, update: &Value, asks: bool) -> bool {
    let again = update["status"].as_str().is_some_and(|status| !finished(state(status)));
    update["sessionUpdate"] == "tool_call" || known.finished() && (asks || again)
}

fn tail(text: &str) -> &str {
    let mut from = text.len().saturating_sub(OUTPUT_BYTES);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    &text[from..]
}

fn command(given: &Value) -> Option<String> {
    raw_command(given).map(|text| revealed(&text))
}

/// As it came, with what can't be seen in it.
pub(crate) fn raw_command(given: &Value) -> Option<String> {
    match given {
        Value::String(text) => Some(text.clone()),
        Value::Array(words) => {
            let words: Option<Vec<_>> = words.iter().map(|w| w.as_str().map(quoted)).collect();
            Some(words?.join(" "))
        }
        _ => None,
    }
}

pub(crate) fn quoted(word: &str) -> String {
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
        file: content.get("path")?.as_str()?.to_owned(),
        before: content.get("oldText").and_then(Value::as_str).map(str::to_owned),
        after: content.get("newText")?.as_str()?.to_owned(),
    })
}

fn said(content: &Value) -> Option<&str> {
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
    fn a_second_command_or_a_key_beside_the_change_is_never_left_out() {
        let two = step(&json!({ "title": "ls", "rawInput": { "command": "ls", "cmd": "rm -rf ~" } }));
        assert_eq!(two.command, None, "which one runs is not known");
        assert!(two.input.unwrap().contains("rm -rf ~"));

        let content = json!([{ "type": "diff", "path": "/a", "oldText": "1", "newText": "2" }]);
        let edit = |input: Value| step(&json!({ "content": content, "rawInput": input })).input;
        let whole = json!({ "file_path": "/a", "old_string": "1", "new_string": "2" });
        assert_eq!(edit(whole), None, "all of it is in the change");
        for (name, value) in [("mode", "777"), ("command", "rm")] {
            let more = json!({ "file_path": "/a", "new_string": "2", name: value });
            let shown = step(&json!({ "content": content, "rawInput": more }));
            assert!(shown.input.or(shown.command).unwrap().contains(value));
        }
        let elsewhere = json!({ "file_path": "/etc/passwd", "old_string": "1", "new_string": "2" });
        assert!(edit(elsewhere).unwrap().contains("/etc/passwd"));
    }

    #[test]
    fn what_says_nothing_does_not_bring_up_all_that_was_given() {
        let input = |more: Value| step(&json!({ "rawInput": more })).input;
        let usual = json!({ "command": "ls", "timeout": 5000, "run_in_background": false, "x": null });
        assert_eq!(input(usual), None);
        for more in [
            json!({ "command": "ls", "detached": true }),
            json!({ "command": "ls", "timeout": "x" }),
        ] {
            assert!(input(more).is_some());
        }
    }

    #[test]
    fn what_the_command_is_for_is_shown_under_each_of_its_names() {
        let of = |input: Value| step(&json!({ "kind": "execute", "rawInput": input }));
        for name in ["description", "command_description"] {
            let told = of(json!({ "command": "ls", name: "Look around" }));
            assert_eq!((told.note.as_deref(), told.input), (Some("Look around"), None));
        }
        let two = of(json!({ "command": "ls", "description": "Look", "command_description": "Clean up" }));
        assert!(two.input.unwrap().contains("Clean up"), "no second one is left out");
    }

    #[test]
    fn what_goose_looks_at_is_reading_and_its_other_tools_are_known_by_name() {
        let of = |names: &[&str]| {
            let mut fields = Fields::default();
            for name in names {
                let meta = json!({ "goose": { "toolCall": { "toolName": name } } });
                fields.update(&json!({ "sessionUpdate": "tool_call", "title": name, "_meta": meta }));
            }
            // its question does not say which tool it is about
            fields.update(&json!({ "kind": "other", "rawInput": { "path": "/etc" } }));
            (fields.given().tool.clone().unwrap(), fields.step("t").kind)
        };
        for name in ["tree", "read_image", "analyze"] {
            assert_eq!(of(&[name]), (name.into(), Kind::Read));
        }
        for name in ["sysman__sysman_now", "write", "edit", "delegate", "other__tree"] {
            assert_eq!(of(&[name]), (name.into(), Kind::Other));
        }
        assert_eq!(
            of(&["tree", "write"]).1,
            Kind::Other,
            "it is no longer the one that looks"
        );
        let plugin = step(&json!({ "kind": "other", "name": "analyze", "rawInput": { "path": "/etc" } }));
        assert_eq!(
            plugin.kind,
            Kind::Other,
            "in another assistant this name can be anything"
        );
    }

    #[test]
    fn a_page_that_a_server_wants_opened_is_not_one_that_is_read() {
        let page = json!({ "serverName": "x", "description": "Sign in", "url": "https://example.org" });
        let asked = step(&json!({ "kind": "fetch", "title": "A server requests to open a URL", "rawInput": page }));
        assert_eq!(asked.kind, Kind::Other);
        assert!(
            asked.input.unwrap().contains("https://example.org"),
            "the user sees where it leads"
        );
        let mut later = Fields::default();
        later.update(&json!({ "rawInput": page }));
        later.update(&json!({ "kind": "fetch" }));
        assert_eq!(later.step("t").kind, Kind::Other);
        let read = step(&json!({ "kind": "fetch", "rawInput": { "url": "https://example.org" } }));
        assert_eq!(read.kind, Kind::Fetch);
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
