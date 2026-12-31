use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::types::ValueRef;
use schema::connections::{Direction, Proto};

use crate::history::History;
use crate::why::unescape;

/// The daemon keeps single minutes for a day, and hours for as long as the settings say.
pub const MINUTES_S: i64 = 86400;
pub const HOUR: i64 = 3600;
pub const MOST_FLOWS: usize = if cfg!(any(test, feature = "test-support")) { 100 } else { 20_000 };
pub const TOP: usize = 5;
const MOST_BARS: i64 = 180;
const BARS: [i64; 9] = [60, 300, 600, HOUR, 4 * HOUR, 86400, 7 * 86400, 28 * 86400, 91 * 86400];
const OWNERS_LISTED: usize = 8;
pub const NO_UID: u32 = u32::MAX;

/// From and to, in Unix seconds.
pub type Period = (i64, i64);

#[derive(Debug, Clone, PartialEq)]
pub enum Problem {
    NoHistory,
    TooOld,
    Failed(String),
    Stopped,
}

impl From<rusqlite::Error> for Problem {
    fn from(e: rusqlite::Error) -> Self {
        Self::Failed(e.to_string())
    }
}

/// Dropped with the question it belongs to, which ends the reading for it.
#[derive(Debug, Default)]
pub struct Stop(Arc<AtomicBool>);

impl Stop {
    pub fn told(&self) -> Told {
        Told(self.0.clone())
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[derive(Debug, Clone)]
pub struct Told(Arc<AtomicBool>);

impl Told {
    fn check(&self) -> Result<(), Problem> {
        if self.0.load(Ordering::Relaxed) {
            return Err(Problem::Stopped);
        }
        Ok(())
    }
}

/// What a connection is listed under, and whether that is its program.
pub fn program_name(comm: Option<&str>, unit: Option<&str>) -> (String, bool) {
    match (comm, unit) {
        (Some(comm), _) => (comm.to_owned(), true),
        (None, Some(unit)) => {
            let unit = unescape(unit);
            (unit.trim_end_matches(".service").to_owned(), false)
        }
        (None, None) => ("Unknown program".into(), false),
    }
}

/// The same program of the same user, now and in the past.
pub fn app_id(name: &str, uid: u32, process: bool) -> u64 {
    let mut hasher = DefaultHasher::new();
    (name, uid, process).hash(&mut hasher);
    hasher.finish()
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Owner {
    pub app: u64,
    pub uid: Option<u32>,
    pub comm: Option<String>,
    pub exe: Option<String>,
    pub unit: Option<String>,
}

impl Owner {
    pub(crate) fn new(uid: Option<u32>, unit: Option<String>, program: Option<(String, String)>) -> Self {
        let clean = |mut text: String| {
            text.retain(|c| !c.is_control());
            text
        };
        let (exe, comm) = program.map(|(exe, comm)| (clean(exe), clean(comm))).unzip();
        let unit = unit.map(clean);
        let (name, process) = program_name(comm.as_deref(), unit.as_deref());
        Self {
            app: app_id(&name, uid.unwrap_or(NO_UID), process),
            uid,
            comm,
            exe,
            unit,
        }
    }

    fn named(&self) -> bool {
        self.comm.is_some() || self.unit.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    app: u64,
    dir: Direction,
    proto: Proto,
    remote: Option<IpAddr>,
    port: u16,
}

/// All that one program did with one port of one address. Without `remote` it is the sum of those beyond the limit.
#[derive(Debug, Clone, PartialEq)]
pub struct Flow {
    pub app: u64,
    pub dir: Direction,
    pub proto: Proto,
    pub remote: Option<IpAddr>,
    pub port: u16,
    pub count: u64,
    pub failed: u64,
    pub rx: u64,
    pub tx: u64,
    pub retransmits: u64,
    pub rtt_min_us: Option<u64>,
    /// Starts of the first and the last step with something in it.
    pub first: i64,
    pub last: i64,
    /// Rows of `Past::owners`, the latest last.
    pub owners: Vec<i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Sums {
    pub count: u64,
    pub failed: u64,
    pub rx: u64,
    pub tx: u64,
    pub remotes: usize,
}

/// Bytes of the busiest programs over time; what all the others moved comes last in each bar.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Chart {
    pub period: Period,
    pub bar_s: i64,
    pub apps: Vec<(u64, u64)>,
    pub others: u64,
    pub bars: Vec<[u64; TOP + 1]>,
}

#[derive(Debug, Clone, Default)]
pub struct Past {
    pub owners: HashMap<i64, Owner>,
    /// The ones that moved most first.
    pub flows: Vec<Flow>,
    /// How many fit the filter, of which `flows` holds at most `MOST_FLOWS`.
    pub matched: usize,
    pub sums: Sums,
    pub step: i64,
    pub oldest: Option<i64>,
    pub chart: Chart,
    pairs: Pairs,
}

#[derive(Debug, Clone, Default)]
struct Pairs {
    first: HashMap<(u64, IpAddr), i64>,
    /// A short connection has no program, so it may have been any program's.
    nameless: HashMap<IpAddr, (i64, u64)>,
    folded: HashMap<u64, i64>,
}

impl Pairs {
    fn add(&mut self, t: i64, owner: &Owner, dir: Direction, remote: Option<IpAddr>) {
        let Some(remote) = remote else {
            self.folded.entry(owner.app).or_insert(t);
            return;
        };
        if owner.comm.is_none() {
            self.nameless.entry(remote).or_insert((t, owner.app));
        }
        if dir == Direction::Out && owner.named() {
            self.first.entry((owner.app, remote)).or_insert(t);
        }
    }

    fn doubtful(&self, app: u64, remote: IpAddr, first: i64) -> bool {
        self.folded.get(&app).is_some_and(|t| *t <= first)
            || self
                .nameless
                .get(&remote)
                .is_some_and(|(t, other)| *t < first && *other != app)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Before {
    Since(i64),
    Never,
    /// Something without a known program, or one of too many addresses, may have been it.
    Perhaps,
}

/// When each program first opened a connection to each address, as far back as the records go.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Contacts {
    /// Where the records begin.
    pub since: Option<i64>,
    known: HashMap<(u64, IpAddr), (i64, Before)>,
}

impl Contacts {
    /// Records that begin after `from` cannot show what came before it.
    pub fn reach(&self, from: i64) -> bool {
        self.since.is_some_and(|since| since + HOUR <= from)
    }

    pub fn before(&self, app: u64, remote: IpAddr, from: i64) -> Option<Before> {
        let &(first, before) = self.known.get(&(app, remote))?;
        match before {
            Before::Since(_) => Some(before),
            _ if first < from => Some(Before::Since(first)),
            _ => self.reach(from).then_some(before),
        }
    }

    /// How many first contacts fall in each bar.
    pub fn marks(&self, chart: &Chart) -> Vec<u32> {
        let mut marks = vec![0; chart.bars.len()];
        if !self.reach(chart.period.0) {
            return marks;
        }
        for (first, before) in self.known.values() {
            if *before == Before::Never
                && let Some(n) = marks.get_mut(((first - chart.period.0) / chart.bar_s.max(1)) as usize)
            {
                *n += 1;
            }
        }
        marks
    }
}

fn open(path: &Path) -> Result<History, Problem> {
    if !path.exists() {
        return Err(Problem::NoHistory);
    }
    let history = History::open(path).map_err(|e| Problem::Failed(e.to_string()))?;
    let columns: i64 = history.conn().query_row(
        "SELECT (SELECT count(*) FROM pragma_table_info('conn_1m') WHERE name = 'remote')
              + (SELECT count(*) FROM pragma_table_info('conn_hourly') WHERE name = 'remote')",
        [],
        |r| r.get(0),
    )?;
    if columns != 2 {
        return Err(Problem::TooOld);
    }
    Ok(history)
}

/// Where the records begin; the hour given may have begun before them.
pub fn oldest(path: &Path) -> Result<Option<i64>, Problem> {
    begin(&open(path)?)
}

fn begin(history: &History) -> Result<Option<i64>, Problem> {
    let first = "SELECT min(t) FROM conn_hourly";
    Ok(history.conn().query_row(first, [], |r| r.get(0))?)
}

/// The width of a bar, and the period in whole bars; `offset` is the zone's, so that a day begins at midnight.
pub fn bars((from, to): Period, offset: i64) -> (i64, Period) {
    let least = if to - from <= MINUTES_S { 60 } else { HOUR };
    let bar = BARS
        .into_iter()
        .filter(|b| *b >= least)
        .find(|b| (to - from) / b <= MOST_BARS)
        .unwrap_or(BARS[BARS.len() - 1]);
    let up = |t: i64| (t + offset + bar - 1).div_euclid(bar) * bar - offset;
    // minutes older than a day are gone, so the first bar begins after `from` and not before it
    let from = if least == 60 { up(from) } else { up(from) - bar };
    (bar, (from, up(to).max(from + bar)))
}

fn owners(history: &History) -> Result<HashMap<i64, Owner>, Problem> {
    let mut stmt = history.conn().prepare(
        "SELECT o.id, o.uid, u.name, p.exe, p.comm FROM conn_owners o
         LEFT JOIN units u ON u.id = o.unit_id LEFT JOIN programs p ON p.id = o.program_id",
    )?;
    let rows = stmt.query_map([], |r| {
        let uid = u32::try_from(r.get::<_, i64>(1)?).ok();
        let program = r.get::<_, Option<String>>(3)?.zip(r.get::<_, Option<String>>(4)?);
        Ok((r.get(0)?, Owner::new(uid, r.get(2)?, program)))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn address(value: ValueRef) -> Option<IpAddr> {
    let bytes = value.as_blob().ok()?;
    if let Ok(v4) = <[u8; 4]>::try_from(bytes) {
        return Some(v4.into());
    }
    let v6 = <[u8; 16]>::try_from(bytes).ok()?;
    Some(IpAddr::from(v6).to_canonical())
}

fn direction(value: ValueRef) -> Direction {
    match value.as_bytes() {
        Ok(b"out") => Direction::Out,
        Ok(b"in") => Direction::In,
        _ => Direction::Unknown,
    }
}

/// What happened in `window`, a part of `range`, and the traffic over all of `range`, which `bars` has aligned.
pub fn read(
    path: &Path,
    range: Period,
    bar_s: i64,
    window: Period,
    keep: impl Fn(&Flow, &HashMap<i64, Owner>) -> bool,
    told: &Told,
) -> Result<Past, Problem> {
    let history = open(path)?;
    let owners = owners(&history)?;
    let oldest = begin(&history)?;
    let (table, step) = if range.1 - range.0 <= MINUTES_S {
        ("conn_1m", 60)
    } else {
        ("conn_hourly", HOUR)
    };
    let nobody = Owner::new(None, None, None);
    let mut found: HashMap<Key, Flow> = HashMap::new();
    let mut moved: HashMap<(u64, usize), u64> = HashMap::new();
    let mut pairs = Pairs::default();
    let mut stmt = history.conn().prepare(&format!(
        "SELECT t, owner_id, dir, proto, remote, port, count, failed, rx, tx, retransmits, rtt_min_us
         FROM {table} WHERE t >= ?1 AND t < ?2 ORDER BY t"
    ))?;
    let hours = |t: i64| if step == HOUR { t.div_euclid(HOUR) * HOUR } else { t };
    let mut rows = stmt.query([hours(range.0), range.1])?;
    while let Some(r) = rows.next()? {
        told.check()?;
        let (t, id): (i64, i64) = (r.get(0)?, r.get(1)?);
        let owner = owners.get(&id).unwrap_or(&nobody);
        let (dir, remote) = (direction(r.get_ref(2)?), address(r.get_ref(4)?));
        let number = |i| r.get::<_, i64>(i).map(|n| n.max(0) as u64);
        let (rx, tx) = (number(8)?, number(9)?);
        pairs.add(t, owner, dir, remote);
        if rx + tx > 0 {
            let bar = ((t - range.0).max(0) / bar_s) as usize;
            *moved.entry((owner.app, bar)).or_default() += rx + tx;
        }
        if t < hours(window.0) || t >= window.1 {
            continue;
        }
        let proto = match r.get_ref(3)?.as_bytes() {
            Ok(b"udp") => Proto::Udp,
            _ => Proto::Tcp,
        };
        let key = Key {
            app: owner.app,
            dir,
            proto,
            remote,
            port: r.get(5)?,
        };
        let flow = found.entry(key).or_insert_with(|| Flow {
            app: key.app,
            dir,
            proto,
            remote,
            port: key.port,
            count: 0,
            failed: 0,
            rx: 0,
            tx: 0,
            retransmits: 0,
            rtt_min_us: None,
            first: t,
            last: t,
            owners: Vec::new(),
        });
        flow.count += number(6)?;
        flow.failed += number(7)?;
        flow.rx += rx;
        flow.tx += tx;
        flow.retransmits += number(10)?;
        let rtt = r.get::<_, Option<i64>>(11)?.map(|n| n.max(0) as u64);
        flow.rtt_min_us = flow.rtt_min_us.into_iter().chain(rtt).min();
        flow.last = t;
        if flow.owners.last() != Some(&id) {
            flow.owners.retain(|o| *o != id);
            if flow.owners.len() == OWNERS_LISTED {
                flow.owners.remove(0);
            }
            flow.owners.push(id);
        }
    }
    let sums = Sums {
        count: found.values().map(|f| f.count).sum(),
        failed: found.values().map(|f| f.failed).sum(),
        rx: found.values().map(|f| f.rx).sum(),
        tx: found.values().map(|f| f.tx).sum(),
        remotes: found.keys().filter_map(|k| k.remote).collect::<HashSet<_>>().len(),
    };
    let mut flows: Vec<Flow> = found.into_values().filter(|f| keep(f, &owners)).collect();
    told.check()?;
    let matched = flows.len();
    flows.sort_unstable_by_key(|f| std::cmp::Reverse((f.rx + f.tx, f.count, f.last, f.remote, f.port)));
    flows.truncate(MOST_FLOWS);
    flows.shrink_to_fit();
    Ok(Past {
        flows,
        matched,
        sums,
        step,
        oldest,
        chart: chart(range, bar_s, moved),
        pairs,
        owners,
    })
}

fn chart(period: Period, bar_s: i64, moved: HashMap<(u64, usize), u64>) -> Chart {
    let mut totals: HashMap<u64, u64> = HashMap::new();
    for ((app, _), n) in &moved {
        *totals.entry(*app).or_default() += n;
    }
    let mut apps: Vec<(u64, u64)> = totals.into_iter().collect();
    apps.sort_unstable_by_key(|(app, n)| (std::cmp::Reverse(*n), *app));
    let others = apps.iter().skip(TOP).map(|(_, n)| n).sum();
    apps.truncate(TOP);
    let mut bars = vec![[0; TOP + 1]; ((period.1 - period.0) / bar_s).max(1) as usize];
    let last = bars.len() - 1;
    for ((app, bar), n) in moved {
        let place = apps.iter().position(|(a, _)| *a == app).unwrap_or(TOP);
        bars[bar.min(last)][place] += n;
    }
    Chart {
        period,
        bar_s,
        apps,
        others,
        bars,
    }
}

/// Which contacts of `past` came for the first time, from all that was recorded before its range.
pub fn contacts(path: &Path, past: &Past, told: &Told) -> Result<Contacts, Problem> {
    let from = past.chart.period.0;
    let history = open(path)?;
    let nobody = Owner::new(None, None, None);
    let mut earlier = Pairs::default();
    let mut left: HashSet<(u64, IpAddr)> = past.pairs.first.keys().copied().collect();
    let addresses: HashSet<IpAddr> = left.iter().map(|(_, a)| *a).collect();
    let hour = from.div_euclid(HOUR) * HOUR;
    for (table, from, to) in [("conn_hourly", i64::MIN, hour), ("conn_1m", hour, from)] {
        let sql = format!("SELECT t, owner_id, dir, remote FROM {table} WHERE t >= ?1 AND t < ?2 ORDER BY t");
        let mut stmt = history.conn().prepare(&sql)?;
        let mut rows = stmt.query([from, to])?;
        while let Some(r) = rows.next()? {
            told.check()?;
            if left.is_empty() {
                break;
            }
            let owner = past.owners.get(&r.get(1)?).unwrap_or(&nobody);
            let (t, dir, remote) = (r.get(0)?, direction(r.get_ref(2)?), address(r.get_ref(3)?));
            let wanted =
                remote.is_none_or(|a| left.remove(&(owner.app, a)) || (owner.comm.is_none() && addresses.contains(&a)));
            if wanted {
                // whoever opened it, the two have met
                let met = if owner.named() { Direction::Out } else { dir };
                earlier.add(t, owner, met, remote);
            }
        }
    }
    let known = past.pairs.first.iter().map(|(&(app, remote), &first)| {
        let before = match earlier.first.get(&(app, remote)) {
            Some(t) => Before::Since(*t),
            None if earlier.doubtful(app, remote, first) || past.pairs.doubtful(app, remote, first) => Before::Perhaps,
            None => Before::Never,
        };
        ((app, remote), (first, before))
    });
    Ok(Contacts {
        since: past.oldest,
        known: known.collect(),
    })
}

#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(not(test), allow(dead_code, unused_imports))]
pub mod tests {
    use rusqlite::{Connection, params};

    use super::*;

    const DAY: i64 = 86400;
    /// 2026-12-30 12:00 UTC.
    const NOW: i64 = 1_798_632_000;

    pub(crate) struct Recorded {
        dir: tempfile::TempDir,
        conn: Connection,
    }

    impl Recorded {
        pub(crate) fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let conn = Connection::open(dir.path().join("history.db")).unwrap();
            conn.execute_batch(schema::db::SCHEMA).unwrap();
            conn.execute_batch(
                "INSERT INTO programs (id, exe, comm) VALUES (1, '/usr/bin/fox', 'fox'), (2, '/usr/bin/sync', 'sync');
                 INSERT INTO units (id, name) VALUES (1, 'app-fox-1.scope'), (2, 'app-fox-2.scope'), (3, 'dns.service');
                 INSERT INTO conn_owners (id, uid, unit_id, program_id)
                 VALUES (1, 1000, 1, 1), (2, 1000, 2, 1), (3, 1000, 0, 2), (4, 970, 3, 0), (5, -1, 0, 0);",
            )
            .unwrap();
            Self { dir, conn }
        }

        pub(crate) fn path(&self) -> std::path::PathBuf {
            self.dir.path().join("history.db")
        }

        /// As the daemon does it: each minute is in its hour too.
        pub(crate) fn add(&self, t: i64, owner: i64, dir: &str, remote: &str, bytes: i64) -> &Self {
            let remote = match remote.parse::<IpAddr>() {
                Ok(IpAddr::V4(a)) => a.octets().to_vec(),
                Ok(IpAddr::V6(a)) => a.octets().to_vec(),
                Err(_) => Vec::new(),
            };
            for (table, t) in [("conn_1m", t - t % 60), ("conn_hourly", t - t % HOUR)] {
                let sql = format!(
                    "INSERT INTO {table} VALUES (?1, ?2, ?3, 'tcp', ?4, 443, 1, 0, ?5, 0, 0, 900)
                     ON CONFLICT DO UPDATE SET count = count + 1, rx = rx + excluded.rx"
                );
                self.conn.execute(&sql, params![t, owner, dir, remote, bytes]).unwrap();
            }
            self
        }

        fn prune_minutes(&self) {
            self.conn
                .execute("DELETE FROM conn_1m WHERE t < ?1", [NOW - DAY])
                .unwrap();
        }

        fn read(&self, last: i64) -> Past {
            let (bar, range) = bars((NOW - last, NOW), 0);
            read(
                &self.path(),
                range,
                bar,
                range,
                |_, _| true,
                &Stop::default().told_for_test(),
            )
            .unwrap()
        }

        fn contacts(&self, past: &Past) -> Contacts {
            contacts(&self.path(), past, &Stop::default().told_for_test()).unwrap()
        }
    }

    impl Stop {
        fn told_for_test(self) -> Told {
            let told = self.told();
            std::mem::forget(self);
            told
        }
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn fox() -> u64 {
        app_id("fox", 1000, true)
    }

    #[test]
    fn one_program_started_twice_is_one_line_with_both_its_units() {
        let db = Recorded::new();
        db.add(NOW - 7200, 1, "out", "192.0.2.1", 100)
            .add(NOW - 60, 2, "out", "192.0.2.1", 50)
            .add(NOW - 60, 3, "out", "192.0.2.1", 7);
        let past = db.read(DAY);
        assert_eq!(past.flows.len(), 2, "{:?}", past.flows);
        let flow = &past.flows[0];
        assert_eq!((flow.app, flow.count, flow.rx), (fox(), 2, 150));
        assert_eq!((flow.first, flow.last), (NOW - 7200, NOW - 60));
        assert_eq!(flow.owners, [1, 2]);
        assert_eq!((past.sums.count, past.sums.remotes), (3, 1));
    }

    #[test]
    fn a_day_is_read_by_the_minute_and_a_week_by_the_hour() {
        let db = Recorded::new();
        db.add(NOW - 3 * DAY, 1, "out", "192.0.2.1", 100)
            .add(NOW - DAY + 660, 1, "out", "192.0.2.2", 20)
            .add(NOW - 60, 1, "out", "2001:db8::1", 3);
        db.prune_minutes();
        let (day, week) = (db.read(DAY), db.read(7 * DAY));
        assert_eq!((day.step, day.sums.rx, day.sums.remotes), (60, 23, 2));
        assert_eq!((week.step, week.sums.rx, week.sums.remotes), (HOUR, 123, 3));
        assert_eq!(day.chart.bars.iter().flatten().sum::<u64>(), 23);
        assert_eq!(week.chart.bars.iter().flatten().sum::<u64>(), 123);
        assert_eq!(day.chart.bar_s, 600);
        assert_eq!(week.chart.bar_s, HOUR);
    }

    #[test]
    fn a_narrower_window_changes_the_list_and_not_the_chart_it_was_drawn_on() {
        let db = Recorded::new();
        db.add(NOW - 7200, 1, "out", "192.0.2.1", 100)
            .add(NOW - 60, 1, "out", "192.0.2.2", 50);
        let (bar, range) = bars((NOW - DAY, NOW), 0);
        let stop = Stop::default();
        let window = (NOW - 600, NOW);
        let past = read(&db.path(), range, bar, window, |_, _| true, &stop.told()).unwrap();
        assert_eq!((past.flows.len(), past.sums.rx), (1, 50));
        assert_eq!(past.chart, db.read(DAY).chart);
    }

    #[test]
    fn the_five_busiest_have_a_colour_and_the_rest_are_together() {
        let db = Recorded::new();
        for i in 10..18 {
            let sql = "INSERT INTO programs (id, exe, comm) VALUES (?1, ?1, 'p' || ?1)";
            db.conn.execute(sql, [i]).unwrap();
            let sql = "INSERT INTO conn_owners (id, uid, unit_id, program_id) VALUES (?1, 1000, 0, ?1)";
            db.conn.execute(sql, [i]).unwrap();
            db.add(NOW - 60, i, "out", "192.0.2.1", i * 10);
        }
        let chart = db.read(HOUR).chart;
        let totals: Vec<u64> = chart.apps.iter().map(|a| a.1).collect();
        assert_eq!(totals, [170, 160, 150, 140, 130]);
        assert_eq!(chart.others, 120 + 110 + 100);
        assert_eq!(chart.bars.last(), Some(&[170, 160, 150, 140, 130, 330]));
    }

    #[test]
    fn a_first_contact_is_claimed_only_when_the_records_could_show_an_earlier_one() {
        let db = Recorded::new();
        db.add(NOW - 60, 1, "out", "192.0.2.1", 1);
        let past = db.read(HOUR);
        let known = db.contacts(&past);
        let from = past.chart.period.0;
        assert_eq!(
            known.before(fox(), ip("192.0.2.1"), from),
            None,
            "the records begin with it"
        );
        assert_eq!(known.marks(&past.chart).iter().sum::<u32>(), 0);

        db.add(NOW - 5 * DAY, 3, "out", "192.0.2.1", 1)
            .add(NOW - 60, 1, "out", "192.0.2.9", 1)
            .add(NOW - 3 * DAY, 2, "out", "192.0.2.9", 1);
        let past = db.read(HOUR);
        let known = db.contacts(&past);
        let from = past.chart.period.0;
        assert_eq!(known.since, Some(NOW - 5 * DAY));
        assert_eq!(
            known.before(fox(), ip("192.0.2.1"), from),
            Some(Before::Never),
            "another program knowing it says nothing of this one"
        );
        assert_eq!(
            known.before(fox(), ip("192.0.2.9"), from),
            Some(Before::Since(NOW - 3 * DAY)),
            "the same program under its earlier unit"
        );
        assert_eq!(known.marks(&past.chart).iter().sum::<u32>(), 1);
    }

    #[test]
    fn a_contact_from_earlier_in_the_range_is_not_new_in_a_window_after_it() {
        let db = Recorded::new();
        db.add(NOW - 5 * DAY, 3, "out", "192.0.2.7", 1)
            .add(NOW - 3000, 1, "out", "192.0.2.1", 1)
            .add(NOW - 60, 1, "out", "192.0.2.1", 1);
        let known = db.contacts(&db.read(HOUR));
        let since = Some(Before::Since(NOW - 3000));
        assert_eq!(known.before(fox(), ip("192.0.2.1"), NOW - 600), since);
        assert_eq!(known.before(fox(), ip("192.0.2.1"), NOW - 3600), Some(Before::Never));
    }

    #[test]
    fn a_window_of_all_there_is_can_tell_what_is_new_in_it() {
        let db = Recorded::new();
        db.add(NOW - 5 * DAY, 1, "out", "192.0.2.7", 1)
            .add(NOW - 60, 1, "out", "192.0.2.7", 1)
            .add(NOW - 60, 1, "out", "192.0.2.1", 1);
        let past = db.read(5 * DAY + HOUR);
        let (known, whole) = (db.contacts(&past), past.chart.period.0);
        assert_eq!(known.before(fox(), ip("192.0.2.1"), whole), None);
        assert_eq!(known.before(fox(), ip("192.0.2.1"), NOW - DAY), Some(Before::Never));
        let since = Some(Before::Since(NOW - 5 * DAY));
        assert_eq!(known.before(fox(), ip("192.0.2.7"), NOW - DAY), since);
    }

    #[test]
    fn a_connection_without_a_program_or_an_address_leaves_the_claim_open() {
        let perhaps = |earlier: (i64, &str)| {
            let db = Recorded::new();
            db.add(NOW - 5 * DAY, 3, "out", "192.0.2.7", 1)
                .add(NOW - 2 * DAY, earlier.0, "out", earlier.1, 1)
                .add(NOW - 60, 1, "out", "192.0.2.1", 1);
            let known = db.contacts(&db.read(HOUR));
            known.before(fox(), ip("192.0.2.1"), NOW - HOUR) == Some(Before::Perhaps)
        };
        assert!(perhaps((5, "192.0.2.1")), "a short one, whose program was not seen");
        assert!(perhaps((2, "")), "one of the addresses beyond the limit");
        assert!(!perhaps((5, "192.0.2.2")), "a short one to somewhere else");
        assert!(!perhaps((3, "")), "too many addresses of another program");
    }

    #[test]
    fn a_stranger_who_came_to_us_is_not_a_first_contact_of_the_program() {
        let db = Recorded::new();
        db.add(NOW - 5 * DAY, 3, "out", "192.0.2.7", 1)
            .add(NOW - 60, 1, "in", "192.0.2.1", 1);
        let known = db.contacts(&db.read(HOUR));
        assert_eq!(known.before(fox(), ip("192.0.2.1"), 0), None);
    }

    #[test]
    fn a_missing_file_an_older_layout_and_a_question_taken_back_are_told_apart() {
        let stop = Stop::default();
        let told = stop.told();
        let ask = |path: &Path| read(path, (0, HOUR), 60, (0, HOUR), |_, _| true, &told).unwrap_err();
        let db = Recorded::new();
        assert_eq!(ask(&db.dir.path().join("none.db")), Problem::NoHistory);
        let old = db.dir.path().join("old.db");
        Connection::open(&old)
            .unwrap()
            .execute_batch("CREATE TABLE points (t INTEGER)")
            .unwrap();
        assert_eq!(ask(&old), Problem::TooOld);
        db.add(60, 1, "out", "192.0.2.1", 1);
        drop(stop);
        assert_eq!(ask(&db.path()), Problem::Stopped);
    }

    #[test]
    fn bars_of_a_day_begin_at_local_midnight_and_none_reaches_before_the_kept_minutes() {
        let (bar, (from, to)) = bars((NOW - DAY + 61, NOW + 61), 0);
        assert_eq!(bar, 600);
        assert!(from >= NOW - DAY + 61 && to > NOW + 61 - 600);
        let zone = 5 * HOUR + 1800;
        let (bar, (from, _)) = bars((NOW - 100 * DAY, NOW), zone);
        assert_eq!((bar, (from + zone) % DAY), (DAY, 0));
    }

    #[test]
    #[ignore = "measures a made-up history: HISTORY=<file> cargo test -- --ignored history_cost --nocapture"]
    fn history_cost() {
        let path = std::path::PathBuf::from(std::env::var("HISTORY").unwrap());
        let now = std::env::var("AT").unwrap().parse::<i64>().unwrap();
        let stop = Stop::default();
        for (name, last) in [("24 h", DAY), ("7 d", 7 * DAY), ("a year", 366 * DAY)] {
            let (bar, range) = bars((now - last, now), 0);
            let began = std::time::Instant::now();
            let past = read(&path, range, bar, range, |_, _| true, &stop.told()).unwrap();
            let first = began.elapsed();
            let began = std::time::Instant::now();
            let known = contacts(&path, &past, &stop.told()).unwrap();
            println!(
                "{name}: {} connections, {} lines of {}, {first:?}; {} contacts, {:?}",
                past.sums.count,
                past.flows.len(),
                past.matched,
                known.known.len(),
                began.elapsed()
            );
        }
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        println!("{}", status.lines().find(|l| l.starts_with("VmHWM")).unwrap());
    }
}
