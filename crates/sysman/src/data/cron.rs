use std::fs;
use std::io;
use std::iter;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use jiff::civil::{Date, DateTime};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{SignedDuration, Timestamp, Zoned};
use journal::Entry;
use journal::categories::CRON_IDENTIFIERS;
use journal::reader::{Access, Fields as Read, Filter, Seek};

use super::logs::{access, open_journal};
use super::systemd::Runner;
use super::units::log::LogError;

/// Cron on a busy machine writes several lines a minute.
const LOG_DAYS: u64 = 31;
const LOG_ENTRIES: usize = 20_000;
const LOG_TIME: Duration = Duration::from_secs(3);

/// Long enough for any date that exists to come round (29 February can be 8 years away).
const SEARCH_DAYS: u32 = 366 * 9;
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
const DAY_NAMES: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const PERIODS: [&str; 4] = ["hourly", "daily", "weekly", "monthly"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fields {
    pub minutes: u64,
    pub hours: u32,
    pub days: u32,
    pub months: u16,
    pub weekdays: u8,
    /// A date matches by its day of the month or its weekday; otherwise it must match both.
    pub either_day: bool,
    /// Neither minute nor hour began with `*`: a time the clock skips runs after the jump, a repeated one runs once.
    pub fixed: bool,
    /// cronie picks one minute in this range each time it loads the table; `minutes` holds only the first.
    pub random_minute: Option<(u8, u8)>,
}

impl Fields {
    fn matches(&self, date: Date) -> bool {
        let day = self.days & (1 << date.day()) != 0;
        let weekday = self.weekdays & (1 << date.weekday().to_sunday_zero_offset()) != 0;
        self.months & (1 << date.month()) != 0
            && if self.either_day {
                day || weekday
            } else {
                day && weekday
            }
    }

    fn on(&self, date: Date, tz: &TimeZone) -> Vec<Timestamp> {
        let mut out = Vec::new();
        for hour in bits(self.hours.into()) {
            for minute in bits(self.minutes) {
                instants(date.at(hour as i8, minute as i8, 0, 0), tz, self.fixed, &mut out);
            }
        }
        out.sort();
        out.dedup();
        out
    }

    pub fn runs<'a>(self, tz: &'a TimeZone, after: Timestamp) -> impl Iterator<Item = Timestamp> + 'a {
        let mut date = after.to_zoned(tz.clone()).date().yesterday().ok();
        let mut empty = 0;
        let days = iter::from_fn(move || {
            let today = date?;
            date = today.tomorrow().ok();
            let runs = if self.matches(today) {
                self.on(today, tz)
            } else {
                Vec::new()
            };
            empty = if runs.is_empty() { empty + 1 } else { 0 };
            (empty < SEARCH_DAYS).then_some(runs)
        });
        days.flatten().filter(move |t| *t > after)
    }

    pub fn words(&self) -> Option<String> {
        let time = self.time_words()?;
        let day = self.day_words();
        Some(match (time.starts_with("every"), day.as_str()) {
            (true, "every day") => time,
            (true, _) => format!("{time}, {day}"),
            (false, _) => format!("{day} {time}"),
        })
    }

    fn time_words(&self) -> Option<String> {
        let minutes: Vec<u32> = bits(self.minutes).collect();
        let hours: Vec<u32> = bits(self.hours.into()).collect();
        let every_hour = hours.len() == 24;
        let span = (!every_hour && hours.len() > 1 && hours.windows(2).all(|w| w[1] == w[0] + 1))
            .then(|| (hours[0], hours[hours.len() - 1]));
        let step = |values: &[u32], size: u32| {
            let n = values.get(1)? - values[0];
            let even = n > 1 && size.is_multiple_of(n) && values.len() as u32 == size / n && values[0] < n;
            (even && values.windows(2).all(|w| w[1] - w[0] == n)).then_some((n, values[0]))
        };
        if let Some((from, to)) = self.random_minute {
            let within = |h: u32| format!("from {h:02}:{from:02} to {h:02}:{to:02}");
            if every_hour {
                return Some(format!("every hour at a random minute from :{from:02} to :{to:02}"));
            }
            let at: Vec<String> = hours.iter().map(|h| within(*h)).collect();
            return (at.len() <= 6).then(|| format!("at a random minute {}", list(&at)));
        }
        let often = if minutes.len() == 60 {
            Some("every minute".to_owned())
        } else {
            step(&minutes, 60).map(|(n, from)| match from {
                0 => format!("every {n} minutes"),
                _ => format!("every {n} minutes from :{from:02}"),
            })
        };
        if let Some(often) = often {
            return match span {
                _ if every_hour => Some(often),
                Some((a, b)) => Some(format!("{often} between {a:02}:00 and {b:02}:59")),
                None => None,
            };
        }
        if let [m] = minutes[..] {
            if every_hour {
                return Some(match m {
                    0 => "every hour".to_owned(),
                    _ => format!("every hour at :{m:02}"),
                });
            }
            if hours.len() > 2
                && let Some((n, from)) = step(&hours, 24)
            {
                return Some(format!("every {n} hours from {from:02}:{m:02}"));
            }
            if let Some((a, b)) = span.filter(|_| hours.len() > 3) {
                return Some(format!("every hour from {a:02}:{m:02} to {b:02}:{m:02}"));
            }
        }
        if every_hour {
            let at: Vec<String> = minutes.iter().map(|m| format!(":{m:02}")).collect();
            return (at.len() <= 6).then(|| format!("every hour at {}", list(&at)));
        }
        let at: Vec<String> = hours
            .iter()
            .flat_map(|h| minutes.iter().map(move |m| format!("{h:02}:{m:02}")))
            .collect();
        (at.len() <= 6).then(|| format!("at {}", list(&at)))
    }

    fn day_words(&self) -> String {
        let all_days = self.days.count_ones() == 31;
        let all_weekdays = self.weekdays.count_ones() == 7;
        let months: Vec<String> = bits(self.months.into())
            .map(|m| MONTH_NAMES[m as usize - 1].to_owned())
            .collect();
        let days: Vec<String> = bits(self.days.into()).map(|d| d.to_string()).collect();
        let weekdays = match self.weekdays {
            0b011_1110 => "Monday to Friday".to_owned(),
            set => {
                let names: Vec<String> = [1, 2, 3, 4, 5, 6, 0]
                    .into_iter()
                    .filter(|d| set & (1 << d) != 0)
                    .map(|d| DAY_NAMES[d].to_owned())
                    .collect();
                format!("every {}", list(&names))
            }
        };
        let in_months = if months.len() == 12 {
            "each month".to_owned()
        } else {
            list(&months)
        };
        let numbered = format!(
            "on {} {} of {in_months}",
            if days.len() == 1 { "day" } else { "days" },
            list(&days)
        );
        // under the either-day rule, a field naming every value makes every day match
        if self.either_day && (all_days || all_weekdays) || all_days && all_weekdays {
            return match months.len() {
                12 => "every day".to_owned(),
                _ => format!("every day in {}", list(&months)),
            };
        }
        if all_days {
            return match months.len() {
                12 => weekdays,
                _ => format!("{weekdays} in {}", list(&months)),
            };
        }
        if all_weekdays {
            return match (&days[..], &months[..]) {
                ([day], [month]) => format!("on {day} {month}"),
                _ => numbered,
            };
        }
        if self.either_day {
            format!("{numbered}, and {weekdays}")
        } else {
            format!("{weekdays}, only {numbered}")
        }
    }
}

fn bits(mask: u64) -> impl Iterator<Item = u32> {
    (0..64).filter(move |i| mask & (1 << i) != 0)
}

pub(crate) fn list(items: &[String]) -> String {
    match items {
        [rest @ .., last] if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => items.concat(),
    }
}

fn instants(at: DateTime, tz: &TimeZone, fixed: bool, out: &mut Vec<Timestamp>) {
    match tz.to_ambiguous_timestamp(at).offset() {
        AmbiguousOffset::Unambiguous { offset } => out.extend(offset.to_timestamp(at).ok()),
        AmbiguousOffset::Fold { before, after } => {
            out.extend(before.to_timestamp(at).ok());
            if !fixed {
                out.extend(after.to_timestamp(at).ok());
            }
        }
        AmbiguousOffset::Gap { before, .. } => {
            if fixed
                && let Ok(late) = before.to_timestamp(at)
                && let Ok(past) = late.checked_add(SignedDuration::from_secs(1))
                && let Some(jump) = tz.preceding(past).next()
            {
                out.push(jump.timestamp());
            }
        }
    }
}

fn field(text: &str, min: u32, max: u32, names: &[&str]) -> Result<u64, String> {
    let value = |v: &str| -> Result<u32, String> {
        let named = names.iter().position(|n| n.eq_ignore_ascii_case(v));
        named
            .map(|i| i as u32 + min)
            .or_else(|| v.parse().ok())
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(|| format!("\"{v}\" is not between {min} and {max}"))
    };
    let mut mask = 0;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, Some(step)),
            None => (part, None),
        };
        let (from, to) = if range == "*" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            (value(a)?, value(b)?)
        } else if step.is_none() {
            (value(range)?, value(range)?)
        } else {
            return Err(format!("\"{part}\": a step needs * or a range"));
        };
        let step: usize = match step {
            Some(s) => s
                .parse()
                .ok()
                .filter(|s| *s > 0)
                .ok_or_else(|| format!("\"{s}\" is not a step"))?,
            None => 1,
        };
        if from > to {
            return Err(format!("the range \"{range}\" runs backwards"));
        }
        for n in (from..=to).step_by(step) {
            mask |= 1u64 << n;
        }
    }
    Ok(mask)
}

fn random_range(text: &str, min: u8, max: u8) -> Result<Option<(u8, u8)>, String> {
    let Some((from, to)) = text.split_once('~') else {
        return Ok(None);
    };
    let bound = |v: &str, open: u8| match v {
        "" => Some(open),
        v => v.parse().ok().filter(|n| (min..=max).contains(n)),
    };
    match (bound(from, min), bound(to, max)) {
        (Some(from), Some(to)) if from <= to => Ok(Some((from, to))),
        _ => Err(format!("\"{text}\" is not a range between {min} and {max}")),
    }
}

fn fields(words: [&str; 5]) -> Result<Fields, String> {
    let [minute, hour, day, month, weekday] = words;
    let random_minute = random_range(minute, 0, 59)?;
    let mut weekdays = field(weekday, 0, 7, &DAYS)?;
    weekdays = (weekdays | weekdays >> 7) & 0x7f;
    Ok(Fields {
        minutes: match random_minute {
            Some((from, _)) => 1 << from,
            None => field(minute, 0, 59, &[])?,
        },
        random_minute,
        hours: field(hour, 0, 23, &[])? as u32,
        days: field(day, 1, 31, &[])? as u32,
        months: field(month, 1, 12, &MONTHS)? as u16,
        weekdays: weekdays as u8,
        either_day: !day.starts_with('*') && !weekday.starts_with('*'),
        fixed: !minute.starts_with('*') && !hour.starts_with('*'),
    })
}

fn nickname(word: &str) -> Option<[&'static str; 5]> {
    Some(match word.to_ascii_lowercase().as_str() {
        "@yearly" | "@annually" => ["0", "0", "1", "1", "*"],
        "@monthly" => ["0", "0", "1", "*", "*"],
        "@weekly" => ["0", "0", "*", "*", "0"],
        "@daily" | "@midnight" => ["0", "0", "*", "*", "*"],
        "@hourly" => ["0", "*", "*", "*", "*"],
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Cron(Fields),
    Reboot,
    Anacron { days: Option<u32>, delay_min: u32 },
    Folder(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub file: PathBuf,
    pub line: usize,
    pub user: String,
    pub when: When,
    pub original: String,
    pub command: String,
    pub stdin: Option<String>,
    pub zone: Option<String>,
    /// What anacron calls the job in the log.
    pub name: Option<String>,
}

impl Job {
    /// Whether a planned run or a start in the log is this job's: cron logs the line as it stands in the file.
    pub fn is(&self, user: &str, command: &str) -> bool {
        self.user == user
            && match &self.name {
                Some(name) => name == command,
                None => self.command == command || percent(command) == (self.command.clone(), self.stdin.clone()),
            }
    }

    pub fn words(&self) -> Option<String> {
        match self.when {
            When::Cron(f) => f.words(),
            When::Reboot => Some("when the machine starts".to_owned()),
            When::Anacron { days, delay_min } => {
                let often = match days {
                    None => "every month".to_owned(),
                    Some(1) => "every day".to_owned(),
                    Some(n) => format!("every {n} days"),
                };
                Some(format!("{often}, {delay_min} minutes after anacron starts"))
            }
            When::Folder(period) => Some(format!("with the {period} jobs")),
        }
    }

    pub fn runs(&self, tz: &TimeZone, after: Timestamp) -> Vec<Zoned> {
        self.runs_until(tz, after, None, 5)
    }

    pub(crate) fn runs_until(
        &self,
        tz: &TimeZone,
        after: Timestamp,
        end: Option<Timestamp>,
        limit: usize,
    ) -> Vec<Zoned> {
        let When::Cron(f) = self.when else {
            return Vec::new();
        };
        let tz = match &self.zone {
            Some(name) => match TimeZone::get(name) {
                Ok(tz) => tz,
                Err(_) => return Vec::new(),
            },
            None => tz.clone(),
        };
        f.runs(&tz, after)
            .take_while(|t| end.is_none_or(|end| *t < end))
            .take(limit)
            .map(|t| t.to_zoned(tz.clone()))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bad {
    pub file: PathBuf,
    pub line: usize,
    pub text: String,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Table {
    pub jobs: Vec<Job>,
    pub bad: Vec<Bad>,
    pub ignored: Vec<(PathBuf, &'static str)>,
    pub unreadable: Vec<(PathBuf, String)>,
}

fn word(s: &str) -> (&str, &str) {
    let s = s.trim_start_matches([' ', '\t']);
    let end = s.find([' ', '\t']).unwrap_or(s.len());
    (&s[..end], s[end..].trim_start_matches([' ', '\t']))
}

fn assignment(line: &str) -> Option<(&str, &str)> {
    let (name, value) = line.split_once('=')?;
    let name = name.trim().trim_matches(['"', '\'']);
    let valid = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    valid.then(|| (name, value.trim().trim_matches(['"', '\''])))
}

fn percent(text: &str) -> (String, Option<String>) {
    let mut command = String::new();
    let mut stdin: Option<String> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let c = match c {
            '\\' if chars.peek() == Some(&'%') => {
                chars.next();
                '%'
            }
            '%' if stdin.is_none() => {
                stdin = Some(String::new());
                continue;
            }
            '%' => '\n',
            c => c,
        };
        stdin.as_mut().unwrap_or(&mut command).push(c);
    }
    (command.trim_end().to_owned(), stdin)
}

fn entries(text: &str) -> impl Iterator<Item = (usize, &str, Option<String>)> {
    let mut zone = None;
    text.lines().enumerate().filter_map(move |(i, line)| {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        if let Some((name, value)) = assignment(line) {
            if name == "CRON_TZ" {
                zone = (!value.is_empty()).then(|| value.to_owned());
            }
            return None;
        }
        Some((i + 1, line, zone.clone()))
    })
}

pub fn parse(text: &str, file: &Path, user: Option<&str>) -> Table {
    let mut table = Table::default();
    for (number, line, zone) in entries(text) {
        match entry(line, user) {
            Ok((when, original, user, command)) => {
                let (command, stdin) = percent(command);
                table.jobs.push(Job {
                    file: file.to_owned(),
                    line: number,
                    user: user.to_owned(),
                    when,
                    original,
                    command,
                    stdin,
                    zone,
                    name: None,
                });
            }
            Err(why) => table.bad.push(Bad {
                file: file.to_owned(),
                line: number,
                text: line.to_owned(),
                why,
            }),
        }
    }
    table
}

fn entry<'a>(line: &'a str, user: Option<&'a str>) -> Result<(When, String, &'a str, &'a str), String> {
    // a leading `-` only stops the run being logged
    let line = line.strip_prefix('-').unwrap_or(line);
    let (first, mut rest) = word(line);
    let (when, original) = if first.starts_with('@') {
        let when = if first.eq_ignore_ascii_case("@reboot") {
            When::Reboot
        } else {
            let words = nickname(first).ok_or_else(|| format!("\"{first}\" is not a schedule"))?;
            When::Cron(fields(words)?)
        };
        (when, first.to_owned())
    } else {
        let mut words = [first; 5];
        for w in &mut words[1..] {
            (*w, rest) = word(rest);
        }
        if words[4].is_empty() {
            return Err("fewer than five time fields".to_owned());
        }
        (When::Cron(fields(words)?), words.join(" "))
    };
    let (user, command) = match user {
        Some(user) => (user, rest),
        None => word(rest),
    };
    if command.is_empty() {
        return Err("no command".to_owned());
    }
    Ok((when, original, user, command))
}

pub fn parse_anacron(text: &str, file: &Path) -> Table {
    let mut table = Table::default();
    for (number, line, _) in entries(text) {
        let (period, rest) = word(line);
        let (delay, rest) = word(rest);
        let (name, command) = word(rest);
        let days = match period {
            "@daily" => Some(Some(1)),
            "@weekly" => Some(Some(7)),
            "@monthly" => Some(None),
            "@yearly" | "@annually" => Some(Some(365)),
            n => n.parse().ok().map(Some),
        };
        match (days, delay.parse()) {
            (Some(days), Ok(delay_min)) if !command.is_empty() => table.jobs.push(Job {
                file: file.to_owned(),
                line: number,
                user: "root".to_owned(),
                when: When::Anacron { days, delay_min },
                original: format!("{period} {delay}"),
                command: command.to_owned(),
                stdin: None,
                zone: None,
                name: Some(name.to_owned()),
            }),
            _ => table.bad.push(Bad {
                file: file.to_owned(),
                line: number,
                text: line.to_owned(),
                why: "not \"period delay name command\"".to_owned(),
            }),
        }
    }
    table
}

/// Why cron leaves a file of this name alone. Debian's cron and run-parts take no dots at all.
fn ignored_name(name: &str, debian: bool) -> Option<&'static str> {
    const BACKUPS: [&str; 7] = [
        ".rpmsave", ".rpmorig", ".rpmnew", ".swp", ".cfsaved", ".pacnew", ".pacsave",
    ];
    if name.ends_with('~') || BACKUPS.iter().any(|s| name.ends_with(s)) || name.ends_with(",v") {
        Some("a backup file")
    } else if name.starts_with('.') || name.starts_with('#') {
        Some("a hidden file")
    } else if debian && name.contains('.') {
        Some("its name has a dot")
    } else {
        None
    }
}

/// Cron being installed or running is not checked.
pub fn load(root: &Path, user: &str, runner: &dyn Runner) -> Table {
    let debian = root.join("etc/debian_version").exists();
    let mut table = Table::default();
    let path = Path::new("/etc/crontab");
    if let Some(text) = read(root, path, &mut table) {
        table.add(parse(&text, path, None));
    }
    for (path, _) in files(root, "/etc/cron.d", debian, &mut table) {
        if let Some(text) = read(root, &path, &mut table) {
            table.add(parse(&text, &path, None));
        }
    }
    for period in PERIODS {
        for (path, mode) in files(root, &format!("/etc/cron.{period}"), debian, &mut table) {
            if mode & 0o111 == 0 {
                table.ignored.push((path, "not executable"));
                continue;
            }
            table.jobs.push(Job {
                command: path.display().to_string(),
                file: path,
                line: 0,
                user: "root".to_owned(),
                when: When::Folder(period),
                original: format!("cron.{period}"),
                stdin: None,
                zone: None,
                name: None,
            });
        }
    }
    let path = Path::new("/etc/anacrontab");
    if let Some(text) = read(root, path, &mut table) {
        table.add(parse_anacron(&text, path));
    }
    let own = Path::new("crontab -l");
    match runner.run("crontab", &["-l"]) {
        Ok(ran) if ran.ok => table.add(parse(&ran.stdout, own, Some(user))),
        Ok(ran) if ran.stderr.contains("no crontab for") => {}
        Ok(ran) => table.unreadable.push((own.to_owned(), ran.stderr.trim().to_owned())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => table.unreadable.push((own.to_owned(), e.to_string())),
    }
    // Debian's cron does not act on CRON_TZ
    if debian {
        table.jobs.iter_mut().for_each(|j| j.zone = None);
    }
    table
}

impl Table {
    fn add(&mut self, other: Table) {
        self.jobs.extend(other.jobs);
        self.bad.extend(other.bad);
    }
}

fn under(root: &Path, path: &Path) -> PathBuf {
    root.join(path.strip_prefix("/").unwrap_or(path))
}

fn read(root: &Path, path: &Path, table: &mut Table) -> Option<String> {
    match fs::read(under(root, path)) {
        Ok(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                table.unreadable.push((path.to_owned(), e.to_string()));
            }
            None
        }
    }
}

fn files(root: &Path, dir: &str, debian: bool, table: &mut Table) -> Vec<(PathBuf, u32)> {
    let entries = match fs::read_dir(under(root, Path::new(dir))) {
        Ok(entries) => entries,
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                table.unreadable.push((dir.into(), e.to_string()));
            }
            return Vec::new();
        }
    };
    let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    let mut out = Vec::new();
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = Path::new(dir).join(&name);
        let Ok(meta) = fs::metadata(entry.path()) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        match ignored_name(&name, debian) {
            Some(why) => table.ignored.push((path, why)),
            None => out.push((path, meta.permissions().mode())),
        }
    }
    out
}

/// A start the journal recorded. Cron records no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    pub t_us: u64,
    pub user: String,
    pub command: String,
}

impl Started {
    pub fn said(&self, tz: &TimeZone) -> String {
        let at = Timestamp::from_microsecond(self.t_us as i64).map(|t| t.to_zoned(tz.clone()));
        let clock = at.map_or_else(|_| "at an unknown time".to_owned(), |z| z.strftime("%H:%M").to_string());
        format!("started {clock}, no result is recorded")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Starts {
    /// Oldest first.
    pub started: Vec<Started>,
    /// How far back the log was read.
    pub since_us: u64,
}

/// Blocking; call it off the UI thread.
pub fn starts(now_us: u64) -> Result<Starts, LogError> {
    if access() == Access::OwnOnly {
        return Err(LogError::NotPermitted);
    }
    let failed = |e: anyhow::Error| LogError::Failed(format!("{e:#}"));
    let horizon = now_us.saturating_sub(LOG_DAYS * 24 * 3600 * 1_000_000);
    let mut journal = open_journal().map_err(failed)?;
    journal.seek(Seek::Head).map_err(failed)?;
    let oldest = journal.next(Read::Only(&[])).map_err(failed)?;
    let mut since_us = oldest.map_or(now_us, |e| e.t_us).max(horizon);
    let filter = Filter::default()
        .any(CRON_IDENTIFIERS.iter().map(|i| ("SYSLOG_IDENTIFIER", *i)))
        .any([("_UID", "0")]);
    journal.set_filter(&filter).map_err(failed)?;
    journal.seek(Seek::Tail).map_err(failed)?;
    let wanted = Read::Only(&["SYSLOG_IDENTIFIER", "_UID", "MESSAGE"]);
    let began = Instant::now();
    let mut entries = Vec::new();
    while let Some(e) = journal.previous(wanted).map_err(failed)? {
        if e.t_us < horizon {
            break;
        }
        entries.push(e);
        if entries.len() == LOG_ENTRIES || began.elapsed() > LOG_TIME {
            since_us = entries.last().map_or(since_us, |e| e.t_us);
            break;
        }
    }
    entries.reverse();
    Ok(Starts {
        started: started(&entries),
        since_us,
    })
}

/// Cron's and anacron's start lines. Only root's are taken: any program can write under their name.
pub fn started<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> Vec<Started> {
    entries
        .into_iter()
        .filter_map(|e| {
            let identifier = e.get("SYSLOG_IDENTIFIER")?;
            if !CRON_IDENTIFIERS.contains(&identifier) || e.get("_UID") != Some("0") {
                return None;
            }
            let (user, command) = if identifier == "anacron" {
                let name = e.message().strip_prefix("Job `")?.strip_suffix("' started")?;
                ("root", name)
            } else {
                let (user, rest) = e.message().strip_prefix('(')?.split_once(") CMD (")?;
                (user, rest.strip_suffix(')')?)
            };
            Some(Started {
                t_us: e.t_us,
                user: user.to_owned(),
                command: command.trim().to_owned(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::systemd::Ran;

    fn jobs(text: &str) -> Vec<Job> {
        let table = parse(text, Path::new("/etc/crontab"), None);
        assert_eq!(table.bad, []);
        table.jobs
    }

    fn cron(schedule: &str) -> Job {
        jobs(&format!("{schedule} root true")).remove(0)
    }

    fn next(schedule: &str, tz: &str, after: &str, n: usize) -> Vec<String> {
        let tz = TimeZone::get(tz).unwrap();
        let after = after.parse::<Timestamp>().unwrap();
        cron(schedule)
            .runs(&tz, after)
            .iter()
            .take(n)
            .map(|z| z.strftime("%m-%d %H:%M%:z").to_string())
            .collect()
    }

    #[test]
    fn steps_ranges_and_names_give_the_minutes_and_days_they_name() {
        let set = |s: &str| match cron(s).when {
            When::Cron(f) => f,
            _ => unreachable!(),
        };
        assert_eq!(
            bits(set("*/7 * * * *").minutes).collect::<Vec<_>>(),
            [0, 7, 14, 21, 28, 35, 42, 49, 56]
        );
        assert_eq!(bits(set("10-40/15 * * * *").minutes).collect::<Vec<_>>(), [10, 25, 40]);
        assert_eq!(set("0 0 * JAN,Feb MON-fri").months, 0b110);
        assert_eq!(set("0 0 * * MON-fri").weekdays, 0b011_1110);
        assert_eq!(set("0 0 * * 7").weekdays, set("0 0 * * sun").weekdays);
        assert_eq!(set("0 0 * * 5-7").weekdays, 0b110_0001);
        assert_eq!(set("@Daily"), set("0 0 * * *"));
    }

    #[test]
    fn cronies_random_range_is_a_job_that_says_the_minute_is_random() {
        assert_eq!(
            cron("0~59 3 * * *").words().as_deref(),
            Some("every day at a random minute from 03:00 to 03:59")
        );
        assert_eq!(
            cron("~ * * * *").words().as_deref(),
            Some("every hour at a random minute from :00 to :59")
        );
        assert_eq!(
            next("10~20 3 * * *", "UTC", "2027-01-01T00:00:00Z", 2),
            ["01-01 03:10+00:00", "01-02 03:10+00:00"],
            "one run an hour, not one for every minute it might fall on"
        );
        let bad = parse(
            "30~10 3 * * * root true\n0~60 3 * * * root true\n",
            "/etc/crontab".as_ref(),
            None,
        )
        .bad;
        assert_eq!(bad.len(), 2);
    }

    #[test]
    fn a_day_of_month_and_a_weekday_together_mean_either() {
        // 2027-01-01 is a Friday
        let runs = next("0 0 13 * 5", "UTC", "2027-01-01T12:00:00Z", 3);
        assert_eq!(runs, ["01-08 00:00+00:00", "01-13 00:00+00:00", "01-15 00:00+00:00"]);
        // a field starting with * keeps both conditions
        let runs = next("0 0 13 * */1", "UTC", "2027-01-01T12:00:00Z", 2);
        assert_eq!(runs, ["01-13 00:00+00:00", "02-13 00:00+00:00"]);
    }

    #[test]
    fn a_date_that_never_comes_ends_the_search() {
        assert_eq!(
            next("0 0 30 2 *", "UTC", "2027-01-01T00:00:00Z", 1),
            Vec::<String>::new()
        );
        assert_eq!(
            next("0 0 29 2 *", "UTC", "2097-01-01T00:00:00Z", 1),
            ["02-29 00:00+00:00"]
        );
    }

    #[test]
    fn an_hour_the_clock_skips_runs_fixed_jobs_at_the_jump_and_others_not_at_all() {
        // New York jumps from 02:00 to 03:00 on 2027-03-14
        let runs = next("30 2 * * *", "America/New_York", "2027-03-13T12:00:00Z", 2);
        assert_eq!(runs, ["03-14 03:00-04:00", "03-15 02:30-04:00"]);
        let runs = next("0 2 * * *", "America/New_York", "2027-03-13T12:00:00Z", 1);
        assert_eq!(runs, ["03-14 03:00-04:00"]);
        let runs = next("*/30 * * * *", "America/New_York", "2027-03-14T06:00:00Z", 3);
        assert_eq!(runs, ["03-14 01:30-05:00", "03-14 03:00-04:00", "03-14 03:30-04:00"]);
    }

    #[test]
    fn an_hour_the_clock_repeats_runs_fixed_jobs_once_and_others_twice() {
        // New York falls from 02:00 back to 01:00 on 2027-11-07
        let runs = next("30 1 * * *", "America/New_York", "2027-11-07T04:00:00Z", 2);
        assert_eq!(runs, ["11-07 01:30-04:00", "11-08 01:30-05:00"]);
        let runs = next("30 * * * *", "America/New_York", "2027-11-07T05:00:00Z", 3);
        assert_eq!(runs, ["11-07 01:30-04:00", "11-07 01:30-05:00", "11-07 02:30-05:00"]);
    }

    #[test]
    fn percent_environment_tabs_and_a_missing_newline_are_read_as_cron_reads_them() {
        let text = "SHELL=/bin/sh\n MAILTO = \"\"\nCRON_TZ=UTC\n\n# c\n\
                    5\t4 * *\t*\tbackup\tdate +\\%F  >x%line one%two\n@reboot root /bin/a b";
        let got = jobs(text);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].line, got[0].user.as_str()), (6, "backup"));
        assert_eq!(got[0].command, "date +%F  >x");
        assert_eq!(got[0].stdin.as_deref(), Some("line one\ntwo"));
        assert_eq!(got[0].zone.as_deref(), Some("UTC"));
        assert_eq!(got[0].original, "5 4 * * *");
        assert_eq!((got[1].when, got[1].command.as_str()), (When::Reboot, "/bin/a b"));
    }

    #[test]
    fn a_bad_line_is_kept_with_the_reason() {
        let text = "61 * * * * root x\n* * * * * root\n@often root x\n5/2 * * * * root x\n1 2 3\n";
        let table = parse(text, Path::new("/etc/crontab"), None);
        assert!(table.jobs.is_empty());
        assert_eq!(table.bad.iter().map(|b| b.line).collect::<Vec<_>>(), [1, 2, 3, 4, 5]);
        assert_eq!(table.bad[0].why, "\"61\" is not between 0 and 59");
        assert_eq!(table.bad[1].why, "no command");
        assert_eq!(table.bad[0].text, "61 * * * * root x");
    }

    #[test]
    fn words_say_what_the_fields_match() {
        let said = |s: &str| cron(s).words();
        let cases = [
            ("* * * * *", "every minute"),
            ("*/15 * * * *", "every 15 minutes"),
            (
                "*/15 9-17 * * 1-5",
                "every 15 minutes between 09:00 and 17:59, Monday to Friday",
            ),
            ("0 */6 * * *", "every 6 hours from 00:00"),
            ("17 * * * *", "every hour at :17"),
            ("0 9 * * 1-5", "Monday to Friday at 09:00"),
            ("30 4 1,15 * *", "on days 1 and 15 of each month at 04:30"),
            ("0 0 1 1 *", "on 1 January at 00:00"),
            ("0 0 13 * fri", "on day 13 of each month, and every Friday at 00:00"),
            ("@weekly", "every Sunday at 00:00"),
        ];
        for (schedule, words) in cases {
            assert_eq!(said(schedule).as_deref(), Some(words), "{schedule}");
        }
        // 7 does not divide the hour, so "every 7 minutes" would be wrong
        assert_eq!(said("*/7 * * * *"), None);
    }

    struct Crontab(Ran);

    impl Runner for Crontab {
        fn run(&self, _: &str, _: &[&str]) -> io::Result<Ran> {
            Ok(self.0.clone())
        }
    }

    fn machine(debian: bool) -> (tempfile::TempDir, Table) {
        let dir = tempfile::tempdir().unwrap();
        let put = |path: &str, text: &str, mode: u32| {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        };
        if debian {
            put("etc/debian_version", "13", 0o644);
        }
        put("etc/crontab", "17 * * * * root run-parts /etc/cron.hourly\n", 0o644);
        put("etc/cron.d/scrub.cron", "CRON_TZ=UTC\n1 1 * * * root scrub\n", 0o644);
        put("etc/cron.d/old~", "1 1 * * * root old\n", 0o644);
        put("etc/cron.d/.hidden", "", 0o644);
        put("etc/cron.daily/logrotate", "#!/bin/sh\n", 0o755);
        put("etc/cron.daily/notes", "", 0o644);
        put(
            "etc/anacrontab",
            "PATH=/bin\n1 5 cron.daily nice run-parts /etc/cron.daily\nbroken\n",
            0o644,
        );
        let own = Crontab(Ran {
            ok: true,
            stdout: "0 3 * * * sync\n".into(),
            stderr: String::new(),
        });
        let table = load(dir.path(), "ann", &own);
        (dir, table)
    }

    #[test]
    fn every_table_is_read_and_the_files_cron_skips_are_listed() {
        let (_dir, table) = machine(false);
        let got: Vec<(&str, &str)> = table
            .jobs
            .iter()
            .map(|j| (j.user.as_str(), j.command.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("root", "run-parts /etc/cron.hourly"),
                ("root", "scrub"),
                ("root", "/etc/cron.daily/logrotate"),
                ("root", "nice run-parts /etc/cron.daily"),
                ("ann", "sync"),
            ]
        );
        let ignored: Vec<_> = table
            .ignored
            .iter()
            .map(|(p, why)| (p.to_str().unwrap(), *why))
            .collect();
        assert_eq!(
            ignored,
            [
                ("/etc/cron.d/.hidden", "a hidden file"),
                ("/etc/cron.d/old~", "a backup file"),
                ("/etc/cron.daily/notes", "not executable"),
            ]
        );
        assert_eq!(table.bad.len(), 1);
        assert_eq!(table.jobs[1].zone.as_deref(), Some("UTC"));
    }

    #[test]
    fn debian_skips_names_with_dots() {
        let (_dir, table) = machine(true);
        assert!(table.jobs.iter().all(|j| j.command != "scrub"));
        assert!(
            table
                .ignored
                .iter()
                .any(|(p, why)| p.ends_with("scrub.cron") && *why == "its name has a dot")
        );
    }

    #[test]
    fn a_refused_crontab_is_unreadable_and_a_missing_one_is_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let ran = |stderr: &str| {
            Crontab(Ran {
                ok: false,
                stdout: String::new(),
                stderr: stderr.into(),
            })
        };
        assert_eq!(load(dir.path(), "ann", &ran("no crontab for ann")), Table::default());
        let table = load(dir.path(), "ann", &ran("You (ann) are not allowed to use this program"));
        assert_eq!(table.unreadable.len(), 1);
    }

    #[test]
    fn starts_are_read_from_roots_log_lines_only() {
        let entry = |identifier: &str, uid: &str, message: &str| Entry {
            t_us: 3 * 3600 * 1_000_000,
            fields: [("SYSLOG_IDENTIFIER", identifier), ("_UID", uid), ("MESSAGE", message)]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
        };
        let entries = [
            entry("CROND", "0", "(ann) CMD (sync (all))"),
            entry("CRON", "0", "(root) CMD (  run-parts /etc/cron.hourly)"),
            entry("anacron", "0", "Job `cron.daily' started"),
            entry("CROND", "0", "(ann) CMDEND (sync (all))"),
            entry("CROND", "1000", "(root) CMD (forged)"),
        ];
        let got = started(&entries);
        let lines: Vec<_> = got.iter().map(|s| (s.user.as_str(), s.command.as_str())).collect();
        assert_eq!(
            lines,
            [
                ("ann", "sync (all)"),
                ("root", "run-parts /etc/cron.hourly"),
                ("root", "cron.daily")
            ]
        );
        assert_eq!(got[0].said(&TimeZone::UTC), "started 03:00, no result is recorded");
    }
}
