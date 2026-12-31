use std::collections::{HashMap, HashSet};
use std::ops::Range;

use journal::Entry;
use journal::categories::{Categories, Category, unit_and_run};
use journal::findings::{Finding, FindingKind};
use journal::packages::Transaction;
use journal::reader::Boot;

use super::accounts::Accounts;
use super::files::Held;
use super::query::{BootRef, Conditions, Part, Query, level_name};

/// In journal order, which clock jumps make differ from time order, so time ranges are tested row by row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    pub t_us: u64,
    /// Hash of source and message (first 1 KiB): equal for repeats, and with `t_us` it identifies the entry.
    pub hash: u64,
    /// Interned display source, see [`Index::name`].
    pub source: u32,
    /// Interned syslog identifier; for a package the index of its transaction, for a log file's line that of its [`Held`].
    pub extra: u32,
    pub origin: u32,
    pub pid: u32,
    pub categories: Categories,
    /// Index into [`Index::boot_ids`].
    pub boot: u16,
    /// Syslog priority 0..=7.
    pub priority: u8,
    pub package: bool,
    pub file: bool,
}

impl Row {
    pub fn in_journal(&self) -> bool {
        !self.package && !self.file
    }

    fn identifier(&self) -> Option<u32> {
        match (self.package, self.file) {
            (true, _) => None,
            (_, true) => Some(self.source),
            _ => Some(self.extra),
        }
    }
}

const _: () = assert!(std::mem::size_of::<Row>() <= 40);

pub(super) const COMM_BYTES: usize = 15;
// `_AUDIT_SESSION` and `_AUDIT_LOGINUID` hold this for "none", so it must never match.
const NO_ID: u32 = u32::MAX;
const NONE: u32 = u32::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Origin {
    uid: u32,
    gid: u32,
    login_uid: u32,
    session: u32,
    /// Set when another process wrote the entry, as for a core dump.
    about_pid: u32,
    pub exe: u32,
    pub comm: u32,
    pub unit: u32,
    run: u128,
}

impl Origin {
    pub(super) const NONE: Origin = Origin {
        uid: NO_ID,
        gid: NO_ID,
        login_uid: NO_ID,
        session: NO_ID,
        about_pid: 0,
        exe: 0,
        comm: 0,
        unit: 0,
        run: 0,
    };

    pub(super) fn read(e: &Entry, mut intern: impl FnMut(&str) -> u32) -> Origin {
        let id = |field| e.get(field).and_then(|v| v.parse().ok()).unwrap_or(NO_ID);
        let about = e.get("COREDUMP_PID").or_else(|| e.get("OBJECT_PID"));
        let (unit, run) = unit_and_run(e);
        let mut name = |value: Option<&str>| value.map_or(0, &mut intern);
        Origin {
            uid: id("_UID"),
            gid: id("_GID"),
            login_uid: id("_AUDIT_LOGINUID"),
            session: id("_AUDIT_SESSION"),
            about_pid: about.and_then(|p| p.parse().ok()).unwrap_or(0),
            exe: name(e.get("_EXE")),
            comm: name(e.get("_COMM")),
            unit: name(unit),
            run: run.and_then(|r| u128::from_str_radix(r, 16).ok()).unwrap_or(0),
        }
    }

    pub fn uid(&self) -> Option<u32> {
        (self.uid != NO_ID).then_some(self.uid)
    }

    pub fn gid(&self) -> Option<u32> {
        (self.gid != NO_ID).then_some(self.gid)
    }

    /// Stays the same through `sudo` and `su`.
    pub fn login_uid(&self) -> Option<u32> {
        (self.login_uid != NO_ID).then_some(self.login_uid)
    }

    pub fn session(&self) -> Option<u32> {
        (self.session != NO_ID).then_some(self.session)
    }

    pub fn run(&self) -> Option<u128> {
        (self.run != 0).then_some(self.run)
    }

    fn is_user(&self, uids: &[u32]) -> bool {
        uids.contains(&self.uid) || uids.contains(&self.login_uid)
    }
}

/// Rows added since the last publish.
#[derive(Default)]
pub(super) struct Batch {
    pub rows: Vec<Row>,
    pub names: Vec<Box<str>>,
    pub origins: Vec<Origin>,
    pub boot_ids: Vec<String>,
    pub transactions: Vec<Transaction>,
    pub held: Vec<Held>,
}

/// The entries of one run of a unit, or of one session, that are in the index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tally {
    pub run: u128,
    /// The first of them.
    pub row: u32,
    pub first_us: u64,
    pub last_us: u64,
    pub entries: u64,
    pub worst: u8,
}

impl Tally {
    fn add(this: &mut Option<Tally>, run: u128, row: u32, r: &Row) {
        let t = this.get_or_insert(Tally {
            run,
            row,
            first_us: r.t_us,
            last_us: r.t_us,
            entries: 0,
            worst: r.priority,
        });
        t.last_us = r.t_us;
        t.entries += 1;
        t.worst = t.worst.min(r.priority);
    }
}

/// What a scan has seen of the scope's time span; decides whether boot tallies can be trusted.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Coverage {
    pub from_us: u64,
    pub to_us: u64,
    pub unfiltered: bool,
    /// Only the user's own journal was read, which never holds the shutdown messages.
    pub own_only: bool,
}

#[derive(Default)]
pub struct Index {
    rows: Vec<Row>,
    names: Vec<Box<str>>,
    origins: Vec<Origin>,
    boot_ids: Vec<String>,
    boots: Vec<Boot>,
    current_boot: String,
    transactions: Vec<Transaction>,
    held: Vec<Held>,
    held_bytes: usize,
    findings: Vec<Finding>,
    findings_ready: bool,
    coverage: Coverage,
    /// While set, the oldest rows are dropped to keep at most this many.
    cap: Option<usize>,
    dropped: usize,
}

/// One visible list row: `row` is the first of `count` consecutive identical rows, `last` the final one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Visible {
    pub row: u32,
    pub last: u32,
    pub count: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Matches {
    /// In index order (oldest first).
    pub rows: Vec<Visible>,
    /// Entries behind the visible rows, folded repeats included.
    pub entries: u64,
}

/// Entries per category. A row in several categories is counted in each.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CategoryCounts {
    pub all: u64,
    by: [u64; 9],
}

impl CategoryCounts {
    pub fn get(&self, c: Category) -> u64 {
        self.by[c as usize]
    }
}

/// Entries in one time bucket by priority band.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Bucket {
    /// Priority 0 to 3.
    pub errors: u32,
    pub warnings: u32,
    pub notices: u32,
    /// Priority 6 and 7.
    pub info: u32,
}

impl Bucket {
    pub fn total(&self) -> u32 {
        self.errors + self.warnings + self.notices + self.info
    }

    pub(super) fn merge(&mut self, more: &Bucket) {
        self.errors += more.errors;
        self.warnings += more.warnings;
        self.notices += more.notices;
        self.info += more.info;
    }

    pub(super) fn add(&mut self, priority: u8) {
        match priority {
            0..=3 => self.errors += 1,
            4 => self.warnings += 1,
            5 => self.notices += 1,
            _ => self.info += 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    Unit,
    App,
    Exe,
    /// Work done through `sudo` counts for both users, as in `user:`.
    User,
    /// Counts for every group its user is in, as in `group:`.
    Group,
    Source,
    /// Exactly that level, where `prio:` also takes the worse ones.
    Priority,
    /// Counts for every category an entry is in, as in `cat:`.
    Category,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Count {
    pub value: String,
    pub by_priority: Bucket,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Top {
    pub values: Vec<Count>,
    pub distinct: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lane {
    pub category: Category,
    pub counts: Vec<u32>,
    /// The worst priority in each bucket.
    pub worst: Vec<u8>,
}

pub const PARTS: usize = 5;

/// A [`Index::histogram`] by the most frequent values of a field, where each entry is counted once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Split {
    pub field: Field,
    /// At most [`PARTS`], counted as in [`Index::top`].
    pub values: Vec<Count>,
    /// By the place in `values`; the last is for entries with none of them.
    pub buckets: Vec<[u32; PARTS + 1]>,
}

struct Keys<'a> {
    field: Field,
    index: &'a Index,
    labels: Vec<String>,
    by_origin: Vec<[u32; 2]>,
    by_name: Vec<u32>,
}

impl Keys<'_> {
    fn len(&self) -> usize {
        match self.field {
            Field::Source => self.index.names.len(),
            _ => self.labels.len(),
        }
    }

    fn label(&self, i: usize) -> &str {
        match self.field {
            Field::Source => self.index.name(i as u32),
            _ => &self.labels[i],
        }
    }

    fn each(&self, r: &Row, mut f: impl FnMut(usize)) {
        let [a, b] = match self.field {
            Field::Category => {
                for c in Category::ALL.into_iter().filter(|c| r.categories.contains(*c)) {
                    f(c as usize);
                }
                return;
            }
            Field::Priority => [u32::from(r.priority), NONE],
            Field::Source => [r.identifier().filter(|id| *id != 0).unwrap_or(NONE), NONE],
            Field::Unit => [self.by_origin[r.origin as usize][0], self.by_name[r.source as usize]],
            Field::User | Field::Group | Field::App | Field::Exe => self.by_origin[r.origin as usize],
        };
        if a != NONE {
            f(a as usize);
        }
        if b != NONE && b != a {
            f(b as usize);
        }
    }
}

impl AsRef<[u32]> for Lane {
    fn as_ref(&self) -> &[u32] {
        &self.counts
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootEnd {
    /// The boot in progress.
    Running,
    Clean,
    /// No shutdown message and no journal-stopped entry.
    Abrupt,
    /// The scan did not cover the whole boot, or has not finished.
    Unknown,
}

/// A boot for the sidebar, with tallies from the findings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootSummary {
    pub id: String,
    pub first_us: u64,
    pub last_us: u64,
    pub current: bool,
    pub end: BootEnd,
    pub crashes: usize,
    pub failed_units: usize,
    pub oom_kills: usize,
    /// What the journal adds about an end without shutdown, such as a recorded reset reason.
    pub note: Option<String>,
}

#[derive(Clone, Copy)]
struct Skip {
    category: bool,
    time: bool,
}

impl Skip {
    const NONE: Skip = Skip {
        category: false,
        time: false,
    };
    const CATEGORY: Skip = Skip {
        category: true,
        time: false,
    };
    const TIME: Skip = Skip {
        category: false,
        time: true,
    };
    const BOTH: Skip = Skip {
        category: true,
        time: true,
    };
}

struct Side<'a> {
    c: &'a Conditions,
    /// `false` for the query's conditions, which must all hold; `true` for its exclusions, of which any hides.
    settling: bool,
    units: Vec<u32>,
    identifiers: Vec<u32>,
    boots: Vec<u16>,
    origins: Option<Vec<bool>>,
}

impl Side<'_> {
    fn settles(&self, index: &Index, r: &Row, skip_category: bool) -> bool {
        let c = self.c;
        let says = |answer: bool| answer == self.settling;
        let origin = || index.origin(r);
        c.max_priority.is_some_and(|p| says(r.priority <= p))
            || (!skip_category
                && !c.categories.is_empty()
                && says(c.categories.iter().any(|c| r.categories.contains(*c))))
            || (!c.boots.is_empty() && says(self.boots.contains(&r.boot)))
            || (!c.units.is_empty() && says(self.units.contains(&r.source) || self.units.contains(&origin().unit)))
            || (!c.sources.is_empty() && says(r.identifier().is_some_and(|id| self.identifiers.contains(&id))))
            || (!c.pids.is_empty() && says(c.pids.contains(&r.pid) || c.pids.contains(&origin().about_pid)))
            || self.origins.as_ref().is_some_and(|o| o[r.origin as usize])
    }
}

struct Plan<'a> {
    q: &'a Query,
    hits: Option<&'a [u32]>,
    skip: Skip,
    only: Option<Side<'a>>,
    not: Option<Side<'a>>,
}

impl Plan<'_> {
    fn test(&self, index: &Index, id: usize, r: &Row) -> bool {
        let q = self.q;
        if !self.skip.time
            && (q.since.is_some_and(|m| r.t_us < m.us)
                || q.until.is_some_and(|m| r.t_us > m.us)
                || q.around.is_some_and(|n| !n.contains(r.t_us)))
        {
            return false;
        }
        self.only
            .as_ref()
            .is_none_or(|s| !s.settles(index, r, self.skip.category))
            && self.not.as_ref().is_none_or(|s| !s.settles(index, r, false))
            && self.hits.is_none_or(|h| h.binary_search(&(id as u32)).is_ok())
    }
}

impl Index {
    pub(super) fn append(&mut self, b: Batch) -> bool {
        let dropped = self.dropped;
        if let Some(cap) = self.cap {
            let full = cap + cap / 4;
            let need = self.rows.len() + b.rows.len();
            if need > full {
                self.trim(need - cap);
            } else if need > self.rows.capacity() && need > cap / 2 {
                self.rows.reserve_exact(full - self.rows.len());
            }
        }
        extend(&mut self.names, b.names);
        extend(&mut self.origins, b.origins);
        self.boot_ids.extend(b.boot_ids);
        self.transactions.extend(b.transactions);
        self.held_bytes += b.held.iter().map(Held::bytes).sum::<usize>();
        self.held.extend(b.held);
        extend(&mut self.rows, b.rows);
        self.dropped > dropped
    }

    // Changes the ids, so a [`Builder`](super::scan::Builder) that goes on must be resumed from this index.
    pub(super) fn forget_unused(&mut self) {
        let (mut names, mut origins) = (vec![0; self.names.len()], vec![0; self.origins.len()]);
        for r in &self.rows {
            origins[r.origin as usize] = 1;
            names[r.source as usize] = 1;
            if r.in_journal() {
                names[r.extra as usize] = 1;
            }
        }
        keep_used(&mut self.origins, &mut origins);
        for o in &self.origins {
            for name in [o.exe, o.comm, o.unit] {
                names[name as usize] = 1;
            }
        }
        keep_used(&mut self.names, &mut names);
        for o in &mut self.origins {
            for name in [&mut o.exe, &mut o.comm, &mut o.unit] {
                *name = names[*name as usize];
            }
        }
        for r in &mut self.rows {
            r.origin = origins[r.origin as usize];
            r.source = names[r.source as usize];
            if r.in_journal() {
                r.extra = names[r.extra as usize];
            }
        }
    }

    pub(super) fn names(&self) -> &[Box<str>] {
        &self.names
    }

    pub(super) fn origins(&self) -> &[Origin] {
        &self.origins
    }

    pub(super) fn boot_ids(&self) -> &[String] {
        &self.boot_ids
    }

    pub(super) fn begin(&mut self, boots: Vec<Boot>, current_boot: String, coverage: Coverage) {
        self.boots = boots;
        self.current_boot = current_boot;
        self.coverage = coverage;
    }

    /// Keeps only the newest `cap` rows from here on, dropping the oldest in chunks so ids shift rarely.
    pub(super) fn set_cap(&mut self, cap: Option<usize>) {
        if let Some(cap) = cap.or(self.cap) {
            self.trim(self.rows.len().saturating_sub(cap));
        }
        if cap.is_none() && self.dropped > 0 {
            self.rows.shrink_to_fit();
        }
        self.cap = cap;
    }

    fn trim(&mut self, n: usize) {
        let n = n.min(self.rows.len());
        if n == 0 {
            return;
        }
        self.rows.drain(..n);
        self.dropped += n;
        if let Some(r) = self.rows.first() {
            self.coverage.from_us = self.coverage.from_us.max(r.t_us);
        }
    }

    /// Rows dropped from the front to keep within the cap; row ids shift down by as many each time it grows.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    pub(super) fn set_findings(&mut self, findings: Vec<Finding>) {
        self.findings = findings;
        self.findings_ready = true;
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn row(&self, id: u32) -> Option<&Row> {
        self.rows.get(id as usize)
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// An interned string: a display source (`row.source`) or syslog identifier.
    pub fn name(&self, id: u32) -> &str {
        self.names.get(id as usize).map_or("", |n| &**n)
    }

    pub fn origin(&self, r: &Row) -> &Origin {
        self.origins.get(r.origin as usize).unwrap_or(&Origin::NONE)
    }

    pub fn unit(&self, r: &Row) -> &str {
        self.name(self.origin(r).unit)
    }

    pub fn uids(&self) -> HashSet<u32> {
        let both = |o: &Origin| [o.uid(), o.login_uid()].into_iter().flatten();
        self.origins.iter().flat_map(both).collect()
    }

    /// The syslog identifier of a journal row, or the program of a log file's; empty for packages.
    pub fn identifier(&self, r: &Row) -> &str {
        r.identifier().map_or("", |id| self.name(id))
    }

    /// `_BOOT_ID` of a row's boot.
    pub fn boot_id(&self, r: &Row) -> &str {
        self.boot_ids.get(r.boot as usize).map_or("", String::as_str)
    }

    /// The transaction behind a package row, with every change kept.
    pub fn transaction(&self, r: &Row) -> Option<&Transaction> {
        r.package.then(|| self.transactions.get(r.extra as usize)).flatten()
    }

    pub fn held(&self, r: &Row) -> Option<&Held> {
        r.file.then(|| self.held.get(r.extra as usize)).flatten()
    }

    pub(super) fn all_held(&self) -> &[Held] {
        &self.held
    }

    pub(super) fn held_bytes(&self) -> usize {
        self.held_bytes
    }

    pub fn transactions(&self) -> &[Transaction] {
        &self.transactions
    }

    /// Empty until the scan finishes: the rules need the whole stream. Each finding's `entries` are row ids.
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    /// Every boot in the journal, oldest first, whatever the scope.
    pub fn boots(&self) -> &[Boot] {
        &self.boots
    }

    /// Approximate heap bytes held.
    pub fn memory_bytes(&self) -> usize {
        self.rows.capacity() * std::mem::size_of::<Row>()
            + self.names.capacity() * std::mem::size_of::<Box<str>>()
            + self.names.iter().map(|n| n.len()).sum::<usize>()
            + self.origins.capacity() * std::mem::size_of::<Origin>()
            + self.findings.len() * 512
            + self.held_bytes
    }

    /// Boots for the sidebar, oldest first. A boot's end and tallies are known only when the scan finished
    /// without a narrowing filter and covered the whole boot.
    pub fn boot_summaries(&self) -> Vec<BootSummary> {
        let c = self.coverage;
        self.boots
            .iter()
            .map(|b| {
                let current = b.id == self.current_boot;
                let covered =
                    self.findings_ready && c.unfiltered && c.from_us <= b.first_us && (current || c.to_us >= b.last_us);
                let mut s = BootSummary {
                    id: b.id.clone(),
                    first_us: b.first_us,
                    last_us: b.last_us,
                    current,
                    end: BootEnd::Unknown,
                    crashes: 0,
                    failed_units: 0,
                    oom_kills: 0,
                    note: None,
                };
                if !covered {
                    return s;
                }
                s.end = match (current, c.own_only) {
                    (true, _) => BootEnd::Running,
                    (false, true) => BootEnd::Unknown,
                    (false, false) => BootEnd::Clean,
                };
                for f in self.findings.iter().filter(|f| f.boot_id == b.id) {
                    match f.kind {
                        FindingKind::BootWithoutShutdown if !c.own_only => {
                            s.end = BootEnd::Abrupt;
                            s.note = end_note(f);
                        }
                        FindingKind::Crash => s.crashes += f.count,
                        FindingKind::FailedUnit => s.failed_units += f.count,
                        FindingKind::OomKill => s.oom_kills += f.count,
                        _ => {}
                    }
                }
                s
            })
            .collect()
    }

    fn boot_ordinals(&self, refs: &[BootRef]) -> Vec<u16> {
        let here = self
            .boots
            .iter()
            .position(|b| b.id == self.current_boot)
            .or(self.boots.len().checked_sub(1));
        let ids = refs.iter().filter_map(|r| match r {
            BootRef::Id(id) => Some(id.as_str()),
            BootRef::Back(n) => {
                let at = here?.checked_sub(*n as usize)?;
                self.boots.get(at).map(|b| b.id.as_str())
            }
        });
        ids.filter_map(|id| self.boot_ids.iter().position(|b| b == id))
            .map(|o| o as u16)
            .collect()
    }

    /// The programs an entry came from whose path is wanted.
    pub(super) fn exes(&self, wanted: impl Fn(&str) -> bool) -> Vec<String> {
        let ids: std::collections::BTreeSet<u32> = self.origins.iter().map(|o| o.exe).filter(|e| *e != 0).collect();
        let paths = ids.into_iter().map(|id| self.names[id as usize].to_string());
        paths.filter(|p| wanted(p)).collect()
    }

    fn names_where(&self, wanted: impl Fn(&str) -> bool) -> Vec<u32> {
        (0..)
            .zip(&self.names)
            .filter(|(_, n)| wanted(n))
            .map(|(id, _)| id)
            .collect()
    }

    fn side<'a>(&self, c: &'a Conditions, accounts: &Accounts, settling: bool) -> Option<Side<'a>> {
        if *c == Conditions::default() {
            return None;
        }
        let wanted: Vec<&str> = c.units.iter().map(|u| bare(u)).collect();
        let named = |values: &[String], f: &dyn Fn(&str) -> bool| match values {
            [] => vec![],
            _ => self.names_where(f),
        };
        Some(Side {
            c,
            settling,
            units: named(&c.units, &|n| wanted.contains(&bare(n))),
            identifiers: named(&c.sources, &|n| c.sources.iter().any(|s| s == n)),
            boots: self.boot_ordinals(&c.boots),
            origins: self.settling_origins(c, accounts, settling),
        })
    }

    fn settling_origins(&self, c: &Conditions, accounts: &Accounts, settling: bool) -> Option<Vec<bool>> {
        let asked = [&c.users, &c.groups, &c.exes, &c.apps, &c.runs]
            .iter()
            .any(|v| !v.is_empty())
            || !c.sessions.is_empty();
        if !asked {
            return None;
        }
        let users: Vec<u32> = c.users.iter().filter_map(|u| accounts.uid(u).ok()?).collect();
        let groups: Vec<u32> = c.groups.iter().filter_map(|g| accounts.gid(g).ok()?).collect();
        let exes = self.names_where(|n| c.exes.iter().any(|e| is_exe(n, e)));
        let apps = self.names_where(|n| c.apps.iter().any(|a| is_app(n, a)));
        let runs: Vec<(u128, usize)> = c
            .runs
            .iter()
            .filter_map(|r| Some((u128::from_str_radix(r, 16).ok()?, 128 - 4 * r.len().min(32))))
            .collect();
        let in_groups = |o: &Origin| {
            let users = [o.uid(), o.login_uid()].into_iter().flatten();
            o.gid().is_some_and(|g| groups.contains(&g)) || users.into_iter().any(|u| accounts.is_member(u, &groups))
        };
        let says = |answer: bool| answer == settling;
        let settles = |o: &Origin| {
            (!c.users.is_empty() && says(o.is_user(&users)))
                || (!c.groups.is_empty() && says(in_groups(o)))
                || (!c.exes.is_empty() && says(o.exe != 0 && exes.contains(&o.exe)))
                || (!c.apps.is_empty() && says(o.comm != 0 && apps.contains(&o.comm)))
                || (!c.sessions.is_empty() && says(o.session().is_some_and(|s| c.sessions.contains(&s))))
                || (!c.runs.is_empty() && says(o.run().is_some_and(|r| runs.iter().any(|(id, skip)| r >> skip == *id))))
        };
        Some(self.origins.iter().map(settles).collect())
    }

    fn plan<'a>(&self, q: &'a Query, hits: Option<&'a [u32]>, skip: Skip) -> Plan<'a> {
        let accounts = &q.names.accounts;
        Plan {
            q,
            hits,
            skip,
            only: self.side(&q.only, accounts, false),
            not: self.side(&q.not, accounts, true),
        }
    }

    fn for_each(&self, plan: &Plan, mut f: impl FnMut(u32, &Row)) {
        match &plan.q.findings {
            Some(wanted) => {
                let mut ids: Vec<usize> = wanted
                    .iter()
                    .filter_map(|&i| self.findings.get(i))
                    .flat_map(|f| f.entries.iter().copied())
                    .collect();
                ids.sort_unstable();
                ids.dedup();
                for id in ids {
                    if let Some(r) = self.rows.get(id).filter(|r| plan.test(self, id, r)) {
                        f(id as u32, r);
                    }
                }
            }
            None => {
                for (id, r) in self.rows.iter().enumerate() {
                    if plan.test(self, id, r) {
                        f(id as u32, r);
                    }
                }
            }
        }
    }

    fn keys(&self, field: Field) -> Keys<'_> {
        let mut labels: Vec<String> = vec![];
        let mut slots: HashMap<&str, u32> = HashMap::new();
        let mut by_name = vec![NONE; self.names.len()];
        let mut by_origin = vec![[NONE; 2]; self.origins.len()];
        let mut slot = |key, label: &str| {
            *slots.entry(key).or_insert_with(|| {
                labels.push(label.to_string());
                labels.len() as u32 - 1
            })
        };
        match field {
            Field::Priority => labels.extend((0..=7).map(|p| level_name(p).to_string())),
            Field::Category => labels.extend(Category::ALL.map(|c| c.key().to_string())),
            Field::Source | Field::Group => {}
            Field::User => {
                let mut uids: HashMap<u32, u32> = HashMap::new();
                let mut slot = |uid: Option<u32>| match uid {
                    Some(uid) => *uids.entry(uid).or_insert_with(|| {
                        labels.push(uid.to_string());
                        labels.len() as u32 - 1
                    }),
                    None => NONE,
                };
                for (keys, o) in by_origin.iter_mut().zip(&self.origins) {
                    *keys = [slot(o.uid()), slot(o.login_uid())];
                }
            }
            Field::Unit | Field::App | Field::Exe => {
                for (keys, o) in by_origin.iter_mut().zip(&self.origins) {
                    let id = match field {
                        Field::Unit => o.unit,
                        Field::App => o.comm,
                        _ => o.exe,
                    };
                    if id != 0 {
                        let name = self.name(id);
                        let key = if field == Field::Unit { bare(name) } else { name };
                        keys[0] = slot(key, name);
                    }
                }
                if field == Field::Unit {
                    for (key, name) in by_name.iter_mut().zip(&self.names) {
                        *key = slots.get(bare(name)).copied().unwrap_or(NONE);
                    }
                }
            }
        }
        Keys {
            field,
            index: self,
            labels,
            by_origin,
            by_name,
        }
    }

    /// Adding a value's token to the query must leave exactly that many entries.
    pub fn top(&self, field: Field, q: &Query, hits: Option<&[u32]>, n: usize) -> Top {
        if field == Field::Group {
            return self.top_groups(q, hits, n);
        }
        let keys = self.keys(field);
        let counts = self.counts(&keys, q, hits);
        largest(&counts, |i| keys.label(i), n)
    }

    fn counts(&self, keys: &Keys, q: &Query, hits: Option<&[u32]>) -> Vec<Bucket> {
        let mut counts = vec![Bucket::default(); keys.len()];
        self.for_each(&self.plan(q, hits, Skip::NONE), |_, r| {
            keys.each(r, |i| counts[i].add(r.priority));
        });
        counts
    }

    /// An entry of two values, as work done through `sudo` has two users, goes to the rarer, which says more.
    pub fn split(
        &self,
        field: Field,
        q: &Query,
        hits: Option<&[u32]>,
        (from_us, to_us): (u64, u64),
        buckets: usize,
    ) -> Split {
        let keys = self.keys(field);
        let counts = self.counts(&keys, q, hits);
        let mut place = vec![usize::MAX; keys.len()];
        let mut found = order(&counts, |i| keys.label(i));
        found.truncate(PARTS);
        for (at, &i) in found.iter().enumerate() {
            place[i] = at;
        }
        let mut out = vec![[0; PARTS + 1]; buckets];
        self.for_each(&self.plan(q, hits, Skip::TIME), |_, r| {
            if let Some(b) = bucket_of(r.t_us, from_us, to_us, buckets) {
                let mut part = None;
                keys.each(r, |i| part = part.max(Some(place[i]).filter(|p| *p < PARTS)));
                out[b][part.unwrap_or(PARTS)] += 1;
            }
        });
        let value = |&i: &usize| Count {
            value: keys.label(i).to_string(),
            by_priority: counts[i],
        };
        Split {
            field,
            values: found.iter().map(value).collect(),
            buckets: out,
        }
    }

    /// Entries between each two of `edges`, which ascend. The query's own time range is ignored.
    pub fn between(&self, q: &Query, hits: Option<&[u32]>, edges: &[u64]) -> Vec<Bucket> {
        let mut out = vec![Bucket::default(); edges.len().saturating_sub(1)];
        let mut at = 0;
        self.for_each(&self.plan(q, hits, Skip::TIME), |_, r| {
            if at >= out.len() || !(edges[at]..edges[at + 1]).contains(&r.t_us) {
                at = edges.partition_point(|e| *e <= r.t_us).wrapping_sub(1);
            }
            if let Some(b) = out.get_mut(at) {
                b.add(r.priority);
            }
        });
        out
    }

    /// Whether every entry the journal has from this time is here.
    pub fn covers(&self, from_us: u64, to_us: u64) -> bool {
        let c = self.coverage;
        c.unfiltered && c.from_us <= from_us && c.to_us >= to_us
    }

    fn top_groups(&self, q: &Query, hits: Option<&[u32]>, n: usize) -> Top {
        let mut by_origin = vec![Bucket::default(); self.origins.len()];
        self.for_each(&self.plan(q, hits, Skip::NONE), |_, r| {
            by_origin[r.origin as usize].add(r.priority);
        });
        let accounts = &q.names.accounts;
        let mut by_group: HashMap<u32, Bucket> = HashMap::new();
        for (o, seen) in self.origins.iter().zip(&by_origin).filter(|(_, b)| b.total() > 0) {
            let users = [o.uid(), o.login_uid()].into_iter().flatten();
            let mut groups: Vec<u32> = users.flat_map(|u| accounts.member_of(u)).chain(o.gid()).collect();
            groups.sort_unstable();
            groups.dedup();
            for g in groups {
                by_group.entry(g).or_default().merge(seen);
            }
        }
        let (labels, counts): (Vec<String>, Vec<Bucket>) = by_group.iter().map(|(g, b)| (g.to_string(), *b)).unzip();
        largest(&counts, |i| labels[i].as_str(), n)
    }

    /// Which findings have an entry the query shows.
    pub fn findings_shown(&self, q: &Query, hits: Option<&[u32]>) -> Vec<bool> {
        let plan = self.plan(q, hits, Skip::NONE);
        let shown = |&id: &usize| self.rows.get(id).is_some_and(|r| plan.test(self, id, r));
        self.findings.iter().map(|f| f.entries.iter().any(shown)).collect()
    }

    /// The rows a query shows. `hits` are the ascending row ids from a finished or running [`Search`], required
    /// when [`Query::search`] is `Some` (rows not yet reached by a running search are not shown). Consecutive
    /// matching rows with the same hash and boot fold into one [`Visible`]; package rows never fold.
    ///
    /// [`Search`]: super::Search
    pub fn matching(&self, q: &Query, hits: Option<&[u32]>) -> Matches {
        let plan = self.plan(q, hits, Skip::NONE);
        let mut out = Matches::default();
        let mut prev: Option<(u64, u16)> = None;
        self.for_each(&plan, |id, r| {
            out.entries += 1;
            let same = prev == Some((r.hash, r.boot)) && !r.package;
            match out.rows.last_mut() {
                Some(v) if same => {
                    v.count += 1;
                    v.last = id;
                }
                _ => out.rows.push(Visible {
                    row: id,
                    last: id,
                    count: 1,
                }),
            }
            prev = Some((r.hash, r.boot));
        });
        out
    }

    /// The rows among `ids` the query shows, folded repeats included.
    pub fn chosen(&self, q: &Query, hits: Option<&[u32]>, ids: Range<u32>) -> Vec<u32> {
        let plan = self.plan(q, hits, Skip::NONE);
        if q.findings.is_some() {
            let mut out = vec![];
            self.for_each(&plan, |id, _| out.extend(ids.contains(&id).then_some(id)));
            return out;
        }
        let shown = |id: &u32| self.row(*id).is_some_and(|r| plan.test(self, *id as usize, r));
        ids.filter(shown).collect()
    }

    /// Entries per category under the query with its own category filter left out, so each count is what
    /// clicking that category would show.
    pub fn category_counts(&self, q: &Query, hits: Option<&[u32]>) -> CategoryCounts {
        let plan = self.plan(q, hits, Skip::CATEGORY);
        let mut out = CategoryCounts::default();
        self.for_each(&plan, |_, r| {
            out.all += 1;
            for c in Category::ALL {
                if r.categories.contains(c) {
                    out.by[c as usize] += 1;
                }
            }
        });
        out
    }

    /// `buckets` equal slices of `from_us..to_us` with entries by priority band. The query's own time range is
    /// ignored (this is what picks it); everything else applies.
    pub fn histogram(&self, q: &Query, hits: Option<&[u32]>, from_us: u64, to_us: u64, buckets: usize) -> Vec<Bucket> {
        let plan = self.plan(q, hits, Skip::TIME);
        let mut out = vec![Bucket::default(); buckets];
        self.for_each(&plan, |_, r| {
            if let Some(b) = bucket_of(r.t_us, from_us, to_us, buckets) {
                out[b].add(r.priority);
            }
        });
        out
    }

    /// One lane per category with entries per bucket, under the query without its category and time filters.
    pub fn lanes(&self, q: &Query, hits: Option<&[u32]>, from_us: u64, to_us: u64, buckets: usize) -> Vec<Lane> {
        let plan = self.plan(q, hits, Skip::BOTH);
        let mut lanes: Vec<Lane> = Category::ALL
            .into_iter()
            .map(|category| Lane {
                category,
                counts: vec![0; buckets],
                worst: vec![7; buckets],
            })
            .collect();
        self.for_each(&plan, |_, r| {
            if let Some(b) = bucket_of(r.t_us, from_us, to_us, buckets) {
                for (lane, c) in lanes.iter_mut().zip(Category::ALL) {
                    if r.categories.contains(c) {
                        lane.counts[b] += 1;
                        lane.worst[b] = lane.worst[b].min(r.priority);
                    }
                }
            }
        });
        lanes
    }

    /// The runs of `unit`, in the order they began, whatever the query shows.
    pub fn runs(&self, unit: &str) -> Vec<Tally> {
        let Some(unit) = self.names.iter().position(|n| &**n == unit).filter(|i| *i != 0) else {
            return vec![];
        };
        let mut runs: Vec<Option<Tally>> = vec![];
        let mut at: HashMap<u128, usize> = HashMap::new();
        let of: Vec<Option<u128>> = self
            .origins
            .iter()
            .map(|o| (o.unit as usize == unit).then(|| o.run()).flatten())
            .collect();
        for (id, r) in self.rows.iter().enumerate() {
            let Some(run) = of[r.origin as usize] else { continue };
            let i = *at.entry(run).or_insert_with(|| {
                runs.push(None);
                runs.len() - 1
            });
            Tally::add(&mut runs[i], run, id as u32, r);
        }
        runs.into_iter().flatten().collect()
    }

    /// Session numbers start again with each boot, so both are needed to name one.
    pub fn session(&self, boot_id: &str, session: u32) -> Option<Tally> {
        let boot = self.boot_ids.iter().position(|b| b == boot_id)? as u16;
        let mut out = None;
        for (id, r) in self.rows.iter().enumerate() {
            if r.boot == boot && self.origin(r).session() == Some(session) {
                Tally::add(&mut out, 0, id as u32, r);
            }
        }
        out
    }

    /// The first journal row of `id`'s group of equal (time, hash) rows counted back from it: how many rows with
    /// the same timestamp and hash come before `id`. Entries that cannot be told apart by those two are taken in
    /// journal order, so this is the position to pick among them.
    pub fn occurrence(&self, id: u32) -> usize {
        let Some(r) = self.row(id) else { return 0 };
        self.rows[..id as usize]
            .iter()
            .rev()
            .take_while(|p| p.t_us == r.t_us)
            .filter(|p| p.hash == r.hash && !p.package)
            .count()
    }
}

/// The qualifiers a boot-end finding carries, when the journal had them: how sure the end is, and why it reset.
pub fn end_note(f: &Finding) -> Option<String> {
    let certainty = match f.data.get("certainty").map(String::as_str) {
        Some("confirmed") => Some("journal confirms an unclean end".to_string()),
        Some("ended_while_suspended") => Some("ended while suspended".to_string()),
        _ => None,
    };
    let reason = f
        .data
        .get("reset_reason")
        .map(|r| r.trim())
        .filter(|r| !r.is_empty())
        .map(|r| format!("reset reason: {r}"));
    let parts: Vec<String> = certainty.into_iter().chain(reason).collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn extend<T>(to: &mut Vec<T>, more: Vec<T>) {
    if to.capacity() - to.len() < more.len() {
        to.reserve_exact(more.len() + to.len() / 8);
    }
    to.extend(more);
}

// Turns `ids` from whether each item is used into where it went; item 0 means "none" and always stays.
fn keep_used<T>(items: &mut Vec<T>, ids: &mut [u32]) {
    let (mut at, mut kept) = (0, 0);
    items.retain(|_| {
        let keep = at == 0 || ids[at] != 0;
        if keep {
            ids[at] = kept;
            kept += 1;
        }
        at += 1;
        keep
    });
    items.shrink_to_fit();
}

fn order<'a>(counts: &[Bucket], label: impl Fn(usize) -> &'a str) -> Vec<usize> {
    let mut found: Vec<usize> = (0..counts.len()).filter(|&i| counts[i].total() > 0).collect();
    found.sort_unstable_by(|&a, &b| {
        let most = counts[b].total().cmp(&counts[a].total());
        most.then_with(|| label(a).cmp(label(b)))
    });
    found
}

fn largest<'a>(counts: &[Bucket], label: impl Fn(usize) -> &'a str + Copy, n: usize) -> Top {
    let found = order(counts, label);
    let value = |i: usize| Count {
        value: label(i).to_string(),
        by_priority: counts[i],
    };
    Top {
        distinct: found.len(),
        values: found.into_iter().take(n).map(value).collect(),
    }
}

/// Whether two values of one key ask for the same thing.
pub fn same_value(part: &Part, a: &str, b: &str) -> bool {
    match part {
        Part::Key("unit") => bare(a) == bare(b),
        Part::Key("app") => is_app(a, b) || is_app(b, a),
        Part::Key("exe") => is_exe(a, b) || is_exe(b, a),
        Part::Key("file") => a == b,
        Part::Key(_) => a.eq_ignore_ascii_case(b),
        _ => a == b,
    }
}

fn bare(unit: &str) -> &str {
    unit.strip_suffix(".service").unwrap_or(unit)
}

pub(super) fn is_exe(path: &str, wanted: &str) -> bool {
    path == wanted || (!wanted.contains('/') && path.rsplit_once('/').is_some_and(|(_, last)| last == wanted))
}

// The kernel cuts command names to 15 bytes.
fn is_app(comm: &str, wanted: &str) -> bool {
    comm == wanted || (wanted.len() > COMM_BYTES && wanted.as_bytes().get(..COMM_BYTES) == Some(comm.as_bytes()))
}

pub(super) fn bucket_of(t: u64, from: u64, to: u64, n: usize) -> Option<usize> {
    if n == 0 || t < from || t >= to {
        return None;
    }
    Some(((u128::from(t - from) * n as u128) / u128::from(to - from)) as usize)
}

const FINEST_US: u64 = 10_000;

/// How many buckets a span is worth, `most` at the most: none is under 10 ms wide.
pub fn buckets_in((from, to): (u64, u64), most: usize) -> usize {
    (to.saturating_sub(from) / FINEST_US).clamp(1, most as u64) as usize
}

/// The first and last microsecond that count into bucket `i` of `n`.
pub fn bucket_span(i: usize, (from, to): (u64, u64), n: usize) -> (u64, u64) {
    let start = |i: usize| from + (u128::from(to - from) * i as u128).div_ceil(n as u128) as u64;
    (start(i), (start(i + 1) - 1).max(start(i)))
}

#[cfg(any(test, feature = "test-support"))]
pub(super) mod tests {
    use super::*;
    use crate::logs::query::{Moment, Near, Pattern};
    use crate::logs::scan::Builder;
    use journal::Entry;

    pub fn entry(t_us: u64, prio: u8, source: &str, msg: &str, extra: &[(&str, &str)]) -> Entry {
        let mut e = Entry {
            t_us,
            ..Default::default()
        };
        e.fields.insert("PRIORITY".into(), prio.to_string());
        e.fields.insert("SYSLOG_IDENTIFIER".into(), source.into());
        e.fields.insert("MESSAGE".into(), msg.into());
        e.fields.insert("_BOOT_ID".into(), "a".repeat(32));
        for (k, v) in extra {
            e.fields.insert((*k).into(), (*v).into());
        }
        e
    }

    pub fn kernel(t_us: u64, prio: u8, msg: &str) -> Entry {
        entry(t_us, prio, "kernel", msg, &[("_TRANSPORT", "kernel")])
    }

    pub fn build(entries: &[Entry]) -> Index {
        let mut b = Builder::default();
        for e in entries {
            b.add_entry(e);
        }
        let mut idx = Index::default();
        idx.append(b.take());
        idx
    }

    fn q(s: &str) -> Query {
        Query::parse(s, 0, &jiff::tz::TimeZone::UTC)
    }

    fn rows(m: &Matches) -> Vec<(u32, u32)> {
        m.rows.iter().map(|v| (v.row, v.count)).collect()
    }

    #[test]
    fn a_units_entries_are_told_apart_by_run_and_what_it_logged_never_joins_another_units() {
        let (one, two) = ("1".repeat(32), "2".repeat(32));
        let web = |t, prio, run: &str| {
            let of = [("_SYSTEMD_UNIT", "web.service"), ("_SYSTEMD_INVOCATION_ID", run)];
            entry(t, prio, "web", &format!("at {t}"), &of)
        };
        let db = [
            ("_SYSTEMD_UNIT", "db.service"),
            ("_SYSTEMD_INVOCATION_ID", one.as_str()),
        ];
        let by_systemd = [
            ("_PID", "1"),
            ("_UID", "0"),
            ("UNIT", "web.service"),
            ("INVOCATION_ID", one.as_str()),
        ];
        let idx = build(&[
            web(10, 6, &one),
            entry(15, 2, "db", "another unit", &db),
            web(20, 3, &one),
            entry(21, 4, "systemd", "Failed with result", &by_systemd),
            web(30, 6, &two),
        ]);
        let runs = idx.runs("web.service");
        let told: Vec<_> = runs
            .iter()
            .map(|t| (t.row, t.first_us, t.last_us, t.entries, t.worst))
            .collect();
        assert_eq!(told, [(0, 10, 21, 3, 3), (4, 30, 30, 1, 6)]);
        assert!(idx.runs("gone.service").is_empty());
    }

    #[test]
    fn a_huge_scan_keeps_the_newest_rows_in_bounded_memory() {
        const CAP: usize = 2_000_000;
        let row = |t: u64| Row {
            t_us: t,
            hash: t,
            source: 0,
            extra: 0,
            origin: 0,
            pid: 0,
            categories: Categories::default(),
            boot: 0,
            priority: 6,
            package: false,
            file: false,
        };
        let mut idx = Index::default();
        idx.set_cap(Some(CAP));
        let (batch, mut peak) = (50_000u64, 0);
        for b in 0..120 {
            idx.append(Batch {
                rows: (0..batch).map(|i| row(b * batch + i)).collect(),
                ..Batch::default()
            });
            peak = peak.max(idx.memory_bytes());
        }
        idx.set_cap(None);
        assert_eq!(idx.len(), CAP);
        assert_eq!(idx.dropped(), 4_000_000);
        assert_eq!(idx.rows()[0].t_us, 4_000_000, "the oldest rows go, the newest stay");
        assert!(
            peak <= (CAP + CAP / 4) * std::mem::size_of::<Row>(),
            "6 M rows read, at most 2.5 M held at once: peak {} MB",
            peak / 1_000_000
        );
        assert!(idx.memory_bytes() <= CAP * std::mem::size_of::<Row>() + 1024);
    }

    #[test]
    fn boot_ends_are_unknown_without_the_system_journal() {
        let mut idx = build(&[entry(10, 6, "a", "x", &[])]);
        let boot = |id: &str, first_us, last_us| Boot {
            id: id.into(),
            first_us,
            last_us,
        };
        let coverage = Coverage {
            from_us: 0,
            to_us: u64::MAX,
            unfiltered: true,
            own_only: true,
        };
        idx.begin(vec![boot("old", 0, 5), boot("now", 6, 20)], "now".into(), coverage);
        idx.set_findings(vec![]);
        let ends: Vec<BootEnd> = idx.boot_summaries().iter().map(|b| b.end).collect();
        assert_eq!(
            ends,
            [BootEnd::Unknown, BootEnd::Running],
            "the shutdown messages are only in the system journal, so their absence says nothing"
        );
    }

    #[test]
    fn a_row_fits_in_40_bytes() {
        assert!(
            std::mem::size_of::<Row>() <= 40,
            "2 M rows are held at once, so each byte is 2 MB"
        );
    }

    #[test]
    fn folding_joins_only_consecutive_identical_messages_from_one_source() {
        let idx = build(&[
            entry(1, 6, "a", "same", &[]),
            entry(2, 6, "a", "same", &[]),
            entry(3, 6, "b", "same", &[]),
            entry(4, 6, "a", "same", &[]),
            entry(5, 6, "a", "other", &[]),
            entry(6, 6, "a", "same", &[]),
        ]);
        assert_eq!(
            rows(&idx.matching(&q(""), None)),
            [(0, 2), (2, 1), (3, 1), (4, 1), (5, 1)],
            "a different source or an interleaved message breaks the run"
        );
    }

    #[test]
    fn folding_does_not_cross_a_boot_boundary() {
        let mut other = entry(2, 6, "a", "same", &[]);
        other.fields.insert("_BOOT_ID".into(), "b".repeat(32));
        let idx = build(&[entry(1, 6, "a", "same", &[]), other]);
        assert_eq!(rows(&idx.matching(&q(""), None)), [(0, 1), (1, 1)]);
    }

    #[test]
    fn rows_hidden_by_a_filter_do_not_break_a_fold() {
        let idx = build(&[
            entry(1, 3, "a", "same", &[]),
            entry(2, 6, "a", "chatter", &[]),
            entry(3, 3, "a", "same", &[]),
        ]);
        let m = idx.matching(&q("prio:err"), None);
        assert_eq!(
            (rows(&m), m.entries),
            (vec![(0, 2)], 2),
            "folding is over what is shown"
        );
    }

    #[test]
    fn warning_includes_errors_but_not_notices() {
        let idx = build(&[
            kernel(1, 2, "crit"),
            kernel(2, 3, "err"),
            kernel(3, 4, "warn"),
            kernel(4, 5, "notice"),
            kernel(5, 6, "info"),
        ]);
        let ids: Vec<u32> = idx
            .matching(&q("prio:warning"), None)
            .rows
            .iter()
            .map(|v| v.row)
            .collect();
        assert_eq!(ids, [0, 1, 2]);
    }

    #[test]
    fn a_category_count_ignores_its_own_filter_but_not_the_others() {
        let idx = build(&[
            kernel(1, 3, "k1"),
            kernel(2, 6, "k2"),
            entry(3, 3, "svc", "s1", &[("_SYSTEMD_UNIT", "svc.service")]),
            entry(4, 6, "svc", "s2", &[("_SYSTEMD_UNIT", "svc.service")]),
        ]);
        let counts = idx.category_counts(&q("cat:kernel prio:err"), None);
        assert_eq!(counts.get(Category::Kernel), 1);
        assert_eq!(
            counts.get(Category::Services),
            1,
            "Services is counted as if chosen instead of Kernel, so clicking it shows 1 error"
        );
        assert_eq!(counts.all, 2, "the priority filter still applies");
        assert_eq!(idx.matching(&q("cat:services prio:err"), None).entries, 1);
    }

    #[test]
    fn units_sources_and_boots_narrow_the_rows() {
        let mut older = entry(1, 6, "old", "m", &[("_SYSTEMD_UNIT", "old.service")]);
        older.fields.insert("_BOOT_ID".into(), "b".repeat(32));
        let mut idx = build(&[
            older,
            entry(2, 6, "ssh-ident", "m", &[("_SYSTEMD_UNIT", "sshd.service")]),
            entry(3, 6, "x", "m", &[]),
        ]);
        idx.begin(
            vec![
                Boot {
                    id: "b".repeat(32),
                    first_us: 0,
                    last_us: 1,
                },
                Boot {
                    id: "a".repeat(32),
                    first_us: 2,
                    last_us: 3,
                },
            ],
            "a".repeat(32),
            Coverage::default(),
        );
        let ids = |s: &str| idx.matching(&q(s), None).rows.iter().map(|v| v.row).collect::<Vec<_>>();
        assert_eq!(ids("unit:sshd.service"), [1]);
        assert_eq!(ids("unit:sshd"), [1], "the .service suffix is optional");
        assert_eq!(ids("source:ssh-ident"), [1]);
        assert_eq!(
            ids("unit:nosuch"),
            Vec::<u32>::new(),
            "an unknown unit matches nothing, not everything"
        );
        assert_eq!(ids("boot:0"), [1, 2]);
        assert_eq!(ids("boot:-1"), [0]);
        assert_eq!(ids("boot:-5"), Vec::<u32>::new());
    }

    #[test]
    fn time_ranges_and_search_hits_narrow_the_rows() {
        let idx = build(&[kernel(10, 6, "a"), kernel(20, 6, "b"), kernel(30, 6, "c")]);
        let mut query = q("");
        query.since = Some(Moment::at(15));
        query.until = Some(Moment::at(25));
        assert_eq!(rows(&idx.matching(&query, None)), [(1, 1)]);
        assert_eq!(rows(&idx.matching(&q(""), Some(&[0, 2]))), [(0, 1), (2, 1)]);
        let mut near = q("");
        near.around = Some(Near {
            at: Moment::at(20),
            within_us: 10,
        });
        assert_eq!(idx.matching(&near, None).entries, 3, "both ends count");
        assert_eq!(idx.histogram(&near, None, 0, 40, 1)[0].total(), 3);
    }

    #[test]
    fn a_finding_shows_only_its_entries() {
        let mut idx = build(&[kernel(1, 6, "a"), kernel(2, 6, "b"), kernel(3, 6, "c")]);
        let mut f = Finding {
            kind: FindingKind::ThermalThrottle,
            severity: journal::findings::Severity::Low,
            first_us: 1,
            last_us: 3,
            title: String::new(),
            evidence: String::new(),
            count: 2,
            entries: vec![2, 0],
            boot_id: String::new(),
            cursor: None,
            data: Default::default(),
        };
        let other = Finding {
            entries: vec![1, 2],
            ..f.clone()
        };
        idx.set_findings(vec![f.clone(), other]);
        let mut query = q("");
        query.findings = Some(vec![0]);
        assert_eq!(rows(&idx.matching(&query, None)), [(0, 1), (2, 1)]);
        query.findings = Some(vec![1, 0]);
        assert_eq!(
            rows(&idx.matching(&query, None)),
            [(0, 1), (1, 1), (2, 1)],
            "a folded card shows each of its members' rows once"
        );
        f.entries.clear();
        query.findings = Some(vec![7]);
        assert!(
            idx.matching(&query, None).rows.is_empty(),
            "a stale finding index shows nothing"
        );
    }

    #[test]
    fn the_histogram_bands_priorities_and_ignores_the_querys_own_time_range() {
        let idx = build(&[
            kernel(0, 2, "e"),
            kernel(1, 4, "w"),
            kernel(5, 5, "n"),
            kernel(6, 6, "i"),
            kernel(9, 7, "d"),
            kernel(10, 3, "outside"),
        ]);
        let mut query = q("");
        query.since = Some(Moment::at(8));
        let h = idx.histogram(&query, None, 0, 10, 2);
        assert_eq!(
            h[0],
            Bucket {
                errors: 1,
                warnings: 1,
                notices: 0,
                info: 0
            }
        );
        assert_eq!(
            h[1],
            Bucket {
                errors: 0,
                warnings: 0,
                notices: 1,
                info: 2
            }
        );
    }

    #[test]
    fn every_entry_is_in_the_bar_whose_times_hold_it() {
        let times = [100, 101, 7_033, 9_999, 10_000, 33_433, 33_434, 100_000, 100_099];
        let idx = build(&times.map(|t| kernel(t, 6, "m")));
        let across = (100, 100_100);
        for n in [1, 3, 7, 10] {
            let bars = idx.histogram(&q(""), None, across.0, across.1, n);
            let all: u32 = bars.iter().map(Bucket::total).sum();
            assert_eq!(all as usize, times.len(), "{n} bars lose an entry");
            let mut next = across.0;
            for (i, bar) in bars.iter().enumerate() {
                let (from, to) = bucket_span(i, across, n);
                assert_eq!(from, next, "a time between two bars belongs to neither");
                next = to + 1;
                let mut only = q("");
                (only.since, only.until) = (Some(Moment::at(from)), Some(Moment::at(to)));
                assert_eq!(
                    idx.matching(&only, None).entries,
                    u64::from(bar.total()),
                    "zooming into bar {i} of {n} shows what it counted"
                );
            }
            assert_eq!(next, across.1);
        }
    }

    #[test]
    fn no_bar_is_finer_than_the_clock_is_worth() {
        assert_eq!(buckets_in((0, 50_000), 120), 5, "10 ms each");
        assert_eq!(buckets_in((0, 7), 120), 1, "a single moment is one bar");
        assert_eq!(buckets_in((0, 3_600_000_000), 120), 120);
    }

    #[test]
    fn a_split_strip_counts_each_entry_once() {
        let by = |t, prio, comm: &str, uid: &str, login: &str| {
            let of = [("_COMM", comm), ("_UID", uid), ("_AUDIT_LOGINUID", login)];
            entry(t, prio, comm, "m", &of)
        };
        let mut all = vec![by(1, 6, "sudo", "0", "1000"), kernel(2, 3, "no app, no user")];
        for (i, comm) in ["a", "b", "c", "d", "e", "f"].into_iter().enumerate() {
            let t = 3 + i as u64;
            all.extend((0..=i).map(|_| by(t, 4, comm, "0", "0")));
        }
        let idx = build(&all);
        for field in [Field::Unit, Field::App, Field::User, Field::Category] {
            for within in ["", "prio:warning"] {
                let split = idx.split(field, &q(within), None, (0, 10), 4);
                let whole = idx.histogram(&q(within), None, 0, 10, 4);
                for (parts, bar) in split.buckets.iter().zip(&whole) {
                    assert_eq!(parts.iter().sum::<u32>(), bar.total(), "{field:?} {within}");
                }
            }
        }
        let apps = idx.split(Field::App, &q(""), None, (0, 10), 1);
        let names: Vec<&str> = apps.values.iter().map(|v| v.value.as_str()).collect();
        assert_eq!(names, ["f", "e", "d", "c", "b"]);
        assert_eq!(
            apps.buckets[0],
            [6, 5, 4, 3, 2, 3],
            "the rest is said to be other, not left out"
        );
        let users = idx.split(Field::User, &q(""), None, (0, 10), 1);
        assert_eq!(
            users.buckets[0][..2],
            [21, 1],
            "what alex did through sudo is drawn as alex's, not lost in root's"
        );
    }

    #[test]
    fn entries_out_of_time_order_still_fall_between_their_own_edges() {
        let idx = build(&[25, 5, 15, 16, 40, 10].map(|t| kernel(t, 6, "m")));
        let counts: Vec<u32> = idx
            .between(&q(""), None, &[10, 20, 20, 30])
            .iter()
            .map(Bucket::total)
            .collect();
        assert_eq!(counts, [3, 0, 1], "a clock set back must not put them in another hour");
    }

    #[test]
    fn lanes_count_a_row_in_every_category_it_belongs_to() {
        let idx = build(&[
            kernel(1, 6, "Linux version 6.1"),
            kernel(2, 6, "plain"),
            entry(3, 6, "s", "m", &[("_SYSTEMD_UNIT", "s.service")]),
        ]);
        let lanes = idx.lanes(&q("cat:services"), None, 0, 4, 2);
        let lane = |c| lanes.iter().find(|l| l.category == c).unwrap().counts.clone();
        assert_eq!(
            lane(Category::Kernel),
            [1, 1],
            "the category filter does not hide other lanes"
        );
        assert_eq!(lane(Category::BootPower), [1, 0]);
        assert_eq!(lane(Category::Services), [0, 1]);
    }

    #[test]
    fn equal_timestamps_are_told_apart_by_their_position_among_equal_hashes() {
        let idx = build(&[
            entry(5, 6, "a", "x", &[]),
            entry(5, 6, "a", "y", &[]),
            entry(5, 6, "a", "x", &[]),
            entry(6, 6, "a", "x", &[]),
        ]);
        assert_eq!([0, 1, 2, 3].map(|i| idx.occurrence(i)), [0, 0, 1, 0]);
    }

    const RUN_A: &str = "11112222aaaaaaaaaaaaaaaaaaaaaaaa";
    const RUN_B: &str = "11113333aaaaaaaaaaaaaaaaaaaaaaaa";

    fn origins() -> Index {
        let by = |uid, login, session, exe, comm| {
            [
                ("_UID", uid),
                ("_GID", uid),
                ("_AUDIT_LOGINUID", login),
                ("_AUDIT_SESSION", session),
                ("_EXE", exe),
                ("_COMM", comm),
            ]
        };
        const NONE: &str = "4294967295";
        let with = |base: &[(&'static str, &'static str)], more: &[(&'static str, &'static str)]| {
            let all: Vec<(&str, &str)> = base.iter().chain(more).copied().collect();
            all
        };
        let app = with(
            &by("1000", "1000", "2", "/usr/bin/web-content-server", "web-content-ser"),
            &[("_PID", "50"), ("_SYSTEMD_USER_UNIT", "web.service")],
        );
        let sudo = with(&by("0", "1000", "2", "/usr/bin/sudo", "sudo"), &[("_PID", "51")]);
        let bob = with(&by("1001", "1001", "3", "/opt/sudo/run", "run"), &[("_PID", "52")]);
        let sshd = with(
            &by("0", NONE, NONE, "/usr/bin/sshd", "sshd"),
            &[
                ("_PID", "53"),
                ("_SYSTEMD_UNIT", "sshd.service"),
                ("_SYSTEMD_INVOCATION_ID", RUN_A),
            ],
        );
        let manager = with(
            &by("0", NONE, NONE, "/usr/lib/systemd/systemd", "systemd"),
            &[("_PID", "1"), ("UNIT", "sshd.service"), ("INVOCATION_ID", RUN_B)],
        );
        let dump = with(
            &by("0", NONE, NONE, "/usr/lib/systemd/systemd-coredump", "systemd-coredum"),
            &[("_PID", "54"), ("COREDUMP_PID", "50")],
        );
        build(&[
            kernel(0, 6, "k"),
            entry(1, 6, "web", "m", &app),
            entry(2, 5, "sudo", "m", &sudo),
            entry(3, 3, "run", "m", &bob),
            entry(4, 6, "sshd", "m", &sshd),
            entry(5, 4, "systemd", "m", &manager),
            Entry {
                t_us: 6,
                ..Default::default()
            },
            entry(7, 2, "systemd-coredump", "m", &dump),
        ])
    }

    fn ids(idx: &Index, query: &Query) -> Vec<u32> {
        let m = idx.matching(query, None);
        m.rows.iter().flat_map(|v| v.row..=v.last).collect()
    }

    #[test]
    fn each_origin_token_finds_its_rows_and_excluding_it_leaves_every_other_row() {
        let idx = origins();
        for (tokens, want) in [
            ("user:1000", &[1, 2][..]),
            ("user:0", &[2, 4, 5, 7]),
            ("user:1000 user:1001", &[1, 2, 3]),
            ("group:1001", &[3]),
            ("exe:/usr/bin/sudo", &[2]),
            ("exe:sudo", &[2]),
            ("exe:sudo exe:run", &[2, 3]),
            ("exe:bin/sudo", &[]),
            ("app:sshd", &[4]),
            ("app:web-content-server", &[1]),
            ("app:web-content", &[]),
            ("session:2", &[1, 2]),
            ("session:2 session:3", &[1, 2, 3]),
            ("pid:51", &[2]),
            ("pid:50", &[1, 7]),
            ("pid:50 pid:1", &[1, 5, 7]),
            ("run:11112222", &[4]),
            ("run:11112222 run:11113333aaaa", &[4, 5]),
            ("run:00000000", &[]),
            ("unit:sshd", &[4, 5]),
            ("unit:sshd.service unit:web", &[1, 4, 5]),
            ("unit:kernel", &[0]),
            ("source:sudo source:run", &[2, 3]),
        ] {
            let query = q(tokens);
            assert_eq!(query.problems, [], "{tokens}");
            assert_eq!(ids(&idx, &query), want, "{tokens}");
            let not = q(&format!("-{}", tokens.replace(' ', " -")));
            let rest: Vec<u32> = (0..8).filter(|i| !want.contains(i)).collect();
            assert_eq!(ids(&idx, &not), rest, "-{tokens} keeps what lacks the field");
        }
    }

    #[test]
    fn different_keys_narrow_each_other_and_every_exclusion_applies() {
        let idx = origins();
        assert_eq!(ids(&idx, &q("user:1000 app:sudo")), [2]);
        assert_eq!(ids(&idx, &q("user:0 -user:1000")), [4, 5, 7], "root's own work");
        assert_eq!(ids(&idx, &q("-user:0 -exe:run -cat:kernel")), [1, 6]);
        assert_eq!(ids(&idx, &q("-prio:warning")), [0, 1, 2, 4, 6]);
        assert_eq!(
            ids(&idx, &q("-boot:-1")).len(),
            8,
            "a boot that is not there excludes nothing"
        );
    }

    #[test]
    fn a_group_is_its_gid_and_the_work_of_its_members() {
        let idx = origins();
        let mut query = q("group:wheel");
        let accounts = Accounts::known(
            &[("alice", 1000, &[1000, 998]), ("bob", 1001, &[1001]), ("root", 0, &[0])],
            &[("wheel", 998), ("bob", 1001)],
        );
        query.names.accounts = accounts.clone();
        assert_eq!(ids(&idx, &query), [1, 2], "alice is a listed member, through sudo too");
        let mut query = q("");
        query.names.accounts = accounts.clone();
        let groups = idx.top(Field::Group, &query, None, 9);
        assert_eq!(groups.distinct, 4);
        for c in groups.values {
            let mut one = q(&format!("group:{}", c.value));
            one.names.accounts = accounts.clone();
            let shown = idx.matching(&one, None).entries;
            assert_eq!(u64::from(c.by_priority.total()), shown, "group:{}", c.value);
        }
        let mut query = q("-group:wheel -group:bob");
        query.names.accounts = accounts.clone();
        assert_eq!(ids(&idx, &query), [0, 4, 5, 6, 7]);
        let mut query = q("user:alice");
        query.names.accounts = accounts;
        assert_eq!(ids(&idx, &query), [1, 2]);
        assert!(ids(&idx, &q("user:no-such-user")).is_empty(), "nobody, not everybody");
    }

    #[test]
    fn an_empty_index_answers_every_question() {
        let idx = Index::default();
        let query = q("user:1000 -group:5 unit:a app:b -run:01234567 pid:1 source:x");
        assert_eq!(idx.matching(&query, None), Matches::default());
        for field in [
            Field::Unit,
            Field::App,
            Field::Exe,
            Field::User,
            Field::Source,
            Field::Priority,
        ] {
            assert_eq!(idx.top(field, &q(""), None, 10), Top::default());
        }
    }

    #[test]
    fn entries_of_an_older_system_answer_with_what_they_have() {
        let idx = build(&[
            entry(
                1,
                6,
                "sudo",
                "m",
                &[
                    ("_UID", "0"),
                    ("_PID", "9"),
                    ("_COMM", "sudo"),
                    ("_SYSTEMD_UNIT", "session-2.scope"),
                ],
            ),
            entry(
                2,
                3,
                "systemd",
                "m",
                &[("_UID", "0"), ("_PID", "1"), ("UNIT", "a.service")],
            ),
            entry(
                3,
                2,
                "systemd-coredump",
                "m",
                &[
                    ("MESSAGE_ID", journal::categories::ids::COREDUMP),
                    ("_SYSTEMD_UNIT", "systemd-coredump@0-9-0.service"),
                    ("COREDUMP_PID", "77"),
                    ("COREDUMP_UNIT", "a.service"),
                ],
            ),
        ]);
        assert_eq!(ids(&idx, &q("unit:a")), [1, 2]);
        assert_eq!(ids(&idx, &q("pid:77")), [2]);
        assert_eq!(ids(&idx, &q("user:0")), [0, 1]);
        for missing in ["session:2", "run:00000000", "user:1000"] {
            assert!(ids(&idx, &q(missing)).is_empty(), "{missing}");
            assert_eq!(ids(&idx, &q(&format!("-{missing}"))), [0, 1, 2], "-{missing}");
        }
    }

    #[test]
    fn an_entry_without_fields_is_from_nobody() {
        let idx = origins();
        for row in [0, 6] {
            let o = idx.origin(idx.row(row).unwrap());
            assert_eq!(*o, Origin::NONE);
            assert_eq!(
                (o.uid(), o.gid(), o.login_uid(), o.session(), o.run()),
                (None, None, None, None, None)
            );
        }
        let sshd = idx.origin(idx.row(4).unwrap());
        assert_eq!(
            (sshd.login_uid(), sshd.session()),
            (None, None),
            "4294967295 is no session"
        );
        assert_eq!(format!("{:032x}", sshd.run().unwrap()), RUN_A);
        assert_eq!(idx.name(sshd.exe), "/usr/bin/sshd");
    }

    #[test]
    fn a_top_value_counts_what_its_token_would_show() {
        let idx = origins();
        for within in ["", "-pid:51", "prio:warning"] {
            for (field, key, distinct) in [
                (Field::Unit, "unit", 2),
                (Field::App, "app", 6),
                (Field::Exe, "exe", 6),
                (Field::User, "user", 3),
                (Field::Source, "source", 7),
            ] {
                let all = idx.top(field, &q(within), None, 100);
                assert_eq!(all.distinct, all.values.len());
                if within.is_empty() {
                    assert_eq!(all.distinct, distinct, "{field:?}");
                }
                for c in &all.values {
                    let mut query = q(within);
                    let one = q(&format!("{key}:{}", c.value));
                    match field {
                        Field::Unit => query.only.units = one.only.units,
                        Field::App => query.only.apps = one.only.apps,
                        Field::Exe => query.only.exes = one.only.exes,
                        Field::User => query.only.users = one.only.users,
                        _ => query.only.sources = one.only.sources,
                    }
                    let shown = idx.matching(&query, None).entries;
                    assert_eq!(u64::from(c.by_priority.total()), shown, "{key}:{} {within}", c.value);
                }
                let two = idx.top(field, &q(within), None, 2);
                assert_eq!(two.values[..], all.values[..two.values.len()], "the largest come first");
                assert_eq!(two.distinct, all.distinct, "what is not listed is still counted");
            }
        }
        let levels = idx.top(Field::Priority, &q(""), None, 8);
        assert_eq!(
            (levels.values[0].value.as_str(), levels.values[0].by_priority.total()),
            ("info", 4)
        );
        assert_eq!(levels.distinct, 5);
        let some = idx.top(Field::User, &q(""), Some(&[1, 3]), 9);
        assert_eq!(some.distinct, 2, "a search's hits narrow it too");
    }

    #[test]
    fn a_field_pattern_or_text_never_decides_from_the_index() {
        let idx = origins();
        let mut query = q("anything FIELD=x");
        query.only.patterns.push(Pattern::new("x", false).unwrap());
        assert!(query.search().is_some());
        assert_eq!(idx.matching(&query, Some(&[3])).entries, 1, "the hits alone do");
    }
}
