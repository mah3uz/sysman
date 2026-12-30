use jiff::Timestamp;
use jiff::civil::{Date, DateTime, Time};
use jiff::tz::{Offset, TimeZone};

pub const DAY_US: u64 = 86_400_000_000;
const HOUR_US: u64 = 3_600_000_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stamp {
    /// `zoned` when the zone was written with it, not taken to be this computer's.
    At {
        us: u64,
        zoned: bool,
    },
    NoYear {
        month: i8,
        day: i8,
        time: Time,
    },
    NoDate(Time),
    /// Since the computer or the program started.
    Uptime(u64),
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
/// Read over, not used: the same letters stand for different zones in different countries.
const ZONES: &[&str] = &[
    "CET", "CEST", "EST", "EDT", "CST", "CDT", "MST", "MDT", "PST", "PDT", "BST", "IST", "JST", "KST", "EET", "EEST",
    "WET", "WEST", "MSK", "AEST", "AEDT", "ACST", "ACDT", "AWST", "NZST", "NZDT", "HKT", "SGT", "SAST", "WIB",
];

pub struct Cursor<'a> {
    text: &'a str,
    pub at: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(text: &'a str) -> Self {
        Self { text, at: 0 }
    }

    pub fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn peek(&self) -> u8 {
        self.text.as_bytes().get(self.at).copied().unwrap_or(0)
    }

    pub fn eat(&mut self, any: &[u8]) -> Option<u8> {
        let b = self.peek();
        (b != 0 && any.contains(&b)).then(|| {
            self.at += 1;
            b
        })
    }

    fn spaces(&mut self) -> usize {
        let from = self.at;
        while self.eat(b" ").is_some() {}
        self.at - from
    }

    pub fn digits(&mut self, least: usize, most: usize) -> Option<u32> {
        let bytes = &self.text.as_bytes()[self.at..];
        let n = bytes.iter().take(most).take_while(|b| b.is_ascii_digit()).count();
        if n < least {
            return None;
        }
        let value = bytes[..n].iter().fold(0, |v, b| v * 10 + u32::from(b - b'0'));
        self.at += n;
        Some(value)
    }

    fn word_of(&mut self, list: &[&str]) -> Option<usize> {
        let i = list.iter().position(|w| self.rest().starts_with(w))?;
        self.at += list[i].len();
        Some(i)
    }

    pub fn clock(&mut self) -> Option<Time> {
        let h = self.digits(1, 2)?;
        self.eat(b":")?;
        let m = self.digits(2, 2)?;
        let s = match self.eat(b":") {
            Some(_) => self.digits(2, 2)?,
            None => 0,
        };
        let mut nanos = 0;
        let fraction = self.at;
        if self.eat(b".,").is_some() {
            let from = self.at;
            while self.digits(1, 1).is_some() {}
            let digits = &self.text[from..self.at];
            if digits.is_empty() {
                self.at = fraction;
            } else {
                let nine = &digits[..digits.len().min(9)];
                nanos = nine.parse::<i32>().ok()? * 10i32.pow(9 - nine.len() as u32);
            }
        }
        // a leap second has no time of its own
        Time::new(h as i8, m as i8, s.min(59) as i8, nanos).ok()
    }

    fn zone(&mut self) -> Zone {
        let back = self.at;
        self.spaces();
        if let Some(sign) = self.eat(b"+-") {
            let found = (|| {
                let h = self.digits(2, 2)?;
                self.eat(b":");
                Some((h, self.digits(2, 2)?))
            })();
            if let Some((h, m)) = found
                && let Ok(o) = Offset::from_seconds((h * 3600 + m * 60) as i32 * if sign == b'-' { -1 } else { 1 })
            {
                return Zone::Offset(o);
            }
        } else {
            let word = self
                .rest()
                .split(|c: char| !c.is_ascii_alphabetic())
                .next()
                .unwrap_or("");
            if matches!(word, "Z" | "UTC" | "GMT") {
                self.at += word.len();
                return Zone::Offset(Offset::UTC);
            }
            if ZONES.contains(&word) {
                self.at += word.len();
                return Zone::Letters;
            }
        }
        self.at = back;
        Zone::None
    }

    pub fn stamp(&mut self, tz: &TimeZone) -> Option<Stamp> {
        let back = self.at;
        let found = self.any_stamp(tz);
        if found.is_none() {
            self.at = back;
        }
        found
    }

    fn any_stamp(&mut self, tz: &TimeZone) -> Option<Stamp> {
        let first = self.peek();
        if first.is_ascii_alphabetic() {
            return self.named_month(tz);
        }
        if !first.is_ascii_digit() {
            return None;
        }
        let bytes = self.rest().as_bytes();
        match (bytes.get(1)?, bytes.get(2)?, bytes.get(4)?) {
            (_, _, b'-' | b'/') => self.year_first(tz),
            (b':', ..) | (_, b':', _) => Some(Stamp::NoDate(self.clock()?)),
            _ => self.day_first(tz),
        }
    }

    fn year_first(&mut self, tz: &TimeZone) -> Option<Stamp> {
        let y = self.digits(4, 4)?;
        let sep = self.eat(b"-/")?;
        let m = self.digits(2, 2)?;
        self.eat(&[sep])?;
        let d = self.digits(2, 2)?;
        if self.eat(b"T").is_none() && self.spaces() == 0 {
            return None;
        }
        self.at_date(date(y, m, d)?, tz)
    }

    fn day_first(&mut self, tz: &TimeZone) -> Option<Stamp> {
        let d = self.digits(1, 2)?;
        self.eat(b"/- ")?;
        let m = self.word_of(&MONTHS)? as u32 + 1;
        self.eat(b"/- ")?;
        let y = self.digits(4, 4)?;
        self.eat(b": ")?;
        self.at_date(date(y, m, d)?, tz)
    }

    fn named_month(&mut self, tz: &TimeZone) -> Option<Stamp> {
        let weekday = self.word_of(&WEEKDAYS).is_some();
        if weekday {
            self.eat(b",");
            self.eat(b" ")?;
        }
        let m = self.word_of(&MONTHS)? as u32 + 1;
        self.eat(b" ")?;
        self.spaces();
        let d = self.digits(1, 2)?;
        self.eat(b" ")?;
        let time = self.clock()?;
        if weekday && self.eat(b" ").is_some() {
            let y = self.digits(4, 4)?;
            return stated(date(y, m, d)?.to_datetime(time), &Zone::None, tz);
        }
        date(2024, m, d)?;
        Some(Stamp::NoYear {
            month: m as i8,
            day: d as i8,
            time,
        })
    }

    fn at_date(&mut self, date: Date, tz: &TimeZone) -> Option<Stamp> {
        let time = self.clock()?;
        let zone = self.zone();
        stated(date.to_datetime(time), &zone, tz)
    }
}

enum Zone {
    None,
    Letters,
    Offset(Offset),
}

fn date(y: u32, m: u32, d: u32) -> Option<Date> {
    Date::new(y as i16, m as i8, d as i8).ok()
}

fn stated(at: DateTime, zone: &Zone, tz: &TimeZone) -> Option<Stamp> {
    let (t, zoned) = match zone {
        Zone::Offset(o) => (o.to_timestamp(at).ok()?, true),
        Zone::None | Zone::Letters => (tz.to_timestamp(at).ok()?, false),
    };
    Some(Stamp::At { us: us(t), zoned })
}

fn us(t: Timestamp) -> u64 {
    u64::try_from(t.as_microsecond()).unwrap_or(0)
}

/// A number in seconds, milliseconds, microseconds or nanoseconds since 1970, told apart by its size.
pub fn epoch(n: f64) -> Option<Stamp> {
    let us = match n {
        n if n < 1e8 => return None,
        n if n < 1e11 => n * 1e6,
        n if n < 1e14 => n * 1e3,
        n if n < 1e17 => n,
        _ => n / 1e3,
    };
    Some(Stamp::At {
        us: us.round() as u64,
        zoned: true,
    })
}

/// The time of a stamp that leaves something out: the last such time not after `reference`, that of the next
/// newer entry or the file's last write. The slack is for a clock that was set back a little.
pub fn complete(stamp: Stamp, reference: u64, tz: &TimeZone) -> Option<u64> {
    let at = Timestamp::from_microsecond(i64::try_from(reference).ok()?).ok()?;
    let today = tz.to_datetime(at).date();
    let to_us = |d: Date, t: Time| Some(us(tz.to_timestamp(d.to_datetime(t)).ok()?));
    match stamp {
        Stamp::At { us, .. } => Some(us),
        // eight years reach the last 29 February
        Stamp::NoYear { month, day, time } => (0..=8)
            .filter_map(|back| to_us(Date::new(today.year() - back + 1, month, day).ok()?, time))
            .find(|t| *t <= reference + DAY_US),
        Stamp::NoDate(time) => [Some(today), today.yesterday().ok()]
            .into_iter()
            .flatten()
            .filter_map(|d| to_us(d, time))
            .find(|t| *t <= reference + HOUR_US),
        Stamp::Uptime(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tz() -> TimeZone {
        TimeZone::fixed(Offset::from_seconds(6 * 3600).unwrap())
    }

    fn read(text: &str) -> Option<(Stamp, usize)> {
        let mut c = Cursor::new(text);
        let s = c.stamp(&tz())?;
        Some((s, c.at))
    }

    fn at(text: &str) -> u64 {
        us(text.parse().unwrap())
    }

    #[test]
    fn every_way_of_writing_a_full_date_gives_the_same_moment() {
        let zoned = [
            "2026-12-30T10:11:12Z",
            "2026-12-30T16:11:12+06:00",
            "2026-12-30T16:11:12+0600",
            "2026-12-30 10:11:12 UTC",
            "2026-12-30 16:11:12 +06:00",
            "30/Dec/2026:10:11:12 +0000",
        ];
        let local = [
            "2026-12-30 16:11:12",
            "2026/12/30 16:11:12",
            "2026-12-30  16:11:12",
            "2026-12-30 16:11:12 CET",
            "30-Dec-2026 16:11:12",
            "30 Dec 2026 16:11:12",
            "Wed Dec 30 16:11:12 2026",
        ];
        let us = at("2026-12-30T10:11:12Z");
        for (list, zoned) in [(&zoned[..], true), (&local[..], false)] {
            for text in list {
                assert_eq!(read(text), Some((Stamp::At { us, zoned }, text.len())), "{text}");
            }
        }
        let fine = read("2026-12-30T10:11:12.345678901Z").unwrap().0;
        assert_eq!(
            fine,
            Stamp::At {
                us: us + 345_678,
                zoned: true
            }
        );
    }

    #[test]
    fn a_level_or_a_name_after_the_time_is_not_a_zone() {
        for text in [
            "2026-12-30 10:11:12 INFO x",
            "2026-12-30 10:11:12 - x",
            "2026-12-30 10:11:12,345 WARN",
        ] {
            let end = text.find(" INFO").or(text.find(" - ")).or(text.find(" WARN")).unwrap();
            assert_eq!(read(text).unwrap().1, end, "{text}");
        }
        for text in [
            "",
            "2026",
            "12345678",
            "May be",
            "Monday",
            "99:99:99",
            "2026-13-01 10:00:00",
            "2026-12-30",
            "é",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
    }

    #[test]
    fn a_missing_year_is_the_last_one_that_fits_before_the_next_newer_entry() {
        let on = |text| read(text).unwrap().0;
        let full = |text, reference| complete(on(text), at(reference), &tz());
        let january = "2027-01-02T00:00:00Z";
        assert_eq!(full("Jan  1 06:00:00", january), Some(at("2027-01-01T00:00:00Z")));
        assert_eq!(
            full("Dec 31 06:00:00", january),
            Some(at("2026-12-31T00:00:00Z")),
            "the months wrapped"
        );
        assert_eq!(full("Feb 29 06:00:00", january), Some(at("2024-02-29T00:00:00Z")));
        assert_eq!(
            full("Jan  2 06:30:00", january),
            Some(at("2027-01-02T00:30:00Z")),
            "a clock set back by half an hour does not cost a year"
        );
        assert_eq!(full("23:00:00", january), Some(at("2027-01-01T17:00:00Z")));
    }

    #[test]
    fn numbers_since_1970_are_read_in_any_unit() {
        for n in [
            1_767_052_800.0,
            1_767_052_800_000.0,
            1_767_052_800_000_000.0,
            1_767_052_800_000_000_000.0,
        ] {
            let want = Stamp::At {
                us: 1_767_052_800_000_000,
                zoned: true,
            };
            assert_eq!(epoch(n), Some(want));
        }
        assert_eq!(epoch(12.5), None);
    }
}
