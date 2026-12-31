mod axis;
mod doors;
mod list;
mod subject;
#[cfg(test)]
mod tests;
mod view;
mod words;

use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    App, AppContext, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, SharedString, WeakEntity, Window,
};

use self::axis::{Item, Of};
use self::doors::doors;
use self::list::{Key, List, NodeKey, Tree, What, as_mark, first_of, holds, key, node_key};
use self::subject::Field;
use self::words::US;
use super::{INSPECTOR, Security};
use crate::data::activity::{self as data, LANES, LaneKind, Limits, Mark, PerHour, Subject as Whose};
use crate::data::conn_history::Problem;
use crate::data::history::db_path;
use crate::data::logs::{Stop, now_us, user_name};
use crate::data::{live, recorded_programs};
use crate::screens::processes::Icons;
use crate::ui::widgets::range::{self, Period, Ranges, Scope, period, pick, pick_between};
use crate::ui::widgets::sidebar::{Side, Sidebar, Toggled};
use crate::ui::widgets::table::{self as grid, Held, Table};
use crate::ui::widgets::timeline::{Brush, Brushed};

/// More than this in one lane are counts, as the axis would show anyway.
const MOST: Limits = Limits {
    marks: 3000,
    slices: 240,
    tree_nodes: 3000,
    tree_depth: 12,
    suggestions: 5,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Below {
    #[default]
    List,
    Tree,
    Hours,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    whose: Whose,
    name: Option<String>,
    period: Period,
    /// The times that were narrowed to this one, the widest first.
    outer: Vec<Period>,
    only: Option<LaneKind>,
    below: Below,
    selected: Option<Key>,
    sort: (list::Col, bool),
    folded: bool,
}

impl Kept {
    pub fn new(whose: Whose, cx: &App) -> Self {
        Self {
            whose,
            name: None,
            period: period(Scope::Activity, cx),
            outer: Vec::new(),
            only: None,
            below: Below::default(),
            selected: None,
            sort: (list::Col::Time, true),
            folded: false,
        }
    }

    /// Of another one, in the same view.
    pub fn of(self, whose: Whose, cx: &App) -> Self {
        Self {
            below: self.below,
            sort: self.sort,
            folded: self.folded,
            ..Self::new(whose, cx)
        }
    }

    /// As kept while another part was looked at, in the time that is shared now.
    pub fn now(self, cx: &App) -> Self {
        let period = period(Scope::Activity, cx);
        let outer = if period == self.period { self.outer } else { Vec::new() };
        Self { period, outer, ..self }
    }

    pub fn take_range(&self, cx: &mut App) {
        if period(Scope::Activity, cx) != self.period {
            pick(Scope::Activity, self.period, cx);
        }
    }

    #[cfg(debug_assertions)]
    pub fn with_env(self) -> Self {
        let var = |name: &str| std::env::var(format!("SYSMAN_DEV_ACTIVITY{name}")).ok();
        let Some(asked) = var("") else { return self };
        let (kind, of) = asked.split_once(':').unwrap_or((&asked, ""));
        let whose = match kind {
            "user" => of.parse().ok().map(Whose::User),
            "program" => Some(Whose::Program(of.into())),
            "unit" => Some(Whose::Unit(of.into())),
            "session" => Some(Whose::Session(of.into())),
            "process" => of.split_once(':').and_then(|(pid, start)| {
                let (pid, start) = (pid.parse().ok()?, start.parse().ok()?);
                Some(Whose::Process { pid, start })
            }),
            _ => Some(Whose::Everything),
        };
        Self {
            whose: whose.unwrap_or(self.whose),
            below: match var("_BELOW").as_deref() {
                Some("tree") => Below::Tree,
                Some("hours") => Below::Hours,
                _ => Below::List,
            },
            ..self
        }
    }
}

/// It goes to another subject or time by itself; this is what it showed until then.
pub struct Leaving(pub Kept);

impl EventEmitter<Leaving> for Activity {}

pub struct Activity {
    security: WeakEntity<Security>,
    db: PathBuf,
    whose: Whose,
    /// Of a person or a process, once it was read.
    name: Option<String>,
    period: Period,
    outer: Vec<Period>,
    below: Below,
    list: Held<List>,
    tree: Held<Tree>,
    tree_seen: Option<NodeKey>,
    hours: Option<Rc<PerHour>>,
    read: Option<Rc<data::Activity>>,
    read_at: u64,
    problem: Option<Problem>,
    /// Set for what is being read when something else is wanted.
    stop: Stop,
    reading: bool,
    asked: u64,
    below_stop: Stop,
    /// Which of what was asked the tree and the hours belong to.
    below_of: (u64, u64),
    below_problem: Option<Problem>,
    laid: Option<(usize, Rc<Vec<Vec<Item>>>)>,
    brush: Brush,
    hover: Option<(usize, usize)>,
    axis_keys: FocusHandle,
    said: Option<SharedString>,
    field: Field,
    right: Entity<Sidebar>,
    folded: bool,
    shown: Option<Key>,
    keys: FocusHandle,
    /// It was led to from a control that is gone now.
    wants_keys: bool,
}

impl Drop for Activity {
    fn drop(&mut self) {
        self.stop.set();
        self.below_stop.set();
    }
}

impl Activity {
    pub fn new(kept: Kept, keys: FocusHandle, security: WeakEntity<Security>, cx: &mut Context<Self>) -> Self {
        let right = cx.new(|_| Sidebar::on_demand("security.right", Side::Right, INSPECTOR));
        cx.subscribe(&right, |this: &mut Self, right, _: &Toggled, cx| {
            let collapsed = right.read(cx).collapsed();
            if this.shown.is_some() && collapsed != this.folded {
                this.folded = collapsed;
                cx.notify();
            }
        })
        .detach();
        cx.observe_global::<Ranges>(Self::follow_range).detach();
        let list = List {
            read: None,
            only: kept.only,
            lines: Vec::new(),
            selected: kept.selected,
            sort: kept.sort,
            looks: Default::default(),
            screen: cx.weak_entity(),
        };
        let mut this = Self {
            security,
            db: db_path(),
            whose: kept.whose,
            name: kept.name,
            period: kept.period,
            outer: kept.outer,
            below: kept.below,
            list: Held::new(list),
            tree: Held::new(Tree::default()),
            tree_seen: None,
            hours: None,
            read: None,
            read_at: 0,
            problem: None,
            stop: Stop::default(),
            reading: false,
            asked: 0,
            below_stop: Stop::default(),
            below_of: (0, 0),
            below_problem: None,
            laid: None,
            brush: Brush::default(),
            hover: None,
            axis_keys: cx.focus_handle(),
            said: None,
            field: Field::default(),
            right,
            folded: kept.folded,
            shown: None,
            keys,
            wants_keys: false,
        };
        Icons::want(cx);
        this.fitting_below();
        this.load(cx);
        this
    }

    pub fn keep(&self, cx: &App) -> Kept {
        let list = self.list.read(cx);
        Kept {
            whose: self.whose.clone(),
            name: self.name.clone(),
            period: self.period,
            outer: self.outer.clone(),
            only: list.only,
            below: self.below,
            selected: list.selected,
            sort: list.sort,
            folded: self.folded,
        }
    }

    /// Shows what was kept, with the present picture until the new one is read.
    pub fn restore(&mut self, kept: Kept, cx: &mut Context<Self>) {
        (self.whose, self.name) = (kept.whose, kept.name);
        (self.period, self.outer) = (kept.period, kept.outer);
        self.below = kept.below;
        self.folded = kept.folded;
        self.list.with(cx, |l| {
            (l.only, l.selected, l.sort) = (kept.only, kept.selected, kept.sort);
            l.rebuild();
        });
        self.wants_keys = true;
        self.fitting_below();
        self.load(cx);
        self.sync(cx);
    }

    /// The way a link leads, whose place in Back is already made.
    pub fn follow(&mut self, whose: Whose, cx: &mut Context<Self>) {
        let kept = self.keep(cx).of(whose, cx);
        self.restore(kept, cx);
    }

    fn choose(&mut self, whose: Whose, cx: &mut Context<Self>) {
        if whose == self.whose {
            return;
        }
        cx.emit(Leaving(self.keep(cx)));
        self.follow(whose, cx);
    }

    fn has_tree(&self) -> bool {
        matches!(self.whose, Whose::Process { .. } | Whose::Session(_))
    }

    fn fitting_below(&mut self) {
        if self.below == Below::Tree && !self.has_tree() {
            self.below = Below::List;
        }
    }

    fn follow_range(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let period = period(Scope::Activity, cx);
        if period == self.period {
            return;
        }
        cx.emit(Leaving(self.keep(cx)));
        self.period = period;
        self.outer.clear();
        self.load(cx);
    }

    /// Shows a part of the time, which one key takes back.
    fn narrow(&mut self, from_us: i64, to_us: i64, cx: &mut Context<Self>) {
        let before = self.keep(cx);
        let part = |us: i64| us as f64 / US as f64;
        pick_between(Scope::Activity, part(from_us), part(to_us), cx);
        let period = period(Scope::Activity, cx);
        if period == before.period {
            return;
        }
        self.outer.push(before.period);
        self.period = period;
        cx.emit(Leaving(before));
        self.load(cx);
    }

    /// Back to the time before the last narrowing. `false` where there was none.
    fn widen(&mut self, cx: &mut Context<Self>) -> bool {
        let before = self.keep(cx);
        let Some(outer) = self.outer.pop() else { return false };
        pick(Scope::Activity, outer, cx);
        self.period = period(Scope::Activity, cx);
        cx.emit(Leaving(before));
        self.load(cx);
        true
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.stop.set();
        self.below_stop.set();
        let stop = Stop::default();
        self.stop = stop.clone();
        self.asked += 1;
        self.reading = true;
        let (asked, path, whose) = (self.asked, self.db.clone(), self.whose.clone());
        let (from, to) = self.period.bounds((now_us() / US as u64) as f64);
        let task = cx.background_executor().spawn(async move {
            let recording = recorded_programs::ask(live::socket_path().as_deref()).ok();
            let read = data::read(&path, &whose, from, to, recording.as_ref(), MOST, &stop)?;
            let name = match &whose {
                Whose::User(uid) => user_name(*uid),
                Whose::Process { .. } => read.lane(LaneKind::Programs).marks.last().map(|m| m.title.clone()),
                _ => None,
            };
            Ok((read, name))
        });
        cx.spawn(async move |this, cx| {
            let got = task.await;
            this.update(cx, |this, cx| this.answered(asked, got, cx)).ok();
        })
        .detach();
        cx.notify();
    }

    fn answered(&mut self, asked: u64, got: Result<(data::Activity, Option<String>), Problem>, cx: &mut Context<Self>) {
        if asked != self.asked || got == Err(Problem::Stopped) {
            return;
        }
        self.reading = false;
        self.read_at = now_us();
        match got {
            Ok((read, name)) => {
                let read = Rc::new(read);
                self.problem = None;
                self.name = name.or(self.name.take());
                (self.laid, self.hover) = (None, None);
                self.read = Some(read.clone());
                self.list.with(cx, |l| {
                    l.selected = l.selected.filter(|k| list::place(&read, *k).is_some());
                    l.read = Some(read);
                    l.rebuild();
                });
            }
            Err(problem) => self.problem = Some(problem),
        }
        self.load_below(cx);
        self.sync(cx);
        cx.notify();
    }

    /// The tree or the hours, when they are looked at.
    fn load_below(&mut self, cx: &mut Context<Self>) {
        let of = match self.below {
            Below::List => return,
            Below::Tree => self.below_of.0,
            Below::Hours => self.below_of.1,
        };
        let Some(read) = self.read.as_ref().filter(|_| of != self.asked && !self.reading) else {
            return;
        };
        self.below_stop.set();
        let stop = Stop::default();
        self.below_stop = stop.clone();
        let (from, to, asked, below) = (read.from, read.to, self.asked, self.below);
        let (path, whose) = (self.db.clone(), self.whose.clone());
        let task = cx.background_executor().spawn(async move {
            match below {
                Below::Hours => (None, Some(data::per_hour(&path, &whose, from, to, &stop))),
                _ => (Some(data::tree(&path, &whose, from, to, MOST, &stop)), None),
            }
        });
        cx.spawn(async move |this, cx| {
            let (tree, hours) = task.await;
            this.update(cx, |this, cx| {
                if this.asked != asked {
                    return;
                }
                let mut problem = None;
                match (tree, hours) {
                    (Some(Ok(tree)), _) => {
                        this.below_of.0 = asked;
                        this.tree.with(cx, |t| {
                            t.read = Some(Rc::new(tree));
                            t.rebuild();
                        });
                        this.tree_follows(cx);
                    }
                    (_, Some(Ok(hours))) => {
                        this.below_of.1 = asked;
                        this.hours = Some(Rc::new(hours));
                    }
                    (Some(Err(why)), _) | (_, Some(Err(why))) => problem = Some(why),
                    _ => {}
                }
                if problem != Some(Problem::Stopped) {
                    this.below_problem = problem;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn show_below(&mut self, below: Below, cx: &mut Context<Self>) {
        self.below = below;
        self.below_problem = None;
        self.load_below(cx);
        cx.notify();
    }

    /// Only one kind in the list, or all again when it was that already.
    fn only(&mut self, kind: Option<LaneKind>, cx: &mut Context<Self>) {
        self.list.with(cx, |l| {
            l.only = kind.filter(|k| l.only != Some(*k));
            if l.selected.is_some_and(|s| l.only.is_some_and(|only| only != s.kind)) {
                l.selected = None;
            }
            l.rebuild();
        });
        if self.below != Below::List {
            self.show_below(Below::List, cx);
        }
        self.sync(cx);
        cx.notify();
    }

    fn items(&mut self, cells: usize) -> Rc<Vec<Vec<Item>>> {
        if let Some((_, items)) = self.laid.as_ref().filter(|(of, _)| *of == cells) {
            return items.clone();
        }
        let Some(read) = &self.read else { return Rc::default() };
        let of = (read.from * US, read.to * US);
        let items: Vec<_> = read.lanes.iter().map(|lane| axis::items(lane, of, cells)).collect();
        let items = Rc::new(items);
        self.laid = Some((cells, items.clone()));
        items
    }

    /// The lane and the place in it of what is selected.
    fn chosen_item(&self, cx: &App) -> Option<(usize, usize)> {
        let (kind, what) = self.list.read(cx).chosen()?;
        let lane = kind as usize;
        let items = &self.laid.as_ref()?.1;
        Some((lane, items.get(lane)?.iter().position(|i| holds(i, what))?))
    }

    fn select_item(&mut self, (lane, item): (usize, usize), cx: &mut Context<Self>) {
        let Some(read) = self.read.clone() else { return };
        let kind = LANES[lane];
        let found = self
            .laid
            .as_ref()
            .and_then(|(_, items)| items.get(lane)?.get(item).cloned());
        let Some(item) = found else { return };
        self.said = Some(self.item_said(kind, &item).into());
        let wanted = key(&read, kind, first_of(&item));
        self.select(wanted, cx);
    }

    fn select(&mut self, wanted: Option<Key>, cx: &mut Context<Self>) {
        let row = self.list.with(cx, |l| {
            if wanted.is_some_and(|k| l.only.is_some_and(|only| only != k.kind)) {
                l.only = None;
                l.rebuild();
            }
            l.selected = wanted;
            grid::selected_row(l)
        });
        if let (Some(row), Some(state)) = (row, &self.list.state) {
            state.update(cx, |state, cx| state.scroll_to_row(row, cx));
        }
        self.tree_follows(cx);
        self.sync(cx);
        cx.notify();
    }

    fn unselect(&mut self, cx: &mut Context<Self>) {
        self.tree.with(cx, |t| t.selected = None);
        self.tree_seen = None;
        self.select(None, cx);
    }

    /// In the tree what is selected elsewhere, if it is there.
    fn tree_follows(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.list.read(cx).selected else { return };
        let row = self.tree.with(cx, |t| {
            let same = |t: &Tree, row: usize| t.node(row).is_some_and(|n| n.t_us == key.t_us && n.folded.is_none());
            let row = (0..t.lines.len()).find(|&row| key.kind == LaneKind::Programs && same(t, row));
            t.selected = row.and_then(|row| t.node(row)).map(node_key);
            row
        });
        self.tree_seen = self.tree.read(cx).selected;
        if let (Some(row), Some(state)) = (row, &self.tree.state) {
            state.update(cx, |state, cx| state.scroll_to_row(row, cx));
        }
    }

    /// The tree changes its selection by itself, and the axis and the list go with it.
    fn tree_changed(&mut self, cx: &mut Context<Self>) {
        let tree = self.tree.read(cx);
        if tree.selected == self.tree_seen {
            return;
        }
        self.tree_seen = tree.selected;
        let of = tree.selected.filter(|n| !n.2).zip(self.read.clone());
        let key = of.and_then(|((pid, t_us, _), read)| {
            let marks = &read.lane(LaneKind::Programs).marks;
            let at = marks
                .iter()
                .position(|m| m.t_us == t_us && m.leads.process.is_some_and(|p| p.0 == pid))?;
            key(&read, LaneKind::Programs, What::Mark(at))
        });
        let row = self.list.with(cx, |l| {
            l.selected = key;
            grid::selected_row(l)
        });
        if let (Some(row), Some(state)) = (row, &self.list.state) {
            state.update(cx, |state, cx| state.scroll_to_row(row, cx));
        }
        self.sync(cx);
        cx.notify();
    }

    /// The table changes its selection by itself, so the pane follows it.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let selected = self.list.read(cx).selected;
        if selected != self.shown {
            self.shown = selected;
            cx.notify();
        }
        let open = self.inspector_open(cx);
        if self.right.read(cx).collapsed() == open {
            self.right.update(cx, |s, cx| s.set_collapsed(!open, cx));
        }
    }

    fn any_selected(&self, cx: &App) -> bool {
        self.shown.is_some() || self.below == Below::Tree && self.tree.read(cx).selected.is_some()
    }

    fn inspector_open(&self, cx: &App) -> bool {
        self.any_selected(cx) && !self.folded
    }

    fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        self.folded = !self.folded;
        self.sync(cx);
        cx.notify();
    }

    /// What is selected, when it is one thing and not a count.
    fn selected_mark(&self, cx: &App) -> Option<(LaneKind, Mark)> {
        if let Some((kind, What::Mark(at))) = self.list.read(cx).chosen() {
            return Some((kind, self.read.as_ref()?.lane(kind).marks.get(at)?.clone()));
        }
        let tree = self.tree.read(cx);
        let row = grid::selected_row(tree).filter(|_| self.below == Below::Tree)?;
        let node = tree.node(row).filter(|n| n.folded.is_none())?;
        Some((LaneKind::Programs, as_mark(node)))
    }

    /// Where more is known of what is selected; of a count, its time closer.
    fn open(&mut self, cx: &mut Context<Self>) {
        if let Some((kind, mark)) = self.selected_mark(cx) {
            if let Some(door) = doors(kind, &mark).first() {
                door.open(cx);
            }
        } else if let Some(key) = self.shown {
            self.closer(key, cx);
        }
    }

    /// On the axis several marks are one bar, which opens into its time.
    fn open_item(&mut self, (lane, item): (usize, usize), cx: &mut Context<Self>) {
        let found = self
            .laid
            .as_ref()
            .and_then(|(_, items)| items.get(lane)?.get(item).cloned());
        let Some(item) = found else { return };
        match &item.of {
            Of::Marks(at) if at.len() == 1 || self.span_is_least() => self.open(cx),
            _ => self.narrow(item.from_us, item.to_us, cx),
        }
    }

    fn span_is_least(&self) -> bool {
        self.period.span_s() <= range::LEAST_S
    }

    fn closer(&mut self, key: Key, cx: &mut Context<Self>) {
        let slice_s = self
            .read
            .as_ref()
            .and_then(|r| r.lane(key.kind).folded.as_ref())
            .map_or(60, |f| f.slice_s);
        self.narrow(key.t_us, key.t_us + slice_s * US, cx);
    }

    fn brushed(&mut self, brushed: Brushed, cx: &mut Context<Self>) {
        let Some((from, to)) = self.read.as_ref().map(|r| (r.from * US, r.to * US)) else {
            return;
        };
        match (brushed, self.hover) {
            (Brushed::Slice(a, b), _) => {
                let at = |f: f32| from + ((to - from) as f64 * f64::from(f)) as i64;
                self.narrow(at(a), at(b), cx);
            }
            (Brushed::Click, Some(at)) => self.select_item(at, cx),
            (Brushed::DoubleClick, Some(at)) => self.open_item(at, cx),
            (Brushed::Click, None) => self.unselect(cx),
            (Brushed::DoubleClick, None) => {
                self.widen(cx);
            }
        }
    }

    /// Along a lane by `by`, from what is selected; without one, from its newest end.
    fn step_along(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some((_, items)) = self.laid.clone() else { return };
        let (lane, at) = match self.chosen_item(cx) {
            Some((lane, at)) => (lane, Some(at)),
            None => match items.iter().position(|l| !l.is_empty()) {
                Some(lane) => (lane, None),
                None => return,
            },
        };
        let count = items[lane].len();
        if let Some(to) = crate::ui::widgets::rows::step(at, count, by, |_| true) {
            self.select_item((lane, to), cx);
        }
    }

    /// To the nearest in time of the next lane that has something.
    fn step_lane(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some((_, items)) = self.laid.clone() else { return };
        let Some((lane, at)) = self.chosen_item(cx) else {
            return self.step_along(isize::MAX, cx);
        };
        let here = items[lane][at].middle();
        let to = crate::ui::widgets::rows::step(Some(lane), items.len(), by, |l| !items[l].is_empty());
        let Some(to) = to.filter(|to| *to != lane) else { return };
        let away = |i: &Item| (i.middle() - here).abs();
        let nearest = items[to]
            .iter()
            .enumerate()
            .min_by(|a, b| away(a.1).total_cmp(&away(b.1)));
        if let Some((at, _)) = nearest {
            self.select_item((to, at), cx);
        }
    }

    fn item_said(&self, kind: LaneKind, item: &Item) -> String {
        let read = self.read.as_ref();
        if let Some(mark) = read.and_then(|r| item.single(r.lane(kind))) {
            return words::sentence(kind, mark);
        }
        let mut said = format!(
            "{}, {}",
            words::between(item.from_us, item.to_us),
            words::many(kind, item.count)
        );
        said.extend(words::failed(item.failed).map(|f| format!(", {f}")));
        said
    }

    fn lane_said(&self, kind: LaneKind, only: bool) -> String {
        let Some(read) = &self.read else {
            return words::kind(kind).to_owned();
        };
        let lane = read.lane(kind);
        let mut said = format!("{}: ", words::kind(kind));
        if lane.total == 0 {
            said.push_str(&words::nothing(lane, &self.whose));
        } else {
            said.push_str(&words::many(kind, lane.total));
            said.extend(words::notes(lane, &self.whose, read.from).map(|n| format!(". {n}")));
        }
        said.push_str(match only {
            true => ". The list shows only these",
            false => ". Shows only these in the list",
        });
        said
    }

    fn copy(&self, cx: &mut Context<Self>) {
        let list = self.list.read(cx);
        let row = grid::selected_row(list).and_then(|row| list.lines.get(row));
        let text = match (row, self.selected_mark(cx)) {
            (Some(line), _) => list.sentence(line),
            (None, Some((kind, mark))) => words::sentence(kind, &mark),
            _ => return,
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn ensure_widgets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_field(window, cx);
        if let Some(rows) = self.list.pending.take() {
            let show = grid::selected_row(&rows);
            let table = grid::state(Table::new(rows), show, window, cx);
            cx.observe(&table, |this, _, cx| this.sync(cx)).detach();
            self.list.state = Some(table);
        }
        if let Some(rows) = self.tree.pending.take() {
            let table = grid::state(Table::new(rows), None, window, cx);
            cx.observe(&table, |this, _, cx| this.tree_changed(cx)).detach();
            self.tree.state = Some(table);
        }
        if std::mem::take(&mut self.wants_keys) {
            self.keys.focus(window, cx);
        }
    }
}
