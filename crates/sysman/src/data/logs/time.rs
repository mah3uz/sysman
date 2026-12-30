use std::fmt::Write;

use jiff::civil::{Date, DateTime, Time};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{Timestamp, ToSpan, Zoned};
use journal::Entry;

use super::query::Moment;

const MINUTE_US: u64 = 60_000_000;
const HOUR_US: u64 = 60 * MINUTE_US;
const UNITS: [(char, u64); 5] = [('w', 7 * 86400), ('d', 86400), ('h', 3600), ('m', 60), ('s', 1)];
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const WEEKDAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Read {
    pub at: Moment,
    /// Which time was taken where the clock change leaves none, or two.
    pub note: Option<String>,
}

impl Read {
    fn exact(at: Moment) -> Read {
        Read { at, note: None }
    }
}

/// A bare `03:00` is the latest one that has passed.
pub fn read(value: &str, now_us: u64, tz: &TimeZone) -> Option<Read> {
    let value = value.trim();
    if let Some(ago) = relative(value) {
        return Some(Read::exact(Moment {
            us: now_us.saturating_sub(ago),
            ago_us: Some(ago),
        }));
    }
    if let Some(t) = unix(value) {
        return stamp(t).map(Read::exact);
    }
    if let Ok(t) = value.parse::<Timestamp>() {
        return stamp(t).map(Read::exact);
    }
    let now = Timestamp::from_microsecond(i64::try_from(now_us).ok()?)
        .ok()?
        .to_zoned(tz.clone());
    let mut words: Vec<&str> = value.split_whitespace().collect();
    if words.first().is_some_and(|w| named(&WEEKDAYS, w).is_some()) {
        words.remove(0);
    }
    if let Some((date, clock)) = words.first().and_then(|w| w.split_once('T'))
        && date.starts_with(|c: char| c.is_ascii_digit())
    {
        words.splice(0..1, [date, clock]);
    }
    match words[..] {
        [clock] if clock.contains(':') => latest(now.date(), clock_time(clock)?, &now, |d| d.yesterday().ok()),
        [day] if day_of(day, &now).is_some() => civil(day_of(day, &now)?.to_datetime(Time::midnight()), tz),
        [day, clock] if day_of(day, &now).is_some() => civil(day_of(day, &now)?.to_datetime(clock_time(clock)?), tz),
        [date] => civil(iso_date(date)?.to_datetime(Time::midnight()), tz),
        [date, clock] => civil(iso_date(date)?.to_datetime(clock_time(clock)?), tz),
        [date, clock, zone] if iso_date(date).is_some() => {
            in_zone(iso_date(date)?.to_datetime(clock_time(clock)?), zone, tz)
        }
        [month, day, clock] => {
            let month = named(&MONTHS, month)? as i8 + 1;
            let (day, clock) = (day.parse().ok()?, clock_time(clock)?);
            let this_year = Date::new(now.year(), month, day).ok();
            let year_ago = |d: Date| Date::new(d.year() - 1, month, day).ok();
            match this_year {
                Some(date) => latest(date, clock, &now, year_ago),
                None => civil(Date::new(now.year() - 1, month, day).ok()?.to_datetime(clock), tz),
            }
        }
        _ => None,
    }
}

/// The end of a range: a bare `06:00` is the first one after `from`.
pub fn read_end(value: &str, from: Moment, now_us: u64, tz: &TimeZone) -> Option<Read> {
    let value = value.trim();
    if value.contains(char::is_whitespace) || !value.contains(':') || value.contains('T') {
        return read(value, now_us, tz);
    }
    let clock = clock_time(value)?;
    let start = Timestamp::from_microsecond(i64::try_from(from.us).ok()?)
        .ok()?
        .to_zoned(tz.clone())
        .date();
    let same = civil(start.to_datetime(clock), tz)?;
    if same.at.us >= from.us {
        Some(same)
    } else {
        civil(start.tomorrow().ok()?.to_datetime(clock), tz)
    }
}

/// The text `read` takes back to the same moment: relative stays relative.
pub fn write(m: &Moment, tz: &TimeZone) -> String {
    if let Some(ago) = m.ago_us {
        return span_text(ago);
    }
    let stamp = i64::try_from(m.us)
        .ok()
        .and_then(|us| Timestamp::from_microsecond(us).ok())
        .unwrap_or(Timestamp::MAX);
    let mut text = stamp.to_zoned(tz.clone()).strftime("%Y-%m-%dT%H:%M:%S").to_string();
    if !m.us.is_multiple_of(1_000_000) {
        let _ = write!(text, ".{:06}", m.us % 1_000_000);
    }
    // UTC for an hour the clock ran through twice, which local time cannot tell apart.
    if read(&text, 0, tz).is_some_and(|r| r.at == *m) {
        text
    } else {
        stamp.to_string()
    }
}

/// The latest night that has ended, 22:00 to 06:00, as texts for `read`.
pub fn last_night(now_us: u64, tz: &TimeZone) -> Option<(String, String)> {
    let now = Timestamp::from_microsecond(i64::try_from(now_us).ok()?)
        .ok()?
        .to_zoned(tz.clone());
    let end = if now.hour() >= 6 {
        now.date()
    } else {
        now.date().yesterday().ok()?
    };
    Some((format!("{} 22:00:00", end.yesterday().ok()?), format!("{end} 06:00:00")))
}

pub fn yesterday(now_us: u64, tz: &TimeZone) -> Option<(String, String)> {
    let today = Timestamp::from_microsecond(i64::try_from(now_us).ok()?)
        .ok()?
        .to_zoned(tz.clone())
        .date();
    Some((
        format!("{} 00:00:00", today.checked_sub(1.day()).ok()?),
        format!("{today} 00:00:00"),
    ))
}

pub fn span_text(us: u64) -> String {
    let secs = us / 1_000_000;
    let (unit, n) = UNITS
        .into_iter()
        .find(|(_, n)| secs > 0 && secs.is_multiple_of(*n))
        .unwrap_or(('s', 1));
    format!("{}{unit}", secs / n)
}

/// `90m` as microseconds.
pub fn relative(value: &str) -> Option<u64> {
    let unit = value.chars().last()?;
    let n: u64 = value[..value.len() - unit.len_utf8()].parse().ok()?;
    let (_, secs) = UNITS.into_iter().find(|(u, _)| *u == unit)?;
    n.checked_mul(secs * 1_000_000)
}

/// When an entry was written, by both clocks. Only the monotonic one can be trusted to measure, and only within a boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub t_us: u64,
    /// The boot's id and the time since it began.
    pub boot: Option<(u128, u64)>,
}

impl Stamp {
    pub fn of(e: &Entry) -> Stamp {
        let id = e.get("_BOOT_ID").and_then(|b| u128::from_str_radix(b, 16).ok());
        Stamp {
            t_us: e.t_us,
            boot: id.zip(e.monotonic_us()),
        }
    }

    pub fn to(self, other: Stamp) -> Offset {
        match (self.boot, other.boot) {
            (Some((a, from)), Some((b, to))) if a == b => Offset {
                us: to as i64 - from as i64,
                by_clock: false,
            },
            _ => Offset {
                us: other.t_us as i64 - self.t_us as i64,
                by_clock: true,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offset {
    pub us: i64,
    /// Measured by the computer's clock, which can be set while time passes.
    pub by_clock: bool,
}

impl Offset {
    pub fn text(self) -> String {
        let sign = if self.us < 0 { "−" } else { "" };
        let clock = if self.by_clock { " clock" } else { "" };
        format!("{sign}{}{clock}", elapsed(self.us.unsigned_abs()))
    }

    pub fn signed(self) -> String {
        let plus = if self.us > 0 { "+" } else { "" };
        format!("{plus}{}", self.text())
    }
}

/// To the millisecond while that can matter, then as long as it was.
pub fn elapsed(us: u64) -> String {
    match us {
        0 => "0 s".into(),
        1..1000 => format!("{us} µs"),
        1000..MINUTE_US => format!("{:.3} s", us as f64 / 1e6),
        MINUTE_US..HOUR_US => format!("{}m {}s", us / MINUTE_US, us % MINUTE_US / 1_000_000),
        _ => crate::charts::format::duration(us / 1_000_000),
    }
}

fn stamp(t: Timestamp) -> Option<Moment> {
    u64::try_from(t.as_microsecond()).ok().map(Moment::at)
}

// Nine digits or more, so that a year or a bare number is not one.
fn unix(value: &str) -> Option<Timestamp> {
    let (digits, marked) = match value.strip_prefix('@') {
        Some(rest) => (rest, true),
        None => (value, false),
    };
    let (secs, fraction) = digits.split_once('.').unwrap_or((digits, "0"));
    let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !numeric(secs) || !numeric(fraction) || fraction.len() > 9 || (!marked && secs.len() < 9) {
        return None;
    }
    Timestamp::new(secs.parse().ok()?, format!("{fraction:0<9}").parse().ok()?).ok()
}

fn named(names: &[&str], word: &str) -> Option<usize> {
    let word = word.trim_end_matches(',').to_ascii_lowercase();
    names.iter().position(|n| *n == word)
}

fn day_of(word: &str, now: &Zoned) -> Option<Date> {
    match word.to_ascii_lowercase().as_str() {
        "today" => Some(now.date()),
        "yesterday" => now.date().yesterday().ok(),
        _ => None,
    }
}

fn iso_date(word: &str) -> Option<Date> {
    word.parse().ok()
}

fn latest(date: Date, clock: Time, now: &Zoned, earlier: impl Fn(Date) -> Option<Date>) -> Option<Read> {
    let tz = now.time_zone();
    let read = civil(date.to_datetime(clock), tz)?;
    if read.at.us <= stamp(now.timestamp())?.us {
        Some(read)
    } else {
        civil(earlier(date)?.to_datetime(clock), tz)
    }
}

fn clock_time(clock: &str) -> Option<Time> {
    let mut parts = clock.split(':');
    let (h, m) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    let (s, fraction) = match parts.next() {
        Some(s) => s.split_once('.').unwrap_or((s, "0")),
        None => ("0", "0"),
    };
    let digits = (1..=9).contains(&fraction.len()) && fraction.bytes().all(|b| b.is_ascii_digit());
    if parts.next().is_some() || !digits {
        return None;
    }
    Time::new(h, m, s.parse().ok()?, format!("{fraction:0<9}").parse().ok()?).ok()
}

fn civil(dt: DateTime, tz: &TimeZone) -> Option<Read> {
    let ambiguous = tz.to_ambiguous_zoned(dt);
    let typed = dt.strftime("%H:%M");
    let day = dt.strftime("%-d %b %Y");
    let (zoned, note) = match ambiguous.offset() {
        AmbiguousOffset::Unambiguous { .. } => (ambiguous.compatible().ok()?, None),
        AmbiguousOffset::Gap { .. } => {
            let z = ambiguous.compatible().ok()?;
            let note = format!(
                "{typed} did not exist on {day}, the clocks went forward: {} was taken",
                z.strftime("%H:%M %Z")
            );
            (z, Some(note))
        }
        AmbiguousOffset::Fold { .. } => {
            let z = ambiguous.earlier().ok()?;
            let note = format!(
                "{typed} came twice on {day}, the clocks went back: the first one, {}, was taken",
                z.strftime("%H:%M %Z")
            );
            (z, Some(note))
        }
    };
    Some(Read {
        at: stamp(zoned.timestamp())?,
        note,
    })
}

// A pasted journal line names its zone, which settles an hour that came twice.
fn in_zone(dt: DateTime, zone: &str, tz: &TimeZone) -> Option<Read> {
    if zone.starts_with(['+', '-']) {
        let t: Timestamp = format!("{}T{}{zone}", dt.date(), dt.time()).parse().ok()?;
        return stamp(t).map(Read::exact);
    }
    if matches!(zone, "UTC" | "GMT") {
        return civil(dt, &TimeZone::UTC);
    }
    let ambiguous = tz.to_ambiguous_zoned(dt);
    [ambiguous.clone().earlier(), ambiguous.later()]
        .into_iter()
        .filter_map(Result::ok)
        .find(|z| z.strftime("%Z").to_string() == zone)
        .and_then(|z| stamp(z.timestamp()))
        .map(Read::exact)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn logged(t_us: u64, boot: u128, mono: u64) -> Stamp {
        Stamp {
            t_us,
            boot: Some((boot, mono)),
        }
    }

    #[test]
    fn setting_the_clock_does_not_falsify_what_was_measured_within_a_boot() {
        let before = logged(9_000_000_000, 1, 5_000_000);
        let after = logged(9_000_000_000 - 3_600_000_000, 1, 6_204_000);
        let offset = before.to(after);
        assert_eq!(offset.signed(), "+1.204 s", "the clock went back an hour in between");
        assert_eq!(after.to(before).signed(), "−1.204 s");
    }

    #[test]
    fn across_a_restart_only_the_clock_can_tell_and_the_offset_says_so() {
        let old = logged(1_000_000_000, 1, 900_000_000);
        let new = logged(1_125_000_000, 2, 1_000_000);
        assert_eq!(
            old.to(new).signed(),
            "+2m 5s clock",
            "each boot starts its own clock at zero"
        );
        let unknown = Stamp {
            t_us: 1_000_500_000,
            boot: None,
        };
        assert!(old.to(unknown).by_clock, "the package log has no other time");
    }

    #[test]
    fn short_and_long_times_both_stay_readable() {
        assert_eq!(elapsed(85), "85 µs");
        assert_eq!(elapsed(59_999_000), "59.999 s");
        assert_eq!(elapsed(3 * HOUR_US + 2 * MINUTE_US), "3h 2m");
    }

    const SECOND: u64 = 1_000_000;

    fn berlin() -> TimeZone {
        TimeZone::get("Europe/Berlin").expect("these tests need the zone database")
    }

    fn utc(text: &str) -> u64 {
        text.parse::<Timestamp>().unwrap().as_microsecond() as u64
    }

    fn at(text: &str, now: &str) -> Option<u64> {
        read(text, utc(now), &berlin()).map(|r| r.at.us)
    }

    #[test]
    fn every_way_a_person_has_a_time_at_hand_names_the_same_moment() {
        let now = "2026-12-30T12:00:00Z";
        let meant = utc("2026-12-29T02:00:12Z");
        for text in [
            "2026-12-29 03:00:12",
            "2026-12-29T03:00:12",
            "2026-12-29T03:00:12+01:00",
            "2026-12-29T03:00:12+0100",
            "2026-12-29T02:00:12Z",
            "Tue 2026-12-29 03:00:12 CET",
            "2026-12-29 03:00:12 +0100",
            "2026-12-29 02:00:12 UTC",
            "Dec 29 03:00:12",
            "yesterday 03:00:12",
            &format!("{}", meant / SECOND),
            &format!("@{}", meant / SECOND),
        ] {
            assert_eq!(at(text, now), Some(meant), "{text} is how a log or a person writes it");
        }
        assert_eq!(at("2026-12-29", now), Some(utc("2026-12-28T23:00:00Z")));
        assert_eq!(at("today 03:00", now), Some(utc("2026-12-30T02:00:00Z")));
        assert_eq!(at("yesterday", now), Some(utc("2026-12-28T23:00:00Z")));
        for text in [
            "soon",
            "12",
            "2026",
            "25:00",
            "Foo 29 03:00:12",
            "2026-12-29 03:00 PDT",
            "",
        ] {
            assert_eq!(at(text, now), None, "{text:?} must not be guessed at");
        }
    }

    #[test]
    fn a_bare_clock_time_is_the_last_one_that_happened() {
        let now = "2026-12-30T12:00:00Z";
        assert_eq!(at("03:00", now), Some(utc("2026-12-30T02:00:00Z")));
        assert_eq!(
            at("23:00", now),
            Some(utc("2026-12-29T22:00:00Z")),
            "nothing is logged at a time still to come"
        );
        assert_eq!(at("Dec 31 10:00:00", now), Some(utc("2025-12-31T09:00:00Z")));
    }

    #[test]
    fn a_range_ends_after_it_starts_even_across_midnight() {
        let (now, tz) = (utc("2026-12-30T02:30:00Z"), berlin());
        let from = read("03:00", now, &tz).unwrap().at;
        assert_eq!(from.us, utc("2026-12-30T02:00:00Z"));
        let to = read_end("04:00", from, now, &tz).unwrap().at;
        assert_eq!(to.us, utc("2026-12-30T03:00:00Z"), "not the 04:00 before it began");
        let night = read("22:00", now, &tz).unwrap().at;
        assert_eq!(
            read_end("06:00", night, now, &tz).unwrap().at.us,
            utc("2026-12-30T05:00:00Z")
        );
    }

    #[test]
    fn an_hour_the_clock_skipped_or_repeated_says_which_time_was_taken() {
        let (now, tz) = (utc("2026-12-30T12:00:00Z"), berlin());
        let gap = read("2026-03-29 02:30", now, &tz).unwrap();
        assert_eq!(gap.at.us, utc("2026-03-29T01:30:00Z"), "an hour later");
        let note = gap.note.expect("a time that never was needs saying");
        assert!(
            note.contains("02:30 did not exist on 29 Mar 2026") && note.contains("03:30 CEST"),
            "{note}"
        );
        let twice = read("2026-10-25 02:30", now, &tz).unwrap();
        assert_eq!(twice.at.us, utc("2026-10-25T00:30:00Z"), "the first of the two");
        let note = twice.note.expect("the reader may have meant the other one");
        assert!(note.contains("came twice") && note.contains("02:30 CEST"), "{note}");
        let pasted = read("2026-10-25 02:30:00 CET", now, &tz).unwrap();
        assert_eq!(
            (pasted.at.us, pasted.note),
            (utc("2026-10-25T01:30:00Z"), None),
            "a pasted line says which one it was"
        );
        assert_eq!(read("2026-10-25 04:00", now, &tz).unwrap().note, None);
    }

    #[test]
    fn last_night_and_yesterday_are_whole_and_over() {
        let tz = berlin();
        let night = |now: &str| last_night(utc(now), &tz).unwrap();
        let ended = ("2026-12-29 22:00:00".to_string(), "2026-12-30 06:00:00".to_string());
        assert_eq!(night("2026-12-30T12:00:00Z"), ended);
        assert_eq!(night("2026-12-30T22:30:00Z"), ended, "tonight has only begun");
        assert_eq!(night("2026-12-30T02:00:00Z").1, "2026-12-29 06:00:00");
        assert_eq!(
            yesterday(utc("2026-12-30T12:00:00Z"), &tz).unwrap(),
            ("2026-12-29 00:00:00".into(), "2026-12-30 00:00:00".into())
        );
    }
}
