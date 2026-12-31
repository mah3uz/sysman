use std::cmp::Reverse;

use anyhow::Result;
use gpui::{Hsla, SharedString};
use gpui_kit_assets::IconName;
use rusqlite::{OptionalExtension, Params, params};
use serde_json::Value;

use crate::data::desktop::Behind;
use crate::data::history::History;
use crate::data::marks;
use crate::ui::context::{Link, Subject};
use crate::ui::shell::Tab;
use crate::ui::theme::Theme;

/// Declared most severe first, so ordering by kind ranks events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    CriticalAlert,
    Crash,
    /// A boot that ended with no shutdown recorded: a hang, a panic, a forced reset or a power cut.
    UncleanEnd,
    Oom,
    Alert,
    /// A second account with UID 0, or a new SSH key.
    AccountRisk,
    RestartLoop,
    UnitFailed,
    Port,
    Account,
    Packages,
    /// Read from the journal and the adapters' counters for the Network screen, never stored.
    LinkDrop,
    Boot,
    Shutdown,
    Suspend,
    Resume,
    /// Kept by `sysman mark`, never in the history.
    Mark,
}

impl Kind {
    fn parse(kind: &str, data: &Value) -> Option<Self> {
        Some(match kind {
            "alert" if data["severity"] == "critical" => Self::CriticalAlert,
            "alert" => Self::Alert,
            "crash" => Self::Crash,
            "oom" => Self::Oom,
            "unit_failed" => Self::UnitFailed,
            "restart_loop" => Self::RestartLoop,
            "packages" => Self::Packages,
            "account" if data["severity"] == "warning" => Self::AccountRisk,
            "account" => Self::Account,
            "port" => Self::Port,
            "boot" => Self::Boot,
            "boot_end" if data["clean"].as_bool() == Some(false) => Self::UncleanEnd,
            "boot_end" => Self::Shutdown,
            "suspend" => Self::Suspend,
            "resume" => Self::Resume,
            _ => return None,
        })
    }

    /// Worth a row in Recent events; boots and sleep only mark the charts.
    pub fn notable(self) -> bool {
        self <= Self::Packages
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::CriticalAlert | Self::Alert => IconName::Bell,
            Self::Crash => IconName::Skull,
            Self::UncleanEnd => IconName::TriangleAlert,
            Self::Oom => IconName::MemoryStick,
            Self::RestartLoop => IconName::RefreshCw,
            Self::UnitFailed => IconName::CircleX,
            Self::Packages => IconName::Blocks,
            Self::Port => IconName::Radio,
            Self::Account | Self::AccountRisk => IconName::UserCog,
            Self::LinkDrop => IconName::Unplug,
            Self::Boot => IconName::Play,
            Self::Shutdown | Self::Suspend | Self::Resume => IconName::Pause,
            Self::Mark => IconName::Bookmark,
        }
    }

    pub fn color(self, t: &Theme) -> Hsla {
        match self {
            Self::CriticalAlert | Self::Crash | Self::Oom => t.red,
            Self::Alert
            | Self::AccountRisk
            | Self::UncleanEnd
            | Self::RestartLoop
            | Self::UnitFailed
            | Self::LinkDrop => t.orange,
            Self::Port | Self::Account | Self::Packages | Self::Mark => t.blue,
            _ => t.text_secondary,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub t: i64,
    pub kind: Kind,
    pub summary: SharedString,
    pub alert: Option<Alert>,
    pub port: Option<u16>,
    /// Whose name its words have.
    pub behind: Option<Behind>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    pub rule: String,
    pub active: bool,
}

impl Event {
    pub fn t_us(&self) -> u64 {
        self.t.max(0) as u64 * 1_000_000
    }

    fn active(&self) -> bool {
        self.alert.as_ref().is_some_and(|a| a.active)
    }

    /// An alert that has ended: shown as past.
    pub fn over(&self) -> bool {
        self.alert.as_ref().is_some_and(|a| !a.active)
    }

    /// Where clicking it leads: a full disk where it can be cleared, the rest at its time.
    pub fn screen(&self) -> (Tab, Link) {
        if matches!(self.kind, Kind::Account | Kind::AccountRisk) {
            return (Tab::Logs, Link::about(Subject::Accounts, self.t_us()));
        }
        if let Some(port) = self.port {
            return (Tab::Network, Subject::Port(port).into());
        }
        let charted = |chart: &str| {
            let subject = Subject::Series(chart.into());
            (Tab::Explorer, Link::about(subject, self.t_us()))
        };
        match self.alert.as_ref().map(|a| a.rule.as_str()) {
            Some("memory") => charted("memory_used"),
            Some("drive_temp") => charted("storage_temps"),
            Some("disk_space") if self.active() => (Tab::Disk, Link::default()),
            Some(rule) if rule == "disk_space" || rule.starts_with("custom.") => (Tab::Explorer, Link::at(self.t_us())),
            _ => (Tab::Logs, Link::at(self.t_us())),
        }
    }
}

/// Events in `[from, to)`, oldest first; `None` when the collector predates the `events` table.
pub fn between(history: &History, from: i64, to: i64) -> Result<Option<Vec<Event>>> {
    query(
        history,
        "SELECT t, kind, summary, data FROM events WHERE t >= ?1 AND t < ?2 ORDER BY t, kind",
        params![from, to],
    )
}

/// Adds the user's own marks of `[from, to)` to what a chart draws.
pub fn with_marks(events: &mut Vec<Event>, from: i64, to: i64) {
    let marks = marks::read(&marks::path()).into_iter();
    events.extend(marks.filter(|m| (from..to).contains(&m.t)).map(|m| Event {
        t: m.t,
        kind: Kind::Mark,
        summary: if m.words.is_empty() {
            "Marked".into()
        } else {
            format!("Marked: {}", m.words).into()
        },
        alert: None,
        port: None,
        behind: None,
    }));
    events.sort_by_key(|e| e.t);
}

/// The data of each account or key change in `[from, to)`, with its time.
pub fn account_changes(history: &History, from: i64, to: i64) -> Result<Vec<(i64, Value)>> {
    let mut stmt = history
        .conn()
        .prepare_cached("SELECT t, data FROM events WHERE kind = 'account' AND t >= ?1 AND t < ?2 ORDER BY t")?;
    let rows = stmt.query_map(params![from, to], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
    let parsed = |(t, data): (i64, String)| (t, serde_json::from_str(&data).unwrap_or(Value::Null));
    Ok(rows.map(|row| row.map(parsed)).collect::<rusqlite::Result<_>>()?)
}

/// The newest row of this kind and key, at the time of what it tells: a crash's row keeps the time of the first one.
pub fn one(history: &History, kind: &str, key: &str) -> Result<Option<Event>> {
    let rows = query(
        history,
        "SELECT COALESCE(json_extract(data, '$.died'), json_extract(data, '$.last_on'), t), kind, summary, data
         FROM events WHERE kind = ?1 AND key = ?2 ORDER BY t DESC LIMIT 1",
        params![kind, key],
    )?;
    Ok(rows.and_then(|mut rows| rows.pop()))
}

/// Alerts not yet ended, however long ago they fired.
pub fn active_alerts(history: &History) -> Result<Vec<Event>> {
    // A scan is fine: the table holds a few thousand rows.
    let alerts = query(
        history,
        "SELECT t, kind, summary, data FROM events WHERE kind = 'alert'",
        params![],
    )?;
    Ok(alerts.unwrap_or_default().into_iter().filter(Event::active).collect())
}

fn query(history: &History, sql: &str, params: impl Params) -> Result<Option<Vec<Event>>> {
    let conn = history.conn();
    let exists = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'events'",
            [],
            |_| Ok(()),
        )
        .optional()?;
    if exists.is_none() {
        return Ok(None);
    }
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map(params, |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (t, kind, summary, data) = row?;
        let data = serde_json::from_str(&data).unwrap_or(Value::Null);
        if let Some(kind) = Kind::parse(&kind, &data) {
            let summary = match kind {
                Kind::UncleanEnd => unclean_end(&data),
                _ => summary,
            };
            let alert = matches!(kind, Kind::Alert | Kind::CriticalAlert).then(|| Alert {
                rule: data["rule"].as_str().unwrap_or_default().to_string(),
                // Only an explicit null, so a row we can't read is never pinned for good.
                active: data.get("ended").is_some_and(Value::is_null),
            });
            let of_one = matches!(
                kind,
                Kind::Crash | Kind::Oom | Kind::UnitFailed | Kind::RestartLoop | Kind::Port
            );
            out.push(Event {
                t,
                kind,
                behind: Behind::of(&data).filter(|_| of_one),
                summary: summary.into(),
                alert,
                port: data["port"]
                    .as_u64()
                    .filter(|_| kind == Kind::Port)
                    .and_then(|p| p.try_into().ok()),
            });
        }
    }
    Ok(Some(out))
}

/// What is known of a boot's end without shutdown: only that, unless the collector found more.
fn unclean_end(data: &Value) -> String {
    let certainty = match data["certainty"].as_str() {
        Some("confirmed") => Some("journal confirms an unclean end".to_string()),
        Some("ended_while_suspended") => Some("ended while suspended".to_string()),
        _ => None,
    };
    let reason = data["reset_reason"]
        .as_str()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| format!("reset reason: {r}"));
    std::iter::once("Ended without shutdown".to_string())
        .chain(certainty)
        .chain(reason)
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The `n` rows most worth a look: active alerts, then notable events; each most severe first, newest first within a kind.
pub fn worst<'a>(events: &'a [Event], active: &'a [Event], n: usize) -> Vec<&'a Event> {
    let mut rows: Vec<&Event> = active.iter().collect();
    rows.extend(events.iter().filter(|e| e.kind.notable() && !e.active()));
    rows.sort_by_key(|e| (!e.active(), e.kind, Reverse(e.t)));
    rows.truncate(n);
    rows
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;

    fn history(schema: &str) -> (tempfile::TempDir, History) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        Connection::open(&path).unwrap().execute_batch(schema).unwrap();
        let history = History::open(&path).unwrap();
        (dir, history)
    }

    #[test]
    fn a_database_from_before_events_reads_as_unavailable_not_as_an_error() {
        let (_dir, h) = history("CREATE TABLE series (id INTEGER PRIMARY KEY, path TEXT);");
        assert_eq!(between(&h, 0, 100).unwrap(), None);
        assert_eq!(active_alerts(&h).unwrap(), []);
    }

    #[test]
    fn rows_in_the_window_come_back_typed_with_how_the_boot_ended() {
        let rows = r#"INSERT INTO events VALUES
            (10, 'boot_end', 'a', 'a', 'Boot ended without a shutdown', '{"clean": false}'),
            (20, 'boot_end', 'b', 'b', 'Shut down', '{"clean": true}'),
            (30, 'crash', 'c', 'b', 'foo crashed (SIGSEGV)', '{"comm": "foo"}'),
            (40, 'someday', 'd', 'b', 'A kind this build does not know', '{}'),
            (100, 'oom', 'e', 'b', 'Out of memory', '{}');"#;
        let (_dir, h) = history(&format!("{}{rows}", schema::db::SCHEMA));
        let got = between(&h, 0, 100).unwrap().unwrap();
        let kinds: Vec<_> = got.iter().map(|e| (e.t, e.kind)).collect();
        assert_eq!(
            kinds,
            [(10, Kind::UncleanEnd), (20, Kind::Shutdown), (30, Kind::Crash)],
            "an unknown kind is skipped and `to` is exclusive"
        );
        assert_eq!(
            got[0].summary, "Ended without shutdown",
            "a missing shutdown record is not proof the power was cut"
        );
        assert_eq!(got[2].t_us(), 30_000_000, "Logs opens at microseconds");
    }

    #[test]
    fn an_event_is_of_the_program_or_service_it_names_and_of_no_other() {
        let rows = r#"INSERT INTO events VALUES
            (1, 'crash', 'a', 'b', '', '{"comm": "Web Content", "exe": "/opt/web/web", "unit": "x.service"}'),
            (2, 'oom', 'b', 'b', '', '{"unit": "x.service"}'),
            (3, 'port', 'c', 'b', '', '{"program": "/usr/bin/web", "name": "web", "unit": null}'),
            (4, 'port', 'd', 'b', '', '{"program": null, "name": "A program", "unit": null}'),
            (5, 'packages', 'e', 'b', '', '{"command": "pacman -Syu"}');"#;
        let (_dir, h) = history(&format!("{}{rows}", schema::db::SCHEMA));
        let program = |name: &str, exe: &str| {
            let (name, exe) = (name.to_owned(), exe.to_owned());
            Some(Behind::Program { name, exe })
        };
        let got = between(&h, 0, 100).unwrap().unwrap();
        let got: Vec<_> = got.into_iter().map(|e| e.behind).collect();
        let unit = Some(Behind::Unit("x.service".into()));
        let expected = [
            program("Web Content", "/opt/web/web"),
            unit,
            program("web", "/usr/bin/web"),
            None,
            None,
        ];
        assert_eq!(got, expected);
    }

    #[test]
    fn the_worst_list_ranks_by_severity_and_leaves_out_boots_and_sleep() {
        let e = |t, kind| Event {
            t,
            kind,
            summary: SharedString::default(),
            alert: None,
            port: None,
            behind: None,
        };
        let events = [
            e(1, Kind::Packages),
            e(2, Kind::Boot),
            e(3, Kind::UnitFailed),
            e(4, Kind::Crash),
            e(5, Kind::Suspend),
            e(6, Kind::Crash),
            e(7, Kind::UncleanEnd),
        ];
        let got: Vec<_> = worst(&events, &[], 4).iter().map(|e| (e.t, e.kind)).collect();
        assert_eq!(
            got,
            [
                (6, Kind::Crash),
                (4, Kind::Crash),
                (7, Kind::UncleanEnd),
                (3, Kind::UnitFailed)
            ],
            "a crash outranks a newer unclean end; packages fall off the end"
        );
    }

    fn alert_rows(rows: &str) -> (tempfile::TempDir, History) {
        history(&format!("{}INSERT INTO events VALUES {rows};", schema::db::SCHEMA))
    }

    fn titles(events: &[&Event]) -> Vec<String> {
        events.iter().map(|e| e.summary.to_string()).collect()
    }

    #[test]
    fn an_active_alert_leads_however_old_and_an_ended_one_ranks_as_the_past_event_it_is() {
        let (_dir, h) = alert_rows(
            r#"(5, 'alert', 'a', 'b', 'old and active', '{"rule":"memory","severity":"normal","ended":null}'),
               (500, 'alert', 'b', 'b', 'ended', '{"rule":"disk_space","severity":"normal","ended":600}'),
               (550, 'crash', 'c', 'b', 'crash', '{}'),
               (700, 'alert', 'd', 'b', 'critical and active', '{"rule":"drive_temp","severity":"critical","ended":null}')"#,
        );
        let ranged = between(&h, 100, 1000).unwrap().unwrap();
        let active = active_alerts(&h).unwrap();
        assert_eq!(
            titles(&worst(&ranged, &active, 5)),
            ["critical and active", "old and active", "crash", "ended"],
            "the old active one is listed although outside the range, and the in-range one only once"
        );
        let over: Vec<_> = worst(&ranged, &active, 5).iter().map(|e| e.over()).collect();
        assert_eq!(over, [false, false, false, true]);
    }

    #[test]
    fn an_alert_row_with_unknown_or_missing_fields_is_still_listed_and_never_pinned() {
        let (_dir, h) = alert_rows(
            r#"(1, 'alert', 'a', 'b', 'odd severity', '{"severity":"dire","ended":null}'),
               (2, 'alert', 'b', 'b', 'no fields', '{}'),
               (3, 'alert', 'c', 'b', 'not json', 'nonsense')"#,
        );
        let ranged = between(&h, 0, 10).unwrap().unwrap();
        let active = active_alerts(&h).unwrap();
        assert_eq!(
            titles(&worst(&ranged, &active, 5)),
            ["odd severity", "not json", "no fields"]
        );
        assert_eq!(active.iter().map(|e| e.kind).collect::<Vec<_>>(), [Kind::Alert]);
        assert_eq!(ranged[2].screen().0, Tab::Logs);
    }

    #[test]
    fn a_new_key_outranks_an_ordinary_account_change_and_both_open_the_accounts_view() {
        let (_dir, h) = history(&format!(
            r#"{}INSERT INTO events VALUES
                (9, 'account', 'a', NULL, 'New account bo', '{{"severity":"normal"}}'),
                (5, 'account', 'b', NULL, 'New SSH key for ana: x', '{{"severity":"warning"}}')"#,
            schema::db::SCHEMA
        ));
        let events = between(&h, 0, 10).unwrap().unwrap();
        let rows = worst(&events, &[], 2);
        assert_eq!(titles(&rows), ["New SSH key for ana: x", "New account bo"]);
        for row in rows {
            let (tab, link) = row.screen();
            assert_eq!((tab, link.subject), (Tab::Logs, Some(Subject::Accounts)));
        }
    }

    #[test]
    fn an_opened_port_is_listed_and_leads_to_that_port_where_it_listens() {
        let (_dir, h) = history(&format!(
            r#"{}INSERT INTO events VALUES
                (5, 'port', 'tcp:8080:x', NULL, 'web opened TCP port 8080 to the network', '{{"port":8080}}')"#,
            schema::db::SCHEMA
        ));
        let events = between(&h, 0, 10).unwrap().unwrap();
        let rows = worst(&events, &[], 2);
        assert_eq!(titles(&rows), ["web opened TCP port 8080 to the network"]);
        let (tab, link) = rows[0].screen();
        assert_eq!((tab, link.subject), (Tab::Network, Some(Subject::Port(8080))));
    }

    #[test]
    fn an_alert_opens_the_screen_for_its_rule() {
        for (rule, tab) in [
            ("disk_space", Tab::Disk),
            ("drive_health", Tab::Logs),
            ("drive_temp", Tab::Explorer),
            ("memory", Tab::Explorer),
            ("custom.cpu-hot", Tab::Explorer),
        ] {
            let (_dir, h) = alert_rows(&format!(
                r#"(1, 'alert', 'a', 'b', 't', '{{"rule":"{rule}","ended":null}}')"#
            ));
            assert_eq!(active_alerts(&h).unwrap()[0].screen().0, tab, "{rule}");
        }
    }

    #[test]
    fn a_disk_that_was_full_opens_at_that_time_and_one_that_is_full_where_it_can_be_cleared() {
        let (_dir, h) = alert_rows(r#"(1, 'alert', 'a', 'b', 't', '{"rule":"disk_space","ended":5}')"#);
        let (tab, link) = between(&h, 0, 10).unwrap().unwrap()[0].screen();
        assert_eq!((tab, link.at_us), (Tab::Explorer, Some(1_000_000)));
    }

    #[test]
    fn an_unclean_end_says_what_the_collector_could_confirm() {
        let data = |j: &str| serde_json::from_str::<Value>(j).unwrap();
        assert_eq!(
            unclean_end(&data(
                r#"{"clean": false, "certainty": "confirmed", "reset_reason": "thermal trip"}"#
            )),
            "Ended without shutdown · journal confirms an unclean end · reset reason: thermal trip"
        );
        assert_eq!(
            unclean_end(&data(r#"{"clean": false, "certainty": "ended_while_suspended"}"#)),
            "Ended without shutdown · ended while suspended"
        );
        assert_eq!(
            unclean_end(&data(
                r#"{"clean": false, "certainty": "unconfirmed", "reset_reason": " "}"#
            )),
            "Ended without shutdown"
        );
    }

    // a chart shows what was marked where the user can set it beside the readings, and only in its own span
    #[test]
    fn marks_of_the_span_join_the_events_in_order_of_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("marks.json");
        marks::INSTEAD.set(path.clone());
        for (t, words) in [(50, "froze"), (5, ""), (500, "later")] {
            marks::add(&path, t, words).unwrap();
        }
        let suspend = Event {
            t: 20,
            kind: Kind::Suspend,
            summary: "".into(),
            alert: None,
            port: None,
            behind: None,
        };
        let mut events = vec![suspend];
        with_marks(&mut events, 0, 100);
        let got: Vec<_> = events.iter().map(|e| (e.t, e.kind, &e.summary[..])).collect();
        let want = [
            (5, Kind::Mark, "Marked"),
            (20, Kind::Suspend, ""),
            (50, Kind::Mark, "Marked: froze"),
        ];
        assert_eq!(got, want);
        assert!(!Kind::Mark.notable(), "a mark is no fault to list beside the crashes");
    }
}
