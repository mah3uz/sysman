use std::ops::Range;
use std::sync::Arc;

use anyhow::{Context, Result};
use journal::Entry;
use journal::packages::Transaction;
use journal::reader::{Backend, Fields, Journal, Seek};

use super::scan::{IDENTITY_FIELDS, LOCATE_WINDOW, Locate, identity, locate};
use super::{Query, Row, Scan, Stop, entry_hash};

const AT_ONCE: usize = 4096;
// Reading on is cheaper than seeking up to so many rows; journalctl is started anew by every seek.
const READ_ON: usize = 256;
const READ_ON_CLI: usize = 20_000;
const STRANGERS: usize = 2000;
const VALUE_LIMIT: usize = 1 << 20;
const NAMED: &[&str] = &[
    "_TRANSPORT",
    "_SYSTEMD_USER_UNIT",
    "_SYSTEMD_UNIT",
    "SYSLOG_IDENTIFIER",
    "_COMM",
    "_PID",
    "MESSAGE",
    "MESSAGE_ID",
];

/// The entries a query shows among some rows of a scan, folded repeats included, read in the order of the list.
pub struct Chosen {
    pub scan: Arc<Scan>,
    pub query: Query,
    pub hits: Option<Vec<u32>>,
    pub ids: Vec<Range<u32>>,
}

pub enum Of {
    /// Only what names the entry, its message and what kind it is, unless every field was asked for.
    Entry(Entry),
    Package(Transaction),
    /// It has left the journal since the list was read.
    Gone,
}

pub struct Read {
    pub row: Row,
    pub source: String,
    pub unit: String,
    pub boot: String,
    pub of: Of,
}

impl Chosen {
    /// In the order of the list.
    pub fn each_id(&self, mut f: impl FnMut(u32)) {
        for ids in self.parts() {
            let ids = self.scan.index().chosen(&self.query, self.hits.as_deref(), ids);
            ids.into_iter().for_each(&mut f);
        }
    }

    /// Only from what the index holds; the journal is not read.
    pub fn each_row(&self, mut f: impl FnMut(&super::Index, &Row)) {
        for ids in self.parts() {
            let index = self.scan.index();
            for id in index.chosen(&self.query, self.hits.as_deref(), ids) {
                if let Some(row) = index.row(id) {
                    f(&index, row);
                }
            }
        }
    }

    /// Returns early, without an error, once `stop` is set.
    pub fn read(&self, whole: bool, stop: &Stop, mut f: impl FnMut(Read) -> Result<()>) -> Result<()> {
        let mut walk = Walk {
            scan: &self.scan,
            journal: None,
            whole,
            at: None,
            ahead: None,
            set_back: None,
        };
        let mut last = 0;
        for ids in self.parts() {
            let ids = self.scan.index().chosen(&self.query, self.hits.as_deref(), ids);
            for id in ids {
                if stop.is_set() {
                    return Ok(());
                }
                if id < last {
                    walk.ahead = None;
                }
                last = id;
                if let Some(read) = walk.read(id)? {
                    f(read)?;
                }
            }
        }
        Ok(())
    }

    // The index is let go between two parts, or the rows that arrive meanwhile could not be added.
    fn parts(&self) -> impl Iterator<Item = Range<u32>> + '_ {
        let end = self.scan.index().len() as u32;
        self.ids.iter().flat_map(move |ids| {
            let to = ids.end.min(end);
            (ids.start..to)
                .step_by(AT_ONCE)
                .map(move |from| from..to.min(from + AT_ONCE as u32))
        })
    }
}

pub fn only(ids: Range<u32>) -> Vec<Range<u32>> {
    std::iter::once(ids).collect()
}

/// Whether the entry of this time and hash is in the journal, which is opened if it is not yet.
pub fn still_there(journal: &mut Option<Journal>, (t_us, hash): (u64, u64)) -> Result<bool> {
    let journal = match journal {
        Some(j) => j,
        none => none.insert(super::open_journal()?),
    };
    journal.seek(Seek::Realtime(t_us))?;
    for _ in 0..STRANGERS {
        match journal.next(Fields::Only(IDENTITY_FIELDS))? {
            Some(e) if e.t_us > t_us => return Ok(false),
            Some(e) if (e.t_us, entry_hash(&e)) == (t_us, hash) => return Ok(true),
            Some(_) => {}
            None => return Ok(false),
        }
    }
    Ok(false)
}

struct Walk<'a> {
    scan: &'a Scan,
    journal: Option<Journal>,
    whole: bool,
    /// The row the next entry of the journal is looked for from; `None` before the first.
    at: Option<usize>,
    /// An entry read while looking for a row that was gone.
    ahead: Option<(usize, Entry)>,
    set_back: Option<Vec<Range<usize>>>,
}

/// The rows around each time the clock was set back, whose times alone do not say where in the journal they are.
fn set_back(rows: &[Row]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = vec![];
    let mut latest = 0;
    for (i, r) in rows.iter().enumerate().filter(|(_, r)| r.in_journal()) {
        if r.t_us < latest && out.last().is_none_or(|o| o.end <= i) {
            let before = rows[..i].iter().rev().take_while(|b| b.t_us > r.t_us).count();
            let after = rows[i..].iter().take_while(|a| a.t_us <= latest).count();
            out.push(i - before..i + after);
        }
        latest = latest.max(r.t_us);
    }
    out
}

/// The row to seek to for this one: itself, or the last one before the clock was set back.
fn seek_from(set_back: &[Range<usize>], id: usize) -> usize {
    let around = set_back.iter().rev().filter(|r| r.start > 0);
    around.fold(id, |at, r| if r.contains(&at) { r.start - 1 } else { at })
}

impl Walk<'_> {
    fn read(&mut self, id: u32) -> Result<Option<Read>> {
        let (row, held, package, mut read) = {
            let index = self.scan.index();
            let Some(row) = index.row(id).copied() else {
                return Ok(None);
            };
            let read = Read {
                row,
                source: index.name(row.source).to_string(),
                unit: index.unit(&row).to_string(),
                boot: index.boot_id(&row).to_string(),
                of: Of::Gone,
            };
            let held = index.held(&row).map(|h| h.entry());
            (row, held, index.transaction(&row).cloned(), read)
        };
        read.of = match (held, package) {
            (Some(entry), _) => Of::Entry(entry),
            (_, Some(t)) => Of::Package(t),
            _ if !row.in_journal() => Of::Gone,
            _ => self.entry(id as usize)?.map_or(Of::Gone, Of::Entry),
        };
        Ok(Some(read))
    }

    fn entry(&mut self, id: usize) -> Result<Option<Entry>> {
        if self.journal.is_none() {
            let mut journal = super::open_journal().context("The journal could not be opened")?;
            journal.set_filter(&self.scan.scope().filter())?;
            journal.set_data_threshold(VALUE_LIMIT)?;
            self.journal = Some(journal);
        }
        let journal = self.journal.as_mut().expect("set above");
        match self.ahead.take() {
            Some((at, e)) if at == id => return Ok(Some(e)),
            Some(ahead) if ahead.0 > id => {
                self.ahead = Some(ahead);
                return Ok(None);
            }
            _ => {}
        }
        let read_on = match journal.backend() {
            Backend::Libsystemd => READ_ON,
            Backend::Journalctl => READ_ON_CLI,
        };
        let near = |at: &usize| *at <= id && id - at <= read_on;
        let mut at = match self.at.filter(near) {
            Some(at) => at,
            None => {
                let index = self.scan.index();
                let set_back = self.set_back.get_or_insert_with(|| set_back(index.rows()));
                let from = seek_from(set_back, id);
                let t_us = index.rows()[from].t_us;
                journal.seek(Seek::Realtime(t_us))?;
                let same = |r: &&Row| r.t_us == t_us;
                from - index.rows()[..from].iter().rev().take_while(same).count()
            }
        };
        let fields = if self.whole { Fields::All } else { Fields::Only(NAMED) };
        let mut strangers = 0;
        while strangers < STRANGERS
            && let Some(e) = journal.next(fields)?
        {
            match locate(self.scan.index().rows(), at, LOCATE_WINDOW, identity(&e)) {
                Locate::Found(i) => {
                    at = i + 1;
                    self.at = Some(at);
                    if i == id {
                        return Ok(Some(e));
                    }
                    if i > id {
                        self.ahead = Some((i, e));
                        return Ok(None);
                    }
                }
                Locate::Missing | Locate::NeedMore => strangers += 1,
            }
        }
        self.at = None;
        Ok(None)
    }
}

/// A journal of the tests' own in the place of this computer's.
#[cfg(any(test, feature = "test-support"))]
pub mod made_up {
    use std::fmt::Write;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use super::super::demo;

    static INSTEAD: Mutex<Option<Vec<PathBuf>>> = Mutex::new(None);

    pub fn instead() -> Option<Vec<PathBuf>> {
        INSTEAD.lock().unwrap().clone()
    }

    pub fn read_instead(paths: &[PathBuf]) {
        *INSTEAD.lock().unwrap() = Some(paths.to_vec());
    }

    pub fn journal(path: &Path, n: u64, from: u64, step_us: u64) {
        let mut text = String::new();
        for i in 0..n {
            let t = from + i * step_us;
            let app = ["web", "db", "cache"][i as usize % 3];
            write!(
                text,
                "__REALTIME_TIMESTAMP={t}\n__MONOTONIC_TIMESTAMP={}\n_BOOT_ID={:032x}\nPRIORITY={}\n_TRANSPORT=stdout\n\
                 SYSLOG_IDENTIFIER={app}\n_COMM={app}\n_PID={}\n_UID=1000\n_SYSTEMD_UNIT={app}.service\n\
                 _HOSTNAME=workstation\n_CMDLINE=/usr/bin/{app} --config /etc/{app}.conf\n\
                 MESSAGE=request {i} for /items/{} was served in {} ms from the cache of the second node\n\n",
                // several files of one boot are read in the order of this clock
                t - 1_700_000_000_000_000,
                7,
                if i % 50 == 0 { 3 } else { 6 },
                100 + i % 3,
                i % 977,
                i % 91,
            )
            .unwrap();
        }
        demo::write_journal(path, text.as_bytes()).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::{Scope, now_us};
    use super::made_up::{journal, read_instead};
    use super::*;

    const SECOND: u64 = 1_000_000;

    #[test]
    fn a_row_from_when_the_clock_was_ahead_is_looked_for_from_before_it() {
        let row = |t_us| Row {
            t_us,
            hash: 0,
            source: 0,
            extra: 0,
            origin: 0,
            pid: 0,
            categories: Default::default(),
            boot: 0,
            priority: 6,
            package: false,
            file: false,
        };
        let rows: Vec<Row> = [10, 20, 50, 60, 30, 40, 70, 80].map(row).into();
        let around = set_back(&rows);
        assert_eq!(
            around,
            vec![2..6],
            "from the first that is too late to the last that is too early"
        );
        assert_eq!(
            seek_from(&around, 4),
            1,
            "30 is also between 20 and 50, where it is not"
        );
        assert_eq!(seek_from(&around, 6), 6);
        assert!(
            set_back(&rows[..4]).is_empty(),
            "a clock that only goes on costs nothing"
        );
    }

    #[test]
    #[ignore = "needs systemd-journal-remote to write a journal"]
    fn every_chosen_row_gets_its_own_entry_and_one_that_is_gone_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let (all, left) = (dir.path().join("all.journal"), dir.path().join("left.journal"));
        let from = now_us() - 3600 * SECOND;
        journal(&all, 3000, from, SECOND);
        read_instead(&[all]);
        let scan = Scan::start(Scope::range(from, from + 3000 * SECOND));
        while scan.state().is_running() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let chosen = Chosen {
            scan: scan.clone(),
            query: Query::default(),
            hits: None,
            ids: vec![2..5, 6..7, 1500..1503, 2999..3000],
        };
        let read = || {
            let mut out = vec![];
            let each = |r: Read| {
                out.push(match r.of {
                    Of::Entry(e) => e.message().split(' ').nth(1).unwrap().to_string(),
                    _ => "gone".to_string(),
                });
                Ok(())
            };
            chosen.read(false, &Stop::default(), each).unwrap();
            out
        };
        assert_eq!(read(), ["2", "3", "4", "6", "1500", "1501", "1502", "2999"]);
        journal(&left, 2000, from + 1000 * SECOND, SECOND);
        read_instead(&[left]);
        let after = read();
        assert_eq!(
            after[..4],
            ["gone", "gone", "gone", "gone"],
            "not a neighbour's text: {after:?}"
        );
    }
}
