use std::fs;
use std::io::{self, IsTerminal};
use std::os::fd::AsFd;
use std::path::Path;
use std::time::{Duration, Instant};

use journal::files::text::{clean, clean_str};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use schema::db::ASKED_KEY_MAX;
use serde::{Deserialize, Serialize};

use crate::data::events;
use crate::data::history::{History, db_path};
use crate::data::open_files::start_time;
use crate::ui::context::{Link, Subject};
use crate::ui::shell::Tab;

pub const TEXT_MAX: usize = 64 * 1024;
const TOKEN_MAX: usize = 1024;
const UNIT_MAX: usize = 255;
/// From 2000 to 2100: outside of it a number is no time of a log.
const TIMES: std::ops::RangeInclusive<u64> = 946_684_800..=4_102_444_800;
const GONE: &str = "That event is not in sysman's history. It may have been deleted, or be too old.";
const UNIT_KINDS: [&str; 11] = [
    "service",
    "socket",
    "timer",
    "mount",
    "automount",
    "swap",
    "target",
    "path",
    "slice",
    "scope",
    "device",
];

/// Carried out only by way of `destination`, so nothing another program asks can start, answer or change anything.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Raise,
    Open(Screen),
    Ask(About),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Screen {
    Disk,
    Processes,
    Logs,
    Explorer,
    Port(u16),
    LogsAt(Moment),
}

impl Screen {
    pub fn port(name: &str) -> Option<Self> {
        let port = name.strip_prefix("port:")?.parse().ok()?;
        (port != 0).then_some(Self::Port(port))
    }

    pub fn logs_at(name: &str) -> Option<Self> {
        let seconds = name.strip_prefix("logs:")?;
        if !seconds.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(Self::LogsAt(Moment::try_from(seconds.parse::<u64>().ok()?).ok()?))
    }
}

/// Unix seconds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "u64")]
pub struct Moment(u64);

impl TryFrom<u64> for Moment {
    type Error = &'static str;

    fn try_from(seconds: u64) -> Result<Self, Self::Error> {
        TIMES
            .contains(&seconds)
            .then_some(Self(seconds))
            .ok_or("that is not a time")
    }
}

/// The kinds of the history that a notification is about.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Alert,
    Oom,
    Port,
    Crash,
    BootEnd,
}

impl EventKind {
    pub fn named(name: &str) -> Option<Self> {
        [Self::Alert, Self::Oom, Self::Port, Self::Crash, Self::BootEnd]
            .into_iter()
            .find(|kind| kind.name() == name)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Alert => "alert",
            Self::Oom => "oom",
            Self::Port => "port",
            Self::Crash => "crash",
            Self::BootEnd => "boot_end",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct EventKey(String);

impl TryFrom<String> for EventKey {
    type Error = &'static str;

    fn try_from(key: String) -> Result<Self, Self::Error> {
        if key.is_empty() || key.len() > ASKED_KEY_MAX || key.chars().any(char::is_control) {
            return Err("that is not the key of an event");
        }
        Ok(Self(key))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum About {
    Nothing,
    Question(Text),
    Unit { name: UnitName, user: bool },
    Process { pid: u32, start_time: u64 },
    Event { kind: EventKind, key: EventKey },
}

impl Request {
    pub fn destination(self) -> Option<(Tab, Link)> {
        self.arrive(&db_path()).0
    }

    /// Where it leads, and what to tell the user when what it names is not there.
    pub fn arrive(self, history: &Path) -> (Option<(Tab, Link)>, Option<&'static str>) {
        let mut at_us = None;
        let mut missing = None;
        let (tab, subject) = match self {
            Self::Raise => return (None, None),
            Self::Open(Screen::Disk) => (Tab::Disk, None),
            Self::Open(Screen::Processes) => (Tab::Processes, None),
            Self::Open(Screen::Logs) => (Tab::Logs, None),
            Self::Open(Screen::LogsAt(Moment(seconds))) => {
                at_us = Some(seconds * 1_000_000);
                (Tab::Logs, None)
            }
            Self::Open(Screen::Explorer) => (Tab::Explorer, None),
            Self::Open(Screen::Port(port)) => (Tab::Network, Some(Subject::Port(port))),
            Self::Ask(About::Nothing) => (Tab::Help, None),
            Self::Ask(About::Question(Text(text))) => (Tab::Help, Some(Subject::Question(text))),
            Self::Ask(About::Unit { name, user }) => (Tab::Help, Some(Subject::Unit { name: name.0, user })),
            Self::Ask(About::Process { pid, start_time }) => {
                let comm = fs::read(format!("/proc/{pid}/comm"))
                    .ok()
                    .map(|name| clean(name.trim_ascii_end()));
                let comm = comm.unwrap_or_else(|| format!("process {pid}"));
                let instance = Some((pid, start_time));
                (Tab::Help, Some(Subject::Process { comm, instance }))
            }
            Self::Ask(About::Event { kind, key }) => {
                let found = History::open(history).and_then(|h| events::one(&h, kind.name(), &key.0));
                match found {
                    Ok(Some(event)) => {
                        at_us = Some(event.t_us());
                        (Tab::Help, Some(Subject::Event(event.summary.to_string().into())))
                    }
                    _ => {
                        missing = Some(GONE);
                        (Tab::Help, None)
                    }
                }
            }
        };
        // every field is named, so that a new one is decided on here before a request can carry it
        let link = Link {
            range: None,
            at_us,
            subject,
        };
        (Some((tab, link)), missing)
    }

    pub fn process(pid: u32) -> Option<Self> {
        let start_time = start_time(pid)?;
        Some(Self::Ask(About::Process { pid, start_time }))
    }
}

/// Someone else's words: bounded, and with nothing in them that a terminal acts on or that reorders the text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "String")]
pub struct Text(String);

impl From<String> for Text {
    fn from(text: String) -> Self {
        Self::with_note(&text, None)
    }
}

impl Text {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn of(text: &str) -> Option<Self> {
        Some(Self::from(text.to_owned())).filter(|t| !t.0.is_empty())
    }

    fn with_note(text: &str, note: Option<&str>) -> Self {
        let cut = cut();
        let note = if text.len() > TEXT_MAX {
            Some(cut.as_str())
        } else {
            note
        };
        let note = note.map(|n| format!("\n[{n}]")).unwrap_or_default();
        let text = &text[..text.floor_char_boundary(TEXT_MAX - note.len())];
        let lines: Vec<String> = text.split('\n').map(clean_str).collect();
        let mut text = lines.join("\n");
        text.retain(
            |c| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'),
        );
        let text = text.trim();
        Self(if text.is_empty() {
            String::new()
        } else {
            format!("{text}{note}")
        })
    }
}

fn cut() -> String {
    format!("Only the first {} KB were taken.", TEXT_MAX / 1024)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct UnitName(String);

impl TryFrom<String> for UnitName {
    type Error = String;

    fn try_from(mut name: String) -> Result<Self, String> {
        if !name
            .rsplit_once('.')
            .is_some_and(|(_, kind)| UNIT_KINDS.contains(&kind))
        {
            name.push_str(".service");
        }
        let fits = |c: char| c.is_ascii_alphanumeric() || ":-_.\\@".contains(c);
        if name.len() > UNIT_MAX || name.starts_with(['.', '-']) || !name.chars().all(fits) {
            return Err("that is not the name of a service".into());
        }
        Ok(Self(name))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Token(String);

impl TryFrom<String> for Token {
    type Error = &'static str;

    /// A longer one does not fit a Wayland message, and a NUL in one cannot be sent: either would end the program.
    fn try_from(token: String) -> Result<Self, Self::Error> {
        if token.is_empty() || token.len() > TOKEN_MAX || token.chars().any(char::is_control) {
            return Err("that is not an activation token");
        }
        Ok(Self(token))
    }
}

impl Token {
    pub fn from_environment() -> Option<Self> {
        let given = |name| Self::try_from(std::env::var(name).ok()?).ok();
        given("XDG_ACTIVATION_TOKEN").or_else(|| given("DESKTOP_STARTUP_ID"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    Whole,
    Full,
    Late,
}

const WAIT: Duration = Duration::from_secs(60);
/// A desktop may start programs with a standard input that nobody writes to or closes.
const WAIT_UNSEEN: Duration = Duration::from_secs(2);

/// The text another program writes to this one, or `None` when a person sits there or nothing came.
pub fn from_standard_input() -> Option<Text> {
    let input = io::stdin();
    if input.is_terminal() {
        return None;
    }
    let first = if io::stderr().is_terminal() { WAIT } else { WAIT_UNSEEN };
    let (bytes, end) = take(&input, first, WAIT).unwrap_or_else(|e| {
        eprintln!("sysman: could not read standard input: {e}");
        (Vec::new(), End::Whole)
    });
    let note = match end {
        End::Whole => None,
        End::Full => Some(cut()),
        End::Late if bytes.is_empty() => Some(format!("Nothing arrived within {} seconds.", first.as_secs())),
        End::Late => Some(format!(
            "Only what arrived within {} seconds was taken.",
            WAIT.as_secs()
        )),
    };
    if let Some(note) = &note {
        eprintln!("sysman: standard input: {note}");
    }
    let text = Text::with_note(&String::from_utf8_lossy(&bytes), note.as_deref());
    Some(text).filter(|t| !t.0.is_empty())
}

fn take(input: impl AsFd, first: Duration, whole: Duration) -> io::Result<(Vec<u8>, End)> {
    let begun = Instant::now();
    let mut bytes = Vec::new();
    let mut part = [0; 8192];
    loop {
        let limit = if bytes.is_empty() { first } else { whole };
        let left = limit.saturating_sub(begun.elapsed());
        let ready = {
            let mut fds = [PollFd::new(&input, PollFlags::IN)];
            match poll(&mut fds, Some(&Timespec::try_from(left).map_err(io::Error::other)?)) {
                Err(rustix::io::Errno::INTR) => continue,
                ready => ready?,
            }
        };
        if ready == 0 {
            return Ok((bytes, End::Late));
        }
        // not through a buffer, which would hold what `poll` then waits for
        let n = match rustix::io::read(&input, &mut part) {
            Err(rustix::io::Errno::INTR) => continue,
            n => n?,
        };
        if n == 0 {
            return Ok((bytes, End::Whole));
        }
        bytes.extend_from_slice(&part[..n]);
        if bytes.len() > TEXT_MAX {
            bytes.truncate(TEXT_MAX);
            return Ok((bytes, End::Full));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{PipeWriter, Write, pipe};
    use std::os::fd::OwnedFd;
    use std::thread;

    use super::*;

    const SOON: Duration = Duration::from_millis(150);
    const LONG: Duration = Duration::from_secs(20);

    fn read(write: impl FnOnce(PipeWriter) + Send + 'static, first: Duration, whole: Duration) -> (Vec<u8>, End) {
        let (reader, writer) = pipe().unwrap();
        thread::spawn(move || write(writer));
        take(OwnedFd::from(reader), first, whole).unwrap()
    }

    fn text(json: &str) -> String {
        serde_json::from_value::<Text>(json.into()).unwrap().0
    }

    #[test]
    fn standard_input_is_read_to_its_end_but_never_waited_for_without_end() {
        let slow = |mut w: PipeWriter| {
            w.write_all(b"one ").unwrap();
            thread::sleep(SOON * 2);
            w.write_all(b"two").unwrap();
        };
        assert_eq!(read(slow, SOON, LONG), (b"one two".to_vec(), End::Whole));
        let silent = |w: PipeWriter| {
            thread::sleep(LONG);
            drop(w);
        };
        assert_eq!(read(silent, SOON, LONG), (vec![], End::Late));
        let begun = Instant::now();
        let endless = |mut w: PipeWriter| {
            while w.write_all(b".").is_ok() {
                thread::sleep(SOON / 10);
            }
        };
        let (some, end) = read(endless, LONG, SOON * 2);
        assert!(!some.is_empty() && end == End::Late);
        assert!(begun.elapsed() < LONG / 2);
    }

    #[test]
    fn a_flood_on_standard_input_is_cut() {
        let flood = |mut w: PipeWriter| while w.write_all(&[b'x'; 4096]).is_ok() {};
        let (bytes, end) = read(flood, LONG, LONG);
        assert_eq!((bytes.len(), end), (TEXT_MAX, End::Full));
    }

    #[test]
    fn text_from_outside_is_bounded_and_says_that_it_was_cut_however_it_arrives() {
        let long = "é\u{1b}\"\n".repeat(TEXT_MAX);
        let got = text(&long);
        assert!(got.len() <= TEXT_MAX);
        assert!(got.ends_with("[Only the first 64 KB were taken.]"));
        assert_eq!(text(&got), got, "once more on the other side changes nothing");
        // what is not text grows when it is replaced
        let Text(got) = Text::with_note(&String::from_utf8_lossy(&vec![0xff; TEXT_MAX]), None);
        assert!(got.len() <= TEXT_MAX && got.ends_with("taken.]"));
        assert_eq!(text("short"), "short");
    }

    #[test]
    fn nothing_in_a_text_acts_on_a_terminal_or_changes_how_it_reads() {
        assert_eq!(text("\u{1b}[31mred\u{1b}[0m\ta\u{0}b\r\nnext\u{7}"), "red\tab\nnext");
        assert_eq!(text("rm \u{202e}fdp.txt\u{2066}\u{200b}"), "rm fdp.txt");
        assert_eq!(Text::of(" \u{1b}[0m\n \u{200b}"), None);
    }

    #[test]
    fn a_port_from_a_notification_leads_to_connections_and_nothing_else_is_a_port() {
        let open = Screen::port("port:8080").unwrap();
        let (tab, link) = Request::Open(open).destination().unwrap();
        assert_eq!((tab, link.subject), (Tab::Network, Some(Subject::Port(8080))));
        for bad in ["port:", "port:0", "port:65536", "port:x", "8080", "disk"] {
            assert_eq!(Screen::port(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_service_is_named_and_nothing_else() {
        let name = |n: &str| UnitName::try_from(n.to_owned()).map(|n| n.0);
        assert_eq!(name("bluetooth").unwrap(), "bluetooth.service");
        assert_eq!(name("fstrim.timer").unwrap(), "fstrim.timer");
        assert_eq!(name("org.gnome.Shell").unwrap(), "org.gnome.Shell.service");
        assert_eq!(name(r"dev-disk\x2dby.device").unwrap(), r"dev-disk\x2dby.device");
        for bad in ["", "a b", "../a", "a/b", "--now", "a\n", "é", &"a".repeat(300)] {
            assert!(name(bad).is_err(), "{bad:?}");
            assert!(serde_json::from_value::<UnitName>(bad.into()).is_err());
        }
    }

    #[test]
    fn a_token_that_would_end_the_program_is_refused() {
        let token = |t: &str| serde_json::from_value::<Token>(t.into());
        assert_eq!(token("gnome-shell/1_TIME5").unwrap().as_str(), "gnome-shell/1_TIME5");
        for bad in ["", "a\0b", "a\n", &"a".repeat(TOKEN_MAX + 1)] {
            assert!(token(bad).is_err());
        }
    }

    #[test]
    fn a_process_is_known_by_its_number_and_its_start() {
        let me = std::process::id();
        let Some(Request::Ask(About::Process { pid, start_time })) = Request::process(me) else {
            panic!("this process runs")
        };
        let now = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_secs();
        assert!(pid == me && start_time <= now + 1 && start_time > now - 3600);
        assert_eq!(Request::process(u32::MAX), None);
        let gone = Request::Ask(About::Process {
            pid: u32::MAX,
            start_time,
        });
        let (tab, link) = gone.destination().unwrap();
        let subject = Subject::Process {
            comm: format!("process {}", u32::MAX),
            instance: Some((u32::MAX, start_time)),
        };
        assert_eq!((tab, link), (Tab::Help, subject.into()));
    }

    fn about(json: &str) -> Result<Request, serde_json::Error> {
        serde_json::from_str(json)
    }

    #[test]
    fn a_request_can_name_an_event_only_in_the_one_way() {
        assert!(about(r#"{"ask":{"event":{"kind":"boot_end","key":"b"}}}"#).is_ok());
        let long = "k".repeat(ASKED_KEY_MAX + 1);
        assert!(EventKey::try_from("k".repeat(ASKED_KEY_MAX)).is_ok());
        for wrong in [
            r#"{"ask":{"event":{"kind":"exec","key":"k"}}}"#.to_owned(),
            r#"{"ask":{"event":{"kind":"crash","key":""}}}"#.to_owned(),
            r#"{"ask":{"event":{"kind":"crash","key":"a\nb"}}}"#.to_owned(),
            r#"{"ask":{"event":{"kind":"crash","key":"a\u001bb"}}}"#.to_owned(),
            format!(r#"{{"ask":{{"event":{{"kind":"crash","key":"{long}"}}}}}}"#),
            r#"{"ask":{"event":{"kind":"crash"}}}"#.to_owned(),
            r#"{"ask":{"event":{"kind":"crash","key":"k","send":true}}}"#.to_owned(),
            r#"{"ask":{"event":{"kind":"crash","key":"k"}},"answer":"allow"}"#.to_owned(),
            r#"{"quiet":{"rule":"memory","for":"good"}}"#.to_owned(),
            r#"{"open":{"logs_at":0}}"#.to_owned(),
            r#"{"open":{"logs_at":99999999999}}"#.to_owned(),
        ] {
            assert!(about(&wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_time_for_the_log_is_digits_within_reason() {
        let open = Screen::logs_at("logs:1799000000").unwrap();
        let (tab, link) = Request::Open(open).destination().unwrap();
        assert_eq!((tab, link), (Tab::Logs, Link::at(1_799_000_000_000_000)));
        for wrong in [
            "logs",
            "logs:",
            "logs:0",
            "logs:-1",
            "logs:+1799000000",
            "logs: 1799000000",
            "logs:1799000000;id",
            "logs:1.5e9",
            "logs:99999999999999999999",
        ] {
            assert_eq!(Screen::logs_at(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn an_event_is_asked_about_as_its_row_says_and_one_that_is_gone_is_said_to_be() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let rows = r#"INSERT INTO events VALUES
            (100, 'crash', 'c', 'b', 'web crashed (SIGSEGV)', '{"died": 500}'),
            (200, 'boot_end', 'b', 'b', 'Shut down', '{"clean": false, "last_on": 190}'),
            (10, 'port', 'p', 'b', 'old', '{}'),
            (20, 'port', 'p', 'b', 'web opened TCP port 80', '{}');"#;
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(&format!("{}{rows}", schema::db::SCHEMA))
            .unwrap();
        let ask = |kind, key: &str| {
            let key = EventKey::try_from(key.to_owned()).unwrap();
            Request::Ask(About::Event { kind, key }).arrive(&path)
        };
        let found = |at: u64, summary: &str| {
            let subject = Subject::Event(Text::of(summary).unwrap());
            (Some((Tab::Help, Link::about(subject, at * 1_000_000))), None)
        };
        assert_eq!(
            ask(EventKind::Crash, "c"),
            found(500, "web crashed (SIGSEGV)"),
            "when it last crashed"
        );
        assert_eq!(ask(EventKind::BootEnd, "b"), found(190, "Ended without shutdown"));
        assert_eq!(ask(EventKind::Port, "p"), found(20, "web opened TCP port 80"));
        let empty = (Some((Tab::Help, Link::default())), Some(GONE));
        assert_eq!(ask(EventKind::Crash, "deleted"), empty);
        assert_eq!(ask(EventKind::Oom, "c"), empty, "another kind with that key");
        let key = EventKey::try_from("c".to_owned()).unwrap();
        let gone = Request::Ask(About::Event {
            kind: EventKind::Crash,
            key,
        });
        assert_eq!(gone.arrive(&dir.path().join("none.db")), empty);
    }
}
