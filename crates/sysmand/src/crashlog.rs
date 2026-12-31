use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use anyhow::{Context, Result, bail, ensure};
use jiff::civil::Date;
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;

const RING: &str = "samples.ring";
const CUT: &str = "samples.ring.cut";
const BLOCK: u64 = 4096;
const DAY_BYTES: u64 = 32 << 20;
const MAX_BYTES: u64 = 256 << 20;
const FULL_DISK_BYTES: u64 = 4 << 20;
const MAGIC: [u8; 4] = *b"SML1";
const HEAD: usize = 24;
const BATCH_MAX: usize = 512 << 10;

/// Several minutes of samples, on a machine with many devices too.
const TAIL: u64 = 4 << 20;

pub struct CrashLog {
    dir: PathBuf,
    keep_days: u32,
    day: Option<Date>,
    ring: Ring,
}

impl CrashLog {
    pub fn open(dir: PathBuf, keep_days: u32) -> Result<Self> {
        private_dir(&dir)?;
        let bytes = (u64::from(keep_days.max(1)) * DAY_BYTES).min(MAX_BYTES);
        let ring = Ring::new(open_ring(&dir, bytes)?)?;
        Ok(Self {
            dir,
            keep_days,
            day: None,
            ring,
        })
    }

    pub fn day(&self) -> Option<Date> {
        self.day
    }

    pub fn start_day(&mut self, day: Date) {
        self.day = Some(day);
        self.prune(day);
    }

    /// Has the day's record of the hardware written again.
    pub fn restart_day(&mut self) {
        self.day = None;
    }

    pub fn write(&mut self, record: &Value, sync: bool) -> Result<()> {
        self.ring.write(record, sync)
    }

    /// Removes what was recorded from `from` until before `to`, with whatever cannot be read; returns lines and bytes.
    pub fn erase(log: &Mutex<CrashLog>, from: i64, to: i64) -> Result<(u64, u64)> {
        let held = || log.lock().unwrap_or_else(PoisonError::into_inner);
        let (dir, file) = {
            let log = held();
            (log.dir.clone(), log.ring.file.try_clone()?)
        };
        let gone = |line: &[u8]| {
            serde_json::from_slice::<Stamp>(line).map_or(true, |s| (from..to).contains(&(s.t.round() as i64)))
        };
        // unpacking takes seconds, in which samples go on; the lock is for the changes alone
        let mut lines = 0;
        let mut found = Vec::new();
        for r in index(&file)? {
            let all = r.lines(&file).unwrap_or_default();
            let (kept, n) = without(&all, gone);
            if n > 0 || all.is_empty() {
                lines += n;
                found.push((r, kept));
            }
        }
        held().ring.erase(&dir, &found, gone)?;
        file.sync_data()?;
        let mut bytes = 0;
        for (_, path) in daily(&dir) {
            let (n, freed) = erase_daily(&path, gone)?;
            lines += n;
            bytes += freed;
        }
        // of a start that was killed
        let unfinished = dir.join(format!("{RING}.new"));
        if unfinished.exists() {
            std::fs::remove_file(unfinished)?;
        }
        Ok((lines, bytes))
    }

    /// Deletes the daily files older versions wrote, `keep_days` days counting today.
    fn prune(&self, today: Date) {
        let Ok(oldest) = today.checked_sub(jiff::Span::new().days(i64::from(self.keep_days) - 1)) else {
            return;
        };
        for (_, path) in daily(&self.dir).into_iter().filter(|(date, _)| *date < oldest) {
            if let Err(e) = std::fs::remove_file(&path) {
                eprintln!("could not delete old log {}: {e}", path.display());
            }
        }
    }
}

struct Ring {
    file: File,
    blocks: u64,
    at: u64,
    seq: u64,
    /// The lines of the record at `at`, which grows until it is forced to disk and is never touched after.
    batch: Vec<u8>,
    used: u64,
    zip: zstd::bulk::Compressor<'static>,
}

impl Ring {
    fn new(file: File) -> Result<Self> {
        let newest = index(&file)?.pop();
        Ok(Self {
            blocks: file.metadata()?.len() / BLOCK,
            at: newest.as_ref().map_or(0, |r| r.at + r.blocks()),
            seq: newest.map_or(1, |r| r.seq + 1),
            batch: Vec::new(),
            used: 0,
            zip: zstd::bulk::Compressor::new(1)?,
            file,
        })
    }

    fn write(&mut self, record: &Value, sync: bool) -> Result<()> {
        let before = self.batch.len();
        serde_json::to_writer(&mut self.batch, record)?;
        self.batch.push(b'\n');
        let mut packed = self.pack()?;
        if before > 0 && !self.fits(&packed) {
            let line = self.batch.split_off(before);
            self.close();
            self.batch = line;
            packed = self.pack()?;
        }
        if !self.fits(&packed) {
            self.at = 0;
            ensure!(self.fits(&packed), "a sample is larger than the crash log");
        }
        self.file.write_all_at(&packed, self.at * BLOCK)?;
        self.used = packed.len() as u64 / BLOCK;
        if sync {
            self.file.sync_data()?;
        }
        if sync || self.batch.len() > BATCH_MAX {
            self.close();
        }
        Ok(())
    }

    fn close(&mut self) {
        self.at += self.used;
        self.seq += 1;
        self.batch.clear();
    }

    fn fits(&self, packed: &[u8]) -> bool {
        self.at + packed.len() as u64 / BLOCK <= self.blocks
    }

    fn pack(&mut self) -> Result<Vec<u8>> {
        framed(self.seq, &self.zip.compress(&self.batch)?, self.batch.len())
    }

    fn erase(&mut self, dir: &Path, found: &[(Record, Vec<u8>)], gone: impl Fn(&[u8]) -> bool) -> Result<()> {
        for (r, kept) in found {
            let Some(now) = record(&self.file, r.at, self.blocks).filter(|now| now.seq == r.seq) else {
                continue;
            };
            if now.raw == r.raw {
                self.replace(dir, &now, kept)?;
            } else {
                // it had room for another sample since it was read
                let lines = now.lines(&self.file).unwrap_or_default();
                self.replace(dir, &now, &without(&lines, &gone).0)?;
            }
        }
        let (kept, n) = without(&self.batch, gone);
        if n > 0 {
            self.batch = kept;
            let mut packed = match self.batch.is_empty() {
                true => Vec::new(),
                false => self.pack()?,
            };
            let used = packed.len() as u64 / BLOCK;
            packed.resize(packed.len().max((self.used * BLOCK) as usize), 0);
            self.file.write_all_at(&packed, self.at * BLOCK)?;
            self.used = used;
        }
        // what a newer record left of the one it was written over
        let mut sound = index(&self.file)?;
        sound.sort_by_key(|r| r.at);
        let mut at = 0;
        let mut block = [0; BLOCK as usize];
        for (from, to) in sound
            .iter()
            .map(|r| (r.at, r.at + r.blocks()))
            .chain([(self.blocks, 0)])
        {
            for rest in at..from {
                self.file.read_exact_at(&mut block, rest * BLOCK)?;
                if block != [0; BLOCK as usize] {
                    self.file.write_all_at(&[0; BLOCK as usize], rest * BLOCK)?;
                }
            }
            at = to;
        }
        Ok(())
    }

    fn replace(&mut self, dir: &Path, r: &Record, kept: &[u8]) -> Result<()> {
        let size = (r.blocks() * BLOCK) as usize;
        if kept.is_empty() {
            return Ok(self.file.write_all_at(&vec![0; size], r.at * BLOCK)?);
        }
        // as the log packs, then tighter: a part can come out larger than the whole did
        let mut new = framed(r.seq, &zstd::bulk::compress(kept, 1)?, kept.len())?;
        if new.len() > size {
            new = framed(r.seq, &zstd::bulk::compress(kept, 19)?, kept.len())?;
        }
        ensure!(new.len() <= size, "part of a record takes more room than all of it");
        new.resize(size, 0);
        // a cut in the middle of this write would lose what stays, so it is on disk elsewhere first
        let cut = dir.join(CUT);
        let mut copy = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&cut)?;
        let mut head = [0; BLOCK as usize];
        head[..8].copy_from_slice(&r.at.to_le_bytes());
        copy.write_all(&head)?;
        copy.write_all(&new)?;
        copy.sync_all()?;
        File::open(dir)?.sync_all()?;
        finish_cut(dir, &self.file)
    }
}

/// Writes the record an erasure was changing to its place; a copy that is not whole was never begun on.
fn finish_cut(dir: &Path, ring: &File) -> Result<()> {
    let path = dir.join(CUT);
    let Some(copy) = existing(&path)? else {
        return Ok(());
    };
    let blocks = copy.metadata()?.len() / BLOCK;
    if record(&copy, 1, blocks).is_some() {
        let mut at = [0; 8];
        copy.read_exact_at(&mut at, 0)?;
        let mut new = vec![0; ((blocks - 1) * BLOCK) as usize];
        copy.read_exact_at(&mut new, BLOCK)?;
        ring.write_all_at(&new, u64::from_le_bytes(at) * BLOCK)?;
        ring.sync_data()?;
    }
    Ok(std::fs::remove_file(path)?)
}

fn framed(seq: u64, data: &[u8], raw: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity((HEAD + data.len()).next_multiple_of(BLOCK as usize));
    out.extend(MAGIC);
    out.extend([0; 4]);
    out.extend(seq.to_le_bytes());
    out.extend(u32::try_from(data.len())?.to_le_bytes());
    out.extend(u32::try_from(raw)?.to_le_bytes());
    out.extend(data);
    let sum = crc32fast::hash(&out[8..]);
    out[4..8].copy_from_slice(&sum.to_le_bytes());
    out.resize((HEAD + data.len()).next_multiple_of(BLOCK as usize), 0);
    Ok(out)
}

#[derive(Deserialize)]
struct Stamp {
    t: f64,
}

/// The lines that stay, and how many do not.
fn without(lines: &[u8], gone: impl Fn(&[u8]) -> bool) -> (Vec<u8>, u64) {
    let (mut kept, mut n) = (Vec::new(), 0);
    for line in lines.split_inclusive(|b| *b == b'\n') {
        if gone(line) {
            n += 1;
        } else {
            kept.extend(line);
        }
    }
    (kept, n)
}

/// Blanks lines where they are, which needs no room and leaves the others alone if it is cut off.
fn erase_daily(path: &Path, gone: impl Fn(&[u8]) -> bool) -> Result<(u64, u64)> {
    let file = OpenOptions::new().read(true).write(true).open(path)?;
    let (mut at, mut lines, mut stays) = (0, 0, false);
    for line in io::BufRead::split(io::BufReader::with_capacity(1 << 20, File::open(path)?), b'\n') {
        let line = line?;
        if line.iter().any(|b| *b != b' ') {
            if gone(&line) {
                file.write_all_at(&vec![b' '; line.len()], at)?;
                lines += 1;
            } else {
                stays = true;
            }
        }
        at += line.len() as u64 + 1;
    }
    file.sync_data()?;
    if stays {
        return Ok((lines, 0));
    }
    let bytes = file.metadata()?.len();
    std::fs::remove_file(path)?;
    Ok((lines, bytes))
}

struct Record {
    seq: u64,
    at: u64,
    len: u32,
    raw: u32,
}

impl Record {
    fn blocks(&self) -> u64 {
        (HEAD as u64 + u64::from(self.len)).div_ceil(BLOCK)
    }

    fn lines(&self, file: &File) -> Option<Vec<u8>> {
        let mut data = vec![0; self.len as usize];
        file.read_exact_at(&mut data, self.at * BLOCK + HEAD as u64).ok()?;
        zstd::bulk::decompress(&data, self.raw as usize).ok()
    }
}

/// The record that begins at a block, unless it is torn, overwritten or unreadable.
fn record(file: &File, at: u64, blocks: u64) -> Option<Record> {
    let mut head = [0; HEAD];
    file.read_exact_at(&mut head, at * BLOCK).ok()?;
    let word = |i: usize| u32::from_le_bytes(head[i..i + 4].try_into().expect("four bytes"));
    let record = Record {
        seq: u64::from(word(8)) | u64::from(word(12)) << 32,
        at,
        len: word(16),
        raw: word(20),
    };
    if head[..4] != MAGIC || at + record.blocks() > blocks {
        return None;
    }
    let mut body = vec![0; HEAD - 8 + record.len as usize];
    file.read_exact_at(&mut body, at * BLOCK + 8).ok()?;
    (crc32fast::hash(&body) == word(4)).then_some(record)
}

/// The sound records, oldest first. The order is the sequence number's, as a clock can be set back.
fn index(file: &File) -> io::Result<Vec<Record>> {
    let blocks = file.metadata()?.len() / BLOCK;
    let (mut all, mut at) = (Vec::new(), 0);
    while at < blocks {
        let found = record(file, at, blocks);
        at += found.as_ref().map_or(1, Record::blocks);
        all.extend(found);
    }
    all.sort_by_key(|r| r.seq);
    Ok(all)
}

pub fn private_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    // the samples name every process and its command line; other users have no business reading them
    if std::fs::metadata(dir)?.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("restricting {}", dir.display()))?;
    }
    Ok(())
}

fn open_ring(dir: &Path, bytes: u64) -> Result<File> {
    let path = dir.join(RING);
    let old = match OpenOptions::new().read(true).write(true).open(&path) {
        Ok(file) => Some(file),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("opening {}", path.display())),
    };
    if let Some(old) = &old {
        lock(old, &path)?;
        finish_cut(dir, old)?;
        if old.metadata()?.len() == bytes {
            return Ok(old.try_clone()?);
        }
    }
    if old.is_none() && dir.join(CUT).exists() {
        std::fs::remove_file(dir.join(CUT))?;
    }
    let failed = match build(dir, old.as_ref(), bytes) {
        Ok(new) => return Ok(new),
        Err(e) => e,
    };
    eprintln!("crash log: {failed:#}; keeping a smaller one");
    match old {
        Some(old) if old.metadata()?.len() >= FULL_DISK_BYTES => Ok(old),
        old => build(dir, old.as_ref(), FULL_DISK_BYTES),
    }
}

/// Two writers would overwrite each other's samples.
pub fn lock(file: &File, path: &Path) -> Result<()> {
    // a program that is just being started holds a copy of the lock until it runs
    for _ in 0..20 {
        match file.try_lock() {
            Err(TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(25)),
            // some network filesystems have no locks
            _ => return Ok(()),
        }
    }
    bail!("{} is in use; is another sysmand running?", path.display())
}

/// Writes every block once, as a write that allocates none is far cheaper to force; keeps the old ring's newest.
fn build(dir: &Path, old: Option<&File>, bytes: u64) -> Result<File> {
    let (path, new) = (dir.join(RING), dir.join(format!("{RING}.new")));
    let fill = || -> Result<File> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&new)?;
        lock(&file, &new)?;
        let mut left = bytes;
        if let Some(old) = old {
            let mut kept = index(old)?;
            let mut room = bytes / BLOCK;
            let fits = |r: &&Record| room.checked_sub(r.blocks()).map(|left| room = left).is_some();
            let kept = kept.split_off(kept.len() - kept.iter().rev().take_while(fits).count());
            for r in kept {
                let mut data = vec![0; (r.blocks() * BLOCK) as usize];
                old.read_exact_at(&mut data, r.at * BLOCK)?;
                file.write_all(&data)?;
                left -= data.len() as u64;
            }
        }
        io::copy(&mut io::repeat(0).take(left), &mut file)?;
        file.sync_all()?;
        std::fs::rename(&new, &path)?;
        File::open(dir)?.sync_all()?;
        Ok(file)
    };
    fill().map_err(|e| {
        let _ = std::fs::remove_file(&new);
        e.context(format!("creating {}", path.display()))
    })
}

/// The `YYYY-MM-DD.jsonl` files older versions wrote, oldest first.
fn daily(dir: &Path) -> Vec<(Date, PathBuf)> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let date = e.file_name().to_str()?.strip_suffix(".jsonl")?.parse().ok()?;
            Some((date, e.path()))
        })
        .collect();
    files.sort();
    files
}

/// The end of the log, and of the file an older version wrote on `day`.
pub fn tail(dir: &Path, day: Date) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    if let Some(mut file) = existing(&dir.join(format!("{day}.jsonl")))? {
        let len = file.metadata()?.len();
        file.seek(SeekFrom::Start(len.saturating_sub(TAIL)))?;
        file.read_to_end(&mut out)?;
        out.push(b'\n');
    }
    if let Some(file) = existing(&dir.join(RING))? {
        let mut room = TAIL;
        let fits = |r: &&Record| room.checked_sub(r.raw.into()).map(|left| room = left).is_some();
        let all = index(&file)?;
        let newest = all.iter().rev().take_while(fits).count();
        for r in &all[all.len() - newest..] {
            out.extend(r.lines(&file).unwrap_or_default());
        }
    }
    Ok(out)
}

/// Everything in the log as JSON Lines, oldest first.
pub fn print(dir: &Path, out: &mut impl Write) -> io::Result<()> {
    for (_, path) in daily(dir) {
        for line in io::BufRead::split(io::BufReader::new(File::open(path)?), b'\n') {
            let line = line?;
            // a power cut leaves half a line, at which jq stops
            if serde_json::from_slice::<IgnoredAny>(&line).is_ok() {
                out.write_all(&line)?;
                out.write_all(b"\n")?;
            }
        }
    }
    if let Some(file) = existing(&dir.join(RING))? {
        for r in index(&file)? {
            out.write_all(&r.lines(&file).unwrap_or_default())?;
        }
    }
    Ok(())
}

fn existing(path: &Path) -> io::Result<Option<File>> {
    match File::open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        file => file.map(Some),
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use jiff::civil::date;
    use serde_json::json;

    use super::*;

    fn small(dir: &Path, blocks: u64) -> File {
        build(dir, None, blocks * BLOCK).unwrap()
    }

    fn found(file: &File) -> Vec<u64> {
        let lines: Vec<u8> = index(file)
            .unwrap()
            .iter()
            .flat_map(|r| r.lines(file).unwrap())
            .collect();
        let lines = lines.split(|b| *b == b'\n').filter(|l| !l.is_empty());
        lines
            .map(|l| serde_json::from_slice::<Value>(l).unwrap()["n"].as_u64().unwrap())
            .collect()
    }

    struct Random(u64);

    impl Random {
        fn below(&mut self, n: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % n
        }

        fn sample(&mut self, n: u64) -> Value {
            let noise: Vec<u64> = (0..self.below(1200)).map(|_| self.below(1 << 30)).collect();
            json!({"type": "sample", "n": n, "noise": noise})
        }
    }

    #[test]
    fn whatever_a_power_cut_leaves_of_the_unforced_writes_every_forced_sample_is_read_back() {
        const SECTOR: usize = 512;
        let mut random = Random(7);
        let (mut torn, mut wraps) = (0, 0);
        for _ in 0..60 {
            let dir = tempfile::tempdir().unwrap();
            let file = small(dir.path(), 64);
            let mut ring = Ring::new(file.try_clone().unwrap()).unwrap();
            let read = || std::fs::read(dir.path().join(RING)).unwrap();
            // each sector on the disk may hold any version written since the last forced write
            let mut versions = vec![read()];
            let (mut n, mut forced) = (0, Vec::new());
            for _cut in 0..4 {
                for _ in 0..20 + random.below(60) {
                    n += 1;
                    let sync = random.below(5) == 0;
                    let at = ring.at;
                    ring.write(&random.sample(n), sync).unwrap();
                    wraps += u32::from(ring.at < at);
                    if sync {
                        versions.clear();
                        forced.push(n);
                    }
                    versions.push(read());
                }
                let mut disk = versions[0].clone();
                for (i, sector) in disk.chunks_mut(SECTOR).enumerate() {
                    let version = &versions[random.below(versions.len() as u64) as usize];
                    sector.copy_from_slice(&version[i * SECTOR..(i + 1) * SECTOR]);
                }
                torn += u32::from(disk != *versions.last().unwrap());
                file.write_all_at(&disk, 0).unwrap();
                let kept = found(&file);
                assert!(kept.is_sorted_by(|a, b| a < b), "in order and none twice: {kept:?}");
                assert!(kept.iter().all(|k| *k <= n), "nothing that was never written");
                for f in forced.iter().filter(|f| **f + 12 > n) {
                    assert!(kept.contains(f), "{f} was forced to disk and is gone; kept {kept:?}");
                }
                ring = Ring::new(file.try_clone().unwrap()).unwrap();
                forced.retain(|f| kept.contains(f));
                versions = vec![disk];
            }
        }
        assert!(
            torn > 100 && wraps > 100,
            "the cuts must hit something: {torn} torn, {wraps} wraps"
        );
    }

    #[test]
    fn a_damaged_record_is_left_out_and_the_others_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = small(dir.path(), 16);
        let mut ring = Ring::new(file.try_clone().unwrap()).unwrap();
        for n in 1..=5 {
            ring.write(&json!({"n": n}), true).unwrap();
        }
        let good = std::fs::read(dir.path().join(RING)).unwrap();
        for byte in (0..64).chain([4095]) {
            let at = 2 * BLOCK + byte;
            file.write_all_at(&[good[at as usize] ^ 1], at).unwrap();
            let kept = found(&file);
            let used = u64::from(u32::from_le_bytes(good[8208..8212].try_into().unwrap())) + HEAD as u64;
            let expected: &[u64] = if byte < used { &[1, 2, 4, 5] } else { &[1, 2, 3, 4, 5] };
            assert_eq!(
                kept, expected,
                "a flipped bit at {byte} must not be read as a measurement"
            );
            file.write_all_at(&good[at as usize..=at as usize], at).unwrap();
        }
    }

    #[test]
    fn a_calm_stretch_shares_one_record_and_a_forced_sample_is_never_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let file = small(dir.path(), 16);
        let mut ring = Ring::new(file.try_clone().unwrap()).unwrap();
        for n in 1..=14 {
            ring.write(&json!({"n": n}), false).unwrap();
        }
        assert_eq!(
            found(&file),
            (1..=14).collect::<Vec<_>>(),
            "a killed collector loses none of them"
        );
        ring.write(&json!({"n": 15}), true).unwrap();
        assert_eq!(
            index(&file).unwrap().len(),
            1,
            "one block for 30 s, not one for each sample"
        );
        let forced = std::fs::read(dir.path().join(RING)).unwrap()[..BLOCK as usize].to_vec();
        ring.write(&json!({"n": 16}), false).unwrap();
        assert_eq!(
            std::fs::read(dir.path().join(RING)).unwrap()[..BLOCK as usize],
            forced,
            "a cut during a rewrite would take what was already safe"
        );
    }

    #[test]
    fn a_restart_goes_on_after_the_newest_sample_even_when_the_clock_was_set_back() {
        let dir = tempfile::tempdir().unwrap();
        for (n, t) in [(1, 50_000), (2, 20_000), (3, 20_002)] {
            let mut log = CrashLog::open(dir.path().into(), 1).unwrap();
            log.write(&json!({"n": n, "t": t}), true).unwrap();
        }
        let mut out = Vec::new();
        print(dir.path(), &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\"n\":1,\"t\":50000}\n{\"n\":2,\"t\":20000}\n{\"n\":3,\"t\":20002}\n"
        );
    }

    #[test]
    fn another_size_keeps_the_newest_samples_that_fit() {
        let dir = tempfile::tempdir().unwrap();
        let mut ring = Ring::new(small(dir.path(), 8)).unwrap();
        for n in 1..=11 {
            ring.write(&json!({"n": n}), true).unwrap();
        }
        assert_eq!(found(&ring.file), (4..=11).collect::<Vec<_>>());
        let bigger = build(dir.path(), Some(&ring.file), 20 * BLOCK).unwrap();
        assert_eq!(found(&bigger), (4..=11).collect::<Vec<_>>());
        let smaller = build(dir.path(), Some(&bigger), 3 * BLOCK).unwrap();
        assert_eq!(
            found(&smaller),
            [9, 10, 11],
            "the last ones are the ones that explain a crash"
        );
        let mut ring = Ring::new(smaller).unwrap();
        ring.write(&json!({"n": 12}), true).unwrap();
        assert_eq!(found(&ring.file), [10, 11, 12]);
        assert_eq!(ring.file.metadata().unwrap().len(), 3 * BLOCK);
        assert!(!dir.path().join("samples.ring.new").exists());
    }

    #[test]
    fn a_second_collector_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let first = CrashLog::open(dir.path().into(), 1).unwrap();
        for keep_days in [1, 2] {
            let second = CrashLog::open(dir.path().into(), keep_days);
            assert!(second.is_err(), "it would write over the first one's samples");
        }
        drop(first);
        CrashLog::open(dir.path().into(), 1).unwrap();
    }

    #[test]
    fn printing_shows_an_older_version_s_files_first_and_leaves_out_half_a_line() {
        let dir = tempfile::tempdir().unwrap();
        CrashLog::open(dir.path().into(), 1)
            .unwrap()
            .write(&json!({"n": 4}), true)
            .unwrap();
        std::fs::write(dir.path().join("2026-10-15.jsonl"), "{\"n\":2}\n{\"n\":3}\n{\"n\"").unwrap();
        std::fs::write(dir.path().join("2026-10-14.jsonl"), "{\"n\":1}\n\0\0\0\n").unwrap();
        let mut out = Vec::new();
        print(dir.path(), &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\"n\":1}\n{\"n\":2}\n{\"n\":3}\n{\"n\":4}\n",
            "jq stops at a line it cannot read"
        );
    }

    #[test]
    fn the_log_is_the_owners_alone() {
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("log");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        CrashLog::open(dir.clone(), 1).unwrap();
        assert_eq!(
            mode(&dir),
            0o700,
            "an older daemon's directory let every user list and read the samples"
        );
        assert_eq!(mode(&dir.join(RING)), 0o600);
    }

    #[test]
    fn an_older_version_s_files_go_after_their_days_and_foreign_files_stay() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "2026-10-12.jsonl",
            "2026-10-13.jsonl",
            "2026-10-14.jsonl",
            "notes.txt",
            "2026-10-01.jsonl.gz",
        ] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        let mut log = CrashLog::open(dir.path().into(), 2).unwrap();
        log.start_day(date(2026, 10, 15));
        let mut left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(
            left,
            ["2026-10-01.jsonl.gz", "2026-10-14.jsonl", "notes.txt", "samples.ring"]
        );
    }

    fn times(log: &Path) -> Vec<i64> {
        let mut out = Vec::new();
        print(log, &mut out).unwrap();
        let lines = out.split(|b| *b == b'\n').filter(|l| l.iter().any(|b| *b != b' '));
        lines
            .map(|l| serde_json::from_slice::<Stamp>(l).unwrap().t.round() as i64)
            .collect()
    }

    /// Records in the ring that hold a sample of the range, and blocks that are neither empty nor part of a record.
    fn remains(dir: &Path, gone: impl Fn(i64) -> bool) -> (usize, usize) {
        let file = File::open(dir.join(RING)).unwrap();
        let bytes = std::fs::read(dir.join(RING)).unwrap();
        let records = index(&file).unwrap();
        let mut stray: Vec<bool> = bytes
            .chunks(BLOCK as usize)
            .map(|b| b.iter().any(|b| *b != 0))
            .collect();
        let mut holding = 0;
        for r in &records {
            stray[r.at as usize..(r.at + r.blocks()) as usize].fill(false);
            let lines = r.lines(&file).unwrap();
            let mut lines = lines.split(|b| *b == b'\n').filter(|l| !l.is_empty());
            holding += usize::from(lines.any(|l| gone(serde_json::from_slice::<Stamp>(l).unwrap().t.round() as i64)));
        }
        (holding, stray.iter().filter(|s| **s).count())
    }

    fn stamped(random: &mut Random, t: i64) -> Value {
        let mut sample = random.sample(t as u64);
        sample["t"] = (t as f64).into();
        sample
    }

    #[test]
    fn an_erased_time_is_in_no_block_of_the_ring_and_every_other_sample_is_still_there() {
        let mut random = Random(11);
        let mut held = [0; 3];
        for round in 0..60 {
            let dir = tempfile::tempdir().unwrap();
            let mut log = CrashLog {
                dir: dir.path().into(),
                keep_days: 1,
                day: None,
                ring: Ring::new(small(dir.path(), 96)).unwrap(),
            };
            let last = 40 + random.below(200) as i64;
            for t in 0..last {
                log.write(&stamped(&mut random, t), random.below(6) == 0).unwrap();
            }
            // a record that was half written over holds samples that no reader shows and a search of the disk finds
            held[0] += remains(dir.path(), |_| false).1;
            let before = times(dir.path());
            let from = before[random.below(before.len() as u64) as usize];
            let (from, to) = match round % 3 {
                0 => (from, i64::MAX / 4),
                1 => (i64::MIN / 4, from + 1),
                _ => (from, from + 1 + random.below(40) as i64),
            };
            held[1] += usize::from(!log.ring.batch.is_empty());
            let gone = |t: i64| t >= from && t < to;
            let log = Mutex::new(log);
            let (lines, _) = CrashLog::erase(&log, from, to).unwrap();
            assert!(lines > 0);
            assert_eq!(remains(dir.path(), gone), (0, 0), "round {round}");
            let mut kept: Vec<i64> = before.iter().copied().filter(|t| !gone(*t)).collect();
            held[2] += usize::from(!kept.is_empty());
            assert_eq!(times(dir.path()), kept, "round {round}");
            assert!(!dir.path().join(CUT).exists());

            let mut log = log.into_inner().unwrap();
            for t in 1000..1005 {
                log.write(&stamped(&mut random, t), t == 1002).unwrap();
                kept.push(t);
            }
            let after = times(dir.path());
            let known = after.iter().all(|t| kept.contains(t));
            assert!(
                known && after.ends_with(&[1000, 1001, 1002, 1003, 1004]),
                "it goes on: {after:?}"
            );
        }
        assert!(held.iter().all(|n| *n > 15), "each case must come up: {held:?}");
    }

    #[test]
    fn samples_written_during_an_erasure_are_all_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = CrashLog::open(dir.path().into(), 1).unwrap();
        let mut random = Random(5);
        for t in 0..3000 {
            log.write(&stamped(&mut random, t), t % 9 == 0).unwrap();
        }
        let log = Mutex::new(log);
        let mut during = 0;
        thread::scope(|s| {
            let erasing = s.spawn(|| CrashLog::erase(&log, 1000, 3000).unwrap());
            while !erasing.is_finished() || during == 0 {
                let sample = stamped(&mut random, 3000 + during);
                log.lock().unwrap().write(&sample, during % 9 == 0).unwrap();
                during += 1;
            }
            assert_eq!(erasing.join().unwrap().0, 2000);
        });
        assert!(during > 20, "{during}");
        let want: Vec<i64> = (0..1000).chain(3000..3000 + during).collect();
        assert_eq!(times(dir.path()), want);
    }

    #[test]
    fn a_power_cut_while_an_edge_is_cut_out_loses_no_sample_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let ring = dir.path().join(RING);
        let mut log = CrashLog::open(dir.path().into(), 1).unwrap();
        for t in 0..10 {
            log.write(&json!({"t": t, "n": t}), t == 9).unwrap();
        }
        let before = std::fs::read(&ring).unwrap();
        let log = Mutex::new(log);
        CrashLog::erase(&log, 4, 7).unwrap();
        drop(log);
        let after = std::fs::read(&ring).unwrap();
        let block = BLOCK as usize;
        let at = (0..after.len() / block)
            .find(|i| after[i * block..].starts_with(&MAGIC))
            .unwrap()
            * block;
        let mut copy = vec![0; block];
        copy[..8].copy_from_slice(&((at / block) as u64).to_le_bytes());
        copy.extend(&after[at..at + block]);

        for torn in (0..=block).step_by(512) {
            let mut half = before.clone();
            half[at..at + torn].copy_from_slice(&after[at..at + torn]);
            std::fs::write(&ring, &half).unwrap();
            std::fs::write(dir.path().join(CUT), &copy).unwrap();
            drop(CrashLog::open(dir.path().into(), 1).unwrap());
            assert_eq!(times(dir.path()), [0, 1, 2, 3, 7, 8, 9], "{torn} bytes were written");
            assert!(!dir.path().join(CUT).exists());

            std::fs::write(&ring, &before).unwrap();
            std::fs::write(dir.path().join(CUT), &copy[..block + torn.min(100)]).unwrap();
            drop(CrashLog::open(dir.path().into(), 1).unwrap());
            assert_eq!(
                times(dir.path()),
                (0..10).collect::<Vec<_>>(),
                "a copy that is not whole is not used"
            );
        }
    }

    #[test]
    fn an_older_version_s_files_lose_the_erased_lines_and_go_when_none_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let old = |day: &str| dir.path().join(format!("{day}.jsonl"));
        let line = |t: i64| format!("{{\"t\":{t}.2,\"name\":\"mark{t}\"}}\n");
        std::fs::write(old("2026-01-01"), line(1) + &line(2)).unwrap();
        std::fs::write(old("2026-01-02"), line(3) + &line(4) + "{\"t\":5,\"name\":\"mar").unwrap();
        std::fs::write(dir.path().join("samples.ring.new"), "mark").unwrap();
        let log = Mutex::new(CrashLog::open(dir.path().into(), 9).unwrap());
        assert_eq!(CrashLog::erase(&log, 1, 4).unwrap(), (4, line(1).len() as u64 * 2));
        assert!(!old("2026-01-01").exists() && !dir.path().join("samples.ring.new").exists());
        let left = std::fs::read_to_string(old("2026-01-02")).unwrap();
        assert_eq!(left.trim(), line(4).trim());
        assert_eq!(times(dir.path()), [4]);
    }
}
