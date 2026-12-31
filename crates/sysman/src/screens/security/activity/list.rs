use std::collections::HashSet;
use std::rc::Rc;

use gpui::{AnyElement, App, ClipboardItem, Context, IntoElement, ParentElement, Styled, WeakEntity, div};
use gpui_component::Icon;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit_assets::IconName;

use super::Activity;
use super::axis::{self, Item, Of, Shape};
use super::doors::doors;
use super::words;
use crate::charts::format::{plural, thousands};
use crate::data::activity::{self as data, LANES, LaneKind, Node};
use crate::data::desktop::Who;
use crate::screens::processes::Icons;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::app_icon::{RowLooks, card, no_app_icon, room};
use crate::ui::widgets::table::{self, State, absent_because, disclosure, text};

const ICON: f32 = 18.;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum What {
    Mark(usize),
    Slice(usize),
}

/// Stays with what it names when the same time is read again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    pub kind: LaneKind,
    pub t_us: i64,
    /// Which of those at the very same moment.
    nth: usize,
    slice: bool,
}

pub fn key(read: &data::Activity, kind: LaneKind, what: What) -> Option<Key> {
    let lane = read.lane(kind);
    let (t_us, nth, slice) = match what {
        What::Mark(at) => {
            let t_us = lane.marks.get(at)?.t_us;
            let before = lane.marks[..at].iter().rev().take_while(|m| m.t_us == t_us);
            (t_us, before.count(), false)
        }
        What::Slice(at) => (lane.folded.as_ref()?.slices.get(at)?.t_us, 0, true),
    };
    Some(Key { kind, t_us, nth, slice })
}

pub fn place(read: &data::Activity, key: Key) -> Option<What> {
    let lane = read.lane(key.kind);
    if key.slice {
        let slices = &lane.folded.as_ref()?.slices;
        return slices.binary_search_by_key(&key.t_us, |s| s.t_us).ok().map(What::Slice);
    }
    let first = lane.marks.partition_point(|m| m.t_us < key.t_us);
    let at = first + key.nth;
    (lane.marks.get(at)?.t_us == key.t_us).then_some(What::Mark(at))
}

/// The first row of what is drawn at one place.
pub fn first_of(item: &Item) -> What {
    match &item.of {
        Of::Marks(at) => What::Mark(at.start),
        Of::Slices(at) => What::Slice(at.start),
    }
}

pub fn holds(item: &Item, what: What) -> bool {
    match (&item.of, what) {
        (Of::Marks(at), What::Mark(i)) | (Of::Slices(at), What::Slice(i)) => at.contains(&i),
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Col {
    Time,
    Kind,
    What,
    Detail,
    Result,
}

impl Col {
    pub const ALL: [Col; 5] = [Self::Time, Self::Kind, Self::What, Self::Detail, Self::Result];
    /// The first to stay when there is no room for all.
    pub const NEEDED: [Col; 5] = [Self::Time, Self::What, Self::Detail, Self::Result, Self::Kind];
}

impl table::Col for Col {
    fn key(self) -> &'static str {
        self.label()
    }

    fn label(self) -> &'static str {
        match self {
            Self::Time => "Time",
            Self::Kind => "Kind",
            Self::What => "What",
            Self::Detail => "Detail",
            Self::Result => "Result",
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::Time => 134.,
            Self::Kind => 116.,
            Self::What => 190.,
            Self::Detail => 170.,
            Self::Result => 126.,
        }
    }

    fn share(self) -> f32 {
        match self {
            Self::What => 3.,
            Self::Detail => 5.,
            _ => 0.,
        }
    }

    fn leads(self) -> bool {
        self == Self::Time
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub key: Key,
    pub what: What,
}

pub struct List {
    pub read: Option<Rc<data::Activity>>,
    pub only: Option<LaneKind>,
    pub lines: Vec<Line>,
    pub looks: RowLooks<Key>,
    pub selected: Option<Key>,
    pub sort: (Col, bool),
    pub screen: WeakEntity<Activity>,
}

impl List {
    pub fn rebuild(&mut self) {
        self.looks = RowLooks::default();
        let Some(read) = self.read.clone() else {
            self.lines.clear();
            return;
        };
        let mut lines = Vec::new();
        for kind in LANES.into_iter().filter(|k| self.only.is_none_or(|only| only == *k)) {
            let lane = read.lane(kind);
            let (mut last, mut nth) = (i64::MIN, 0);
            for (i, m) in lane.marks.iter().enumerate() {
                (last, nth) = (m.t_us, if m.t_us == last { nth + 1 } else { 0 });
                let (t_us, slice) = (m.t_us, false);
                lines.push(Line {
                    key: Key { kind, t_us, nth, slice },
                    what: What::Mark(i),
                });
            }
            for (i, s) in lane.folded.iter().flat_map(|f| f.slices.iter().enumerate()) {
                let (t_us, nth, slice) = (s.t_us, 0, true);
                lines.push(Line {
                    key: Key { kind, t_us, nth, slice },
                    what: What::Slice(i),
                });
            }
        }
        let (col, descending) = self.sort;
        let time = |l: &Line| (l.key.t_us, l.key.kind as usize, l.key.nth);
        match col {
            Col::Time => lines.sort_by_key(time),
            Col::Kind => lines.sort_by_key(|l| (l.key.kind as usize, time(l))),
            _ => lines.sort_by_cached_key(|l| (self.words(&read, l, col).to_lowercase(), time(l))),
        }
        if descending {
            lines.reverse();
        }
        self.lines = lines;
    }

    fn words(&self, read: &data::Activity, line: &Line, col: Col) -> String {
        let kind = line.key.kind;
        let lane = read.lane(kind);
        match line.what {
            What::Mark(i) => {
                let m = &lane.marks[i];
                match col {
                    Col::Time => words::moment(m.t_us),
                    Col::Kind => words::kind(kind).to_owned(),
                    Col::What => m.title.clone(),
                    Col::Detail => m.detail.clone(),
                    Col::Result => m.ended.map_or_else(String::new, |e| words::ended(kind, e)),
                }
            }
            What::Slice(i) => {
                let folded = lane.folded.as_ref().expect("the line is one of its slices");
                let s = &folded.slices[i];
                match col {
                    Col::Time => words::moment(s.t_us),
                    Col::Kind => words::kind(kind).to_owned(),
                    Col::What => words::many(kind, s.count),
                    Col::Detail => format!(
                        "Counted {}",
                        words::between(s.t_us, s.t_us + folded.slice_s * words::US)
                    ),
                    Col::Result => match s.failed {
                        0 => String::new(),
                        n => format!("{} failed", thousands(n as i64)),
                    },
                }
            }
        }
    }

    pub fn sentence(&self, line: &Line) -> String {
        let Some(read) = &self.read else { return String::new() };
        match line.what {
            What::Mark(i) => words::sentence(line.key.kind, &read.lane(line.key.kind).marks[i]),
            What::Slice(_) => {
                let parts = [Col::Time, Col::Kind, Col::What, Col::Detail, Col::Result];
                let parts = parts.map(|col| self.words(read, line, col));
                parts
                    .into_iter()
                    .filter(|p| !p.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        }
    }

    pub fn chosen(&self) -> Option<(LaneKind, What)> {
        let key = self.selected?;
        Some((key.kind, place(self.read.as_ref()?, key)?))
    }

    /// The card of the program it is about; the names of the others stand in line with those that have one.
    fn card(&self, read: &data::Activity, line: &Line, cx: &App) -> Option<AnyElement> {
        let of_programs = |kind| matches!(kind, LaneKind::Programs | LaneKind::Connections | LaneKind::Crashes);
        if !self.only.is_none_or(of_programs) {
            return None;
        }
        let What::Mark(i) = line.what else {
            return Some(room(ICON).into_any_element());
        };
        let kind = line.key.kind;
        Some(match data::who(kind, &read.lane(kind).marks[i]) {
            Some(who) => card(
                self.looks.of(line.key, who, &Icons::index(cx)),
                IconName::AppWindow,
                ICON,
            ),
            None if of_programs(kind) => no_app_icon(IconName::CircleSlash, ICON),
            None => room(ICON).into_any_element(),
        })
    }

    fn shape(&self, line: &Line) -> Option<Shape> {
        let lane = self.read.as_ref()?.lane(line.key.kind);
        match line.what {
            What::Mark(i) => {
                let ended = lane.marks[i].ended;
                ended.map(|_| Shape::of(line.key.kind, ended))
            }
            What::Slice(i) => (lane.folded.as_ref()?.slices[i].failed > 0).then_some(Shape::Ring),
        }
    }
}

impl table::Rows for List {
    type Col = Col;
    type Key = Key;

    fn count(&self) -> usize {
        self.lines.len()
    }

    fn key(&self, row: usize) -> Option<Key> {
        self.lines.get(row).map(|l| l.key)
    }

    fn selected(&self) -> Option<Key> {
        self.selected
    }

    fn select(&mut self, key: Option<Key>) {
        self.selected = key;
    }

    fn sort(&self) -> (Col, bool) {
        self.sort
    }

    fn set_sort(&mut self, sort: (Col, bool)) {
        self.sort = sort;
        self.rebuild();
    }

    fn name(&self, row: usize, _: &App) -> String {
        self.lines.get(row).map_or(String::new(), |l| self.sentence(l))
    }

    fn cell(&self, row: usize, col: Col, cx: &mut Context<State<Self>>) -> AnyElement {
        let (Some(read), Some(line)) = (&self.read, self.lines.get(row)) else {
            return div().into_any_element();
        };
        let t = theme(cx);
        let words = self.words(read, line, col);
        let beside = || div().w_full().flex().flex_row().items_center().gap_1p5().min_w_0();
        match col {
            Col::Time => text(words, t.text),
            Col::What => beside()
                .children(self.card(read, line, cx))
                .child(text(words, t.text))
                .into_any_element(),
            Col::Detail => text(words, t.text_secondary),
            Col::Kind => beside()
                .child(
                    Icon::new(words::icon(line.key.kind))
                        .size(rem_px(13.))
                        .flex_shrink_0()
                        .text_color(t.text_secondary),
                )
                .child(text(words, t.text_secondary))
                .into_any_element(),
            Col::Result => match self.shape(line) {
                Some(shape) => beside()
                    .child(axis::mark(shape, shape.colour(t)))
                    .child(text(words, t.text_secondary))
                    .into_any_element(),
                None if line.key.kind == LaneKind::Programs && !line.key.slice => {
                    absent_because(row, col, "It is not recorded how it ended, or it still runs", cx)
                }
                None => div().into_any_element(),
            },
        }
    }

    fn menu(&self, row: usize, menu: PopupMenu) -> PopupMenu {
        let (Some(read), Some(line)) = (&self.read, self.lines.get(row)) else {
            return menu;
        };
        let copied = self.sentence(line);
        let menu = match line.what {
            What::Mark(i) => doors(line.key.kind, &read.lane(line.key.kind).marks[i])
                .into_iter()
                .fold(menu, |menu, door| {
                    let icon = Icon::new(door.icon);
                    let item = PopupMenuItem::new(door.label).icon(icon);
                    menu.item(item.on_click(move |_, _, cx| door.open(cx)))
                }),
            What::Slice(_) => {
                let (screen, key) = (self.screen.clone(), line.key);
                menu.item(PopupMenuItem::new("Show this time closer").on_click(move |_, _, cx| {
                    screen.update(cx, |this, cx| this.closer(key, cx)).ok();
                }))
            }
        };
        menu.item(PopupMenuItem::new("Copy details").on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
        }))
    }

    fn empty(&self) -> &'static str {
        "Nothing of this kind in this time"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeCol {
    Program,
    Command,
    Started,
    Lasted,
    Result,
}

impl TreeCol {
    pub const ALL: [TreeCol; 5] = [Self::Program, Self::Command, Self::Started, Self::Lasted, Self::Result];
    pub const NEEDED: [TreeCol; 5] = [Self::Program, Self::Started, Self::Command, Self::Result, Self::Lasted];
}

impl table::Col for TreeCol {
    fn key(self) -> &'static str {
        self.label()
    }

    fn label(self) -> &'static str {
        match self {
            Self::Program => "Program",
            Self::Command => "Command",
            Self::Started => "Started",
            Self::Lasted => "Lasted",
            Self::Result => "Result",
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::Program => 240.,
            Self::Command => 170.,
            Self::Started => 134.,
            Self::Lasted => 96.,
            Self::Result => 126.,
        }
    }

    fn share(self) -> f32 {
        match self {
            Self::Program => 3.,
            Self::Command => 5.,
            _ => 0.,
        }
    }

    fn numeric(self) -> bool {
        self == Self::Lasted
    }

    fn leads(self) -> bool {
        self == Self::Program
    }
}

/// Of a process: its PID and when it became this program. A folded line has that of the first it stands for.
pub type NodeKey = (u32, i64, bool);

#[derive(Default)]
pub struct Tree {
    pub read: Option<Rc<data::Tree>>,
    pub looks: RowLooks<NodeKey>,
    pub closed: HashSet<NodeKey>,
    /// Places in the tree that are not inside a closed one.
    pub lines: Vec<usize>,
    pub selected: Option<NodeKey>,
}

pub fn node_key(n: &Node) -> NodeKey {
    (n.pid, n.t_us, n.folded.is_some())
}

impl Tree {
    pub fn rebuild(&mut self) {
        self.lines.clear();
        self.looks = RowLooks::default();
        let Some(read) = &self.read else { return };
        let mut under: Option<usize> = None;
        for (i, n) in read.nodes.iter().enumerate() {
            if under.is_some_and(|depth| n.depth > depth) {
                continue;
            }
            under = self.closed.contains(&node_key(n)).then_some(n.depth);
            self.lines.push(i);
        }
    }

    pub fn node(&self, row: usize) -> Option<&Node> {
        self.read.as_ref()?.nodes.get(*self.lines.get(row)?)
    }

    fn branches(&self, row: usize) -> bool {
        let next = || {
            let read = self.read.as_ref()?;
            let at = *self.lines.get(row)?;
            Some(read.nodes.get(at + 1)?.depth > read.nodes[at].depth)
        };
        next().unwrap_or(false)
    }

    /// Opens or closes the selected branch; a closed one or a leaf goes to what started it.
    pub fn branch(&mut self, open: bool) -> Option<usize> {
        let at = table::selected_row(self)?;
        let node = self.node(at)?;
        let (own, depth) = (node_key(node), node.depth);
        if self.branches(at) && self.closed.contains(&own) == open {
            if open {
                self.closed.remove(&own);
            } else {
                self.closed.insert(own);
            }
            self.rebuild();
            return Some(at);
        }
        if open {
            return None;
        }
        let parent = (0..at).rev().find(|&i| self.node(i).is_some_and(|n| n.depth < depth))?;
        self.selected = self.node(parent).map(node_key);
        Some(parent)
    }

    fn words(&self, n: &Node, col: TreeCol) -> String {
        match (col, n.folded) {
            (TreeCol::Program, Some((count, _))) => {
                format!("Start-up, {}", plural(count as usize, "program", "programs"))
            }
            (TreeCol::Program, None) => n.name.clone(),
            (TreeCol::Command, _) => n.command.clone(),
            (TreeCol::Started, _) => words::moment(n.t_us),
            (TreeCol::Lasted, Some(_)) => String::new(),
            (TreeCol::Lasted, None) => words::span_of(n.t_us, n.end_us).unwrap_or_default(),
            (TreeCol::Result, Some((_, 0))) => String::new(),
            (TreeCol::Result, Some((_, failed))) => format!("{} failed", thousands(failed as i64)),
            (TreeCol::Result, None) => n
                .ended
                .map_or_else(String::new, |e| words::ended(LaneKind::Programs, e)),
        }
    }
}

impl table::Rows for Tree {
    type Col = TreeCol;
    type Key = NodeKey;

    fn count(&self) -> usize {
        self.lines.len()
    }

    fn key(&self, row: usize) -> Option<NodeKey> {
        self.node(row).map(node_key)
    }

    fn selected(&self) -> Option<NodeKey> {
        self.selected
    }

    fn select(&mut self, key: Option<NodeKey>) {
        self.selected = key;
    }

    fn sort(&self) -> (TreeCol, bool) {
        (TreeCol::Started, false)
    }

    fn set_sort(&mut self, _: (TreeCol, bool)) {}

    fn name(&self, row: usize, _: &App) -> String {
        let Some(n) = self.node(row) else { return String::new() };
        let mut parts: Vec<String> = TreeCol::ALL.map(|col| self.words(n, col)).into();
        parts.retain(|p| !p.is_empty());
        parts.push(format!("level {}", n.depth + 1));
        if self.branches(row) {
            let closed = self.closed.contains(&node_key(n));
            parts.push(if closed { "closed" } else { "open" }.into());
        }
        parts.join(", ")
    }

    fn cell(&self, row: usize, col: TreeCol, cx: &mut Context<State<Self>>) -> AnyElement {
        let Some(n) = self.node(row) else {
            return div().into_any_element();
        };
        let t = theme(cx);
        let words = self.words(n, col);
        let beside = || div().w_full().flex().flex_row().items_center().gap_1p5().min_w_0();
        match col {
            TreeCol::Program => {
                let own = node_key(n);
                let open = self.branches(row).then(|| !self.closed.contains(&own));
                let colour = if n.folded.is_some() { t.text_secondary } else { t.text };
                let toggle = move |tree: &mut Self| {
                    if !tree.closed.remove(&own) {
                        tree.closed.insert(own);
                    }
                    tree.rebuild();
                };
                beside()
                    .child(disclosure(row, n.depth as u16, open, toggle, cx))
                    .children(n.folded.is_none().then(|| match data::ran(&n.name, &n.command) {
                        Some(program) => {
                            let look = self.looks.of(own, Who::Program(program), &Icons::index(cx));
                            card(look, IconName::AppWindow, ICON)
                        }
                        None => no_app_icon(IconName::CircleSlash, ICON),
                    }))
                    .child(text(words, colour))
                    .into_any_element()
            }
            TreeCol::Command => text(words, t.text_secondary),
            TreeCol::Started => text(words, t.text_secondary),
            TreeCol::Lasted => table::number(words, cx),
            TreeCol::Result => {
                let shape = match n.folded {
                    Some((_, failed)) => (failed > 0).then_some(Shape::Ring),
                    None => n.ended.map(|_| Shape::of(LaneKind::Programs, n.ended)),
                };
                beside()
                    .children(shape.map(|s| axis::mark(s, s.colour(t))))
                    .child(text(words, t.text_secondary))
                    .into_any_element()
            }
        }
    }

    fn menu(&self, row: usize, menu: PopupMenu) -> PopupMenu {
        let Some(n) = self.node(row).filter(|n| n.folded.is_none()) else {
            return menu;
        };
        let doors = doors(LaneKind::Programs, &as_mark(n));
        doors.into_iter().fold(menu, |menu, door| {
            let item = PopupMenuItem::new(door.label).icon(Icon::new(door.icon));
            menu.item(item.on_click(move |_, _, cx| door.open(cx)))
        })
    }

    fn empty(&self) -> &'static str {
        "No programs in this time"
    }
}

/// What the axis would show for one program of the tree.
pub fn as_mark(n: &Node) -> data::Mark {
    data::Mark {
        t_us: n.t_us,
        end_us: n.end_us,
        title: n.name.clone(),
        detail: n.command.clone(),
        ended: n.ended,
        count: 1,
        leads: data::Leads {
            process: Some((n.pid, n.t_us.div_euclid(words::US))),
            ..data::Leads::default()
        },
    }
}
