use std::cmp::Ordering;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::rc::Rc;
use std::sync::Arc;

use gpui::SharedString;
use schema::connections::{Connection, Direction, Endpoint, Proto};
use schema::listeners::{Holder, Listener, Protocol};

use super::table::{Col, PortCol};
use crate::charts::format::duration;
use crate::data::asn::Owners;
use crate::data::conn_history::{Before, Flow, NO_UID, Owner, app_id, program_name};
use crate::data::connections::{Network, Reading, network, service};
use crate::data::history::Bucket;
use crate::data::why::unescape;
use crate::ui::widgets::table::Age;

pub const TRAIL_S: f64 = 300.;

/// A UDP socket can be connected to another peer, so its cookie alone does not name a connection.
pub type Id = (u64, Endpoint);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    App(u64),
    Remote(u64, IpAddr),
    Connection(Id),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Named {
    Process,
    Unit,
    Nobody,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    Open,
    Connecting,
    Closing,
}

impl Phase {
    pub const ALL: [Phase; 3] = [Self::Open, Self::Connecting, Self::Closing];

    fn of(state: &str) -> Self {
        match state {
            "established" => Self::Open,
            "syn-sent" => Self::Connecting,
            _ => Self::Closing,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Connecting => "Connecting",
            Self::Closing => "Closing",
        }
    }
}

pub fn direction_label(d: Direction) -> &'static str {
    match d {
        Direction::Out => "Outgoing",
        Direction::In => "Incoming",
        Direction::Unknown => "Unclear",
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Past {
    pub count: u64,
    pub failed: u64,
    pub first: i64,
    pub last: i64,
    pub rtt_min_us: Option<u64>,
    pub units: Vec<String>,
    pub exe: Option<String>,
    pub before: Option<Before>,
    /// The sum of the addresses beyond what the daemon keeps apart.
    pub folded: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub c: Connection,
    pub past: Option<Past>,
    pub owner: Option<SharedString>,
    pub app: u64,
    pub name: SharedString,
    pub named: Named,
    pub phase: Phase,
    pub down: Option<f64>,
    pub up: Option<f64>,
    pub age: Age,
    pub seen: u64,
    pub before: bool,
}

impl Row {
    fn new(mut c: Connection, began: u64) -> Self {
        c.local.addr = c.local.addr.to_canonical();
        c.remote.addr = c.remote.addr.to_canonical();
        let (name, process) = program_name(c.comm.as_deref(), c.unit.as_deref());
        let named = match (process, &c.unit) {
            (true, _) => Named::Process,
            (false, Some(_)) => Named::Unit,
            (false, None) => Named::Nobody,
        };
        Self {
            app: app_id(&name, c.uid, process),
            past: None,
            owner: None,
            name: name.into(),
            named,
            phase: Phase::of(&c.state),
            down: None,
            up: None,
            age: Age::Steady,
            seen: c.since,
            before: c.since <= began,
            c,
        }
    }

    /// `owners` are those of the flow, the latest last, with the name of its user.
    pub fn past(f: &Flow, owners: &[&Owner], user: Option<String>) -> Self {
        let end = Endpoint {
            addr: f.remote.unwrap_or(Ipv4Addr::UNSPECIFIED.into()),
            port: f.port,
        };
        let latest = owners.last();
        let uid = latest.and_then(|o| o.uid);
        // the kernel counts no bytes for UDP, which the records hold as a zero
        let counted = |n| (f.proto == Proto::Tcp).then_some(n);
        let c = Connection {
            proto: f.proto,
            state: String::new(),
            direction: f.dir,
            local: end,
            remote: end,
            uid: uid.unwrap_or(NO_UID),
            user: user.or_else(|| uid.is_none().then(|| "Not known".to_owned())),
            unit: latest.and_then(|o| o.unit.clone()),
            pid: None,
            start_ticks: None,
            comm: latest.and_then(|o| o.comm.clone()),
            cookie: hashed(&(f.app, f.dir, f.proto, f.port)),
            rx_bytes: counted(f.rx),
            tx_bytes: counted(f.tx),
            rtt_us: None,
            retransmits: counted(f.retransmits),
            since: f.first as u64,
        };
        let units: BTreeSet<&String> = owners.iter().filter_map(|o| o.unit.as_ref()).collect();
        Self {
            past: Some(Past {
                count: f.count,
                failed: f.failed,
                first: f.first,
                last: f.last,
                rtt_min_us: f.rtt_min_us,
                units: units.into_iter().cloned().collect(),
                exe: latest.and_then(|o| o.exe.clone()),
                before: None,
                folded: f.remote.is_none(),
            }),
            ..Self::new(c, 0)
        }
    }

    pub fn is_new(&self) -> bool {
        self.past.as_ref().and_then(|p| p.before) == Some(Before::Never)
    }

    pub fn failed(&self) -> bool {
        self.past.as_ref().is_some_and(|p| p.failed > 0)
    }

    fn own(&mut self, owners: Option<&Owners>) {
        let address = self.c.remote.addr;
        self.owner = owners
            .filter(|_| network(address) == Network::Internet)
            .and_then(|o| o.owner(address))
            .map(|o| SharedString::from(o.name.to_owned()));
    }

    pub fn id(&self) -> Id {
        (self.c.cookie, self.c.remote)
    }

    pub fn within(&self) -> bool {
        if self.past.is_some() {
            return false;
        }
        self.c.remote.addr.is_loopback() || self.c.remote.addr == self.c.local.addr
    }

    pub fn user(&self) -> String {
        self.c.user.clone().unwrap_or_else(|| self.c.uid.to_string())
    }

    /// The port that says what the connection is for: ours when the other side came to us.
    pub fn service(&self) -> Option<&'static str> {
        let end = if self.c.direction == Direction::In {
            self.c.local
        } else {
            self.c.remote
        };
        service(self.c.proto, end.port)
    }

    pub fn total(&self) -> Option<u64> {
        Some(self.c.rx_bytes? + self.c.tx_bytes?)
    }

    fn follow(&mut self, before: &Row, seconds: f64) {
        let rate = |now: Option<u64>, then: Option<u64>| {
            let bytes = now?.checked_sub(then?)?;
            (seconds > 0.).then(|| bytes as f64 / seconds)
        };
        self.down = rate(self.c.rx_bytes, before.c.rx_bytes);
        self.up = rate(self.c.tx_bytes, before.c.tx_bytes);
        (self.seen, self.before) = (before.seen, before.before);
        // the kernel lets go of the process and the user while a closed connection winds down
        if self.c.pid.is_none() && (before.c.pid.is_some() || self.c.user.is_none()) {
            (self.app, self.name, self.named) = (before.app, before.name.clone(), before.named);
            let (now, then) = (&mut self.c, &before.c);
            (now.pid, now.start_ticks, now.uid) = (then.pid, then.start_ticks, then.uid);
            now.comm.clone_from(&then.comm);
            now.user.clone_from(&then.user);
            now.unit = now.unit.take().or_else(|| then.unit.clone());
        }
    }
}

fn hashed(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

pub fn endpoint(e: Endpoint) -> String {
    SocketAddr::new(e.addr, e.port).to_string()
}

pub fn age(now: f64, seen: u64) -> String {
    match (now as u64).saturating_sub(seen) {
        s if s < 60 => format!("{s}s"),
        s => duration(s),
    }
}

/// "over" where it was already open at the first reading, which cannot say for how long.
pub fn open_for(seen: u64, before: bool, now: f64) -> String {
    let age = age(now, seen);
    if before { format!("over {age}") } else { age }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Any,
    App,
    User,
    Unit,
    Port,
    Address,
    Owner,
    State,
    Direction,
    Protocol,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Query(Vec<(Field, String)>);

impl Query {
    pub fn parse(text: &str) -> Self {
        let mut words: Vec<String> = vec![String::new()];
        let mut quoted = false;
        for c in text.chars() {
            match c {
                '"' => quoted = !quoted,
                c if c.is_whitespace() && !quoted => words.push(String::new()),
                c => words.last_mut().expect("never empty").extend(c.to_lowercase()),
            }
        }
        let term = |word: String| {
            let field = |name: &str| match name {
                "app" => Some(Field::App),
                "user" => Some(Field::User),
                "unit" => Some(Field::Unit),
                "port" => Some(Field::Port),
                "address" => Some(Field::Address),
                "owner" => Some(Field::Owner),
                "state" => Some(Field::State),
                "direction" => Some(Field::Direction),
                "protocol" => Some(Field::Protocol),
                _ => None,
            };
            // an IPv6 address holds colons too
            match word.split_once(':').and_then(|(k, v)| Some((field(k)?, v.to_owned()))) {
                Some(term) => term,
                None => (Field::Any, word),
            }
        };
        let terms = words.into_iter().map(term);
        Self(terms.filter(|(_, text)| !text.is_empty()).collect())
    }

    fn matches(&self, has: impl Fn(Field, &str) -> bool) -> bool {
        const LOOSE: [Field; 6] = [
            Field::App,
            Field::User,
            Field::Unit,
            Field::Port,
            Field::Address,
            Field::Owner,
        ];
        self.0.iter().all(|(field, text)| match field {
            Field::Any => LOOSE.into_iter().any(|f| has(f, text)),
            field => has(*field, text),
        })
    }
}

fn holds(text: &str, part: &str) -> bool {
    text.to_lowercase().contains(part)
}

/// A whole address is that one only: 10.0.0.1 is not 10.0.0.12.
fn is_address(address: IpAddr, text: &str) -> bool {
    match text.parse::<IpAddr>() {
        Ok(whole) => address == whole.to_canonical(),
        Err(_) => address.to_string().contains(text),
    }
}

fn is_port(proto: Proto, port: u16, text: &str) -> bool {
    text.parse() == Ok(port) || service(proto, port) == Some(text)
}

impl Row {
    fn has(&self, field: Field, text: &str) -> bool {
        let c = &self.c;
        match field {
            Field::App => holds(&self.name, text),
            Field::User => holds(&self.user(), text),
            Field::Unit => {
                let earlier = self.past.iter().flat_map(|p| &p.units);
                earlier.chain(&c.unit).any(|u| holds(&unescape(u), text))
            }
            Field::Port => [c.local, c.remote].iter().any(|e| is_port(c.proto, e.port, text)),
            Field::Address => self.past.as_ref().is_none_or(|p| !p.folded) && is_address(c.remote.addr, text),
            Field::Owner => self.owner.as_ref().is_some_and(|o| holds(o, text)),
            Field::State => holds(self.phase.label(), text) || holds(&c.state, text),
            Field::Direction => holds(direction_label(c.direction), text),
            Field::Protocol => c.proto.name() == text,
            Field::Any => false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Controls {
    pub direction: Option<Direction>,
    pub phase: Option<Phase>,
    pub user: Option<u32>,
    /// Connections between two programs of this machine are most of the list and none of the network.
    pub within: bool,
    pub failed: bool,
    pub new: bool,
}

impl Controls {
    fn show(&self, r: &Row) -> bool {
        (self.within || !r.within())
            && self.direction.is_none_or(|d| d == r.c.direction)
            && (r.past.is_some() || self.phase.is_none_or(|p| p == r.phase))
            && self.user.is_none_or(|u| u == r.c.uid)
            && (r.past.is_none() || ((!self.failed || r.failed()) && (!self.new || r.is_new())))
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sum {
    pub down: Option<f64>,
    pub up: Option<f64>,
    pub received: Option<u64>,
    pub sent: Option<u64>,
    pub retransmits: Option<u64>,
    /// How many have no byte count, so the sums above are without them.
    pub uncounted: usize,
    pub remotes: usize,
    pub count: u64,
    pub failed: u64,
    /// Addresses the program had not reached before.
    pub new: usize,
    pub first: Option<i64>,
    pub last: Option<i64>,
}

impl Sum {
    pub fn of<'a>(rows: impl Iterator<Item = &'a Row>) -> Self {
        fn add<T: std::ops::Add<Output = T>>(sum: &mut Option<T>, value: Option<T>) {
            *sum = match (sum.take(), value) {
                (Some(a), Some(b)) => Some(a + b),
                (a, b) => a.or(b),
            };
        }
        let mut sum = Self::default();
        let (mut remotes, mut new) = (HashSet::new(), HashSet::new());
        for r in rows {
            remotes.insert(r.c.remote.addr);
            if let Some(p) = &r.past {
                sum.count += p.count;
                sum.failed += p.failed;
                sum.first = sum.first.into_iter().chain([p.first]).min();
                sum.last = sum.last.max(Some(p.last));
                if r.is_new() {
                    new.insert((r.app, r.c.remote.addr));
                }
            }
            sum.uncounted += usize::from(r.total().is_none());
            add(&mut sum.down, r.down);
            add(&mut sum.up, r.up);
            add(&mut sum.received, r.c.rx_bytes);
            add(&mut sum.sent, r.c.tx_bytes);
            add(&mut sum.retransmits, r.c.retransmits);
        }
        (sum.remotes, sum.new) = (remotes.len(), new.len());
        sum
    }

    pub fn total(&self) -> Option<u64> {
        Some(self.received? + self.sent?)
    }
}

#[derive(Debug, Clone)]
pub struct Line {
    pub key: Key,
    pub depth: u16,
    pub rows: Vec<usize>,
    pub open: Option<bool>,
    pub sum: Sum,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Counts {
    pub all: usize,
    pub directions: HashMap<Direction, usize>,
    pub phases: HashMap<Phase, usize>,
    pub users: Vec<(u32, String, usize)>,
    pub within: usize,
    pub unnamed: usize,
    pub failed: usize,
    pub new: usize,
    pub sum: Sum,
}

struct Moved {
    id: Id,
    app: u64,
    down: f64,
    up: f64,
}

pub struct Model {
    pub rows: Vec<Row>,
    pub lines: Vec<Line>,
    pub counts: Counts,
    pub now: f64,
    pub total: u64,
    pub grouped: bool,
    pub sort: (Col, bool),
    pub controls: Controls,
    pub query: Query,
    /// Groups opened or closed by hand, against how their kind starts.
    pub toggled: HashSet<Key>,
    pub selected: Option<Key>,
    owners: Option<Arc<Owners>>,
    trail: VecDeque<(f64, Vec<Moved>)>,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            lines: Vec::new(),
            counts: Counts::default(),
            now: 0.,
            total: 0,
            grouped: true,
            sort: (Col::Total, true),
            controls: Controls::default(),
            query: Query::default(),
            toggled: HashSet::new(),
            selected: None,
            owners: None,
            trail: VecDeque::new(),
        }
    }
}

impl Model {
    pub fn read(&mut self, reading: &Reading) {
        let table = &reading.table;
        let first = self.now == 0.;
        let seconds = table.t - self.now;
        let mut before: HashMap<Id, Row> = self.rows.drain(..).map(|r| (r.id(), r)).collect();
        for c in &table.connections {
            let mut row = Row::new(c.clone(), reading.began);
            row.own(self.owners.as_deref());
            match before.remove(&row.id()) {
                Some(then) => row.follow(&then, seconds),
                None if !first => row.age = Age::New,
                None => {}
            }
            self.rows.push(row);
        }
        let mut gone: Vec<Row> = before
            .into_values()
            .filter(|r| r.age != Age::Gone)
            .map(|r| Row {
                age: Age::Gone,
                down: None,
                up: None,
                ..r
            })
            .collect();
        gone.sort_by_key(|r| r.c.cookie);
        self.rows.extend(gone);
        (self.now, self.total) = (table.t, table.total);
        if !first {
            let moved = |r: &Row| {
                let (down, up) = (r.down.unwrap_or(0.), r.up.unwrap_or(0.));
                (down + up > 0.).then(|| Moved {
                    id: r.id(),
                    app: r.app,
                    down,
                    up,
                })
            };
            self.trail
                .push_back((table.t, self.rows.iter().filter_map(moved).collect()));
            while self.trail.front().is_some_and(|(t, _)| *t < table.t - TRAIL_S) {
                self.trail.pop_front();
            }
        }
        self.rebuild();
    }

    /// The rows of a past range, which replace what was there.
    pub fn show(&mut self, rows: Vec<Row>, now: i64) {
        self.rows = rows;
        self.now = now as f64;
        let owners = self.owners.clone();
        self.set_owners(owners);
    }

    pub fn set_owners(&mut self, owners: Option<Arc<Owners>>) {
        self.owners = owners;
        for r in &mut self.rows {
            r.own(self.owners.as_deref());
        }
        self.rebuild();
    }

    pub fn owners(&self) -> Option<&Owners> {
        self.owners.as_deref()
    }

    pub fn set_before(&mut self, before: impl Fn(&Row) -> Option<Before>) {
        for r in &mut self.rows {
            let found = before(r);
            if let Some(p) = &mut r.past {
                p.before = found;
            }
        }
        self.rebuild();
    }

    /// What the list keeps, for a reading of more than it can hold. First contacts are known only after that.
    pub fn filter(&self) -> impl Fn(Row) -> bool + Send + 'static {
        let (query, owners) = (self.query.clone(), self.owners.clone());
        let controls = Controls {
            new: false,
            ..self.controls.clone()
        };
        move |mut r| {
            r.own(owners.as_deref());
            controls.show(&r) && query.matches(|field, text| r.has(field, text))
        }
    }

    pub fn rebuild(&mut self) {
        self.count();
        let shown = |r: &Row| self.controls.show(r) && self.query.matches(|field, text| r.has(field, text));
        let rows: Vec<usize> = (0..self.rows.len()).filter(|&i| shown(&self.rows[i])).collect();
        self.lines = if self.grouped {
            self.tree(rows)
        } else {
            self.sorted(rows.into_iter().map(|i| self.leaf(i, 0)).collect())
        };
    }

    fn count(&mut self) {
        let mut counts = Counts::default();
        let mut users: BTreeMap<u32, (String, usize)> = BTreeMap::new();
        let live = |r: &&Row| r.age != Age::Gone;
        counts.within = self.rows.iter().filter(live).filter(|r| r.within()).count();
        let counted: Vec<&Row> = self
            .rows
            .iter()
            .filter(live)
            .filter(|r| self.controls.within || !r.within())
            .collect();
        for r in &counted {
            counts.all += 1;
            *counts.directions.entry(r.c.direction).or_default() += 1;
            *counts.phases.entry(r.phase).or_default() += 1;
            users.entry(r.c.uid).or_insert_with(|| (r.user(), 0)).1 += 1;
            counts.unnamed += usize::from(r.named != Named::Process);
            counts.failed += usize::from(r.failed());
            counts.new += usize::from(r.is_new());
        }
        counts.sum = Sum::of(counted.into_iter());
        counts.users = users.into_iter().map(|(uid, (name, n))| (uid, name, n)).collect();
        self.counts = counts;
    }

    fn leaf(&self, row: usize, depth: u16) -> Line {
        self.line(Key::Connection(self.rows[row].id()), depth, vec![row], None)
    }

    fn line(&self, key: Key, depth: u16, rows: Vec<usize>, open: Option<bool>) -> Line {
        Line {
            key,
            depth,
            sum: Sum::of(rows.iter().map(|&i| &self.rows[i])),
            rows,
            open,
        }
    }

    fn is_open(&self, key: Key) -> bool {
        matches!(key, Key::App(_)) != self.toggled.contains(&key)
    }

    fn tree(&self, rows: Vec<usize>) -> Vec<Line> {
        let mut out = Vec::new();
        for app in self.sorted(self.grouped_by(rows, 0, |r| Key::App(r.app))) {
            let inside = (app.open == Some(true)).then(|| app.rows.clone());
            out.push(app);
            let Some(inside) = inside else { continue };
            let leaves = |rows: &[usize], depth| self.sorted(rows.iter().map(|&i| self.leaf(i, depth)).collect());
            let remotes = self.grouped_by(inside, 1, |r| Key::Remote(r.app, r.c.remote.addr));
            if let [only] = &remotes[..] {
                out.extend(leaves(&only.rows, 1));
                continue;
            }
            for remote in self.sorted(remotes) {
                let inside = match remote.open {
                    None => leaves(&remote.rows, 1),
                    Some(true) => leaves(&remote.rows, 2),
                    Some(false) => Vec::new(),
                };
                if remote.open.is_some() {
                    out.push(remote);
                }
                out.extend(inside);
            }
        }
        out
    }

    fn grouped_by(&self, rows: Vec<usize>, depth: u16, key: impl Fn(&Row) -> Key) -> Vec<Line> {
        let mut groups: HashMap<Key, Vec<usize>> = HashMap::new();
        for i in rows {
            groups.entry(key(&self.rows[i])).or_default().push(i);
        }
        let line = |(key, rows): (Key, Vec<usize>)| {
            let open = (rows.len() > 1).then(|| self.is_open(key));
            self.line(key, depth, rows, open)
        };
        groups.into_iter().map(line).collect()
    }

    fn sorted(&self, mut lines: Vec<Line>) -> Vec<Line> {
        let (col, descending) = self.sort;
        let place = |l: &Line| {
            let r = &self.rows[l.rows[0]];
            (r.name.clone(), r.c.remote, r.c.cookie)
        };
        lines.sort_by(|a, b| {
            let order = self.compare(a, b, col);
            let order = if descending { order.reverse() } else { order };
            order.then_with(|| {
                let ((a_name, a_end, a_id), (b_name, b_end, b_id)) = (place(a), place(b));
                (a_name, a_end.addr, a_end.port, a_id).cmp(&(b_name, b_end.addr, b_end.port, b_id))
            })
        });
        lines
    }

    fn compare(&self, a: &Line, b: &Line, col: Col) -> Ordering {
        let (first_a, first_b) = (&self.rows[a.rows[0]], &self.rows[b.rows[0]]);
        let text = |f: &dyn Fn(&Row) -> String| f(first_a).cmp(&f(first_b));
        let most = |f: &dyn Fn(&Row) -> Option<u64>| {
            let of = |l: &Line| l.rows.iter().filter_map(|&i| f(&self.rows[i])).max();
            of(a).cmp(&of(b))
        };
        let rate = |a: Option<f64>, b: Option<f64>| a.partial_cmp(&b).unwrap_or(Ordering::Equal);
        match col {
            Col::App => text(&|r| r.name.to_lowercase()),
            Col::Remote if a.sum.remotes.max(b.sum.remotes) > 1 => a.sum.remotes.cmp(&b.sum.remotes),
            Col::Remote => {
                let end = |r: &Row| (r.c.remote.addr, r.c.remote.port);
                end(first_a).cmp(&end(first_b))
            }
            Col::Down => rate(a.sum.down, b.sum.down),
            Col::Up => rate(a.sum.up, b.sum.up),
            Col::Total => a.sum.total().cmp(&b.sum.total()),
            Col::Owner => text(&|r| r.owner.as_ref().map_or_else(String::new, |o| o.to_lowercase())),
            Col::Received => a.sum.received.cmp(&b.sum.received),
            Col::Sent => a.sum.sent.cmp(&b.sum.sent),
            Col::Connections => a.sum.count.cmp(&b.sum.count),
            Col::Failed => a.sum.failed.cmp(&b.sum.failed),
            Col::First => a.sum.first.cmp(&b.sum.first),
            Col::Last => a.sum.last.cmp(&b.sum.last),
            Col::Direction => text(&|r| direction_label(r.c.direction).to_owned()),
            Col::State => text(&|r| r.phase.label().to_owned()),
            Col::User => text(&Row::user),
            Col::RoundTrip => most(&|r| r.c.rtt_us),
            Col::Retransmits => a.sum.retransmits.cmp(&b.sum.retransmits),
            Col::OpenFor => most(&|r| Some((self.now as u64).saturating_sub(r.seen))),
        }
    }

    pub fn toggle(&mut self, key: Key) {
        if !self.toggled.remove(&key) {
            self.toggled.insert(key);
        }
        self.rebuild();
    }

    pub fn reveal(&mut self, id: Id) -> Option<usize> {
        let row = self.rows.iter().find(|r| r.id() == id)?;
        for key in [Key::App(row.app), Key::Remote(row.app, row.c.remote.addr)] {
            if !self.is_open(key) {
                self.toggle(key);
            }
        }
        self.lines.iter().position(|l| l.key == Key::Connection(id))
    }

    pub fn covered(&self, key: Key) -> impl Iterator<Item = &Row> {
        self.rows.iter().filter(move |r| covers(key, r.app, r.id()))
    }

    pub fn trail(&self, key: Key) -> (Rc<[Bucket]>, Rc<[Bucket]>) {
        let point = |t: f64, v: f64| Bucket {
            t: t as i64,
            min: v,
            avg: v,
            max: v,
        };
        let points = self.trail.iter().map(|(t, moved)| {
            let (down, up) = moved
                .iter()
                .filter(|m| covers(key, m.app, m.id))
                .fold((0., 0.), |(down, up), m| (down + m.down, up + m.up));
            (point(*t, down), point(*t, up))
        });
        let (down, up): (Vec<_>, Vec<_>) = points.unzip();
        (down.into(), up.into())
    }
}

fn covers(key: Key, app: u64, id: Id) -> bool {
    match key {
        Key::App(a) => a == app,
        Key::Remote(a, addr) => a == app && id.1.addr == addr,
        Key::Connection(c) => c == id,
    }
}

pub type PortKey = (Proto, u16, u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reach {
    Machine,
    Address,
    Network,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Client {
    pub remote: Endpoint,
    pub name: Option<SharedString>,
    pub seen: u64,
    pub before: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Port {
    pub proto: Proto,
    pub port: u16,
    pub addresses: Vec<IpAddr>,
    pub name: SharedString,
    pub named: Named,
    pub note: Option<String>,
    pub uid: u32,
    pub user: String,
    pub holder: Option<Holder>,
    pub clients: Vec<Client>,
}

impl Port {
    pub fn key(&self) -> PortKey {
        (self.proto, self.port, hashed(&(&self.name, self.uid)))
    }

    pub fn reach(&self) -> Reach {
        if self.addresses.iter().any(IpAddr::is_unspecified) {
            Reach::Network
        } else if self.addresses.iter().all(IpAddr::is_loopback) {
            Reach::Machine
        } else {
            Reach::Address
        }
    }

    pub fn reach_label(&self) -> String {
        match self.reach() {
            Reach::Network => "Any network".into(),
            Reach::Machine => "This machine only".into(),
            Reach::Address => {
                let open: Vec<String> = self
                    .addresses
                    .iter()
                    .filter(|a| !a.is_loopback())
                    .map(IpAddr::to_string)
                    .collect();
                format!("Through {}", open.join(", "))
            }
        }
    }

    fn new(l: &Listener, users: &HashMap<u32, String>, helper: Option<&str>) -> Self {
        let manager = |h: &&Holder| h.pid == 1 || h.comm == "systemd";
        let program = l.holders.iter().filter(|h| !manager(h)).min_by_key(|h| h.pid);
        let holder = program.or_else(|| l.holders.first()).cloned();
        let (name, named, note) = match &holder {
            Some(h) if program.is_some() => (h.comm.as_str(), Named::Process, None),
            Some(h) => {
                let note = "systemd holds the port for a service, which starts on the first connection.";
                (h.comm.as_str(), Named::Process, Some(note.to_owned()))
            }
            None if l.inode == 0 => {
                let note = "The kernel opened this port itself, as it does for NFS and WireGuard.";
                ("Linux kernel", Named::Nobody, Some(note.to_owned()))
            }
            None => {
                let note = match helper {
                    Some(why) => format!("Its program cannot be seen: {why}."),
                    None => "No program could be matched to it.".into(),
                };
                ("Unknown program", Named::Nobody, Some(note))
            }
        };
        Self {
            proto: match l.protocol {
                Protocol::Tcp | Protocol::Tcp6 => Proto::Tcp,
                Protocol::Udp | Protocol::Udp6 => Proto::Udp,
            },
            port: l.port,
            addresses: vec![l.address],
            name: name.into(),
            named,
            note,
            uid: l.uid,
            user: users.get(&l.uid).cloned().unwrap_or_else(|| l.uid.to_string()),
            holder,
            clients: Vec::new(),
        }
    }

    fn has(&self, field: Field, text: &str) -> bool {
        match field {
            Field::App => holds(&self.name, text),
            Field::User => holds(&self.user, text),
            Field::Port => is_port(self.proto, self.port, text),
            Field::Address => {
                let clients = self.clients.iter().map(|c| c.remote.addr);
                let mut all = self.addresses.iter().copied().chain(clients);
                all.any(|a| is_address(a, text))
            }
            Field::Protocol => self.proto.name() == text,
            Field::Unit | Field::Owner | Field::State | Field::Direction | Field::Any => false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PortControls {
    pub reachable: Option<bool>,
    pub proto: Option<Proto>,
}

pub struct Ports {
    pub all: Vec<Port>,
    pub lines: Vec<usize>,
    pub sort: (PortCol, bool),
    pub controls: PortControls,
    pub query: Query,
    pub selected: Option<PortKey>,
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            all: Vec::new(),
            lines: Vec::new(),
            sort: (PortCol::Port, false),
            controls: PortControls::default(),
            query: Query::default(),
            selected: None,
        }
    }
}

impl Ports {
    /// One row for each port and program: IPv4, IPv6 and each interface are sockets of their own.
    pub fn read(&mut self, reading: &Reading, listeners: &[Listener], helper: Option<&str>) {
        let mut ports: Vec<Port> = Vec::new();
        let mut at: HashMap<PortKey, usize> = HashMap::new();
        for l in listeners {
            let port = Port::new(l, &reading.users, helper);
            match at.get(&port.key()) {
                Some(&i) if ports[i].addresses.contains(&l.address) => {}
                Some(&i) => ports[i].addresses.push(l.address),
                None => {
                    at.insert(port.key(), ports.len());
                    ports.push(port);
                }
            }
        }
        self.all = ports;
    }

    pub fn connect(&mut self, rows: &[Row]) {
        let near: HashMap<(Proto, Endpoint), &Row> = rows.iter().map(|r| ((r.c.proto, r.c.local), r)).collect();
        for p in &mut self.all {
            p.clients.clear();
        }
        for r in rows
            .iter()
            .filter(|r| r.age != Age::Gone && r.c.direction != Direction::Out)
        {
            let here = |p: &&mut Port| {
                let bound = |a: &IpAddr| a.is_unspecified() || *a == r.c.local.addr;
                (p.proto, p.port) == (r.c.proto, r.c.local.port) && p.addresses.iter().any(bound)
            };
            if let Some(p) = self.all.iter_mut().find(here) {
                p.clients.push(Client {
                    remote: r.c.remote,
                    name: near.get(&(r.c.proto, r.c.remote)).map(|other| other.name.clone()),
                    seen: r.seen,
                    before: r.before,
                });
            }
        }
        self.rebuild();
    }

    pub fn rebuild(&mut self) {
        let c = &self.controls;
        let shown = |p: &Port| {
            c.reachable.is_none_or(|r| r == (p.reach() != Reach::Machine))
                && c.proto.is_none_or(|proto| proto == p.proto)
                && self.query.matches(|field, text| p.has(field, text))
        };
        let mut lines: Vec<usize> = (0..self.all.len()).filter(|&i| shown(&self.all[i])).collect();
        let (col, descending) = self.sort;
        lines.sort_by(|&a, &b| {
            let (a, b) = (&self.all[a], &self.all[b]);
            let order = match col {
                PortCol::Port => a.port.cmp(&b.port),
                PortCol::App => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                PortCol::Reach => a.reach().cmp(&b.reach()),
                PortCol::Clients => a.clients.len().cmp(&b.clients.len()),
                PortCol::Protocol => a.proto.name().cmp(b.proto.name()),
                PortCol::User => a.user.cmp(&b.user),
            };
            let order = if descending { order.reverse() } else { order };
            order.then_with(|| (a.port, a.proto.name(), &a.name).cmp(&(b.port, b.proto.name(), &b.name)))
        });
        self.lines = lines;
    }

    pub fn find(&self, key: PortKey) -> Option<&Port> {
        self.all.iter().find(|p| p.key() == key)
    }

    /// A bound UDP port is as often a client waiting for its answer as a service, so only TCP is counted as listening.
    pub fn listening(&self) -> impl Iterator<Item = &Port> {
        self.all.iter().filter(|p| p.proto == Proto::Tcp)
    }
}

#[cfg(test)]
pub(super) mod tests;
