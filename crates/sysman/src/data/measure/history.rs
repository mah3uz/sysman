use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use rustix::fs::{FlockOperation, flock};
use serde::{Deserialize, Serialize};

use super::super::agent::message::masked;
use super::super::{draft, history};
use super::{Ended, Measured, Missing, Reading, Report};
use crate::charts::format::{bytes, span};

pub const MOST_KEPT: usize = 300;
const COMMAND: usize = 4000;
/// Beyond this part of the middle, runs of one command say little about another time.
const UNEVEN: f64 = 0.2;
/// What one run alone is taken to differ by, either way.
const ALONE: f64 = 0.05;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spread {
    pub least: u64,
    pub middle: u64,
    pub most: u64,
}

impl Spread {
    fn of(mut all: Vec<u64>) -> Option<Self> {
        all.sort_unstable();
        let (&least, &most) = (all.first()?, all.last()?);
        let middle = all[(all.len() - 1) / 2].midpoint(all[all.len() / 2]);
        Some(Self { least, middle, most })
    }

    /// The distance from the least to the most, as a part of the middle.
    pub fn width(&self) -> f64 {
        (self.most - self.least) as f64 / self.middle.max(1) as f64
    }
}

/// One use of "Run and measure", with every number over all its runs. Times are in microseconds, the rest in bytes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    /// When it began, in microseconds since 1970, and what it is removed by.
    pub id: u64,
    /// Without passwords.
    pub command: String,
    /// Whether that is all the user typed, so that it can be run again.
    pub whole: bool,
    pub folder: PathBuf,
    pub runs: u32,
    /// Of the first run that did not end well.
    pub ended: Ended,
    pub slept: bool,
    pub time: Spread,
    pub processor: Result<Spread, Missing>,
    pub user: Result<Spread, Missing>,
    pub system: Result<Spread, Missing>,
    pub memory: Result<Spread, Missing>,
    pub files: Result<Spread, Missing>,
    pub read: Result<Spread, Missing>,
    pub written: Result<Spread, Missing>,
}

impl Kept {
    /// `None` when not one run was counted.
    pub fn of(command: &str, folder: &Path, report: &Report) -> Option<Self> {
        let runs = &report.runs;
        let hidden = hidden(command);
        let over = |number: fn(&Measured) -> Reading| -> Result<Spread, Missing> {
            let all = runs.iter().map(number).collect::<Result<Vec<_>, _>>()?;
            Spread::of(all).ok_or(Missing::Gone)
        };
        Some(Self {
            id: runs.first()?.at_us,
            whole: hidden == command,
            command: hidden,
            folder: folder.to_owned(),
            runs: runs.len() as u32,
            ended: runs
                .iter()
                .map(|r| r.ended)
                .find(|e| *e != Ended::Code(0))
                .unwrap_or(Ended::Code(0)),
            slept: runs.iter().any(|r| !r.slept.is_zero()),
            time: Spread::of(runs.iter().map(|r| r.time.as_micros() as u64).collect())?,
            processor: over(|r| Ok(r.numbers.user_us? + r.numbers.system_us?)),
            user: over(|r| r.numbers.user_us),
            system: over(|r| r.numbers.system_us),
            memory: over(|r| r.numbers.memory),
            files: over(|r| r.numbers.files),
            read: over(|r| r.numbers.read),
            written: over(|r| r.numbers.written),
        })
    }

    pub fn same_command(&self, other: &Self) -> bool {
        self.command == other.command && self.folder == other.folder
    }

    /// Whether the runs took such different times that a comparison says little.
    pub fn uneven(&self) -> bool {
        self.time.width() > UNEVEN
    }
}

fn hidden(command: &str) -> String {
    // whole first, for a word in quotes that goes over several lines, then by line, as each begins a command
    let hidden = masked(&redact::line(command));
    match hidden.char_indices().nth(COMMAND) {
        Some((at, _)) => format!("{}…", &hidden[..at]),
        None => hidden,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Difference {
    pub what: &'static str,
    /// Of what it was before; `None` when one of the two is missing or it was nothing before.
    pub percent: Option<f64>,
    /// Within what the runs differ by among themselves.
    pub within_spread: bool,
    pub words: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub differences: Vec<Difference>,
    /// What makes the comparison weak.
    pub cautions: Vec<String>,
}

pub fn compare(run: &Kept, earlier: &Kept) -> Comparison {
    let alone = [run.runs, earlier.runs].map(|n| if n == 1 { ALONE } else { 0. });
    let time = |us: f64| span(us / 1e6);
    let row = |what, now: &Result<Spread, Missing>, before: &Result<Spread, Missing>, show: fn(f64) -> String| {
        difference(what, *now, *before, alone, show)
    };
    let differences = vec![
        row("Time", &Ok(run.time), &Ok(earlier.time), time),
        row("Processor time", &run.processor, &earlier.processor, time),
        row("Highest memory use", &run.memory, &earlier.memory, bytes),
        row("Read from disk", &run.read, &earlier.read, bytes),
        row("Written to disk", &run.written, &earlier.written, bytes),
    ];

    let mut cautions = Vec::new();
    if run.uneven() || earlier.uneven() {
        cautions.push("The runs took very different times, so the comparison says little.".to_owned());
    }
    if run.runs == 1 || earlier.runs == 1 {
        cautions.push("One run alone can be slow or fast by chance. More runs say more.".into());
    }
    if run.ended != earlier.ended || matches!(run.ended, Ended::Stopped | Ended::OutOfMemory) {
        cautions.push(format!(
            "They may not have done the same work. Now: {} Before: {}",
            run.ended.words(),
            earlier.ended.words()
        ));
    }
    if run.slept || earlier.slept {
        cautions.push("The computer slept during a run. That time is not counted.".into());
    }
    if let (Ok(now), Ok(before), Ok(files), Ok(files_before)) = (run.memory, earlier.memory, run.files, earlier.files)
        && !differences[2].within_spread
        && files.middle.abs_diff(files_before.middle) * 2 >= now.middle.abs_diff(before.middle)
    {
        cautions.push(
            "Most of the difference in memory is files that Linux kept there, which depends on what was read before."
                .into(),
        );
    }
    Comparison { differences, cautions }
}

fn difference(
    what: &'static str,
    now: Result<Spread, Missing>,
    before: Result<Spread, Missing>,
    alone: [f64; 2],
    show: fn(f64) -> String,
) -> Difference {
    let (now, before) = match (now, before) {
        (Ok(now), Ok(before)) => (now, before),
        (Err(why), _) | (_, Err(why)) => {
            return Difference {
                what,
                percent: None,
                within_spread: false,
                words: format!("Can't be compared: {}.", why.words()),
            };
        }
    };
    let ends = |s: Spread, room: f64| (s.least as f64 * (1. - room), s.most as f64 * (1. + room));
    let ((least, most), (least_before, most_before)) = (ends(now, alone[0]), ends(before, alone[1]));
    let within_spread = least <= most_before && least_before <= most;
    let (middle, was) = (now.middle as f64, before.middle as f64);
    let percent = (was > 0.).then(|| (middle / was - 1.) * 100.);
    let both = format!("{}, {} before", show(middle), show(was));
    let words = match percent {
        _ if within_spread => format!("About the same: {both}"),
        Some(p) if p.abs() < 0.5 => format!("Less than 1% {}: {both}", if p < 0. { "less" } else { "more" }),
        Some(p) => format!("{:.0}% {}: {both}", p.abs(), if p < 0. { "less" } else { "more" }),
        None => both,
    };
    Difference {
        what,
        percent,
        within_spread,
        words,
    }
}

/// The earlier runs, one in each line of a small file that only the user may read.
pub struct History {
    pub(super) path: PathBuf,
}

impl History {
    pub fn own() -> Self {
        Self::at(history::db_path().with_file_name("measured.jsonl"))
    }

    pub(crate) fn at(path: PathBuf) -> Self {
        Self { path }
    }

    /// The newest first. A line that is damaged is left out.
    pub fn read(&self) -> Result<Vec<Kept>, String> {
        let text = match fs::read(&self.path) {
            Ok(text) => text,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Ok(Vec::new()),
            Err(e) => return Err(format!("The earlier runs cannot be read: {e}.")),
        };
        let lines = text.split(|&b| b == b'\n');
        Ok(lines.filter_map(|line| serde_json::from_slice(line).ok()).collect())
    }

    pub fn add(&self, mut new: Kept) -> Result<Vec<Kept>, String> {
        self.change(|all| {
            while all.iter().any(|kept| kept.id == new.id) {
                new.id += 1;
            }
            // not sorted by time, as the clock can be set back
            all.insert(0, new);
            all.truncate(MOST_KEPT);
        })
    }

    /// Undoes `remove`; `at` is the place it had in the list.
    pub fn put_back(&self, kept: Kept, at: usize) -> Result<Vec<Kept>, String> {
        self.change(|all| {
            if all.iter().all(|other| other.id != kept.id) {
                all.insert(at.min(all.len()), kept);
            }
        })
    }

    pub fn remove(&self, id: u64) -> Result<Vec<Kept>, String> {
        self.change(|all| all.retain(|kept| kept.id != id))
    }

    pub fn remove_all(&self) -> Result<Vec<Kept>, String> {
        self.change(Vec::clear)
    }

    /// One that cannot be read is left as it is.
    fn change(&self, f: impl FnOnce(&mut Vec<Kept>)) -> Result<Vec<Kept>, String> {
        let failed = |e: std::io::Error| format!("The runs could not be saved: {}.", draft::why(&e));
        let folder = self.path.parent().unwrap_or(Path::new("/"));
        fs::create_dir_all(folder).map_err(failed)?;
        // another window of sysman can be a program of its own
        let turn = File::open(folder).map_err(failed)?;
        flock(&turn, FlockOperation::LockExclusive).map_err(|e| failed(e.into()))?;
        let mut all = self.read()?;
        f(&mut all);
        let mut text = String::new();
        for kept in &all {
            text += &serde_json::to_string(kept).map_err(|e| failed(e.into()))?;
            text.push('\n');
        }
        draft::write(&self.path, &text).map_err(failed)?;
        Ok(all)
    }
}
