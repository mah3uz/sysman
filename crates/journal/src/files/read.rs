use std::fs::{self, File, Metadata};
use std::io::{self, BufReader, ErrorKind, Read};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::Packing;
use super::find::{Part, open_to_read};
use super::text::clean;

pub const LINE_CAP: usize = 64 * 1024;
const BLOCK: usize = 64 * 1024;
const TEXT_PER_CALL: usize = 8 << 20;
const SCAN_PER_CALL: u64 = 32 << 20;
const FOLLOW_PER_CALL: usize = 4 << 20;
const HEAD: usize = 1024;
const NEAR_ENOUGH: u64 = 1 << 20;
const LAST_LINE_SEARCH: u64 = 1 << 20;
const STILL_WRITING: Duration = Duration::from_secs(2);
const IDLE_POLLS: u32 = 2;
const WINDOW: u64 = 8 << 20;
const WINDOW_CAP: u64 = 64 << 20;
const UNPACKED_CAP: u64 = 4 << 30;
const ZSTD_WINDOW_LOG: u32 = 27;
const XZ_DICTIONARY_CAP: u8 = 28;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub at: u64,
    pub text: String,
    pub cut: bool,
}

#[derive(Debug, Default)]
pub struct Chunk {
    pub lines: Vec<Line>,
    pub start: bool,
}

pub struct Reader {
    path: PathBuf,
    bytes: Bytes,
    end: u64,
    block_at: u64,
    block: Vec<u8>,
    line: Back,
    start: bool,
}

#[derive(Default)]
struct Back {
    bytes: Vec<u8>,
    cut: bool,
}

impl Back {
    fn prepend(&mut self, earlier: &[u8]) {
        let mut all: Vec<u8> = earlier.iter().copied().filter(|b| *b != 0).take(LINE_CAP + 1).collect();
        all.append(&mut self.bytes);
        self.cut |= all.len() > LINE_CAP;
        all.truncate(LINE_CAP);
        self.bytes = all;
    }

    fn take(&mut self, at: u64) -> Line {
        let line = Line {
            at,
            text: clean(&self.bytes),
            cut: self.cut,
        };
        *self = Back::default();
        line
    }
}

impl Reader {
    pub fn open(part: &Part, live: bool) -> io::Result<Reader> {
        let (bytes, len) = match part.packing {
            Packing::None => {
                let file = open_to_read(&part.path)?;
                let len = file.metadata()?.len();
                (Bytes::Plain(file), len)
            }
            packing => {
                let packed = Packed::open(&part.path, packing)?;
                let len = packed.len;
                (Bytes::Packed(packed), len)
            }
        };
        let mut end = len;
        if live
            && let Bytes::Plain(file) = &bytes
            && file.metadata()?.modified()?.elapsed().is_ok_and(|e| e < STILL_WRITING)
        {
            end = after_last_newline(file, len)?;
        }
        let mut r = Reader {
            path: part.path.clone(),
            block_at: end,
            block: Vec::new(),
            line: Back::default(),
            start: end == 0,
            end,
            bytes,
        };
        r.go_to(end)?;
        Ok(r)
    }

    fn go_to(&mut self, end: u64) -> io::Result<()> {
        (self.block_at, self.end, self.start) = (end, end, end == 0);
        self.block.clear();
        self.line = Back::default();
        if end > 0 {
            (self.block_at, self.block) = self.bytes.before(end)?;
            if self.block.last() == Some(&b'\n') {
                self.block.pop();
            }
        }
        Ok(())
    }

    /// Passes over most of the lines at the end of a plain file that `is_later`, which gives `None` for one without
    /// a time.
    pub fn pass_over(&mut self, is_later: impl Fn(&str) -> Option<bool>) -> io::Result<()> {
        let Bytes::Plain(file) = &self.bytes else { return Ok(()) };
        let (mut low, mut high) = (0, self.end);
        while high - low > NEAR_ENOUGH {
            let middle = low + (high - low) / 2;
            let mut lines = Vec::new();
            Forward::new(middle).feed(&read_at(file, middle, BLOCK)?, &mut lines);
            // the first is what is left of a line
            let timed = lines.iter().skip(1).find_map(|l| Some((l.at, is_later(&l.text)?)));
            match timed {
                Some((at, true)) => high = at,
                Some((at, false)) => low = at,
                None => break,
            }
        }
        self.go_to(high)
    }

    /// Fewer than `max`, even none, means a call reached its limit of bytes, not the start of the file.
    pub fn back(&mut self, max: usize) -> io::Result<Chunk> {
        let mut lines = Vec::new();
        let (mut text, mut scanned) = (0, 0);
        while !self.start && lines.len() < max && text < TEXT_PER_CALL && scanned < SCAN_PER_CALL {
            if let Some(i) = self.block.iter().rposition(|b| *b == b'\n') {
                self.line.prepend(&self.block[i + 1..]);
                self.block.truncate(i);
                lines.push(self.line.take(self.block_at + i as u64 + 1));
            } else {
                self.line.prepend(&self.block);
                if self.block_at > 0 {
                    (self.block_at, self.block) = self.bytes.before(self.block_at)?;
                    scanned += self.block.len() as u64;
                    continue;
                }
                self.block.clear();
                self.start = true;
                lines.push(self.line.take(0));
            }
            text += lines.last().map_or(0, |l| l.text.len());
        }
        lines.reverse();
        Ok(Chunk {
            lines,
            start: self.start,
        })
    }

    pub fn first(&mut self, max: usize) -> io::Result<Vec<Line>> {
        let bytes = self.bytes.first()?;
        let mut forward = Forward::new(0);
        let mut lines = Vec::new();
        forward.feed(&bytes, &mut lines);
        lines.extend(forward.flush());
        lines.truncate(max);
        Ok(lines)
    }

    pub fn is_incomplete(&self) -> bool {
        matches!(&self.bytes, Bytes::Packed(p) if p.incomplete)
    }

    pub fn follow(&self) -> io::Result<Follow> {
        let Bytes::Plain(file) = &self.bytes else {
            return Err(io::Error::new(ErrorKind::Unsupported, "a packed file does not grow"));
        };
        let mut f = Follow {
            path: self.path.clone(),
            file: None,
            forward: Forward::new(self.end),
            head: Vec::new(),
            seen: (self.end, 0, 0),
            left: false,
            idle: 0,
        };
        f.head = head(file, self.end)?;
        f.file = Some(file.try_clone()?);
        Ok(f)
    }
}

fn after_last_newline(file: &File, len: u64) -> io::Result<u64> {
    let mut at = len;
    while at > 0 && len - at < LAST_LINE_SEARCH {
        let from = at.saturating_sub(BLOCK as u64);
        let block = read_at(file, from, (at - from) as usize)?;
        if let Some(i) = block.iter().rposition(|b| *b == b'\n') {
            return Ok(from + i as u64 + 1);
        }
        at = from;
    }
    Ok(if at == 0 { 0 } else { len })
}

fn read_at(file: &File, at: u64, len: usize) -> io::Result<Vec<u8>> {
    let mut out = vec![0; len];
    let mut got = 0;
    while got < len {
        match file.read_at(&mut out[got..], at + got as u64) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    out.truncate(got);
    Ok(out)
}

fn head(file: &File, len: u64) -> io::Result<Vec<u8>> {
    read_at(file, 0, len.min(HEAD as u64) as usize)
}

enum Bytes {
    Plain(File),
    Packed(Packed),
}

impl Bytes {
    fn before(&mut self, end: u64) -> io::Result<(u64, Vec<u8>)> {
        let from = end.saturating_sub(BLOCK as u64);
        let block = match self {
            Bytes::Plain(file) => read_at(file, from, (end - from) as usize)?,
            Bytes::Packed(p) => return p.before(end),
        };
        Ok((from, block))
    }

    fn first(&mut self) -> io::Result<Vec<u8>> {
        match self {
            Bytes::Plain(file) => read_at(file, 0, BLOCK),
            Bytes::Packed(p) => {
                let mut out = Vec::new();
                match unpack(&p.path, p.packing)?.take(BLOCK as u64).read_to_end(&mut out) {
                    Err(e) if out.is_empty() => Err(e),
                    _ => Ok(out),
                }
            }
        }
    }
}

/// A packed file can only be unpacked from its start, so a window of it is kept and moved back when needed.
struct Packed {
    path: PathBuf,
    packing: Packing,
    len: u64,
    window: Vec<u8>,
    window_at: u64,
    incomplete: bool,
}

impl Packed {
    fn open(path: &Path, packing: Packing) -> io::Result<Packed> {
        let mut p = Packed {
            path: path.to_path_buf(),
            packing,
            len: 0,
            window: Vec::new(),
            window_at: 0,
            incomplete: false,
        };
        p.incomplete = p.unpack_until(UNPACKED_CAP, WINDOW as usize)?;
        p.len = p.window_at + p.window.len() as u64;
        Ok(p)
    }

    fn before(&mut self, end: u64) -> io::Result<(u64, Vec<u8>)> {
        if end <= self.window_at {
            let keep = (self.len / 16).clamp(WINDOW, WINDOW_CAP);
            self.unpack_until(end, keep as usize)?;
        }
        let from = end.saturating_sub(BLOCK as u64).max(self.window_at);
        let at = |x: u64| ((x - self.window_at) as usize).min(self.window.len());
        Ok((from, self.window[at(from)..at(end)].to_vec()))
    }

    fn unpack_until(&mut self, stop: u64, keep: usize) -> io::Result<bool> {
        self.window = Vec::new();
        let mut from = unpack(&self.path, self.packing)?;
        let mut window = Vec::new();
        let mut block = vec![0; BLOCK];
        let mut done = 0u64;
        let short = loop {
            let want = (stop - done).min(BLOCK as u64) as usize;
            if want == 0 {
                break stop == UNPACKED_CAP;
            }
            match from.read(&mut block[..want]) {
                Ok(0) => break false,
                Ok(n) => {
                    if window.len() + n > keep * 2 {
                        window.drain(..window.len() - keep);
                    }
                    window.extend_from_slice(&block[..n]);
                    done += n as u64;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if done == 0 => return Err(e),
                Err(_) => break true,
            }
        };
        self.window_at = done - window.len() as u64;
        self.window = window;
        Ok(short)
    }
}

fn unpack(path: &Path, packing: Packing) -> io::Result<Box<dyn Read>> {
    let file = open_to_read(path)?;
    let unsupported = |why| Err(io::Error::new(ErrorKind::Unsupported, why));
    Ok(match packing {
        Packing::None => Box::new(file),
        Packing::Gzip => Box::new(flate2::read::MultiGzDecoder::new(BufReader::new(file))),
        Packing::Zstd => {
            let mut d = zstd::stream::read::Decoder::new(file)?;
            d.window_log_max(ZSTD_WINDOW_LOG)?;
            Box::new(d)
        }
        Packing::Xz => {
            if xz_dictionary(&read_at(&file, 12, 1024)?).is_some_and(|d| d > XZ_DICTIONARY_CAP) {
                return unsupported("needs too much memory to unpack");
            }
            Box::new(lzma_rust2::XzReader::new(BufReader::new(file), true))
        }
        Packing::Other => return unsupported("packed in a way that is not read"),
    })
}

/// The dictionary size code of the first block's LZMA2 filter: 28 is 64 MiB, what `xz -9` uses.
fn xz_dictionary(header: &[u8]) -> Option<u8> {
    let len = (*header.first()? as usize + 1) * 4;
    let filters = header.get(2..len)?;
    filters.windows(3).find(|w| w[0] == 0x21 && w[1] == 1).map(|w| w[2])
}

struct Forward {
    at: u64,
    line_at: u64,
    line: Vec<u8>,
    cut: bool,
}

impl Forward {
    fn new(at: u64) -> Forward {
        Forward {
            at,
            line_at: at,
            line: Vec::new(),
            cut: false,
        }
    }

    fn feed(&mut self, mut bytes: &[u8], out: &mut Vec<Line>) {
        while !bytes.is_empty() {
            let end = bytes.iter().position(|b| *b == b'\n');
            let part = &bytes[..end.unwrap_or(bytes.len())];
            let room = LINE_CAP - self.line.len();
            let before = self.line.len();
            self.line.extend(part.iter().filter(|b| **b != 0).take(room));
            self.cut |= self.line.len() - before == room && part.len() > room;
            let used = part.len() + usize::from(end.is_some());
            self.at += used as u64;
            bytes = &bytes[used..];
            if end.is_some() {
                out.push(self.end_line());
            }
        }
    }

    fn end_line(&mut self) -> Line {
        let line = Line {
            at: self.line_at,
            text: clean(&self.line),
            cut: self.cut,
        };
        self.line.clear();
        self.cut = false;
        self.line_at = self.at;
        line
    }

    fn flush(&mut self) -> Option<Line> {
        (self.at > self.line_at).then(|| self.end_line())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restart {
    Replaced,
    Truncated,
}

#[derive(Debug, Default)]
pub struct News {
    pub lines: Vec<Line>,
    pub restarted: Option<Restart>,
    /// After a restart, how many of `lines` are still what was left of the old file.
    pub from_old: usize,
    pub more: bool,
}

pub struct Follow {
    path: PathBuf,
    file: Option<File>,
    forward: Forward,
    /// The first bytes, which tell a file emptied and grown again from one that only grew.
    head: Vec<u8>,
    seen: (u64, i64, i64),
    left: bool,
    idle: u32,
}

impl Follow {
    pub fn poll(&mut self) -> io::Result<News> {
        let mut news = News::default();
        let Some(file) = self.file.take() else {
            self.reopen(&mut news)?;
            return Ok(news);
        };
        let stays = self.look(&file, &mut news);
        if matches!(stays, Ok(false)) {
            drop(file);
            news.lines.extend(self.forward.flush());
            self.reopen(&mut news)?;
        } else {
            self.file = Some(file);
        }
        stays.map(|_| news)
    }

    fn look(&mut self, file: &File, news: &mut News) -> io::Result<bool> {
        let meta = file.metadata()?;
        let now = (meta.len(), meta.mtime(), meta.mtime_nsec());
        if now != self.seen {
            if meta.len() < self.forward.at || head(file, self.head.len() as u64)? != self.head {
                news.lines.extend(self.forward.flush());
                news.restarted = Some(Restart::Truncated);
                news.from_old = news.lines.len();
                self.forward = Forward::new(0);
                self.head.clear();
            }
            self.seen = now;
        }
        self.read(file, meta.len(), news)?;
        if news.more || !self.is_gone(&meta) {
            return Ok(true);
        }
        // a program goes on writing to a renamed file until it is told to reopen, so it gets one more look
        Ok(meta.nlink() > 0 && !std::mem::replace(&mut self.left, true))
    }

    fn is_gone(&self, meta: &Metadata) -> bool {
        match fs::metadata(&self.path) {
            Ok(m) => (m.dev(), m.ino()) != (meta.dev(), meta.ino()),
            Err(_) => meta.nlink() == 0,
        }
    }

    fn reopen(&mut self, news: &mut News) -> io::Result<()> {
        let file = match open_to_read(&self.path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            other => other?,
        };
        self.forward = Forward::new(0);
        self.head.clear();
        self.seen = (0, 0, 0);
        self.left = false;
        news.restarted = Some(Restart::Replaced);
        news.from_old = news.lines.len();
        let len = file.metadata()?.len();
        self.read(&file, len, news)?;
        self.file = Some(file);
        Ok(())
    }

    fn read(&mut self, file: &File, len: u64, news: &mut News) -> io::Result<()> {
        if self.head.len() < HEAD && len > self.head.len() as u64 {
            self.head = head(file, len)?;
        }
        let from = self.forward.at;
        while self.forward.at < len {
            if self.forward.at - from >= FOLLOW_PER_CALL as u64 {
                news.more = true;
                break;
            }
            let block = read_at(
                file,
                self.forward.at,
                (len - self.forward.at).min(BLOCK as u64) as usize,
            )?;
            if block.is_empty() {
                break;
            }
            self.forward.feed(&block, &mut news.lines);
        }
        self.idle = if self.forward.at > from { 0 } else { self.idle + 1 };
        if self.idle >= IDLE_POLLS {
            news.lines.extend(self.forward.flush());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
