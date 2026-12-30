use std::io;
use std::path::Path;

use journal::files::{FileLog, Options, sources};

use super::*;
use crate::data::changes::Stop;

const FILES: [&str; 4] = [
    "/var/log/kern.log",
    "/var/log/messages",
    "/var/log/syslog",
    "/var/log/everything.log",
];
const PAGE: usize = 2_000;
const LINES: usize = 200_000;
const FIRST: &str = "Linux version ";

pub(super) fn read(stop: &Stop) -> Result<(Side, Side), String> {
    let found = sources(&Options::here(Vec::new())).sources;
    let at = |path: &str| found.iter().find(|s| s.path == Path::new(path));
    let logs: Vec<_> = FILES.iter().filter_map(|path| at(path)).collect();
    let Some(log) = logs.iter().find(|s| s.closed.is_none()) else {
        return Err(match logs.first() {
            Some(log) => format!(
                "Earlier starts could only be read from {}, which this user may not read.",
                log.path.display()
            ),
            None => {
                "This computer keeps no log of earlier starts: no journal, and no kernel log file in /var/log.".into()
            }
        });
    };
    let mut file = FileLog::open(log).map_err(|e| failed(log.path.as_path(), &e))?;
    let lines = last_two(&mut file, stop).map_err(|e| failed(log.path.as_path(), &e))?;
    split(lines).ok_or_else(|| {
        format!(
            "{} does not hold the beginning of two starts, so there is nothing to compare.",
            log.path.display()
        )
    })
}

fn failed(path: &Path, e: &io::Error) -> String {
    format!("{} could not be read ({e}).", path.display())
}

/// The kernel's lines since the start before the last one, oldest first.
pub(super) fn last_two(file: &mut FileLog, stop: &Stop) -> io::Result<Vec<Entry>> {
    let mut lines: Vec<Entry> = Vec::new();
    let mut starts = 0;
    let mut read = 0;
    while starts < 2 && read < LINES && !stop.now() {
        let page = file.older(PAGE)?;
        read += page.entries.len();
        for e in page.entries.into_iter().rev() {
            if starts == 2 || e.get("SYSLOG_IDENTIFIER") != Some("kernel") {
                continue;
            }
            starts += usize::from(text(e.message()).1.starts_with(FIRST));
            lines.push(e);
        }
        if page.start && !file.open_older()? {
            break;
        }
    }
    lines.reverse();
    Ok(lines)
}

pub(super) fn split(lines: Vec<Entry>) -> Option<(Side, Side)> {
    let mut sides: Vec<Side> = Vec::new();
    for mut e in lines {
        let (since, message) = text(e.message());
        let message = message.to_owned();
        if message.starts_with(FIRST) {
            sides.push(Side {
                at_us: e.t_us,
                kernel_only: true,
                ..Side::default()
            });
        }
        let Some(side) = sides.last_mut() else { continue };
        let since = since.unwrap_or(e.t_us.saturating_sub(side.at_us));
        if since > WITHIN_US {
            side.to_us = WITHIN_US;
            continue;
        }
        side.to_us = side.to_us.max(since);
        side.kernel.note(e.t_us, since, &message);
        e.fields.insert("MESSAGE".into(), message);
        e.fields.insert("_TRANSPORT".into(), "kernel".into());
        side.note_line(&e, since);
    }
    let this = sides.pop()?;
    Some((this, sides.pop()?))
}

/// `[   12.345678] text`, where the kernel's clock is kept.
fn text(line: &str) -> (Option<u64>, &str) {
    let stamped = line.strip_prefix('[').and_then(|l| l.split_once("] "));
    let Some((stamp, rest)) = stamped else {
        return (None, line);
    };
    match stamp.trim().parse::<f64>() {
        Ok(seconds) => (Some((seconds * 1e6) as u64), rest),
        Err(_) => (None, line),
    }
}
