use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use journal::categories::INDEX_FIELDS;
use journal::reader::{Fields, Journal, Seek};
use journal::{Entry, MONOTONIC};

use super::scan::{Scan, entry_hash};
use super::time::Stamp;

const CACHE_ROWS: usize = 256;

/// The most entries read on each side, however many were logged within the time asked for.
pub const NEAR_MAX: usize = 60;
const NEAR_TIME: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Entries(usize),
    Within(u64),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum End {
    /// Everything asked for was read.
    #[default]
    Reached,
    /// The journal has no more in this direction.
    Journal,
    /// There was more than is read at once, or it took too long.
    Cut,
}

/// Entries on one side of another, the nearest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Side {
    pub entries: Vec<Entry>,
    pub end: End,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Around {
    pub of: Stamp,
    pub before: Side,
    pub after: Side,
}

/// Set when what is being read is no longer wanted.
#[derive(Clone, Default)]
pub struct Stop(Arc<AtomicBool>);

impl Stop {
    pub fn set(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Reads whole entries by seeking, for the rows on screen and the inspector. It owns a journal handle and blocks
/// on journal I/O (roughly a millisecond a row), so use it from a background task and keep one per screen.
///
/// A row is turned back into its entry by seeking to its timestamp and taking, among the entries stamped exactly
/// then, the one with the row's hash that is the same number of identical ones in as the row is in the index
/// ([`Index::occurrence`](super::Index::occurrence)).
pub struct Fetcher {
    /// Opened when first needed: the lines of log files are held by the index.
    journal: Option<Journal>,
    scan: Arc<Scan>,
    cache: VecDeque<(u32, Arc<Entry>)>,
}

impl Fetcher {
    pub fn new(scan: Arc<Scan>) -> Fetcher {
        Fetcher {
            journal: None,
            scan,
            cache: VecDeque::new(),
        }
    }

    fn journal(&mut self) -> Result<&mut Journal> {
        if self.journal.is_none() {
            self.journal = Some(super::open_journal()?);
        }
        Ok(self.journal.as_mut().expect("set above"))
    }

    /// The entry behind `row`, from a cache of the last 256 rows. `None` for a package row (use
    /// [`Index::transaction`](super::Index::transaction)) or when the entry has left the journal.
    pub fn entry(&mut self, row: u32) -> Result<Option<Arc<Entry>>> {
        if let Some(at) = self.cache.iter().position(|(r, _)| *r == row) {
            let hit = self.cache.remove(at).unwrap();
            self.cache.push_front(hit.clone());
            return Ok(Some(hit.1));
        }
        let (t_us, hash, nth) = {
            let index = self.scan.index();
            let Some(r) = index.row(row).filter(|r| !r.package) else {
                return Ok(None);
            };
            if let Some(held) = index.held(r) {
                return Ok(Some(Arc::new(held.entry())));
            }
            (r.t_us, r.hash, index.occurrence(row))
        };
        let journal = self.journal()?;
        journal.set_filter(&Default::default())?;
        journal.seek(Seek::Realtime(t_us))?;
        let found = pick(|| journal.next(Fields::All), t_us, hash, nth)?;
        let Some(entry) = found.map(Arc::new) else {
            return Ok(None);
        };
        self.cache.push_front((row, entry.clone()));
        self.cache.truncate(CACHE_ROWS);
        Ok(Some(entry))
    }

    /// The journal around `row`, or around the time of a row that is not in it. `None` when the entry has left the journal.
    pub fn around(&mut self, row: u32, reach: Reach, stop: &Stop) -> Result<Option<Around>> {
        let outside = {
            let index = self.scan.index();
            index.row(row).filter(|r| !r.in_journal()).map(|r| r.t_us)
        };
        let entry = self.entry(row)?;
        let cursor = entry.as_ref().and_then(|e| e.get("__CURSOR"));
        let (seek, of) = match (&entry, cursor, outside) {
            (Some(e), Some(c), _) => (Seek::Cursor(c.to_string()), Stamp::of(e)),
            (_, _, Some(t_us)) => (Seek::Realtime(t_us), Stamp { t_us, boot: None }),
            _ => return Ok(None),
        };
        let fields: Vec<&str> = INDEX_FIELDS.iter().copied().chain(["__CURSOR", MONOTONIC]).collect();
        let started = Instant::now();
        let late = || stop.is_set() || started.elapsed() > NEAR_TIME;
        let journal = match self.journal() {
            // a log file's line can be read where there is no journal at all
            Err(_) if outside.is_some() => {
                let (before, after) = Default::default();
                return Ok(Some(Around { of, before, after }));
            }
            journal => journal?,
        };
        journal.set_filter(&Default::default())?;
        journal.seek(seek.clone())?;
        let after = side(|| journal.next(Fields::Only(&fields)), of, cursor, reach, late)?;
        journal.seek(seek)?;
        let before = side(|| journal.previous(Fields::Only(&fields)), of, cursor, reach, late)?;
        Ok(Some(Around { of, before, after }))
    }

    /// What systemd's message catalog says about the entry.
    pub fn catalog(&mut self, row: u32) -> Result<Option<String>> {
        let entry = self.entry(row)?.filter(|e| e.get("MESSAGE_ID").is_some());
        let Some(cursor) = entry.as_ref().and_then(|e| e.get("__CURSOR")) else {
            return Ok(None);
        };
        let journal = self.journal()?;
        journal.seek(Seek::Cursor(cursor.to_string()))?;
        match journal.next(Fields::Only(&["__CURSOR"]))? {
            Some(e) if e.get("__CURSOR") == Some(cursor) => journal.catalog(),
            _ => Ok(None),
        }
    }
}

fn side(
    mut step: impl FnMut() -> Result<Option<Entry>>,
    of: Stamp,
    itself: Option<&str>,
    reach: Reach,
    late: impl Fn() -> bool,
) -> Result<Side> {
    let mut out = Side::default();
    loop {
        if reach == Reach::Entries(out.entries.len()) {
            return Ok(out);
        }
        if late() {
            out.end = End::Cut;
            return Ok(out);
        }
        let Some(e) = step()? else {
            out.end = End::Journal;
            return Ok(out);
        };
        if itself.is_some() && e.get("__CURSOR") == itself {
            continue;
        }
        if matches!(reach, Reach::Within(us) if of.to(Stamp::of(&e)).us.unsigned_abs() > us) {
            return Ok(out);
        }
        if out.entries.len() == NEAR_MAX {
            out.end = End::Cut;
            return Ok(out);
        }
        out.entries.push(e);
    }
}

/// From a stream positioned at `t_us`, the `nth` entry stamped `t_us` whose hash is `hash`.
fn pick(mut next: impl FnMut() -> Result<Option<Entry>>, t_us: u64, hash: u64, nth: usize) -> Result<Option<Entry>> {
    let mut seen = 0;
    while let Some(e) = next()? {
        if e.t_us != t_us {
            if e.t_us > t_us {
                break;
            }
            continue;
        }
        if entry_hash(&e) == hash {
            if seen == nth {
                return Ok(Some(e));
            }
            seen += 1;
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::super::index::tests::{build, entry};
    use super::*;

    fn tagged(t: u64, msg: &str, pid: &str) -> Entry {
        entry(t, 6, "a", msg, &[("_PID", pid)])
    }

    #[test]
    fn among_equal_timestamps_each_row_gets_its_own_entry() {
        let entries = [
            tagged(5, "x", "1"),
            tagged(5, "y", "2"),
            tagged(5, "x", "3"),
            tagged(6, "x", "4"),
        ];
        let idx = build(&entries);
        for (id, e) in entries.iter().enumerate() {
            let row = idx.row(id as u32).unwrap();
            let mut stream = entries.iter().cloned();
            let nth = idx.occurrence(id as u32);
            let got = pick(|| Ok(stream.next()), row.t_us, row.hash, nth).unwrap().unwrap();
            assert_eq!(got.get("_PID"), e.get("_PID"), "row {id}");
        }
    }

    #[test]
    fn an_entry_that_has_left_the_journal_is_not_replaced_by_a_neighbour() {
        let entries = [tagged(5, "x", "1"), tagged(5, "x", "2")];
        let idx = build(&entries);
        let mut left = vec![tagged(5, "x", "1")].into_iter();
        let got = pick(|| Ok(left.next()), 5, idx.row(1).unwrap().hash, idx.occurrence(1)).unwrap();
        assert_eq!(got, None, "the second of two identical rows needs a second entry");
    }

    const BOOT_1: &str = "00000000000000000000000000000001";
    const BOOT_2: &str = "00000000000000000000000000000002";

    fn timed(boot: &str, t_s: u64, mono_s: u64) -> Entry {
        let mono = (mono_s * 1_000_000).to_string();
        let extra = [("_BOOT_ID", boot), (MONOTONIC, mono.as_str())];
        entry(t_s * 1_000_000, 6, "a", "x", &extra)
    }

    fn read(entries: &[Entry], of: &Entry, reach: Reach) -> Side {
        let mut stream = entries.iter().cloned();
        side(|| Ok(stream.next()), Stamp::of(of), None, reach, || false).unwrap()
    }

    #[test]
    fn two_seconds_are_two_seconds_though_the_clock_was_set_in_between() {
        let me = timed(BOOT_1, 5000, 100);
        let set_back = [timed(BOOT_1, 1400, 101), timed(BOOT_1, 1500, 201)];
        let near = read(&set_back, &me, Reach::Within(2_000_000));
        assert_eq!(near.entries, set_back[..1], "an hour by the clock, one second in truth");
        assert_eq!(near.end, End::Reached);
        let earlier_boot = [timed(BOOT_2, 4999, 90_000), timed(BOOT_2, 4000, 89_001)];
        let near = read(&earlier_boot, &me, Reach::Within(2_000_000));
        assert_eq!(near.entries.len(), 1, "a boot before this one is timed by the clock");
    }

    #[test]
    fn a_flood_around_an_entry_is_cut_and_the_start_of_the_journal_is_told_apart_from_it() {
        let me = timed(BOOT_1, 100, 100);
        let flood = vec![me.clone(); NEAR_MAX + 5];
        let near = read(&flood, &me, Reach::Within(2_000_000));
        assert_eq!((near.entries.len(), near.end), (NEAR_MAX, End::Cut));
        let near = read(&flood[..3], &me, Reach::Entries(6));
        assert_eq!(
            (near.entries.len(), near.end),
            (3, End::Journal),
            "older ones were removed"
        );
        let mut stream = flood.iter().cloned();
        let read = |stop: &Stop| {
            side(
                || Ok(stream.next()),
                Stamp::of(&me),
                None,
                Reach::Entries(6),
                || stop.is_set(),
            )
        };
        let stop = Stop::default();
        stop.set();
        let mut read = read;
        assert!(read(&stop).unwrap().entries.is_empty(), "the selection moved on");
    }
}
