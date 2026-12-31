use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use schema::history::{CRASH_LOG, Delete, Deletion, History, KINDS};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use store::{Erase, Kind};

/// The collector itself waits up to 5 s for its database.
const TIMEOUT: Duration = Duration::from_secs(15);
const HOUR: i64 = 3600;
const DAY: i64 = 86400;

pub fn all_kinds() -> impl Iterator<Item = &'static str> {
    KINDS.into_iter().chain([CRASH_LOG])
}

#[derive(Debug, Clone, PartialEq)]
pub enum Problem {
    NotRunning,
    TooOld,
    /// It may have taken the request, so its state has to be asked for.
    Silent,
    Refused(String),
}

/// Asks for a delete. `Ok` means that it was taken on, not that it is done.
pub fn ask(socket: Option<&Path>, delete: &Delete) -> Result<Deletion, Problem> {
    let mut request = json!(delete);
    if let Value::Object(fields) = &mut request {
        fields.retain(|_, v| !v.is_null());
        fields.insert("cmd".into(), "delete".into());
    }
    match exchange(socket, &request)? {
        Reply::Deletion(job) => Ok(job),
        Reply::Error { error } => Err(refusal(&error)),
    }
}

/// The last delete, unless there never was one.
pub fn status(socket: Option<&Path>) -> Result<Option<Deletion>, Problem> {
    match exchange(socket, &json!({"cmd": "delete_status"}))? {
        Reply::Deletion(job) => Ok(Some(job)),
        Reply::Error { error } if error == "no such delete" => Ok(None),
        Reply::Error { error } => Err(refusal(&error)),
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Reply {
    Deletion(Deletion),
    Error { error: String },
}

pub(crate) fn exchange<T: DeserializeOwned>(socket: Option<&Path>, request: &Value) -> Result<T, Problem> {
    let mut stream = socket
        .and_then(|path| UnixStream::connect(path).ok())
        .ok_or(Problem::NotRunning)?;
    let mut line = String::new();
    let answered = stream
        .set_read_timeout(Some(TIMEOUT))
        .and_then(|()| stream.write_all(format!("{request}\n").as_bytes()))
        .and_then(|()| BufReader::new(stream).read_line(&mut line));
    match answered {
        Err(e) if e.kind() == ErrorKind::BrokenPipe => Err(Problem::NotRunning),
        Err(_) | Ok(0) => Err(Problem::Silent),
        Ok(_) => serde_json::from_str(&line)
            .map_err(|_| Problem::Refused("The collector gave an answer this version does not understand.".into())),
    }
}

fn refusal(error: &str) -> Problem {
    let said = |text: &str| Problem::Refused(text.into());
    if error.starts_with("unknown command") {
        Problem::TooOld
    } else if error.contains("is still running") {
        said("Another delete is still running. Nothing more was deleted.")
    } else if error.contains("still being converted") {
        said(CONVERTING)
    } else if error.contains("busy just now") {
        said("The history is busy just now. Nothing was deleted; try again in a minute.")
    } else {
        Problem::Refused(format!("Nothing was deleted: {}.", error.trim_end_matches('.')))
    }
}

pub const CONVERTING: &str = "The history of an older version is still being converted. Deleting works once that is \
                              done; it goes on by itself.";

/// What is about to be asked for: some kinds, from `from` until before `to`, each open where it is missing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    pub kinds: Vec<&'static str>,
    pub from: Option<i64>,
    pub to: Option<i64>,
}

#[derive(Debug, PartialEq)]
pub enum Room {
    /// The collector has not counted yet.
    Unknown,
    /// As far as it is known, nothing of this is recorded.
    Nothing,
    /// Only the crash log goes, and it keeps its size.
    Same,
    About(u64),
    Within(u64),
}

impl Plan {
    pub fn everything(&self) -> bool {
        self.from.is_none() && self.to.is_none()
    }

    pub fn has(&self, kind: &str) -> bool {
        self.kinds.contains(&kind)
    }

    pub fn request(&self) -> Delete {
        let all = all_kinds().all(|k| self.has(k));
        Delete {
            kinds: (!all).then(|| self.kinds.iter().map(|k| (*k).to_owned()).collect()),
            from: self.from,
            to: self.to,
        }
    }

    /// The time the collector will really delete of a kind, as an average goes when any part of it does.
    pub fn applied(&self, kind: &str) -> (Option<i64>, Option<i64>) {
        let whole = |t: i64| -> (i64, i64) {
            let times = |kind| {
                let (kinds, from, to) = (vec![kind], t, t);
                Erase { kinds, from, to }.times(kind).unwrap_or((t, t))
            };
            match kind {
                "minutes" => times(Kind::Minute),
                "quarters" => times(Kind::Quarter),
                "processes" => times(Kind::ProcMinute),
                "connections" => (t - t.rem_euclid(HOUR), t + (-t).rem_euclid(HOUR)),
                _ => (t, t),
            }
        };
        (self.from.map(|t| whole(t).0), self.to.map(|t| whole(t).1))
    }

    /// How much space comes back. Only whole kinds have been counted, so a part of one has no number.
    pub fn room(&self, history: Option<&History>) -> Room {
        let kinds: Vec<&str> = self.kinds.iter().copied().filter(|k| *k != CRASH_LOG).collect();
        if kinds.is_empty() {
            return Room::Same;
        }
        let (mut bytes, mut whole, mut any) = (0, true, false);
        for kind in kinds {
            let Some(kept) = history.and_then(|h| h.kinds.get(kind)) else {
                return Room::Unknown;
            };
            let Some(oldest) = kept.oldest else {
                bytes += if self.everything() { kept.bytes } else { 0 };
                continue;
            };
            if self.to.is_some_and(|to| to <= oldest) {
                continue;
            }
            any = true;
            bytes += kept.bytes;
            whole &= self.to.is_none() && self.from.is_none_or(|from| from <= oldest);
        }
        match (any, whole) {
            (false, _) => Room::Nothing,
            (true, true) => Room::About(bytes),
            (true, false) => Room::Within(bytes),
        }
    }

    /// The oldest reading there is of the chosen kinds, where the collector has counted.
    pub fn oldest(&self, history: Option<&History>) -> Option<i64> {
        let kinds = &history?.kinds;
        self.kinds.iter().filter_map(|k| kinds.get(*k)?.oldest).min()
    }

    /// Names the button: how much time goes, and of what.
    pub fn action(&self, history: Option<&History>, now: i64) -> String {
        let one = match self.kinds.as_slice() {
            [one] => Some(noun(one)),
            _ => None,
        };
        let what = one.unwrap_or("history");
        if self.everything() {
            return match one {
                Some("the crash log") => "Delete the crash log".into(),
                _ if one.is_none() && self.kinds.len() <= KINDS.len() => {
                    format!("Delete all of these {} kinds", self.kinds.len())
                }
                _ => format!("Delete all {what}"),
            };
        }
        let end = self.to.unwrap_or(now).min(now);
        let from = match (self.from, self.oldest(history)) {
            (Some(from), Some(oldest)) => Some(from.max(oldest)),
            (from, oldest) => from.or(oldest),
        };
        match from.filter(|from| *from < end) {
            Some(from) => format!("Delete {} of {what}", length(end - from)),
            None => format!("Delete this time of {what}"),
        }
    }
}

fn noun(kind: &str) -> &'static str {
    match kind {
        "points" => "details",
        "minutes" => "minutes",
        "quarters" => "quarter hours",
        "processes" => "process history",
        "connections" => "connections",
        "events" => "events",
        _ => "the crash log",
    }
}

/// The start of the day that was `days` ago, by the calendar: a day in which the clock is changed is not 24 hours.
pub fn days_ago(days: u32, now: i64, tz: &TimeZone) -> Option<i64> {
    let today = Timestamp::from_second(now).ok()?.to_zoned(tz.clone()).date();
    let day = today.checked_sub(i64::from(days).days()).ok()?;
    Some(day.to_zoned(tz.clone()).ok()?.timestamp().as_second())
}

/// In the unit a person would use; the exact times stand beside it.
pub fn length(seconds: i64) -> String {
    let (n, one, many) = match seconds {
        ..120 => (seconds, "second", "seconds"),
        120..7200 => ((seconds + 30) / 60, "minute", "minutes"),
        7200..172_800 => ((seconds + HOUR / 2) / HOUR, "hour", "hours"),
        _ => ((seconds + DAY / 2) / DAY, "day", "days"),
    };
    crate::format::plural(n.max(0) as usize, one, many)
}

#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(not(test), allow(dead_code, unused_imports))]
pub mod tests {
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::thread;

    use schema::history::{DeletionState, Kept};

    use super::*;

    /// A collector that writes down every request and answers it with what `answer` says.
    pub(crate) struct Fake {
        dir: tempfile::TempDir,
        asked: Arc<Mutex<Vec<Value>>>,
        answer: Arc<Mutex<Value>>,
    }

    impl Fake {
        pub(crate) fn new(answer: Value) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let listener = UnixListener::bind(dir.path().join("sysman.sock")).unwrap();
            let (asked, answer) = (Arc::<Mutex<Vec<Value>>>::default(), Arc::new(Mutex::new(answer)));
            let (seen, says) = (asked.clone(), answer.clone());
            thread::spawn(move || {
                for stream in listener.incoming() {
                    let mut stream = stream.unwrap();
                    let mut line = String::new();
                    BufReader::new(stream.try_clone().unwrap())
                        .read_line(&mut line)
                        .unwrap();
                    seen.lock().unwrap().push(serde_json::from_str(&line).unwrap());
                    let answer = says.lock().unwrap().clone();
                    if !answer.is_null() {
                        writeln!(stream, "{answer}").unwrap();
                    }
                }
            });
            Self { dir, asked, answer }
        }

        pub(crate) fn socket(&self) -> PathBuf {
            self.dir.path().join("sysman.sock")
        }

        pub(crate) fn answers(&self, answer: Value) {
            *self.answer.lock().unwrap() = answer;
        }

        /// The deletes asked for; asking how one is going changes nothing.
        pub(crate) fn deletes(&self) -> Vec<Value> {
            let asked = self.asked.lock().unwrap();
            asked.iter().filter(|r| r["cmd"] == "delete").cloned().collect()
        }
    }

    pub(crate) fn job(id: u64, state: DeletionState) -> Deletion {
        Deletion {
            id,
            state,
            kinds: all_kinds().map(Into::into).collect(),
            from: None,
            to: 1_798_632_000,
            applied: all_kinds().map(|k| (k.into(), (None, 1_798_632_000))).collect(),
            asked: 1_798_632_000,
            rows: 0,
            log_lines: 0,
            freed_bytes: 0,
            pause_ms: 0,
            error: None,
        }
    }

    pub(crate) fn history(kinds: &[(&str, u64, Option<i64>)]) -> History {
        History {
            limit_bytes: 500 << 20,
            limit_set: false,
            used_bytes: 100 << 20,
            disk_free_bytes: 50 << 30,
            reduced: false,
            converting: false,
            kinds: kinds
                .iter()
                .map(|(kind, bytes, oldest)| {
                    let (bytes, oldest) = (*bytes, *oldest);
                    ((*kind).into(), Kept { bytes, oldest })
                })
                .collect(),
        }
    }

    fn plan(kinds: &[&'static str], from: Option<i64>, to: Option<i64>) -> Plan {
        let kinds = kinds.to_vec();
        Plan { kinds, from, to }
    }

    fn every() -> Vec<&'static str> {
        all_kinds().collect()
    }

    fn at(text: &str) -> i64 {
        text.parse::<jiff::Zoned>().unwrap().timestamp().as_second()
    }

    #[test]
    fn everything_is_asked_for_without_a_kind_or_a_time_and_a_part_names_both() {
        let fake = Fake::new(json!(job(1, DeletionState::Deleting)));
        let socket = fake.socket();
        ask(Some(&socket), &plan(&every(), None, None).request()).unwrap();
        ask(Some(&socket), &plan(&every(), None, Some(500)).request()).unwrap();
        ask(
            Some(&socket),
            &plan(&["events", "crash_log"], Some(100), Some(500)).request(),
        )
        .unwrap();
        assert_eq!(
            fake.deletes(),
            [
                json!({"cmd": "delete"}),
                json!({"cmd": "delete", "to": 500}),
                json!({"cmd": "delete", "kinds": ["events", "crash_log"], "from": 100, "to": 500}),
            ],
            "the collector refuses a field it does not know, and takes a missing kind for all"
        );
    }

    #[test]
    fn older_than_some_days_ends_at_a_midnight_also_when_the_clock_was_changed_since() {
        // 30 times 24 hours would take an hour of a day that was to be kept, or leave one of a day that was to go
        let tz = TimeZone::get("Europe/Berlin").unwrap();
        let now = at("2026-11-10T09:30:00[Europe/Berlin]");
        assert_eq!(days_ago(30, now, &tz), Some(at("2026-10-11T00:00:00[Europe/Berlin]")));
        assert_ne!(now - now.rem_euclid(DAY) - 30 * DAY, days_ago(30, now, &tz).unwrap());
        let now = at("2026-04-02T00:10:00[Europe/Berlin]");
        assert_eq!(days_ago(7, now, &tz), Some(at("2026-03-26T00:00:00[Europe/Berlin]")));
        assert_eq!(
            days_ago(0, now, &tz),
            Some(at("2026-04-02T00:00:00[Europe/Berlin]")),
            "just after midnight today is short, not yesterday"
        );
    }

    #[test]
    fn the_times_shown_are_the_ones_the_collector_applies() {
        // the same rounding as in the collector, or the question would promise something else than what is done
        let from = at("2026-12-30T23:52:10[UTC]");
        let to = at("2026-12-31T00:07:31[UTC]");
        let some = plan(&every(), Some(from), Some(to));
        let expect = |a: &str, b: &str| {
            let day = |t: &str| at(&format!("2026-12-{t}[UTC]"));
            (Some(day(a)), Some(day(b)))
        };
        assert_eq!(some.applied("points"), (Some(from), Some(to)));
        assert_eq!(some.applied("events"), (Some(from), Some(to)));
        assert_eq!(some.applied("minutes"), expect("30T23:52:00", "31T00:08:00"));
        assert_eq!(some.applied("processes"), expect("30T23:52:00", "31T00:08:00"));
        assert_eq!(some.applied("quarters"), expect("30T23:45:00", "31T00:15:00"));
        assert_eq!(some.applied("connections"), expect("30T23:00:00", "31T01:00:00"));
        let whole = at("2026-12-31T00:00:00[UTC]");
        let older = plan(&every(), None, Some(whole));
        assert!(all_kinds().all(|k| older.applied(k) == (None, Some(whole))));
    }

    #[test]
    fn only_a_whole_kind_has_a_number_and_a_part_only_a_most() {
        let h = history(&[
            ("points", 40, Some(1000)),
            ("minutes", 30, Some(500)),
            ("quarters", 20, Some(500)),
            ("processes", 10, Some(900)),
            ("connections", 5, None),
            ("events", 1, Some(100)),
        ]);
        let room = |p: Plan| p.room(Some(&h));
        assert_eq!(room(plan(&every(), None, None)), Room::About(106));
        assert_eq!(
            room(plan(&["events"], Some(50), None)),
            Room::About(1),
            "from before all of it"
        );
        assert_eq!(room(plan(&every(), None, Some(700))), Room::Within(51));
        assert_eq!(room(plan(&["points"], None, Some(700))), Room::Nothing);
        assert_eq!(room(plan(&["crash_log"], None, None)), Room::Same);
        assert_eq!(plan(&["events"], None, None).room(None), Room::Unknown);
        assert_eq!(
            plan(&["events", "points"], None, None).room(Some(&history(&[("points", 40, Some(1))]))),
            Room::Unknown,
            "a sum that leaves one out would be a guess"
        );
    }

    #[test]
    fn the_button_says_how_much_goes_and_of_what() {
        let day = 86400;
        let now = 200 * day;
        let h = history(&[("quarters", 1, Some(80 * day)), ("events", 1, Some(120 * day))]);
        let action = |p: Plan| p.action(Some(&h), now);
        assert_eq!(action(plan(&every(), None, None)), "Delete all history");
        assert_eq!(
            action(plan(&every(), None, Some(170 * day))),
            "Delete 90 days of history",
            "what there is, not what could be"
        );
        assert_eq!(
            action(plan(&["events"], None, Some(170 * day))),
            "Delete 50 days of events"
        );
        assert_eq!(
            action(plan(&every(), Some(now - 5400), Some(now + day))),
            "Delete 90 minutes of history"
        );
        assert_eq!(action(plan(&["crash_log"], None, None)), "Delete the crash log");
        assert_eq!(
            action(plan(&["events", "points"], None, None)),
            "Delete all of these 2 kinds"
        );
        assert_eq!(action(plan(&["events"], None, Some(day))), "Delete this time of events");
    }

    #[test]
    fn a_refusal_is_told_in_words_and_an_older_collector_apart() {
        let fake = Fake::new(json!({"error": "delete 4 is still running"}));
        let said = |error: &str| {
            fake.answers(json!({ "error": error }));
            match ask(Some(&fake.socket()), &Delete::default()).unwrap_err() {
                Problem::Refused(text) => text,
                other => panic!("{error}: {other:?}"),
            }
        };
        assert!(said("delete 4 is still running").starts_with("Another delete"));
        assert!(
            said("a history from an older version is still being converted; delete again once that is done")
                .contains("older version")
        );
        assert!(said("the history is busy just now; nothing was deleted, try again in a minute").contains("a minute"));
        assert_eq!(
            said("disk I/O error"),
            "Nothing was deleted: disk I/O error.",
            "its own reason"
        );
        fake.answers(json!({"error": "unknown command \"delete\"; known: meta, latest"}));
        assert_eq!(ask(Some(&fake.socket()), &Delete::default()), Err(Problem::TooOld));
        assert_eq!(status(Some(&fake.socket())), Err(Problem::TooOld));
        fake.answers(json!({"error": "no such delete"}));
        assert_eq!(status(Some(&fake.socket())), Ok(None));
    }

    #[test]
    fn a_collector_that_hangs_up_may_have_taken_the_request() {
        // "nothing was deleted" would be a guess there
        let fake = Fake::new(Value::Null);
        assert_eq!(ask(Some(&fake.socket()), &Delete::default()), Err(Problem::Silent));
        assert_eq!(ask(None, &Delete::default()), Err(Problem::NotRunning));
        let gone = fake.dir.path().join("other.sock");
        assert_eq!(ask(Some(&gone), &Delete::default()), Err(Problem::NotRunning));
    }
}
