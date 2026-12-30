use std::ops::Range;

use jiff::tz::TimeZone;
use journal::categories::Category;
use journal::reader::valid_field;
use regex::{Regex, RegexBuilder};

use super::accounts::Accounts;
use super::time;

const REGEX_LIMIT: usize = 1 << 20;
const AROUND_US: u64 = 5 * 60 * 1_000_000;
const RUN_DIGITS: usize = 8;
const LEVELS: [&str; 8] = ["emerg", "alert", "crit", "err", "warning", "notice", "info", "debug"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootRef {
    Back(u32),
    Id(String),
}

#[derive(Debug, Clone)]
pub struct Pattern {
    source: String,
    ignore_case: bool,
    regex: Regex,
}

impl PartialEq for Pattern {
    fn eq(&self, other: &Self) -> bool {
        (&self.source, self.ignore_case) == (&other.source, other.ignore_case)
    }
}

impl Eq for Pattern {}

impl Pattern {
    pub fn new(source: &str, ignore_case: bool) -> Result<Pattern, String> {
        let regex = RegexBuilder::new(source)
            .case_insensitive(ignore_case)
            .size_limit(REGEX_LIMIT)
            .build()
            .map_err(|e| match e {
                regex::Error::CompiledTooBig(_) => "it is too large".to_string(),
                e => {
                    let text = e.to_string();
                    let last = text.lines().last().unwrap_or_default();
                    last.trim_start_matches("error: ").to_string()
                }
            })?;
        Ok(Pattern {
            source: source.to_string(),
            ignore_case,
            regex,
        })
    }

    pub(super) fn source(&self) -> (&str, bool) {
        (&self.source, self.ignore_case)
    }

    pub fn matches(&self, message: &str) -> bool {
        self.regex.is_match(message)
    }

    fn write(&self, out: &mut String) {
        out.push('/');
        let mut escaped = false;
        for c in self.source.chars() {
            if c == '/' && !escaped {
                out.push('\\');
            }
            escaped = c == '\\' && !escaped;
            out.push(c);
        }
        out.push_str(if self.ignore_case { "/i" } else { "/" });
    }
}

/// As conditions, kinds AND and one kind's values OR, but all text must match; as exclusions, any value hides.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conditions {
    pub categories: Vec<Category>,
    /// That level and the more severe, lower ones.
    pub max_priority: Option<u8>,
    /// Also matches a row's display source, so that `unit:kernel` works.
    pub units: Vec<String>,
    pub sources: Vec<String>,
    pub boots: Vec<BootRef>,
    /// Also matches who signed in, so work done through `sudo` counts for who ran it.
    pub users: Vec<String>,
    pub groups: Vec<String>,
    pub exes: Vec<String>,
    pub apps: Vec<String>,
    pub pids: Vec<u32>,
    pub sessions: Vec<u32>,
    pub runs: Vec<String>,
    pub fields: Vec<(String, String)>,
    pub text: Vec<String>,
    pub patterns: Vec<Pattern>,
    /// Log files to read in place of the journal, or beside it when [`JOURNAL`] is one of them.
    pub files: Vec<String>,
}

pub const JOURNAL: &str = "journal";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub us: u64,
    pub ago_us: Option<u64>,
}

impl Moment {
    pub fn at(us: u64) -> Moment {
        Moment { us, ago_us: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Near {
    pub at: Moment,
    pub within_us: u64,
}

impl Near {
    pub fn contains(&self, t_us: u64) -> bool {
        t_us.abs_diff(self.at.us) <= self.within_us
    }
}

/// Filters nothing, and is never searched for as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub at: Range<usize>,
    pub text: String,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub only: Conditions,
    pub not: Conditions,
    pub since: Option<Moment>,
    pub until: Option<Moment>,
    pub around: Option<Near>,
    pub findings: Option<Vec<usize>>,
    pub problems: Vec<Problem>,
    pub(super) names: Names,
}

/// Not part of what a query means, so it never makes two queries differ.
#[derive(Debug, Clone, Default)]
pub(super) struct Names {
    pub accounts: Accounts,
    asked: Vec<(Range<usize>, Account)>,
    time: Vec<String>,
}

#[derive(Debug, Clone)]
enum Account {
    User(String),
    Group(String),
}

impl PartialEq for Names {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Names {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchSpec {
    pub(super) only: Streamed,
    pub(super) not: Streamed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Streamed {
    pub terms: Vec<String>,
    pub patterns: Vec<Pattern>,
    pub fields: Vec<(String, String)>,
}

impl Streamed {
    fn of(c: &Conditions) -> Streamed {
        Streamed {
            terms: c.text.iter().map(|t| t.to_lowercase()).collect(),
            patterns: c.patterns.clone(),
            fields: c.fields.clone(),
        }
    }
}

impl Query {
    pub fn parse(input: &str, now_us: u64, tz: &TimeZone) -> Query {
        let mut q = Query::default();
        for word in split(input) {
            let at = word.at.clone();
            if let Err(why) = q.take(word, now_us, tz) {
                let text = input[at.clone()].to_string();
                q.problems.push(Problem { at, text, why });
            }
        }
        if q.window().is_some_and(|(from, to)| to.is_some_and(|to| to < from)) {
            q.names
                .time
                .push("The range ends before it starts, so nothing is in it".into());
        }
        q
    }

    fn take(&mut self, w: Word, now_us: u64, tz: &TimeZone) -> Result<(), String> {
        let c = if w.not { &mut self.not } else { &mut self.only };
        if let Some(ignore_case) = w.regex {
            let p = Pattern::new(&w.text, ignore_case).map_err(|e| format!("This pattern cannot be used: {e}."))?;
            c.patterns.push(p);
            return Ok(());
        }
        let plain = &w.text[..w.quoted.unwrap_or(w.text.len())];
        let Some(cut) = plain.find([':', '=']) else {
            c.text.extend((!w.text.is_empty()).then_some(w.text));
            return Ok(());
        };
        let (name, value) = (&w.text[..cut], &w.text[cut + 1..]);
        if plain.as_bytes()[cut] == b'=' {
            if !valid_field(name) {
                c.text.push(w.text);
                return Ok(());
            }
            if name.starts_with("__") {
                return Err(format!("{name} is not stored as a field, so it cannot be searched."));
            }
            if value.is_empty() && w.quoted.is_none() {
                return Err(format!("{name}= needs a value."));
            }
            if value.contains('\0') {
                return Err(format!("{name}= has a value no field can hold."));
            }
            c.fields.push((name.to_string(), value.to_string()));
            return Ok(());
        }
        let key = name.to_ascii_lowercase();
        if !KEYS.contains(&key.as_str()) {
            let like_a_key = !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphabetic());
            if like_a_key && !value.is_empty() && !value.starts_with("//") && !value.contains(':') {
                return Err(format!(
                    "“{name}:” is not a filter. Put it in quotes to search for the text."
                ));
            }
            c.text.push(w.text);
            return Ok(());
        }
        if value.is_empty() {
            return Err(format!("{key}: needs a value."));
        }
        if w.not && matches!(key.as_str(), "since" | "until" | "around") {
            return Err("A time cannot be excluded.".into());
        }
        if w.not && key == "file" {
            return Err("A log file is read only when it is asked for, so there is nothing to hide.".into());
        }
        let text = || value.to_string();
        match key.as_str() {
            "unit" => c.units.push(text()),
            "source" => c.sources.push(text()),
            "exe" => c.exes.push(text()),
            "app" => c.apps.push(text()),
            "file" if value == JOURNAL || value.starts_with('/') || value.starts_with("~/") => c.files.push(text()),
            "file" => {
                return Err(format!(
                    "“{value}” is not where a file is. Use its whole path, as in file:/var/log/boot.log."
                ));
            }
            "user" => {
                c.users.push(text());
                self.names.asked.push((w.at, Account::User(text())));
            }
            "group" => {
                c.groups.push(text());
                self.names.asked.push((w.at, Account::Group(text())));
            }
            "cat" => c
                .categories
                .push(Category::from_key(&value.to_ascii_lowercase()).ok_or_else(|| {
                    let keys = Category::ALL.map(Category::key).join(", ");
                    format!("“{value}” is not a category. Use one of {keys}.")
                })?),
            "prio" => {
                let p = priority(value)
                    .ok_or_else(|| format!("“{value}” is not a level. Use one of {}, or 0 to 7.", LEVELS.join(", ")))?;
                c.max_priority = Some(c.max_priority.map_or(p, |m| m.max(p)));
            }
            "pid" => c.pids.push(
                value
                    .parse()
                    .ok()
                    .filter(|p| *p > 0)
                    .ok_or_else(|| format!("“{value}” is not a process id."))?,
            ),
            "session" => c.sessions.push(
                value
                    .parse()
                    .ok()
                    .filter(|s| *s != u32::MAX)
                    .ok_or_else(|| format!("“{value}” is not a session number."))?,
            ),
            "run" => c.runs.push(run(value).ok_or_else(|| {
                format!("“{value}” is not a run. Use at least {RUN_DIGITS} hex digits of its invocation id.")
            })?),
            "boot" => c.boots.push(boot(value).ok_or_else(|| {
                format!("“{value}” is not a boot. Use 0 for this one, -1 for the one before, or a boot id.")
            })?),
            "since" => self.since = Some(self.time(value, now_us, tz)?),
            "until" => self.until = Some(self.time(value, now_us, tz)?),
            _ => {
                let (at, within_us) = match value.rsplit_once('~') {
                    Some((at, within)) => (at, time::relative(within).ok_or_else(|| not_a_time(value))?),
                    None => (value, AROUND_US),
                };
                let at = self.time(at, now_us, tz)?;
                self.around = Some(Near { at, within_us });
            }
        }
        Ok(())
    }

    fn time(&mut self, value: &str, now_us: u64, tz: &TimeZone) -> Result<Moment, String> {
        let read = time::read(value, now_us, tz).ok_or_else(|| not_a_time(value))?;
        self.names.time.extend(read.note);
        Ok(read.at)
    }

    /// What to say about the times asked for: a clock change, or an end before the start.
    pub fn time_notes(&self) -> &[String] {
        &self.names.time
    }

    /// The span `since:`, `until:` and `around:` ask for; an open end is `None`.
    pub fn window(&self) -> Option<(u64, Option<u64>)> {
        let near = self
            .around
            .map(|n| (n.at.us.saturating_sub(n.within_us), n.at.us.saturating_add(n.within_us)));
        let from = self.since.map(|m| m.us).max(near.map(|n| n.0));
        let to = [self.until.map(|m| m.us), near.map(|n| n.1)]
            .into_iter()
            .flatten()
            .min();
        (from.is_some() || to.is_some()).then(|| (from.unwrap_or(0), to))
    }

    /// The time tokens alone, as they are written: unchanged while a relative one only moves with the clock.
    pub fn time_text(&self, tz: &TimeZone) -> String {
        let mut out = vec![];
        for (key, m) in [("since", &self.since), ("until", &self.until)] {
            out.extend(m.as_ref().map(|m| format!("{key}:{}", time::write(m, tz))));
        }
        out.extend(self.around.as_ref().map(|n| {
            let at = time::write(&n.at, tz);
            if n.within_us == AROUND_US {
                format!("around:{at}")
            } else {
                format!("around:{at}~{}", time::span_text(n.within_us))
            }
        }));
        out.join(" ")
    }

    pub fn to_text(&self, tz: &TimeZone) -> String {
        let mut out = vec![];
        self.only.write("", &mut out);
        self.not.write("-", &mut out);
        out.extend(Some(self.time_text(tz)).filter(|t| !t.is_empty()));
        out.extend(self.problems.iter().map(|p| p.text.clone()));
        out.join(" ")
    }

    pub fn is_empty(&self) -> bool {
        *self == Query::default()
    }

    pub fn search(&self) -> Option<SearchSpec> {
        let spec = SearchSpec {
            only: Streamed::of(&self.only),
            not: Streamed::of(&self.not),
        };
        let none = Streamed::default();
        (spec.only != none || spec.not != none).then_some(spec)
    }

    /// Kept apart from [`Query::problems`] because the lookup can block: call it from a background task.
    pub fn unknown_names(&self) -> Vec<Problem> {
        let accounts = &self.names.accounts;
        self.names
            .asked
            .iter()
            .filter_map(|(at, account)| {
                let (kind, name, found) = match account {
                    Account::User(n) => ("user", n, accounts.uid(n)),
                    Account::Group(n) => ("group", n, accounts.gid(n)),
                };
                let why = match found {
                    Ok(Some(_)) => return None,
                    Ok(None) => format!("This computer knows no {kind} “{name}”. Its number works too."),
                    Err(e) => format!("The {kind} “{name}” could not be looked up: {e}. Its number works too."),
                };
                Some(Problem {
                    at: at.clone(),
                    text: name.clone(),
                    why,
                })
            })
            .collect()
    }
}

/// `input` with its time tokens taken out and the rest as typed.
pub fn without_times(input: &str) -> String {
    let timed = |t: &Token| matches!(t.part, Part::Key("since" | "until" | "around"));
    let rest = tokens(input).into_iter().filter(|t| !timed(t));
    rest.map(|t| &input[t.at]).collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Part {
    Key(&'static str),
    Field(String),
    Text,
    Pattern,
}

/// One word of the query text, whether or not its value can be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub at: Range<usize>,
    pub not: bool,
    pub part: Part,
    /// Without its quotes; a pattern keeps its slashes.
    pub value: String,
    pub quoted: bool,
}

pub fn tokens(input: &str) -> Vec<Token> {
    let token = |w: Word| {
        let (part, value) = match w.regex {
            Some(_) => (
                Part::Pattern,
                input[w.at.start + usize::from(w.not)..w.at.end].to_string(),
            ),
            None => {
                let plain = &w.text[..w.quoted.unwrap_or(w.text.len())];
                match plain.find([':', '=']) {
                    Some(cut) => {
                        let (name, value) = (&plain[..cut], w.text[cut + 1..].to_string());
                        let key = KEYS.into_iter().find(|k| k.eq_ignore_ascii_case(name));
                        match key.filter(|_| plain.as_bytes()[cut] == b':') {
                            Some(key) => (Part::Key(key), value),
                            None if plain.as_bytes()[cut] == b'=' && valid_field(name) => {
                                (Part::Field(name.to_string()), value)
                            }
                            None => (Part::Text, w.text.clone()),
                        }
                    }
                    None => (Part::Text, w.text.clone()),
                }
            }
        };
        Token {
            at: w.at,
            not: w.not,
            part,
            value,
            quoted: w.quoted.is_some(),
        }
    };
    split(input).into_iter().map(token).collect()
}

/// The text `tokens` reads back as this one.
pub fn written(not: bool, part: &Part, value: &str) -> String {
    let not = if not { "-" } else { "" };
    match part {
        Part::Key(key) => format!("{not}{key}:{}", quoted(value)),
        Part::Field(field) => format!("{not}{field}={}", quoted(value)),
        Part::Text => format!("{not}{}", in_quotes(value)),
        Part::Pattern => format!("{not}{value}"),
    }
}

const KEYS: [&str; 16] = [
    "file", "unit", "source", "cat", "prio", "boot", "user", "group", "exe", "app", "pid", "session", "run", "since",
    "until", "around",
];

impl Conditions {
    fn write(&self, not: &str, out: &mut Vec<String>) {
        let mut put = |key: &str, value: &str| out.push(format!("{not}{key}:{}", quoted(value)));
        let mut each = |key: &str, values: &[String]| values.iter().for_each(|v| put(key, v));
        each("file", &self.files);
        each("unit", &self.units);
        each("source", &self.sources);
        each("app", &self.apps);
        each("exe", &self.exes);
        each("user", &self.users);
        each("group", &self.groups);
        each("run", &self.runs);
        self.pids.iter().for_each(|p| put("pid", &p.to_string()));
        self.sessions.iter().for_each(|s| put("session", &s.to_string()));
        self.categories.iter().for_each(|c| put("cat", c.key()));
        if let Some(p) = self.max_priority {
            put("prio", level_name(p));
        }
        for b in &self.boots {
            match b {
                BootRef::Back(0) => put("boot", "0"),
                BootRef::Back(n) => put("boot", &format!("-{n}")),
                BootRef::Id(id) => put("boot", id),
            }
        }
        for (field, value) in &self.fields {
            out.push(format!("{not}{field}={}", quoted(value)));
        }
        for t in self.text.iter().filter(|t| !t.is_empty()) {
            let token = t.contains([':', '=']) || t.starts_with(['-', '/']);
            let t = if token { in_quotes(t) } else { quoted(t) };
            out.push(format!("{not}{t}"));
        }
        for p in &self.patterns {
            let mut s = not.to_string();
            p.write(&mut s);
            out.push(s);
        }
    }
}

struct Word {
    at: Range<usize>,
    not: bool,
    text: String,
    quoted: Option<usize>,
    regex: Option<bool>,
}

fn split(input: &str) -> Vec<Word> {
    let mut out = vec![];
    let mut at = 0;
    while let Some(skip) = input[at..].find(|c: char| !c.is_whitespace()) {
        let start = at + skip;
        let not = input[start..].starts_with('-') && input[start + 1..].starts_with(|c: char| !c.is_whitespace());
        let body = start + usize::from(not);
        let (text, quoted, regex, len) = match regex_at(&input[body..]) {
            Some((source, ignore_case, len)) => (source.to_string(), None, Some(ignore_case), len),
            None => {
                let (text, quoted, len) = word_at(&input[body..]);
                (text, quoted, None, len)
            }
        };
        at = body + len;
        out.push(Word {
            at: start..at,
            not,
            text,
            quoted,
            regex,
        });
    }
    out
}

// The closing `/` must end the word, so that a path stays text.
fn regex_at(s: &str) -> Option<(&str, bool, usize)> {
    let body = s.strip_prefix('/')?;
    let mut escaped = false;
    let end = body.find(|c| {
        let closes = c == '/' && !escaped;
        escaped = c == '\\' && !escaped;
        closes
    })?;
    let rest = &body[end + 1..];
    let ignore_case = rest.starts_with('i');
    let after = &rest[usize::from(ignore_case)..];
    let ends = after.chars().next().is_none_or(char::is_whitespace);
    (end > 0 && ends).then_some((&body[..end], ignore_case, end + 2 + usize::from(ignore_case)))
}

fn word_at(s: &str) -> (String, Option<usize>, usize) {
    let (mut text, mut quoted, mut open) = (String::new(), None, false);
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => {
                quoted.get_or_insert(text.len());
                open = !open;
            }
            '\\' if open && chars.peek().is_some_and(|(_, n)| matches!(n, '"' | '\\')) => {
                text.extend(chars.next().map(|(_, n)| n));
            }
            c if c.is_whitespace() && !open => return (text, quoted, i),
            c => text.push(c),
        }
    }
    (text, quoted, s.len())
}

fn quoted(value: &str) -> String {
    if value.is_empty() || value.contains(|c: char| c.is_whitespace() || c == '"') {
        in_quotes(value)
    } else {
        value.to_string()
    }
}

fn in_quotes(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn level_name(priority: u8) -> &'static str {
    LEVELS[usize::from(priority.min(7))]
}

fn priority(value: &str) -> Option<u8> {
    let value = value.to_ascii_lowercase();
    let level = match value.as_str() {
        "emergency" => 0,
        "critical" => 2,
        "error" => 3,
        "warn" => 4,
        other => match LEVELS.iter().position(|l| *l == other) {
            Some(p) => p as u8,
            None => other.parse().ok().filter(|p| *p <= 7)?,
        },
    };
    Some(level)
}

fn boot(value: &str) -> Option<BootRef> {
    if let Ok(n) = value.parse::<i64>() {
        return u32::try_from(n.checked_neg()?).ok().map(BootRef::Back);
    }
    let id = value.replace('-', "").to_ascii_lowercase();
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(BootRef::Id(id))
}

fn run(value: &str) -> Option<String> {
    let id = value.replace('-', "").to_ascii_lowercase();
    ((RUN_DIGITS..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

fn not_a_time(value: &str) -> String {
    format!("“{value}” is not a time. Use 1h, 03:00, \"yesterday 03:00\" or \"2026-10-15 20:00\".")
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000_000;

    fn parse(s: &str) -> Query {
        Query::parse(s, NOW, &TimeZone::UTC)
    }

    fn side(tokens: &str, not: bool) -> Conditions {
        let text: Vec<String> = split(tokens)
            .iter()
            .map(|w| format!("{}{}", if not { "-" } else { "" }, &tokens[w.at.clone()]))
            .collect();
        let q = parse(&text.join(" "));
        assert_eq!(q.problems, [], "{text:?}");
        let (side, other) = if not { (q.not, q.only) } else { (q.only, q.not) };
        assert_eq!(other, Conditions::default(), "{text:?}");
        side
    }

    #[test]
    fn every_token_fills_its_own_condition_alone_repeated_and_excluded() {
        let id = "0123456789abcdef0123456789abcdef";
        for not in [false, true] {
            let c = |tokens: &str| side(tokens, not);
            assert_eq!(c("unit:sshd.service").units, ["sshd.service"]);
            assert_eq!(c("source:a source:b").sources, ["a", "b"]);
            assert_eq!(c("user:alice USER:1000").users, ["alice", "1000"]);
            assert_eq!(c("group:wheel group:27").groups, ["wheel", "27"]);
            assert_eq!(c("exe:/usr/bin/a exe:b").exes, ["/usr/bin/a", "b"]);
            assert_eq!(c("app:a app:b").apps, ["a", "b"]);
            assert_eq!(c("pid:1 pid:2").pids, [1, 2]);
            assert_eq!(c("session:1 session:2").sessions, [1, 2]);
            assert_eq!(c("run:0123ABCD").runs, ["0123abcd"]);
            assert_eq!(
                c("cat:kernel cat:power").categories,
                [Category::Kernel, Category::BootPower]
            );
            assert_eq!(
                c(&format!("boot:0 boot:-2 boot:{id}")).boots,
                [BootRef::Back(0), BootRef::Back(2), BootRef::Id(id.into())]
            );
            assert_eq!(
                c("_UID=0 MESSAGE_ID=a=b:c").fields,
                [
                    ("_UID".to_string(), "0".to_string()),
                    ("MESSAGE_ID".into(), "a=b:c".into())
                ]
            );
            assert_eq!(c("disk \"out of memory\"").text, ["disk", "out of memory"]);
            let p = c("/disk full/ /Error/i").patterns;
            assert!(p[0].matches("the disk full") && !p[0].matches("Disk Full"));
            assert!(p[1].matches("an ERROR"));
        }
    }

    #[test]
    fn a_token_written_from_a_click_is_read_back_as_the_same_condition() {
        let field = Part::Field("_CMDLINE".into());
        for (part, value) in [
            (Part::Key("unit"), r"app-a\x2db.scope"),
            (Part::Key("app"), r#"Web "Content""#),
            (field, "a b=c"),
            (Part::Text, "usr:x -y"),
            (Part::Pattern, "/a b/i"),
        ] {
            for not in [false, true] {
                let text = format!("word {}", written(not, &part, value));
                let last = tokens(&text).pop().unwrap();
                assert_eq!(
                    (last.not, &last.part, last.value.as_str()),
                    (not, &part, value),
                    "{text}"
                );
                assert_eq!(last.at, 5..text.len());
                assert_eq!(parse(&text).problems, [], "{text}");
            }
        }
        let loose = tokens("UNIT:a http://b:80 usr:x /c d/ \"unit:e\"");
        let parts: Vec<&Part> = loose.iter().map(|t| &t.part).collect();
        assert_eq!(
            parts,
            [
                &Part::Key("unit"),
                &Part::Text,
                &Part::Text,
                &Part::Pattern,
                &Part::Text
            ]
        );
    }

    #[test]
    fn a_priority_is_that_level_and_more_severe_and_repeats_keep_the_loosest() {
        assert_eq!(parse("prio:err").only.max_priority, Some(3));
        assert_eq!(parse("prio:3").only.max_priority, Some(3));
        assert_eq!(parse("prio:err prio:notice").only.max_priority, Some(5));
        assert_eq!(parse("-prio:err").not.max_priority, Some(3));
    }

    #[test]
    fn what_is_not_a_filter_is_a_problem_and_never_text() {
        for (text, why) in [
            ("usr:x", "not a filter"),
            ("-unit:", "needs a value"),
            ("user:", "needs a value"),
            ("cat:nonsense", "not a category"),
            ("prio:9", "not a level"),
            ("pid:x", "not a process id"),
            ("pid:0", "not a process id"),
            ("session:4294967295", "not a session"),
            ("run:abc", "at least 8"),
            ("run:0123456z", "not a run"),
            ("boot:1", "not a boot"),
            ("boot:-9223372036854775808", "not a boot"),
            ("since:soon", "not a time"),
            ("since:2026-10-15T25:00", "not a time"),
            ("until:2026-13-01", "not a time"),
            ("around:1h~soon", "not a time"),
            ("-since:1h", "cannot be excluded"),
            ("/a(b/", "unclosed group"),
            (r"/\w{500}{500}/", "too large"),
            ("_UID=", "needs a value"),
            ("__CURSOR=x", "not stored"),
        ] {
            let q = parse(&format!("disk {text}"));
            assert_eq!(q.problems.len(), 1, "{text}");
            let p = &q.problems[0];
            assert!(p.why.contains(why) && !p.why.contains('\n'), "{text}: {}", p.why);
            assert_eq!((p.at.clone(), p.text.as_str()), (5..5 + text.len(), text));
            let rest = Query { problems: vec![], ..q };
            assert_eq!(rest, parse("disk"), "{text} filters nothing");
        }
    }

    #[test]
    fn ordinary_text_with_colons_slashes_and_signs_stays_text() {
        for text in [
            "http://example.org/a:80",
            "12:30:01",
            "error:",
            "aa:bb:cc:dd:ee:ff",
            "0000:0c:00.0",
            "std::io",
            "[drm:dc_link]",
            "uid=1000",
            "=x",
            "/usr/bin/foo",
            "//",
            "-",
            "\u{e9}t\u{e9}",
        ] {
            let q = parse(text);
            assert_eq!((q.only.text, q.problems), (vec![text.to_string()], vec![]));
        }
        assert_eq!(parse("/var/log failed /tmp").only.text, ["/var/log", "failed", "/tmp"]);
        assert!(parse("\"\" -\"\"").is_empty(), "an empty phrase is in every message");
    }

    #[test]
    fn quotes_keep_spaces_and_a_quoted_word_is_never_a_token() {
        let q = parse(r#"unit:"my app.service" "unit:x y" "-a" "_UID=0" "/b/" -"usr:x""#);
        assert_eq!(q.only.units, ["my app.service"]);
        assert_eq!(q.only.text, ["unit:x y", "-a", "_UID=0", "/b/"]);
        assert_eq!(q.not.text, ["usr:x"]);
        let q = parse(r#""say \"hi\" \\ C:\Users" app:"a\"b""#);
        assert_eq!(q.only.text, [r#"say "hi" \ C:\Users"#]);
        assert_eq!(q.only.apps, [r#"a"b"#]);
        assert_eq!(
            parse(r"unit:app-a\x2db.scope").only.units,
            [r"app-a\x2db.scope"],
            "a backslash outside quotes is itself"
        );
        assert_eq!(parse("\"half typed").only.text, ["half typed"]);
    }

    #[test]
    fn times_are_relative_to_now_or_absolute_in_the_given_zone() {
        let us = |m: Option<Moment>| m.map(|m| m.us);
        assert_eq!(us(parse("since:1h").since), Some(NOW - 3600 * 1_000_000));
        assert_eq!(us(parse("until:2d").until), Some(NOW - 2 * 86400 * 1_000_000));
        let utc = 1_792_094_400_000_000;
        assert_eq!(us(parse(r#"since:"2026-10-15 20:00""#).since), Some(utc));
        assert_eq!(us(parse("since:2026-10-15T20:00:30").since), Some(utc + 30_000_000));
        assert_eq!(us(parse("since:2026-10-15T20:00:00.25").since), Some(utc + 250_000));
        let east = Query::parse("since:2026-10-15T20:00", NOW, &TimeZone::fixed(jiff::tz::offset(2)));
        assert_eq!(us(east.since), Some(utc - 2 * 3600 * 1_000_000));
        let near = parse("around:2026-10-15T20:00~10s").around.unwrap();
        assert_eq!((near.at.us, near.within_us), (utc, 10_000_000));
        assert_eq!(parse("around:1h").around.unwrap().within_us, AROUND_US);
    }

    #[test]
    fn a_query_survives_being_written_and_read_again() {
        let zone = TimeZone::get("Europe/Berlin").unwrap_or(TimeZone::UTC);
        let read = |s: &str| Query::parse(s, NOW, &zone);
        for text in [
            "",
            r#"unit:a.service unit:"b c" source:"x\"y" app:Web\x2d1 exe:/opt/a exe:"/opt/a b\\c" user:alice group:wheel"#,
            "run:0123456789abcdef pid:7 session:3 cat:kernel cat:signins prio:warn boot:0 boot:-3",
            "-unit:a -user:bob -cat:kernel -prio:err -pid:1 -_UID=0 -word -\"two words\" -/a b/i",
            r#"_CMDLINE="a \"b\" c" EMPTY="" word "unit:x" "-x" "--" "/x/" "a=b" "12:30" http://a /x\/y\\/ /\d+ (a|b)/i"#,
            "since:90m until:2026-10-15T20:00 around:2w~1m",
            "since:2026-10-15T20:00:00.000123 around:2026-10-15T20:00:30",
            "word usr:x prio:9 \"half typed",
        ] {
            let q = read(text);
            let written = q.to_text(&zone);
            let mut again = read(&written);
            for (p, old) in again.problems.iter_mut().zip(&q.problems) {
                p.at = old.at.clone();
            }
            assert_eq!(again, q, "{text} was written as {written}");
            assert_eq!(again.to_text(&zone), written);
        }
        assert_eq!(
            read("since:1h").to_text(&zone),
            "since:1h",
            "it still moves with the clock"
        );
        for us in [1_792_888_200_000_000, 1_792_891_800_000_000] {
            let q = Query {
                until: Some(Moment::at(us)),
                ..Query::default()
            };
            let text = q.to_text(&zone);
            assert_eq!(
                read(&text),
                q,
                "02:30 comes twice as the clock goes back, and {text} is one of them"
            );
        }
        let slashed = Pattern::new(r"a/b\/c", false).unwrap();
        let mut q = Query::default();
        q.only.patterns.push(slashed);
        assert_eq!(q.to_text(&zone), r"/a\/b\/c/");
    }

    #[test]
    fn only_what_the_index_does_not_hold_needs_the_streaming_search() {
        let tokens = "unit:a user:b group:c exe:d app:e pid:7 session:1 run:01234567 prio:err cat:kernel boot:0";
        assert_eq!(parse(tokens).search(), None);
        assert_eq!(parse(&tokens.replace(' ', " -")).search(), None);
        let s = parse("Disk -Noise -_UID=0").search().unwrap();
        assert_eq!((s.only.terms, s.not.terms), (vec!["disk".into()], vec!["noise".into()]));
        assert_eq!(s.not.fields.len(), 1);
        assert!(parse("").is_empty());
    }

    #[test]
    fn an_account_nobody_has_is_named_where_it_was_typed() {
        let q = parse("user:root -group:no-such-group user:1234567");
        assert_eq!(
            q.problems,
            [],
            "asking the account database can block, so parsing does not"
        );
        let unknown = q.unknown_names();
        assert_eq!(unknown.len(), 1);
        assert_eq!(unknown[0].at, 10..30);
        assert!(
            unknown[0]
                .why
                .starts_with("This computer knows no group “no-such-group”.")
        );

        let mut q = parse("user:alice");
        q.names.accounts = Accounts::failing("alice");
        let why = &q.unknown_names()[0].why;
        assert!(
            why.contains("could not be looked up: timed out"),
            "a server that is down is not an unknown name: {why}"
        );
    }
}
