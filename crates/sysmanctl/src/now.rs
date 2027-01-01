use std::fmt::Write;

use jiff::tz::TimeZone;
use serde::Serialize;
use sysman_data::insights::Severity;
use sysman_data::now::{Item, Kind, Now, Subject, Target, Verdict};
use sysman_data::units::{Id, log};

use crate::common::{self, More, NotRead, Options, Report, named, naming, outside, rfc3339, short, unit_named, word};
use crate::here::{Here, REFUSED};

pub const HELP: &str = "sysmanctl now [--limit N] [--json]
What needs attention now, worst first, with what shows it and a command that shows the same.
What you dismissed is listed apart and does not count.
Example: sysmanctl now";

pub const LIMIT: usize = 10;
const LINES: usize = 3;

#[derive(Debug, Serialize)]
pub struct Quoted {
    pub label: &'static str,
    pub at: String,
    pub quoted: String,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub severity: String,
    pub kind: String,
    pub text: String,
    #[serde(skip)]
    shown: String,
    pub evidence: Vec<String>,
    pub quoted: Vec<Quoted>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub see: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Data {
    pub verdict: String,
    pub items: Vec<Entry>,
    pub more: Option<More>,
    pub dismissed: Vec<Entry>,
    pub checked: Vec<String>,
    pub not_read: Vec<NotRead>,
}

#[derive(Default)]
pub struct Failure {
    pub facts: Vec<String>,
    pub said: Vec<(u64, String)>,
    pub unread: Option<String>,
}

fn failure(name: &str, user: bool) -> Failure {
    let id = Id {
        name: name.to_owned(),
        user,
    };
    let uid = rustix::process::getuid().as_raw();
    match log::failed(&id, uid, None, None) {
        Ok(Some(failed)) => from_run(&failed, &TimeZone::system()),
        Ok(None) => Failure::default(),
        Err(log::LogError::NotPermitted) => Failure {
            unread: Some("Only your own journal can be read".into()),
            ..Failure::default()
        },
        Err(log::LogError::Failed(why)) => Failure {
            unread: Some(why),
            ..Failure::default()
        },
    }
}

fn from_run(failed: &log::Failed, tz: &TimeZone) -> Failure {
    let mut facts = Vec::new();
    let status = failed.status.map(|s| format!(" (status {s})")).unwrap_or_default();
    if !failed.result.is_empty() {
        let at = match failed.end_us {
            0 => String::new(),
            us => format!(" at {}", short(&rfc3339(us, tz))),
        };
        facts.push(format!("ended with {}{status}{at}", outside(&failed.result)));
    }
    if failed.dependency {
        facts.push("never ran: something it needs did not start".into());
    }
    if failed.too_often {
        facts.push("was started too often and given up".into());
    }
    let own: Vec<_> = failed.said.iter().filter(|s| !s.by_manager).collect();
    let said = own[own.len().saturating_sub(LINES)..]
        .iter()
        .map(|s| (s.t_us, s.text.clone()))
        .collect();
    Failure {
        facts,
        said,
        unread: None,
    }
}

fn severity_name(severity: Severity) -> &'static str {
    match severity {
        Severity::Critical => "critical",
        Severity::Warning => "warning",
        Severity::Advisory => "advisory",
    }
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::FailedUnit => "failed_unit",
        Kind::Alert => "alert",
        Kind::MemoryPressure => "memory_pressure",
        Kind::MemoryKills => "memory_kills",
        Kind::Crashes => "crashes",
        Kind::FailedSignIns => "failed_sign_ins",
        Kind::DiskFilling => "disk_filling",
        Kind::Restart => "restart",
        Kind::Clock => "clock",
    }
}

fn verdict_name(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Attention => "attention",
        Verdict::Fine => "fine",
        Verdict::Partly => "partly",
        Verdict::Unknown => "unknown",
    }
}

/// The item's sentence with the names in it quoted.
fn sentence(item: &Item) -> String {
    let text = outside(&item.text);
    match (&item.target, item.kind) {
        (Target::Unit { name, .. }, _) => naming(&text, &[outside(name)]),
        (Target::Alert(_), _) => named(&text),
        (Target::Mount(mount), _) => match text.strip_prefix(&outside(mount)) {
            Some(rest) => format!("{}{rest}", named(mount)),
            None => named(&text),
        },
        // a list of names after the count
        (Target::Times { .. }, Kind::Crashes | Kind::MemoryKills) => listed(&text, "24 hours: ", named),
        (_, Kind::Restart) => listed(&text, "finish updating ", unit_named),
        _ => text,
    }
}

fn listed(text: &str, after: &str, quote: fn(&str) -> String) -> String {
    let Some((start, list)) = text.split_once(after) else {
        return text.to_owned();
    };
    let (list, others) = match list.strip_suffix(" and others") {
        Some(list) => (list, " and others"),
        None => (list, ""),
    };
    let names: Vec<String> = list.split(", ").map(quote).collect();
    format!("{start}{after}{}{others}", names.join(", "))
}

fn entry(item: &Item, failed: &Failure, tz: &TimeZone) -> Entry {
    let since = |us: u64| {
        let local = rfc3339(us, tz);
        word(&local[..19].replace('T', " "))
    };
    let at = |us: u64| short(&rfc3339(us, tz));
    let mut evidence = failed.facts.clone();
    let see = match &item.target {
        Target::Unit { name, user } => {
            let of = if *user { " --user" } else { "" };
            Some(format!("systemctl{of} status {}", word(&outside(name))))
        }
        Target::Alert(event) => {
            evidence.push(format!("raised at {}", at(event.t_us())));
            event.alert.as_ref().and_then(|a| match a.rule.as_str() {
                "disk_space" => Some("df -h".into()),
                "memory" => Some("free -h".into()),
                _ => None,
            })
        }
        Target::Times { from_us, to_us, .. } => {
            evidence.push(if from_us == to_us {
                format!("at {}", at(*from_us))
            } else {
                format!("between {} and {}", at(*from_us), at(*to_us))
            });
            match item.kind {
                Kind::Crashes => Some(format!("coredumpctl list --since {}", since(*from_us))),
                Kind::MemoryKills => Some(format!("journalctl -k --since {}", since(*from_us))),
                Kind::FailedSignIns => Some(format!(
                    "journalctl SYSLOG_FACILITY=4 SYSLOG_FACILITY=10 --since {}",
                    since(*from_us)
                )),
                _ => None,
            }
        }
        Target::Mount(mount) => Some(format!("sysmanctl why {}", word(mount))),
        Target::None => match item.kind {
            Kind::MemoryPressure => Some("cat /proc/pressure/memory".into()),
            Kind::Restart => Some("uname -r".into()),
            Kind::Clock => Some("timedatectl status".into()),
            _ => None,
        },
    };
    Entry {
        severity: severity_name(item.severity).into(),
        kind: kind_name(item.kind).into(),
        text: outside(&item.text),
        shown: sentence(item),
        evidence,
        quoted: failed
            .said
            .iter()
            .map(|(t, message)| Quoted {
                label: "log",
                at: rfc3339(*t, tz),
                quoted: outside(message),
            })
            .collect(),
        see,
    }
}

fn data(now: &Now, limit: usize, tz: &TimeZone, failed: impl Fn(&str, bool) -> Failure) -> Data {
    let mut items: Vec<&Item> = now.items.iter().collect();
    let more = common::cut(&mut items, limit, "items", "sysmanctl now");
    let mut not_read: Vec<NotRead> = now
        .checked
        .iter()
        .filter_map(|c| Some(NotRead::new(c.subject.label(), outside(c.unread.as_ref()?))))
        .collect();
    let items = items
        .into_iter()
        .map(|item| {
            let failure = match &item.target {
                Target::Unit { name, user } => failed(name, *user),
                _ => Failure::default(),
            };
            if let (Target::Unit { name, .. }, Some(why)) = (&item.target, &failure.unread) {
                not_read.push(NotRead::of_name("log of ", name, outside(why), unit_named));
            }
            entry(item, &failure, tz)
        })
        .collect();
    Data {
        verdict: verdict_name(now.verdict()).into(),
        items,
        more,
        dismissed: now
            .dismissed
            .iter()
            .map(|item| entry(item, &Failure::default(), tz))
            .collect(),
        checked: now
            .checked
            .iter()
            .filter(|c| c.unread.is_none())
            .map(|c| c.subject.label().to_owned())
            .collect(),
        not_read,
    }
}

fn text(data: &Data) -> String {
    let mut out = String::new();
    let total = data.items.len() + data.more.as_ref().map_or(0, |m| m.count);
    match total {
        0 if data.checked.is_empty() => out.push_str("Nothing could be checked.\n"),
        0 => out.push_str("Nothing needs attention in what could be checked.\n"),
        1 => out.push_str("1 thing needs attention.\n"),
        n => {
            let _ = writeln!(out, "{n} things need attention.");
        }
    }
    for item in &data.items {
        let _ = writeln!(out, "- {}: {}", item.severity, item.shown);
        for fact in &item.evidence {
            let _ = writeln!(out, "  {fact}");
        }
        for q in &item.quoted {
            let _ = writeln!(out, "  {}: \"{}\"", q.label, q.quoted.replace('"', "'"));
        }
        if let Some(see) = &item.see {
            let _ = writeln!(out, "  {}", common::see(see));
        }
    }
    if let Some(more) = &data.more {
        let _ = writeln!(out, "{}", more.line());
    }
    if !data.dismissed.is_empty() {
        out.push_str("Dismissed by the user:\n");
        for item in &data.dismissed {
            let _ = writeln!(out, "- {}", item.shown);
        }
    }
    if !data.checked.is_empty() {
        let _ = writeln!(out, "Checked: {}.", data.checked.join(", "));
    }
    common::not_read_text(&mut out, &data.not_read);
    out
}

fn report(now: &Now, options: &Options, now_us: u64, tz: &TimeZone, failed: impl Fn(&str, bool) -> Failure) -> Report {
    let data = data(now, options.limit.unwrap_or(LIMIT), tz, failed);
    Report {
        answered: now.verdict() != Verdict::Unknown,
        text: common::render(options, "now", (now_us, tz), &data, || text(&data)),
    }
}

fn say_refused(now: &mut Now, here: &Here) {
    for check in &mut now.checked {
        let refused = match check.subject {
            Subject::SystemUnits => here.system_bus_refused,
            Subject::UserUnits => here.session_bus_refused,
            _ => false,
        };
        if let (true, Some(why)) = (refused, &mut check.unread) {
            *why = REFUSED.into();
        }
    }
}

pub fn run(options: &Options) -> Report {
    let mut now = sysman_data::now::load();
    say_refused(&mut now, &options.here);
    report(&now, options, common::now_us(), &TimeZone::system(), failure)
}

#[cfg(test)]
mod tests {
    use crate::common::tests::{HOSTILE, only_quoted};
    use sysman_data::dismissed::{Dismissed, Until, failed_unit_key};
    use sysman_data::now::{Clock, Disks, Inputs, assess};
    use sysman_data::units::Listed;

    use super::*;
    use crate::common::Format;

    const AT: u64 = 1_767_000_000_000_000;

    fn made_up(failed: &[&str], unread: bool) -> Now {
        let units = failed
            .iter()
            .map(|name| Listed {
                name: (*name).into(),
                active: "failed".into(),
                ..Listed::default()
            })
            .collect();
        let gone = "sysmand has not recorded any history yet";
        assess(Inputs {
            now: AT as f64 / 1e6,
            system_units: if unread { Err("no systemd".into()) } else { Ok(units) },
            user_units: Ok(Vec::new()),
            alerts: Err(gone.into()),
            pressure: Err(gone.into()),
            journal: Err(gone.into()),
            disks: Ok(Disks::default()),
            restart: Ok(None),
            clock: Ok(Clock {
                ntp: true,
                synced: true,
            }),
            failed_at: Default::default(),
            dismissed: Dismissed::default(),
        })
    }

    fn said(_: &str, _: bool) -> Failure {
        Failure {
            facts: vec!["ended with exit-code (status 1)".into()],
            said: vec![(AT, "\u{1b}[1mbad \"token\" password=hunter2".into())],
            unread: None,
        }
    }

    fn shown(now: &Now, format: Format, limit: Option<usize>) -> Report {
        let options = Options {
            format,
            limit,
            since: None,
            ..Options::default()
        };
        report(now, &options, AT, &TimeZone::UTC, said)
    }

    #[test]
    fn a_failed_service_comes_with_its_words_marked_as_quoted_and_without_the_password() {
        let now = made_up(&["web.service"], false);
        let text = shown(&now, Format::Text, None).text;
        assert!(
            text.starts_with("1 thing needs attention.\n- warning: web.service has failed"),
            "{text}"
        );
        assert!(text.contains("\n  see: systemctl status web.service\n"), "{text}");
        assert!(text.contains("\n  log: \"bad 'token' password="), "{text}");
        assert!(!text.contains("hunter2") && !text.contains('\u{1b}'), "{text}");
        let json: serde_json::Value = serde_json::from_str(&shown(&now, Format::Json, None).text).unwrap();
        assert_eq!(
            (json["version"].as_u64(), json["command"].as_str()),
            (Some(1), Some("now"))
        );
        assert_eq!(json["at"], "2025-12-29T09:20:00+00:00");
        let item = &json["items"][0];
        assert_eq!(item["see"], "systemctl status web.service");
        let quoted = item["quoted"][0]["quoted"].as_str().unwrap();
        assert!(
            text.contains(&quoted.replace('"', "'")),
            "text and JSON say the same: {quoted}"
        );
    }

    #[test]
    fn what_the_user_dismissed_is_told_apart_and_does_not_count() {
        let mut now = made_up(&["web.service", "old.service"], false);
        let mut all = Dismissed::default();
        all.set(failed_unit_key("old.service"), Until::Never);
        let (hidden, left) = now
            .items
            .drain(..)
            .partition(|i| i.keys.iter().any(|k| all.until(k).is_some()));
        (now.dismissed, now.items) = (hidden, left);
        let text = shown(&now, Format::Text, None).text;
        assert!(text.starts_with("1 thing needs attention.\n"), "{text}");
        assert!(
            text.contains("\nDismissed by the user:\n- old.service has failed\nChecked:"),
            "{text}"
        );
        let json: serde_json::Value = serde_json::from_str(&shown(&now, Format::Json, None).text).unwrap();
        assert_eq!(json["items"].as_array().map(Vec::len), Some(1));
        assert_eq!(json["dismissed"][0]["text"], "old.service has failed");
        assert_eq!(json["dismissed"][0]["kind"], "failed_unit");
        now.items.clear();
        let json: serde_json::Value = serde_json::from_str(&shown(&now, Format::Json, None).text).unwrap();
        assert_ne!(json["verdict"], "attention");
    }

    #[test]
    fn what_could_not_be_read_is_said_beside_the_all_clear() {
        let report = shown(&made_up(&[], true), Format::Text, None);
        assert!(report.answered);
        assert!(
            report
                .text
                .starts_with("Nothing needs attention in what could be checked."),
            "{}",
            report.text
        );
        assert!(report.text.contains("Checked: your own services"), "{}", report.text);
        assert!(
            report.text.contains("Not read:\n  system services: no systemd"),
            "{}",
            report.text
        );
        assert!(
            report.text.contains("alerts: sysmand has not recorded any history yet"),
            "{}",
            report.text
        );
    }

    #[test]
    fn nothing_readable_is_no_answer() {
        let mut now = made_up(&[], false);
        for check in &mut now.checked {
            check.unread = Some("no".into());
        }
        let report = shown(&now, Format::Text, None);
        assert!(!report.answered);
        assert!(report.text.starts_with("Nothing could be checked."), "{}", report.text);
    }

    #[test]
    fn a_long_list_is_cut_with_the_command_for_the_rest() {
        let text = shown(
            &made_up(&["a.service", "b.service", "c.service"], false),
            Format::Text,
            Some(1),
        )
        .text;
        assert!(text.starts_with("3 things need attention."), "{text}");
        assert!(
            text.contains("2 more of the items. Show all: sysmanctl now --limit 3"),
            "{text}"
        );
    }

    #[test]
    fn a_hostile_name_stays_inside_its_quotes() {
        let failed = text(&data(&made_up(&[HOSTILE], false), LIMIT, &TimeZone::UTC, |_, _| {
            Failure {
                unread: Some("no journal".into()),
                ..Failure::default()
            }
        }));
        only_quoted(&failed);
        let times = |kind| Item {
            kind,
            severity: Severity::Warning,
            text: format!("2 crashes in the last 24 hours: {HOSTILE}, {HOSTILE} and others"),
            target: Target::Times {
                from_us: AT,
                to_us: AT,
                behind: None,
            },
            keys: Vec::new(),
            state: None,
        };
        let full = Item {
            text: format!("{HOSTILE}: full in 2 days at this rate"),
            target: Target::Mount(HOSTILE.into()),
            ..times(Kind::DiskFilling)
        };
        let restart = Item {
            text: format!("A restart is needed to finish updating {HOSTILE}"),
            target: Target::None,
            ..times(Kind::Restart)
        };
        for item in [times(Kind::Crashes), full, restart] {
            only_quoted(&format!("- {}", sentence(&item)));
        }
    }
}
