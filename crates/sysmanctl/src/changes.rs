use std::fmt::Write;

use jiff::civil::Weekday;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use serde::Serialize;
use sysman_data::cause::told;
use sysman_data::changes::{Change, Changes, Kind, LeftOut, PackageChange, Subject};
use sysman_data::events;
use sysman_data::logs::time;

use crate::common::{self, More, NotRead, Options, Report, named, outside, rfc3339, short, unit_named, word};

pub const HELP: &str = "sysmanctl changes [--since WHEN] [--limit N] [--json]
What changed on this computer, newest first. WHEN: 2h, 3d, yesterday, tue, 2026-12-01,
\"2026-12-01 14:00\"; without it the last 24 hours.
Example: sysmanctl changes --since yesterday";

pub const LIMIT: usize = 30;
const PATHS: usize = 3;
const DAY_US: u64 = 86_400_000_000;
// Below this the two ends are one moment to a reader.
const SAME_MOMENT_US: u64 = 60_000_000;

#[derive(Debug, Serialize)]
pub struct Entry {
    pub time: String,
    /// It happened some time before `time`; only that much is known.
    pub by: bool,
    pub kind: String,
    pub text: String,
    #[serde(skip)]
    shown: String,
}

#[derive(Debug, Serialize)]
pub struct Data {
    pub since: String,
    pub changes: Vec<Entry>,
    pub more: Vec<More>,
    pub own_settings_files: usize,
    pub not_read: Vec<NotRead>,
}

fn since(value: &str, now_us: u64, tz: &TimeZone) -> Option<u64> {
    when(value, now_us, tz).filter(|us| *us <= now_us)
}

/// A time as a person types it; a bare clock time or weekday is the latest that has passed.
pub fn when(value: &str, now_us: u64, tz: &TimeZone) -> Option<u64> {
    let mut words: Vec<String> = value.split_whitespace().map(str::to_owned).collect();
    if let Some(day) = words.first().and_then(|w| weekday(&w.to_lowercase())) {
        let mut date = Timestamp::from_microsecond(i64::try_from(now_us).ok()?)
            .ok()?
            .to_zoned(tz.clone())
            .date();
        while date.weekday() != day {
            date = date.checked_sub(1.day()).ok()?;
        }
        words[0] = date.to_string();
    }
    let words = words.join(" ");
    let read = time::read(&words, now_us, tz).or_else(|| time::read(&words.to_lowercase(), now_us, tz));
    Some(read?.at.us)
}

fn weekday(word: &str) -> Option<Weekday> {
    use Weekday::*;
    let days = [
        ("monday", Monday),
        ("tuesday", Tuesday),
        ("wednesday", Wednesday),
        ("thursday", Thursday),
        ("friday", Friday),
        ("saturday", Saturday),
        ("sunday", Sunday),
    ];
    let named = |name: &str| word == name || word == &name[..3];
    days.into_iter().find_map(|(name, day)| named(name).then_some(day))
}

pub fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Package(PackageChange::Installed) => "package_installed",
        Kind::Package(PackageChange::Removed) => "package_removed",
        Kind::Package(PackageChange::Upgraded) => "package_upgraded",
        Kind::Package(PackageChange::Downgraded) => "package_downgraded",
        Kind::Package(PackageChange::Reinstalled) => "package_reinstalled",
        Kind::Package(PackageChange::InstalledOrUpgraded) => "package_installed_or_upgraded",
        Kind::Kernel => "kernel",
        Kind::Firmware => "firmware",
        Kind::FileWritten => "file_written",
        Kind::FileMovedOrPermissions => "file_moved_or_permissions",
        Kind::UnitEnabled => "unit_enabled",
        Kind::UnitMasked => "unit_masked",
        Kind::UnitLinkRemoved => "unit_link_removed",
        Kind::BeganFailing => "began_failing",
        Kind::StoppedFailing => "stopped_failing",
        Kind::DeviceAdded => "device_added",
        Kind::DeviceLost => "device_lost",
        Kind::LinkSpeed => "link_speed",
        Kind::LinkLost => "link_lost",
        Kind::Event(events::Kind::CriticalAlert) => "event_critical_alert",
        Kind::Event(events::Kind::Crash) => "event_crash",
        Kind::Event(events::Kind::UncleanEnd) => "event_unclean_end",
        Kind::Event(events::Kind::Oom) => "event_oom",
        Kind::Event(events::Kind::Alert) => "event_alert",
        Kind::Event(events::Kind::AccountRisk) => "event_account_risk",
        Kind::Event(events::Kind::RestartLoop) => "event_restart_loop",
        Kind::Event(events::Kind::UnitFailed) => "event_unit_failed",
        Kind::Event(events::Kind::Port) => "event_port",
        Kind::Event(events::Kind::Account) => "event_account",
        Kind::Event(events::Kind::Packages) => "event_packages",
        Kind::Event(events::Kind::LinkDrop) => "event_link_drop",
        Kind::Event(events::Kind::Boot) => "event_boot",
        Kind::Event(events::Kind::Shutdown) => "event_shutdown",
        Kind::Event(events::Kind::Suspend) => "event_suspend",
        Kind::Event(events::Kind::Resume) => "event_resume",
        Kind::Event(events::Kind::Mark) => "event_mark",
    }
}

fn subject_name(subject: Subject) -> &'static str {
    match subject {
        Subject::Packages => "packages",
        Subject::Flatpak => "flatpak",
        Subject::Snap => "snap",
        Subject::Kernel => "kernel",
        Subject::Devices => "devices",
        Subject::Bluetooth => "bluetooth",
        Subject::Displays => "displays",
        Subject::SystemFiles => "system files",
        Subject::UserFiles => "user files",
        Subject::UnitLinks => "unit links",
        Subject::SystemUnits => "system units",
        Subject::UserUnits => "user units",
        Subject::Events => "events",
    }
}

/// What the change says, with the name in it quoted.
pub fn said(change: &Change) -> String {
    let name = match change.kind {
        Kind::Event(events::Kind::UncleanEnd) => return change.says(),
        Kind::Event(_) => return named(&change.name),
        // "Linux" and "BIOS" are this program's words
        Kind::Kernel | Kind::Firmware => outside(&change.name),
        Kind::Package(_)
        | Kind::UnitEnabled
        | Kind::UnitMasked
        | Kind::UnitLinkRemoved
        | Kind::BeganFailing
        | Kind::StoppedFailing => unit_named(&change.name),
        _ => named(&change.name),
    };
    format!("{name} {}", outside(&change.what()))
}

fn entry(change: &Change, tz: &TimeZone) -> Entry {
    let others = match change.more {
        0 => String::new(),
        n => format!(", and {n} more"),
    };
    Entry {
        time: rfc3339(change.when.to_us, tz),
        by: change.when.to_us - change.when.from_us > SAME_MOMENT_US,
        kind: kind_name(change.kind).into(),
        text: outside(&format!("{}{others}", change.says())),
        shown: format!("{}{others}", said(change)),
    }
}

/// One line for each reason, as many places share one; also how many are not named and the longest group.
fn left_out(all: &[LeftOut], limit: usize) -> (Vec<NotRead>, Option<(usize, usize)>) {
    let mut groups: Vec<(&str, Vec<String>)> = Vec::new();
    for l in all {
        let path = l.path.to_string_lossy().into_owned();
        match groups.iter_mut().find(|g| g.0 == l.why) {
            Some(group) => group.1.push(path),
            None => groups.push((&l.why, vec![path])),
        }
    }
    let (mut hidden, mut longest) = (0, 0);
    let lines = groups
        .into_iter()
        .map(|(why, mut paths)| {
            longest = longest.max(paths.len());
            let rest = paths.len().saturating_sub(limit);
            hidden += rest;
            paths.truncate(limit);
            let more = if rest > 0 {
                format!(" and {rest} more")
            } else {
                String::new()
            };
            let list = |quote: fn(&str) -> String| {
                let paths: Vec<String> = paths.iter().map(|p| quote(p)).collect();
                format!("{}{more}", paths.join(", "))
            };
            NotRead::listed(list(outside), list(named), outside(why))
        })
        .collect();
    (lines, (hidden > 0).then_some((hidden, longest)))
}

fn data(read: &Changes, from_us: u64, limit: Option<usize>, command: &str, tz: &TimeZone) -> Data {
    let (limit, paths) = (limit.unwrap_or(LIMIT), limit.unwrap_or(PATHS));
    let told = told(read.changes.iter());
    let mut listed: Vec<&Change> = told.first.into_iter().chain(told.rest).collect();
    listed.sort_by_key(|c| std::cmp::Reverse(c.when.to_us));
    let mut more: Vec<More> = common::cut(&mut listed, limit, "changes", command)
        .into_iter()
        .collect();
    let mut not_read: Vec<NotRead> = read
        .checked
        .iter()
        .filter_map(|c| Some(NotRead::new(subject_name(c.subject), outside(c.unread.as_ref()?))))
        .collect();
    let (places, hidden) = left_out(&read.left_out, paths);
    not_read.extend(places);
    if let Some((count, longest)) = hidden {
        let command = format!(
            "{command} --limit {}",
            longest.max(listed.len() + more.iter().map(|m| m.count).sum::<usize>())
        );
        more.push(More {
            of: "places not read",
            count,
            command,
        });
    }
    if read.cut {
        not_read.push(NotRead::new("some changes", "too many to keep; ask for a shorter time"));
    }
    Data {
        since: rfc3339(from_us, tz),
        changes: listed.into_iter().map(|c| entry(c, tz)).collect(),
        more,
        own_settings_files: told.settings,
        not_read,
    }
}

fn text(data: &Data) -> String {
    let mut out = String::new();
    let since = short(&data.since);
    if data.changes.is_empty() {
        let _ = writeln!(out, "No change found since {since}.");
    } else {
        let _ = writeln!(out, "Changes since {since}, newest first:");
    }
    for c in &data.changes {
        let by = if c.by { "by " } else { "" };
        let _ = writeln!(out, "{by}{}  {}", short(&c.time), c.shown);
    }
    for more in &data.more {
        let _ = writeln!(out, "{}", more.line());
    }
    if data.own_settings_files > 0 {
        let _ = writeln!(
            out,
            "Also changed: {} settings files in your own folders, mostly written by programs themselves.",
            data.own_settings_files
        );
    }
    common::not_read_text(&mut out, &data.not_read);
    out
}

fn report(read: &Changes, from_us: u64, options: &Options, command: &str, now_us: u64, tz: &TimeZone) -> Report {
    let data = data(read, from_us, options.limit, command, tz);
    let nothing_read = !read.checked.is_empty() && read.checked.iter().all(|c| c.unread.is_some());
    Report {
        answered: !(nothing_read && read.changes.is_empty()),
        text: common::render(options, "changes", (now_us, tz), &data, || text(&data)),
    }
}

pub fn run(options: &Options) -> Result<Report, String> {
    let now_us = common::now_us();
    let tz = TimeZone::system();
    let mut command = "sysmanctl changes".to_owned();
    let from_us = match &options.since {
        Some(value) => {
            let _ = write!(command, " --since {}", word(value));
            since(value, now_us, &tz)
                .ok_or_else(|| format!("No past time in {value:?}; try 2h, 3d, yesterday, tue or 2026-12-01."))?
        }
        None => now_us.saturating_sub(DAY_US),
    };
    let read = sysman_data::changes::load(from_us, now_us, options.stop.flag());
    Ok(report(&read, from_us, options, &command, now_us, &tz))
}

#[cfg(test)]
mod tests {
    use crate::common::tests::{HOSTILE, only_quoted};
    use sysman_data::changes::{Check, Kind, PackageChange, Source, Subject, When};

    use super::*;
    use crate::common::Format;

    fn us(text: &str) -> u64 {
        text.parse::<Timestamp>().unwrap().as_microsecond() as u64
    }

    fn package(name: &str, at: &str) -> Change {
        Change {
            when: When::at(us(at)),
            kind: Kind::Package(PackageChange::Upgraded),
            name: name.into(),
            before: Some("1".into()),
            after: Some("2".into()),
            role: None,
            touches: Vec::new(),
            more: 0,
            with_packages: false,
            source: Source::PacmanLog,
        }
    }

    fn made_up() -> Changes {
        Changes {
            changes: vec![
                package("older", "2026-03-01T10:00:00Z"),
                package("newer\u{1b}[2J", "2026-03-02T10:00:00Z"),
            ],
            checked: vec![
                Check {
                    subject: Subject::Packages,
                    unread: None,
                },
                Check {
                    subject: Subject::SystemFiles,
                    unread: Some("Only your own journal can be read".into()),
                },
            ],
            ..Changes::default()
        }
    }

    fn shown(read: &Changes, format: Format, limit: Option<usize>) -> Report {
        let options = Options {
            format,
            limit,
            since: None,
            ..Options::default()
        };
        let now = us("2026-03-03T00:00:00Z");
        report(
            read,
            now - DAY_US,
            &options,
            "sysmanctl changes --since 2d",
            now,
            &TimeZone::UTC,
        )
    }

    #[test]
    fn newest_comes_first_and_what_was_not_read_is_said() {
        let text = shown(&made_up(), Format::Text, None).text;
        assert_eq!(
            text,
            "Changes since 2026-03-02 00:00, newest first:\n\
             2026-03-02 10:00  newer was updated from 1 to 2\n\
             2026-03-01 10:00  older was updated from 1 to 2\n\
             Not read:\n  system files: Only your own journal can be read"
        );
        let json: serde_json::Value = serde_json::from_str(&shown(&made_up(), Format::Json, None).text).unwrap();
        assert_eq!(json["command"], "changes");
        assert_eq!(json["changes"][0]["text"], "newer was updated from 1 to 2");
        assert_eq!(json["changes"][0]["time"], "2026-03-02T10:00:00+00:00");
        assert_eq!(json["changes"][0]["kind"], "package_upgraded");
        assert_eq!(json["not_read"][0]["what"], "system files");
    }

    #[test]
    fn a_cut_list_keeps_the_newest_and_names_the_command_for_the_rest() {
        let text = shown(&made_up(), Format::Text, Some(1)).text;
        assert!(text.contains("newer") && !text.contains("older"), "{text}");
        assert!(
            text.contains("1 more of the changes. Show all: sysmanctl changes --since 2d --limit 2"),
            "{text}"
        );
    }

    #[test]
    fn places_that_were_not_read_for_one_reason_share_a_line() {
        let mut read = made_up();
        read.left_out = (0..5)
            .map(|n| LeftOut {
                path: format!("/etc/{n}").into(),
                why: "Not allowed to look in it".into(),
            })
            .collect();
        let text = shown(&read, Format::Text, None).text;
        assert!(
            text.contains("\n  \"/etc/0\", \"/etc/1\", \"/etc/2\" and 2 more: Not allowed to look in it"),
            "{text}"
        );
        assert!(
            text.contains("2 more of the places not read. Show all: sysmanctl changes --since 2d --limit 5"),
            "{text}"
        );
    }

    #[test]
    fn when_takes_what_a_person_would_type() {
        // a Thursday
        let now = us("2026-12-31T15:00:00Z");
        let at = |value: &str| since(value, now, &TimeZone::UTC);
        assert_eq!(at("2h"), Some(us("2026-12-31T13:00:00Z")));
        assert_eq!(at("3d"), Some(us("2026-12-28T15:00:00Z")));
        assert_eq!(at("yesterday"), Some(us("2026-12-30T00:00:00Z")));
        assert_eq!(at("tue"), Some(us("2026-12-29T00:00:00Z")));
        assert_eq!(
            at("Tuesday 14:30"),
            Some(us("2026-12-29T14:30:00Z")),
            "not today's 14:30"
        );
        assert_eq!(at("thu"), Some(us("2026-12-31T00:00:00Z")));
        assert_eq!(at("2026-12-01"), Some(us("2026-12-01T00:00:00Z")));
        assert_eq!(at("2026-12-01 14:00"), Some(us("2026-12-01T14:00:00Z")));
        assert_eq!(
            at("2026-12-01T14:00:00"),
            Some(us("2026-12-01T14:00:00Z")),
            "as the other commands write it"
        );
        assert_eq!(at("Yesterday"), Some(us("2026-12-30T00:00:00Z")));
        for bad in ["soon", "", "2027-01-01", "tue soon"] {
            assert_eq!(at(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_hostile_name_stays_inside_its_quotes() {
        let kinds = [
            Kind::Package(PackageChange::Upgraded),
            Kind::UnitMasked,
            Kind::FileWritten,
            Kind::DeviceAdded,
            Kind::Event(events::Kind::Crash),
        ];
        for kind in kinds {
            let change = Change {
                kind,
                ..package(HOSTILE, "2026-03-02T10:00:00Z")
            };
            let read = Changes {
                changes: vec![change],
                checked: Vec::new(),
                left_out: vec![LeftOut {
                    path: HOSTILE.into(),
                    why: "Not allowed to look in it".into(),
                }],
                cut: false,
            };
            only_quoted(&shown(&read, Format::Text, None).text);
        }
    }
}
