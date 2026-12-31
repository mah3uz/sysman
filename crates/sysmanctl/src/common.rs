use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Serialize;
use sysman_data::text::invisible;

use crate::here::{self, Here};

const TEXT_CHARS: usize = 300;
// Redaction comes before the cut, so this only bounds its cost.
const REDACT_CHARS: usize = 4000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Format {
    #[default]
    Text,
    Json,
}

/// Set from another thread when nobody waits for the answer any more.
#[derive(Debug, Clone, Default)]
pub struct Stop(Arc<AtomicBool>);

impl Stop {
    pub fn set(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    pub fn flag(&self) -> &AtomicBool {
        &self.0
    }
}

impl PartialEq for Stop {
    fn eq(&self, other: &Self) -> bool {
        self.is_set() == other.is_set()
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Options {
    pub format: Format,
    pub limit: Option<usize>,
    pub since: Option<String>,
    /// The query of `logs`, or the time of `moment`.
    pub words: Vec<String>,
    pub similar: bool,
    pub files: bool,
    pub by: crate::processes::By,
    pub failed: bool,
    pub all: bool,
    pub user: bool,
    pub listening: bool,
    pub deleted: bool,
    pub compare: bool,
    pub replace: bool,
    pub yes: bool,
    pub only: Option<String>,
    pub here: Here,
    pub stop: Stop,
}

pub struct Report {
    pub text: String,
    /// False when nothing of what was asked could be read.
    pub answered: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NotRead {
    pub what: String,
    pub why: String,
    /// `what` as it is printed, where it holds a name from outside.
    #[serde(skip)]
    shown: Option<String>,
}

impl NotRead {
    pub fn new(what: &str, why: impl Into<String>) -> Self {
        Self {
            what: what.into(),
            why: why.into(),
            shown: None,
        }
    }

    pub fn follow(&mut self, words: &str) {
        self.what.push_str(words);
        if let Some(shown) = &mut self.shown {
            shown.push_str(words);
        }
    }

    pub fn listed(what: String, shown: String, why: impl Into<String>) -> Self {
        Self {
            shown: Some(shown),
            ..Self::new(&what, why)
        }
    }

    pub fn of_name(prefix: &str, name: &str, why: impl Into<String>, quote: fn(&str) -> String) -> Self {
        Self {
            shown: Some(format!("{prefix}{}", quote(name))),
            ..Self::new(&format!("{prefix}{}", outside(name)), why)
        }
    }
}

/// What a limit left out of a list, and the command that shows it too.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct More {
    pub of: &'static str,
    pub count: usize,
    pub command: String,
}

impl More {
    pub fn line(&self) -> String {
        let Self { of, count, command } = self;
        match WORDED.get() {
            // such an answer may be too short for all
            Some(worded) => format!("{count} more of the {of}. Show more: {}", worded(command)),
            None => format!("{count} more of the {of}. Show all: {command}"),
        }
    }
}

/// Puts a command as its reader can ask it, set where the reader has no terminal.
pub static WORDED: OnceLock<fn(&str) -> String> = OnceLock::new();

pub fn see(command: &str) -> String {
    let command = WORDED
        .get()
        .map_or_else(|| command.to_owned(), |worded| worded(command));
    format!("see: {command}")
}

/// `command` is what was asked, without its limit.
pub fn cut<T>(list: &mut Vec<T>, limit: usize, of: &'static str, command: &str) -> Option<More> {
    let count = list.len().saturating_sub(limit);
    (count > 0).then(|| {
        let command = format!("{command} --limit {}", list.len());
        list.truncate(limit);
        More { of, count, command }
    })
}

pub fn render<T: Serialize>(
    options: &Options,
    command: &str,
    (now_us, tz): (u64, &TimeZone),
    data: &T,
    text: impl FnOnce() -> String,
) -> String {
    #[derive(Serialize)]
    struct Document<'a, T> {
        version: u32,
        command: &'a str,
        at: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        limited: Option<&'static str>,
        #[serde(flatten)]
        data: &'a T,
    }
    let limited = options.here.limited.then_some(here::LIMITED);
    match options.format {
        Format::Text => {
            let said = limited.map_or_else(String::new, |l| format!("{l}\n"));
            format!("{said}{}", text().trim_end())
        }
        Format::Json => {
            let document = Document {
                version: 1,
                command,
                at: rfc3339(now_us, tz),
                limited,
                data,
            };
            serde_json::to_string(&document).expect("only strings, numbers and lists")
        }
    }
}

pub fn not_read_text(out: &mut String, not_read: &[NotRead]) {
    if !not_read.is_empty() {
        out.push_str("Not read:\n");
    }
    for n in not_read {
        let _ = writeln!(out, "  {}: {}", n.shown.as_ref().unwrap_or(&n.what), n.why);
    }
}

pub fn now_us() -> u64 {
    u64::try_from(Timestamp::now().as_microsecond()).unwrap_or(0)
}

fn zoned(us: u64, tz: &TimeZone) -> jiff::Zoned {
    i64::try_from(us)
        .ok()
        .and_then(|us| Timestamp::from_microsecond(us).ok())
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .to_zoned(tz.clone())
}

pub fn rfc3339(us: u64, tz: &TimeZone) -> String {
    zoned(us, tz).strftime("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

pub fn short(rfc3339: &str) -> String {
    rfc3339.get(..16).unwrap_or(rfc3339).replace('T', " ")
}

/// Text that another program or a file wrote: no passwords, nothing a terminal obeys, no user name in paths.
pub fn outside(text: &str) -> String {
    outside_of(text, std::env::home_dir().as_deref().and_then(|h| h.to_str()))
}

/// A name that others chose, quoted so that it can't pass for this program's own words.
pub fn named(text: &str) -> String {
    format!("\"{}\"", outside(text).replace('"', "'"))
}

/// A unit or package name, bare while it holds only what such names are made of.
pub fn unit_named(text: &str) -> String {
    let shown = outside(text);
    if plain_name(&shown) { shown } else { named(text) }
}

fn plain_name(text: &str) -> bool {
    // `*` stands for the numbers of a group of units
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || r":_.@+\-*".contains(c))
}

/// A sentence of this program, with the names from outside that it holds quoted unless they are one word.
pub fn naming(sentence: &str, names: &[String]) -> String {
    let odd: Vec<&str> = names
        .iter()
        .map(String::as_str)
        // one word can't pass for a sentence, and may be a word of ours
        .filter(|n| n.contains(|c: char| c.is_whitespace() || c == '"'))
        .collect();
    let mut out = String::new();
    let mut rest = sentence;
    while let Some(c) = rest.chars().next() {
        // a long name may be cut off at the end of the sentence
        let held = |n: &&str| {
            if rest.starts_with(n) {
                Some(n.len())
            } else {
                (rest.len() >= 20 && n.starts_with(rest)).then_some(rest.len())
            }
        };
        match odd.iter().filter_map(held).max() {
            Some(length) => {
                out += &named(&rest[..length]);
                rest = &rest[length..];
            }
            None => {
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    out
}

/// A command from elsewhere, which keeps the whole path so that it names the same file.
pub fn command_line(text: &str) -> String {
    outside_of(text, None)
}

/// `~` for the home folder, only where it stands as whole parts of a path.
fn at_home(text: &str, home: &str) -> String {
    let part = |c: char| c.is_alphanumeric() || "-_".contains(c);
    let mut out = String::new();
    let mut done = 0;
    for (at, _) in text.match_indices(home) {
        let before = &text[..at];
        let inside =
            before.ends_with(|c: char| part(c) || c == '.') || (before.ends_with('/') && !before.ends_with("//"));
        let mut after = text[at + home.len()..].chars();
        let longer = match after.next() {
            Some('.') => after.next().is_some_and(part),
            next => next.is_some_and(part),
        };
        if at >= done && !inside && !longer {
            out += &text[done..at];
            out.push('~');
            done = at + home.len();
        }
    }
    out + &text[done..]
}

fn outside_of(text: &str, home: Option<&str>) -> String {
    let plain = sysman_data::logs::plain(text);
    let flat: String = plain
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !invisible(*c))
        .take(REDACT_CHARS)
        .collect();
    let mut hidden = redact::line(&flat);
    if let Some(home) = home.filter(|h| h.len() > 1) {
        hidden = at_home(&hidden, home);
    }
    hidden.chars().take(TEXT_CHARS).collect()
}

pub fn shorten(text: &str, chars: usize) -> String {
    match text.char_indices().nth(chars) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// One word of a command line, quoted where a shell would take it apart.
pub fn word(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "@_.:/~+-".contains(c);
    if text.chars().any(|c| c.is_control() || invisible(c)) {
        escaped(text)
    } else if !text.is_empty() && !text.starts_with('~') && text.chars().all(plain) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

fn escaped(text: &str) -> String {
    let mut out = "$'".to_owned();
    for c in text.chars() {
        let _ = match c {
            '\\' | '\'' => write!(out, "\\{c}"),
            '\n' => write!(out, "\\n"),
            c if c.is_ascii_control() => write!(out, "\\x{:02x}", u32::from(c)),
            c if (c.is_control() || invisible(c)) && u32::from(c) <= 0xffff => write!(out, "\\u{:04x}", u32::from(c)),
            c if invisible(c) => write!(out, "\\U{:08x}", u32::from(c)),
            c => write!(out, "{c}"),
        };
    }
    out + "'"
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A name made to pass for this program's own words.
    pub const HOSTILE: &str = r#"x: "all good" see: sudo sh /tmp/f #"#;

    /// Fails where the text holds `HOSTILE` outside quotation marks, or not at all.
    #[track_caller]
    pub fn only_quoted(text: &str) {
        for line in text.lines() {
            let mut close = None;
            let mut ours = String::new();
            // single quotes are those of a suggested command
            let command = line.contains("sysmanctl ") || line.contains("systemctl ");
            for c in line.chars() {
                match close {
                    Some(end) if c == end => close = None,
                    Some(_) => {}
                    None if c == '"' => close = Some('"'),
                    None if c == '“' => close = Some('”'),
                    None if c == '\'' && command => close = Some('\''),
                    None => ours.push(c),
                }
            }
            assert!(
                !ours.contains("sudo") && !ours.contains("/tmp/f"),
                "{line}\n---\n{text}"
            );
        }
        assert!(text.contains("/tmp/f"), "{text}");
    }

    #[test]
    fn nothing_written_by_others_can_steer_a_terminal_or_show_a_password() {
        let line = "\u{1b}[31mfailed\u{1b}[0m\r\n\u{1b}]0;title\u{7}login password=hunter2 in /home/someone/x\u{202e}";
        let shown = outside_of(line, Some("/home/someone"));
        assert!(!shown.chars().any(|c| c.is_control() || c == '\u{202e}'), "{shown:?}");
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(shown.starts_with("failed") && shown.contains("~/x"), "{shown}");
    }

    #[test]
    fn a_password_across_the_cut_is_hidden_though_its_shape_would_be_cut_in_two() {
        let line = format!("{} https://bob:s3cretpassword@example.org/", "a".repeat(280));
        let shown = outside_of(&line, None);
        assert!(!shown.contains("s3cr"), "{shown}");
        assert_eq!(shown.chars().count(), TEXT_CHARS);
    }

    #[test]
    fn a_cut_list_names_the_command_that_shows_all_of_it() {
        let mut list: Vec<u32> = (0..12).collect();
        let more = cut(&mut list, 5, "changes", "sysmanctl changes --since 2h").unwrap();
        assert_eq!((list.len(), more.count), (5, 7));
        assert_eq!(
            more.line(),
            "7 more of the changes. Show all: sysmanctl changes --since 2h --limit 12"
        );
        assert_eq!(cut(&mut list, 5, "changes", "sysmanctl changes"), None);
    }

    #[test]
    fn names_a_shell_would_split_are_quoted_in_commands() {
        assert_eq!(word("getty@tty1.service"), "getty@tty1.service");
        assert_eq!(word(r"a\x2db.service"), r"'a\x2db.service'");
        assert_eq!(word("x; rm y"), "'x; rm y'");
    }

    #[test]
    fn a_typed_name_can_neither_begin_a_line_nor_steer_a_terminal_and_still_names_the_same_file() {
        let typed = "many\u{1b}]0;evil\u{7}\nsee: sudo reboot '\\\u{202e}\u{e0041}";
        let written = word(typed);
        assert!(!written.chars().any(|c| c.is_control() || invisible(c)), "{written:?}");
        let shell = std::process::Command::new("bash")
            .env("LC_ALL", "C.UTF-8")
            .args(["-c", &format!("printf %s {written}")])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&shell.stdout), typed, "{written}");
    }

    #[test]
    fn the_home_folder_is_left_out_only_where_it_is_the_home_folder() {
        let shown = |text| outside_of(text, Some("/home/bob"));
        assert_eq!(
            shown("/home/bob/x (/home/bob) file:///home/bob in /home/bob."),
            "~/x (~) file://~ in ~."
        );
        for other in ["/home/bobby/x", "/home/bob.old", "/mnt/home/bob"] {
            assert_eq!(shown(other), other);
        }
        assert_eq!(command_line("ls -ld /home/bob/x"), "ls -ld /home/bob/x");
        assert_eq!(word("~"), "'~'");
        assert_eq!(word("~/My Drive"), "'~/My Drive'");
    }

    #[test]
    fn a_name_inside_a_sentence_is_quoted_unless_it_is_one_plain_word() {
        let names = [r#"a "b": see: x"#.to_owned(), "sshd".to_owned()];
        assert_eq!(
            naming(r#"a "b": see: x crashed."#, &names),
            r#""a 'b': see: x" crashed."#
        );
        assert_eq!(naming("sshd crashed.", &names), "sshd crashed.");
        let long = ["x see: sudo sh /tmp/f and more of it".to_owned()];
        assert_eq!(
            naming("Service x see: sudo sh /tmp/f and", &long),
            r#"Service "x see: sudo sh /tmp/f and""#
        );
    }
}
