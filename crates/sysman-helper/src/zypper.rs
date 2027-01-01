use std::cmp::Reverse;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use schema::open_files::mounts::Table;
use schema::startup::clean;
use schema::zypper::{Answer, Entry, Line, What, entries, is_time};

use crate::startup::files::{Dir, Files};

const FOLDER: &str = "/var/log/zypp";
const NAME: &str = "history";
const MAX_FILES: usize = 50;
const MAX_LINE: u64 = 64 << 10;
/// An entry as JSON, without its texts.
const ENTRY_BYTES: usize = 80;

#[derive(Clone, Copy)]
struct Limits {
    packed: u64,
    /// Of all files together, unpacked.
    text: u64,
    lines: usize,
    answer: usize,
}

const LIMITS: Limits = Limits {
    packed: 32 << 20,
    text: 64 << 20,
    lines: 200_000,
    answer: 4 << 20,
};

type Stop<'a> = &'a dyn Fn() -> bool;

/// Whether zypper keeps a history here and it can be read; `None` where there is none.
pub fn works(root: &Path) -> Option<Result<(), String>> {
    match std::fs::read_dir(root.join(FOLDER.trim_start_matches('/'))) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        found => Some(found.map(drop).map_err(|e| format!("{FOLDER}: {e}"))),
    }
}

pub fn read(root: &Path, since: Option<&str>, stop: Stop) -> Result<Answer, String> {
    let mounts = Table::own().map_err(|e| format!("/proc/self/mountinfo: {e}"))?;
    read_with(root, &mounts, 0, since, LIMITS, stop)
}

fn read_with(
    root: &Path,
    mounts: &Table,
    admin: u32,
    since: Option<&str>,
    limits: Limits,
    stop: Stop,
) -> Result<Answer, String> {
    if since.is_some_and(|s| !is_time(s)) {
        return Err("since must be a time as in 2027-01-01 08:50:27".into());
    }
    let files = Files::new(root, mounts, admin).map_err(|e| format!("{}: {e}", root.display()))?;
    let dir = files.dir(Path::new(FOLDER)).map_err(|e| format!("{FOLDER}: {e}"))?;
    let names = files.names(&dir, Path::new("."), admin);
    let (names, more) = names.map_err(|e| format!("{FOLDER}: {e}"))?;
    let mut parts: Vec<(Reverse<(bool, i64)>, OsString)> = names
        .into_iter()
        .filter(|n| is_part(n.as_bytes()))
        .map(|n| (Reverse((n == NAME, files.changed(&dir, Path::new(&n)))), n))
        .collect();
    parts.sort();

    let mut answer = Answer::default();
    if more {
        answer
            .unread
            .push(format!("{FOLDER} has more files than are looked at"));
    }
    let mut newest_first = Vec::new();
    let mut left = limits;
    for (_, name) in parts.into_iter().take(MAX_FILES) {
        if left.text == 0 || left.lines == 0 || stop() {
            break;
        }
        match part(&files, &dir, Path::new(&name), &mut left, stop) {
            Ok(part) => {
                answer.first = part.first.or(answer.first);
                newest_first.push(part.lines);
            }
            Err(why) => answer
                .unread
                .push(clean(&format!("{}: {why}", dir.path.join(&name).display()))),
        }
    }
    let mut all = entries(newest_first.into_iter().rev().flatten());
    all.retain(|e| since.is_none_or(|since| e.at.as_str() >= since));
    let mut bytes = 0;
    let kept = all.iter().rev().take_while(|e| {
        bytes += size(e);
        bytes <= limits.answer
    });
    let cut = all.len() - kept.count();
    answer.entries = all.split_off(cut);
    if cut > 0 {
        answer.first = answer.entries.first().map(|e| e.at.clone());
    }
    Ok(answer)
}

fn is_part(name: &[u8]) -> bool {
    let rest = name.strip_prefix(NAME.as_bytes());
    rest.is_some_and(|rest| matches!(rest.first(), None | Some(b'-' | b'.')))
}

fn size(entry: &Entry) -> usize {
    let texts = match &entry.what {
        What::Command { line } => line.len(),
        What::Install { name, version, old } => name.len() + version.len() + old.as_ref().map_or(0, String::len),
        What::Remove { name, version } => name.len() + version.len(),
    };
    ENTRY_BYTES + texts
}

struct Part {
    lines: VecDeque<Line>,
    first: Option<String>,
}

fn part(files: &Files, dir: &Dir, name: &Path, left: &mut Limits, stop: Stop) -> Result<Part, String> {
    let (mut file, stat) = files.open(dir, name, files.admin).map_err(|e| e.to_string())?;
    let size = u64::try_from(stat.st_size).unwrap_or(u64::MAX);
    let failed = |e: io::Error| format!("damaged, or it could not be read ({e})");
    let packed = |file: File| {
        let fits = size <= left.packed;
        fits.then_some(file).ok_or("larger than is read".to_string())
    };
    let mut inside = false;
    let text: Box<dyn Read> = match name.extension().and_then(|e| e.to_str()) {
        Some("gz") => Box::new(flate2::read::MultiGzDecoder::new(packed(file)?)),
        Some("xz") => Box::new(lzma_rust2::XzReader::new(BufReader::new(packed(file)?), true)),
        Some("zst" | "bz2") => return Err("packed in a way that is not read".into()),
        _ => {
            if size > left.text {
                file.seek(SeekFrom::Start(size - left.text)).map_err(failed)?;
                inside = true;
            }
            Box::new(file.take(left.text))
        }
    };
    let mut text = BufReader::new(text);
    let mut part = Part {
        lines: VecDeque::new(),
        first: None,
    };
    let (mut read, mut line) = (0, Vec::new());
    loop {
        line.clear();
        let n = (&mut text)
            .take(MAX_LINE)
            .read_until(b'\n', &mut line)
            .map_err(failed)?;
        read += n as u64;
        if n == 0 || read > left.text {
            break;
        }
        if stop() {
            return Err("there was no time left for it".into());
        }
        let ends = line.ends_with(b"\n");
        let whole = !inside && (ends || (n as u64) < MAX_LINE);
        inside = !ends;
        let Some(found) = whole.then(|| Line::parse(&String::from_utf8_lossy(&line))).flatten() else {
            continue;
        };
        if part.first.is_none() {
            part.first = Some(found.at.clone());
        }
        if found.told.is_some() {
            part.lines.push_back(found);
        }
        if part.lines.len() > left.lines {
            part.lines.pop_front();
            part.first = part.lines.front().map(|l| l.at.clone());
        }
    }
    if read > left.text {
        left.text = 0;
        return Err("larger than is read".into());
    }
    left.text -= read;
    left.lines -= part.lines.len();
    Ok(part)
}

#[cfg(test)]
mod tests;
