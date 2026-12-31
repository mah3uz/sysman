use std::path::PathBuf;

use gpui::SharedString;
use gpui_kit_assets::IconName;
use jiff::{Timestamp, Zoned, tz::TimeZone};

use crate::charts::format::{bytes, plural, span, thousands};
use crate::data::find_files::shown;
use crate::data::measure::history::{Difference, Kept, Spread, compare};
use crate::data::measure::{Ended, MOST_RUNS, Missing, Options, Shown};
use crate::screens::disk::entered;

pub const OFTEN: [u32; 4] = [1, 3, 5, 10];
pub const NOT_MEASURED: &str = "Not measured";
pub const HIDDEN: &str = "A password was taken out, so it can't be run again from here";
pub const HIDDEN_HERE: &str = "A password in the command is not kept. It is hidden here and in the earlier runs, so it can't be run again from there.";
/// A longer line of the output goes on in the next row, so that no row is slow to draw.
const ROW_BYTES: usize = 1000;
const NAMED: usize = 60;

#[derive(Debug, Clone, PartialEq)]
pub struct Form {
    pub command: String,
    pub folder: String,
    pub picked: Option<PathBuf>,
    /// `None` for the number that is typed.
    pub runs: Option<u32>,
    pub typed: String,
    pub warm_up: bool,
}

impl Form {
    pub fn of(folder: PathBuf) -> Self {
        Self {
            command: String::new(),
            folder: shown(&folder),
            picked: Some(folder),
            runs: Some(1),
            typed: "2".into(),
            warm_up: false,
        }
    }

    pub fn empty(&self) -> bool {
        self.command.trim().is_empty()
    }

    /// Enter writes another line here, so that it starts nothing by accident.
    pub fn several_lines(&self) -> bool {
        self.command.contains('\n')
    }

    pub fn how_often(&self) -> Result<u32, String> {
        let typed = || self.typed.trim().parse().ok().filter(|n| (1..=MOST_RUNS).contains(n));
        self.runs
            .or_else(typed)
            .ok_or_else(|| format!("How often has to be a number from 1 to {MOST_RUNS}."))
    }

    pub fn place(&self) -> Result<PathBuf, String> {
        entered(&self.folder, self.picked.as_ref()).map_err(str::to_owned)
    }

    pub fn asked(&self) -> Result<(PathBuf, Options), String> {
        let options = Options {
            runs: self.how_often()?,
            warm_up: self.warm_up,
        };
        Ok((self.place()?, options))
    }

    pub fn fill(&mut self, kept: &Kept) {
        *self = Self {
            command: kept.command.clone(),
            runs: Some(kept.runs).filter(|runs| OFTEN.contains(runs)),
            typed: kept.runs.to_string(),
            warm_up: self.warm_up,
            ..Self::of(kept.folder.clone())
        };
    }
}

pub struct Example {
    pub icon: IconName,
    pub title: &'static str,
    pub detail: &'static str,
    pub command: &'static str,
    pub runs: u32,
}

pub const EXAMPLES: [Example; 3] = [
    Example {
        icon: IconName::Hourglass,
        title: "Wait two seconds",
        detail: "Takes time and hardly any processor, which are not the same",
        command: "sleep 2",
        runs: 1,
    },
    Example {
        icon: IconName::Cpu,
        title: "Put a million numbers in order",
        detail: "Starts four programs, and all of them are counted",
        command: "seq 1000000 | shuf | sort -n | tail -n 1",
        runs: 1,
    },
    Example {
        icon: IconName::HardDrive,
        title: "Add up the files in /usr/share",
        detail: "Three times: the first can be slower, as Linux keeps what it has read",
        command: "du -sh /usr/share",
        runs: 3,
    },
];

/// The first line, short enough to stand in a sentence.
pub fn short(command: &str) -> String {
    let command = command.trim();
    let line = command.lines().next().unwrap_or_default();
    match line.char_indices().nth(NAMED) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None if line.len() < command.len() => format!("{line} …"),
        None => line.to_owned(),
    }
}

fn local(us: u64) -> Zoned {
    let at = Timestamp::from_microsecond(us as i64).unwrap_or_default();
    at.to_zoned(TimeZone::system())
}

fn is_yesterday(at: &Zoned, now: &Zoned) -> bool {
    now.date().yesterday().is_ok_and(|day| day == at.date())
}

fn date(at: &Zoned, now: &Zoned) -> String {
    let pattern = if at.year() == now.year() { "%-d %B" } else { "%-d %B %Y" };
    at.strftime(pattern).to_string()
}

pub fn when(us: u64, now: &Zoned) -> String {
    let at = local(us);
    let time = at.strftime("%H:%M");
    match () {
        _ if at.date() == now.date() => format!("Today {time}"),
        _ if is_yesterday(&at, now) => format!("Yesterday {time}"),
        _ => format!("{} {time}", date(&at, now)),
    }
}

/// How a sentence that ends in "than" goes on.
fn than(us: u64, now: &Zoned) -> String {
    let at = local(us);
    match () {
        _ if at.date() == now.date() => format!("at {}", at.strftime("%H:%M")),
        _ if is_yesterday(&at, now) => "yesterday".into(),
        _ => format!("on {}", date(&at, now)),
    }
}

/// How the time compares with an earlier run; `None` when they did not do the same work.
pub fn verdict(run: &Kept, earlier: &Kept, now: &Zoned) -> Option<String> {
    if run.ended != earlier.ended || matches!(run.ended, Ended::Stopped | Ended::OutOfMemory) {
        return None;
    }
    let than = than(earlier.id, now);
    let time = compare(run, earlier).differences.into_iter().next()?;
    Some(match time.percent? {
        _ if time.within_spread => format!("About the same as {than}"),
        p if p >= 100. => format!("{:.1} times as long as {than}", 1. + p / 100.),
        p => {
            let how = if p < 0. { "faster" } else { "slower" };
            let p = p.abs();
            let much = if p < 1. {
                "Less than 1%".into()
            } else {
                format!("{p:.0}%")
            };
            format!("{much} {how} than {than}")
        }
    })
}

pub fn cores_words(cores: f64) -> String {
    match cores {
        ..0.05 => "Hardly any: most of the time it waited".into(),
        ..0.95 => format!("{:.0}% of one core, on average", cores * 100.),
        ..1.05 => "One core was busy all the time".into(),
        _ => format!("{cores:.1} cores were busy at once, on average"),
    }
}

pub fn why_words(why: Missing) -> String {
    let words = why.words();
    let mut letters = words.chars();
    let first = letters.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    // the name of a program stays as it is written
    if words.starts_with("systemd") {
        format!("{words}.")
    } else {
        format!("{first}{}.", letters.as_str())
    }
}

/// One measured thing with what it means, or why there is no number.
#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    pub label: &'static str,
    pub value: String,
    pub means: String,
}

fn time(us: u64) -> String {
    span(us as f64 / 1e6)
}

fn size(b: u64) -> String {
    if b == 0 { "Nothing".into() } else { bytes(b as f64) }
}

fn range(s: Spread, show: fn(u64) -> String) -> Option<String> {
    (show(s.least) != show(s.most)).then(|| format!("From {} to {}", show(s.least), show(s.most)))
}

pub fn facts(kept: &Kept) -> [Fact; 4] {
    let fact = |label, of: Result<Spread, Missing>, show: fn(u64) -> String, means: &dyn Fn(Spread) -> String| {
        let (value, means) = match of {
            Err(why) => (NOT_MEASURED.into(), why_words(why)),
            Ok(s) => {
                let parts = [Some(means(s)), range(s, show)].into_iter().flatten();
                (show(s.middle), parts.collect::<Vec<_>>().join(". "))
            }
        };
        Fact { label, value, means }
    };
    let cores = |s: Spread| cores_words(s.middle as f64 / kept.time.middle.max(1) as f64);
    let memory = |s: Spread| match kept.files {
        Ok(files) if files.middle * 5 > s.middle => format!(
            "With {} of files, which Linux gives back when it needs the room",
            bytes(files.middle as f64)
        ),
        _ => "Of all that ran at once".into(),
    };
    let read = |s: Spread| match s.middle {
        0 => "What it read was in memory already, or it read no files".into(),
        _ => "What was in memory already is not in it".into(),
    };
    [
        fact("Processor time", kept.processor, time, &cores),
        fact("Memory at its highest", kept.memory, size, &memory),
        fact("Read from disk", kept.read, size, &read),
        fact("Written to disk", kept.written, size, &|_| "Until it ended".into()),
    ]
}

/// Below this, starting a program at all takes as long as what it does.
const SHORT_US: u64 = 50_000;

pub fn uneven_words(kept: &Kept) -> &'static str {
    match kept.time.middle < SHORT_US {
        true => {
            "It is so short that chance decides how long a run takes, so these times say little beside those of another \
             command."
        }
        false => {
            "These runs took very different times, so they say little beside those of another command. Something else \
             may have kept the computer busy. Try more runs, or a quieter moment."
        }
    }
}

pub fn time_label(runs: u32) -> String {
    match runs {
        1 => "Time".into(),
        runs => format!("Time, the middle of {runs} runs"),
    }
}

/// The result to paste into a message.
pub fn as_text(kept: &Kept, now: &Zoned) -> String {
    let mut lines = vec![
        kept.command.clone(),
        format!("In {}", shown(&kept.folder)),
        String::new(),
    ];
    let spread = if kept.runs > 1 {
        let of = kept.time;
        format!(", fastest {}, slowest {}", time(of.least), time(of.most))
    } else {
        String::new()
    };
    lines.push(format!("{}: {}{spread}", time_label(kept.runs), time(kept.time.middle)));
    let facts = facts(kept).map(|f| format!("{}: {}. {}", f.label, f.value, f.means.trim_end_matches('.')));
    lines.extend(facts);
    lines.push(kept.ended.words());
    lines.push(String::new());
    lines.push(format!("Measured with sysman, {}", when(kept.id, now)));
    lines.join("\n")
}

/// One line of a comparison; the shares are of the larger of the two.
#[derive(Debug, Clone, PartialEq)]
pub struct Beside {
    pub what: &'static str,
    pub values: [String; 2],
    pub shares: Option<[f64; 2]>,
    pub change: String,
}

pub fn beside(before: &Kept, after: &Kept, differences: &[Difference]) -> Vec<Beside> {
    type Get = fn(&Kept) -> Result<Spread, Missing>;
    let rows: [(Get, fn(u64) -> String); 5] = [
        (|k| Ok(k.time), time),
        (|k| k.processor, time),
        (|k| k.memory, size),
        (|k| k.read, size),
        (|k| k.written, size),
    ];
    let rows = rows.into_iter().zip(differences);
    rows.map(|((get, show), d)| {
        let both = [get(before), get(after)];
        let value = |of: Result<Spread, Missing>| of.map_or(NOT_MEASURED.into(), |s| show(s.middle));
        let shares = match both {
            [Ok(a), Ok(b)] => {
                let most = a.middle.max(b.middle).max(1) as f64;
                Some([a.middle as f64 / most, b.middle as f64 / most])
            }
            _ => None,
        };
        let change = match (shares, d.percent) {
            (None, _) => d.words.clone(),
            (_, None) if d.within_spread => "The same".into(),
            (_, None) => "None before".into(),
            _ if d.within_spread => "About the same".into(),
            (_, Some(p)) if p >= 100. => format!("{:.1} times as much", 1. + p / 100.),
            (_, Some(p)) if p.abs() < 1. => format!("Less than 1% {}", if p < 0. { "less" } else { "more" }),
            (_, Some(p)) => format!("{:.0}% {}", p.abs(), if p < 0. { "less" } else { "more" }),
        };
        Beside {
            what: d.what,
            values: both.map(value),
            shares,
            change,
        }
    })
    .collect()
}

/// Where each run stands on an axis, and the times at its two ends.
pub fn axis(all: &[u64], middle: u64) -> (Vec<f32>, [u64; 2]) {
    // runs that hardly differ must not look far apart
    let room = middle / 10;
    let least = all.iter().copied().min().unwrap_or(0).min(middle - room);
    let most = all.iter().copied().max().unwrap_or(0).max(middle + room);
    let at = |us: u64| (us - least) as f32 / (most - least).max(1) as f32;
    (all.iter().map(|&us| at(us)).collect(), [least, most])
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Text(SharedString),
    LeftOut(SharedString),
}

fn rows(text: &str, out: &mut Vec<Line>) {
    for line in text.lines() {
        let line = line.replace('\t', "    ");
        let mut rest = line.as_str();
        loop {
            let (row, more) = rest.split_at(rest.floor_char_boundary(ROW_BYTES));
            out.push(Line::Text(row.to_owned().into()));
            if more.is_empty() {
                break;
            }
            rest = more;
        }
    }
}

pub fn printed(shown: &Shown) -> Vec<Line> {
    let mut out = Vec::new();
    rows(&shown.first, &mut out);
    if shown.skipped_bytes > 0 {
        let lines = plural(shown.skipped_lines as usize, "line", "lines");
        let left_out = format!("{lines} left out here ({})", bytes(shown.skipped_bytes as f64));
        out.push(Line::LeftOut(left_out.into()));
        rows(&shown.last, &mut out);
    }
    out
}

/// What was printed as one text, with the gap named.
pub fn printed_text(shown: &Shown) -> String {
    if shown.skipped_bytes == 0 {
        return shown.first.clone();
    }
    format!(
        "{}[{} lines left out]\n{}",
        shown.first,
        thousands(shown.skipped_lines as i64),
        shown.last
    )
}
