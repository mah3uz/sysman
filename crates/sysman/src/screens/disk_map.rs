mod blocks;
mod details;
#[cfg(debug_assertions)]
mod dev;
mod kinds;
mod level;
mod motion;
mod page;
mod scanning;
mod space;
mod tables;
#[cfg(test)]
mod testing;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, NavigationDirection, ParentElement, Render, ScrollStrategy, SharedString, Styled,
    UniformListScrollHandle, Window, div, prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::charts::bubbles::{Bubbles, REST, Stage, Way};
use crate::charts::format::bytes;
use crate::data::diskmap::{self, DIR, FOLD, Kind, OTHER_FS, ROOT, Scan, Tree, classify};
use crate::data::live::Live;
use crate::data::prefs::prefs;
use crate::data::process::ProcessFeed;
use crate::screens::disk::{Question, WhoUses, item};
use crate::screens::free_space::{self, known};
use crate::ui::actions::{GoBack, GoForward};
use crate::ui::shell::{Tab, paused};
use crate::ui::theme::theme;
use crate::ui::views;
use crate::ui::widgets::button::labelled;
use crate::ui::widgets::layout;
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::sidebar::{self, Side, Sidebar, Toggled, Widths};
use crate::ui::widgets::state::{self, State};
use crate::ui::widgets::text::footnote;
use crate::ui::widgets::toolbar;
use blocks::{Colour, SceneCache, Tile};
use level::{Item, Level, Place};
use scanning::Growth;
use tables::{Col, KindTotals, RowsKey};

const RAIL: Widths = Widths::new(340., 280., 480.);
const DEFAULT_ROOT: &str = "/home";
const VIEW: &str = "disk_map.view";
const NARROW: f32 = 960.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Map,
    Blocks,
    Largest,
    Oldest,
    Kinds,
}

impl Mode {
    const ALL: [Mode; 5] = [Mode::Map, Mode::Blocks, Mode::Largest, Mode::Oldest, Mode::Kinds];

    fn label(self) -> &'static str {
        match self {
            Mode::Map => "Map",
            Mode::Blocks => "Blocks",
            Mode::Largest => "Largest",
            Mode::Oldest => "Oldest",
            Mode::Kinds => "Kinds",
        }
    }

    /// A name this version does not know is one of another version, and opens the map.
    fn named(name: Option<&str>) -> Self {
        let known = |name: &str| Self::ALL.into_iter().find(|m| m.label().eq_ignore_ascii_case(name));
        name.and_then(known).unwrap_or(Mode::Map)
    }
}

/// The scan that has `folder` in it, and where.
pub(crate) fn holding(folder: &Path) -> Option<(Arc<Tree>, u32)> {
    folder.ancestors().find_map(|root| {
        let tree = diskmap::cached(root)?;
        let node = node_at(&tree, folder)?;
        Some((tree, node))
    })
}

fn node_at(tree: &Tree, folder: &Path) -> Option<u32> {
    let below = folder.strip_prefix(tree.root_path()).ok()?;
    let node = below.iter().try_fold(ROOT, |at, name| {
        let mut children = tree.node(at).children.iter().copied();
        children.find(|c| *tree.node(*c).name == *name)
    })?;
    let n = tree.node(node);
    (n.is(DIR) && !n.is(OTHER_FS)).then_some(node)
}

/// The icon of a file or folder, in the colour of its kind.
pub(crate) fn mark(name: &str, folder: bool, side: f32, cx: &App) -> AnyElement {
    let kind = if folder { Kind::Folder } else { classify(name, false) };
    page::kind_icon(kinds::file_icon(kind), kinds::tint(Some(kind)), side, cx)
}

pub(crate) fn now_s() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn counted(items: u64) -> String {
    format!("{} {}", compact(items), if items == 1 { "item" } else { "items" })
}

/// The end of a long path is what tells it from others.
fn root_name(path: &Path, most: usize) -> String {
    let whole = path.display().to_string();
    if whole.chars().count() <= most {
        return whole;
    }
    let last = path.file_name().unwrap_or_default().to_string_lossy();
    format!("…/{}", last)
}

fn ago(seconds: i64) -> String {
    let plural = |n: i64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match seconds {
        ..5 => "just now".into(),
        5..60 => plural(seconds, "second"),
        60..3600 => plural(seconds / 60, "minute"),
        3600..86_400 => plural(seconds / 3600, "hour"),
        _ => plural(seconds / 86_400, "day"),
    }
}

fn date(seconds: i64) -> String {
    Timestamp::from_second(seconds)
        .map(|t| t.to_zoned(TimeZone::system()).strftime("%-d %b %Y").to_string())
        .unwrap_or_else(|_| "–".into())
}

pub(crate) fn modified_text(seconds: i64, now: i64) -> String {
    if seconds <= 0 {
        "–".into()
    } else if now - seconds < 7 * 86_400 {
        ago(now - seconds)
    } else {
        date(seconds)
    }
}

/// `2.47 M`, `512`.
fn compact(n: u64) -> String {
    match n {
        0..10_000 => n.to_string(),
        10_000..1_000_000 => format!("{:.1} k", n as f64 / 1e3),
        _ => format!("{:.2} M", n as f64 / 1e6),
    }
}

fn share(part: u64, whole: u64) -> String {
    if whole == 0 {
        return "–".into();
    }
    let pct = part as f64 / whole as f64 * 100.;
    if pct > 0. && pct < 0.1 {
        "<0.1%".into()
    } else {
        format!("{pct:.1}%")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Over {
    List,
    Bubbles,
}

struct Learned {
    fills: Vec<Option<Kind>>,
    snapshots: bool,
}

struct Shown {
    key: (usize, Place, bool),
    level: Rc<Level>,
    bubbles: Bubbles,
}

pub struct DiskMap {
    live: Entity<Live>,
    feed: Entity<ProcessFeed>,
    /// Who uses the selected item, once asked.
    who: Option<Entity<WhoUses>>,
    rail: Entity<Sidebar>,
    root: PathBuf,
    tree: Option<Arc<Tree>>,
    learned: Option<Rc<Learned>>,
    scan: Option<Arc<Scan>>,
    growth: Growth,
    error: Option<SharedString>,
    mode: Mode,
    colour: Colour,
    zoom: u32,
    /// How often the smaller items of the open folder were opened.
    depth: usize,
    trail: (Vec<Place>, usize),
    selected: Option<u32>,
    /// The row of the smaller items is selected, which is no node of the tree.
    on_rest: bool,
    pointed: Option<(Over, Item)>,
    /// What the rail shows: the selection, kept through the rail's slide out after a deselect.
    shown: Option<u32>,
    refusal: Option<&'static str>,
    level: Option<Shown>,
    stage: Rc<RefCell<Stage>>,
    list: UniformListScrollHandle,
    bubbles_only: bool,
    still: bool,
    hover: Rc<Cell<Option<usize>>>,
    scene: Rc<RefCell<Option<SceneCache>>>,
    sort: (Col, bool),
    age: usize,
    min_size: usize,
    kind: Option<Kind>,
    rows: Option<(RowsKey, Rc<Vec<u32>>)>,
    kinds: Option<(usize, KindTotals)>,
    focus: FocusHandle,
    unfocused: bool,
    /// What the header last said, as most new samples change nothing on this page.
    said: (Option<(u64, u64)>, String),
    #[cfg(debug_assertions)]
    dev_select: bool,
}

fn dev_colour() -> Colour {
    #[cfg(debug_assertions)]
    if std::env::var("SYSMAN_DEV_DISKMAP_COLOUR").is_ok_and(|c| c.eq_ignore_ascii_case("age")) {
        return Colour::Age;
    }
    Colour::Kind
}

fn tree_key(tree: &Arc<Tree>) -> usize {
    Arc::as_ptr(tree) as usize
}

impl DiskMap {
    pub fn new(live: Entity<Live>, feed: Entity<ProcessFeed>, cx: &mut Context<Self>) -> Self {
        cx.observe(&live, |this, _, cx| {
            let says = this.says(cx);
            if says != this.said {
                this.said = says;
                cx.notify();
            }
        })
        .detach();
        #[cfg(debug_assertions)]
        let root = std::env::var("SYSMAN_DEV_DISKMAP_ROOT").unwrap_or_else(|_| DEFAULT_ROOT.into());
        #[cfg(not(debug_assertions))]
        let root = DEFAULT_ROOT.to_string();
        let mode: Option<String> = prefs().lock().ok().and_then(|p| p.get(VIEW));
        #[cfg(debug_assertions)]
        let mode = std::env::var("SYSMAN_DEV_DISKMAP_MODE").ok().or(mode);
        let mut this = Self {
            live,
            feed,
            who: None,
            rail: cx.new(|_| Sidebar::on_demand("disk_map.right", Side::Right, RAIL)),
            root: PathBuf::new(),
            tree: None,
            learned: None,
            scan: None,
            growth: Growth::default(),
            error: None,
            mode: Mode::named(mode.as_deref()),
            colour: dev_colour(),
            zoom: ROOT,
            depth: 0,
            trail: (vec![(ROOT, 0)], 0),
            selected: None,
            on_rest: false,
            pointed: None,
            shown: None,
            refusal: None,
            level: None,
            stage: Rc::default(),
            list: UniformListScrollHandle::new(),
            bubbles_only: false,
            still: false,
            hover: Rc::default(),
            scene: Rc::default(),
            sort: (Col::Size, true),
            age: 1,
            min_size: 1,
            kind: None,
            rows: None,
            kinds: None,
            focus: cx.focus_handle(),
            unfocused: true,
            said: Default::default(),
            #[cfg(debug_assertions)]
            dev_select: std::env::var_os("SYSMAN_DEV_DISKMAP_SELECT").is_some(),
        };
        known::follow(cx);
        // the rail's own hide button closes it; that is a deselect too
        cx.subscribe(&this.rail, |this, rail, _: &Toggled, cx| {
            if rail.read(cx).collapsed() && this.selected.is_some() {
                this.select(None, cx);
            }
        })
        .detach();
        let reduced = cx.background_spawn(async { motion::reduced() });
        cx.spawn(async move |this, cx| {
            let still = reduced.await;
            this.update(cx, |this, _| this.still = still).ok();
        })
        .detach();
        this.choose(PathBuf::from(root), cx);
        this
    }

    fn says(&self, cx: &App) -> (Option<(u64, u64)>, String) {
        let fs = self.live.read(cx).latest.as_ref().and_then(|s| s.fs.as_ref());
        let fs = fs.and_then(|fs| space::filesystem_of(fs, &self.root));
        (
            fs.map(|f| (f.used_bytes >> 20, f.avail_bytes >> 20)),
            self.scanned_ago(),
        )
    }

    fn scanned_ago(&self) -> String {
        let Some(tree) = &self.tree else {
            return String::new();
        };
        let age = tree.scanned_at.elapsed().map_or(0, |d| d.as_secs() as i64);
        let verb = if tree.partial { "Partly scanned" } else { "Scanned" };
        // seconds would change the line with every sample
        let age = if age < 60 { "just now".to_string() } else { ago(age) };
        format!("{verb} {age}")
    }

    fn choose(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.root = root;
        self.error = None;
        #[cfg(debug_assertions)]
        if let Some(tree) = dev::invented(&self.root) {
            return self.set_tree(Some(Arc::new(tree)), cx);
        }
        self.scan = diskmap::running(&self.root);
        let cached = diskmap::cached(&self.root);
        if cached.is_none() && self.scan.is_none() {
            self.scan = Some(diskmap::start(&self.root));
        }
        self.set_tree(cached, cx);
        if self.scan.is_some() {
            self.watch(cx);
        }
        cx.notify();
    }

    fn set_tree(&mut self, tree: Option<Arc<Tree>>, cx: &mut Context<Self>) {
        self.tree = tree;
        self.learned = None;
        let open = self.tree.as_ref().map_or(ROOT, |t| level::start(t));
        self.enter((open, 0));
        self.trail = (vec![(open, 0)], 0);
        self.select(None, cx);
        self.shown = None;
        self.learn(cx);
        #[cfg(debug_assertions)]
        if let Some(tree) = self.tree.clone() {
            if let Ok(path) = std::env::var("SYSMAN_DEV_DISKMAP_OPEN") {
                let under = |at: u32, name: &str| {
                    let mut kids = tree.node(at).children.iter().copied();
                    kids.find(|k| tree.name(*k) == name).unwrap_or(at)
                };
                self.enter((path.split('/').fold(open, under), 0));
            }
            if self.dev_select {
                let biggest = tree.largest(tree.files(), 1).first().copied();
                self.select(biggest, cx);
            }
        }
    }

    fn learn(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.clone() else { return };
        let of = tree_key(&tree);
        let learned = cx.background_spawn(async move {
            Learned {
                fills: kinds::fillings(&tree),
                snapshots: space::has_snapshots(&tree),
            }
        });
        cx.spawn(async move |this, cx| {
            let learned = learned.await;
            this.update(cx, |this, cx| {
                if this.tree.as_ref().is_some_and(|t| tree_key(t) == of) {
                    this.learned = Some(Rc::new(learned));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn rescan(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.scan = Some(diskmap::start(&self.root));
        self.watch(cx);
        cx.notify();
    }

    fn watch(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let running = this.update(cx, |this, cx| {
                    this.poll(cx);
                    cx.notify();
                    this.scan.is_some()
                });
                if !running.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        let Some(outcome) = self.scan.as_ref().and_then(|s| s.outcome()) else {
            return;
        };
        self.scan = None;
        match outcome {
            Ok(tree) => self.set_tree(Some(tree), cx),
            Err(e) => self.error = Some(format!("Could not scan {}: {e}", self.root.display()).into()),
        }
    }

    /// The rail slides in with a selection and out without one.
    fn select(&mut self, node: Option<u32>, cx: &mut Context<Self>) {
        self.selected = node;
        self.on_rest = false;
        self.who = None;
        if node.is_some() {
            self.shown = node;
        }
        self.refusal = match (node, &self.tree) {
            (Some(id), Some(tree)) => Some(self.refuse(tree, id)).flatten(),
            _ => None,
        };
        self.rail.update(cx, |rail, cx| rail.set_collapsed(node.is_none(), cx));
        cx.notify();
    }

    fn ask_who(&mut self, of: PathBuf, cx: &mut Context<Self>) {
        let who = cx.new(|_| WhoUses::new("disk-map-who", self.feed.clone()));
        who.update(cx, |who, cx| who.ask(Question::Users { of, drive: false }, cx));
        self.who = Some(who);
        cx.notify();
    }

    fn refuse(&self, tree: &Tree, id: u32) -> Option<&'static str> {
        let n = tree.node(id);
        if id == ROOT {
            return Some("The scanned folder itself cannot be trashed.");
        }
        if n.is(FOLD) {
            return Some("Small files are folded together for the map; open their folder to trash them.");
        }
        let Some(trash) = diskmap::home_trash() else {
            return Some("No home folder, so no Trash.");
        };
        #[cfg(debug_assertions)]
        if std::env::var_os("SYSMAN_DEV_DISKMAP_TREE").is_some() {
            return None;
        }
        diskmap::trash_refusal(&tree.path(id), &trash)
    }

    fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        self.mode = mode;
        self.pointed = None;
        if let Ok(mut p) = prefs().lock() {
            p.set(VIEW, &mode.label().to_lowercase());
        }
        // the other views select from all of the scan, and the list has only one folder
        if mode == Mode::Map
            && let (Some(tree), Some(id)) = (&self.tree, self.selected.filter(|id| *id != ROOT))
        {
            // the first opening lists them all, also what has its bubble further down
            let (folder, depth) = level::home(tree, id);
            self.go_to((folder, depth.min(1)), cx);
            self.pick(Item::Node(id), ScrollStrategy::Center, cx);
        }
        cx.notify();
    }

    fn enter(&mut self, place: Place) {
        (self.zoom, self.depth) = place;
        self.pointed = None;
        self.hover.set(None);
        self.list.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn travel(&mut self, place: Place, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.clone() else { return };
        let (from, depth) = (self.zoom, self.depth);
        let node = place.0;
        if place == (from, depth) {
            return;
        }
        let step = |outer: u32, inner: u32| {
            let line = tree.lineage(inner);
            let at = line.iter().position(|n| *n == outer)?;
            line.get(at + 1).copied()
        };
        let (inward, outward) = (step(from, node), step(node, from));
        self.enter(place);
        self.select(None, cx);
        if node == from {
            let deeper = place.1 > depth;
            self.stage
                .borrow_mut()
                .go(if deeper { Way::In(REST) } else { Way::Out(REST) });
            if !deeper {
                self.pick(Item::Rest, ScrollStrategy::Center, cx);
            }
        } else if let Some(child) = inward {
            self.stage.borrow_mut().go(Way::In(child));
        } else if let Some(child) = outward {
            self.stage.borrow_mut().go(Way::Out(child));
            self.pick(Item::Node(child), ScrollStrategy::Center, cx);
        }
        cx.notify();
    }

    fn zoom_to(&mut self, node: u32, cx: &mut Context<Self>) {
        self.go_to((node, 0), cx);
    }

    fn go_to(&mut self, place: Place, cx: &mut Context<Self>) {
        if place == (self.zoom, self.depth) {
            return;
        }
        let (trail, at) = &mut self.trail;
        trail.truncate(*at + 1);
        trail.push(place);
        *at += 1;
        self.travel(place, cx);
    }

    fn retrace(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        let Some(at) = self.trail.1.checked_add_signed(by) else {
            return false;
        };
        let Some(place) = self.trail.0.get(at).copied() else {
            return false;
        };
        self.trail.1 = at;
        self.travel(place, cx);
        true
    }

    /// Whether Back or Forward was one between folders here, and not between the app's tabs.
    fn walked(&mut self, direction: NavigationDirection, cx: &mut Context<Self>) -> bool {
        let by = match direction {
            NavigationDirection::Back => -1,
            NavigationDirection::Forward => 1,
        };
        matches!(self.mode, Mode::Map | Mode::Blocks) && self.tree.is_some() && self.retrace(by, cx)
    }

    fn outer(&self, tree: &Tree) -> Option<Place> {
        match (self.zoom, self.depth) {
            (ROOT, 0) => None,
            (zoom, 0) => Some(level::home(tree, zoom)),
            (zoom, depth) => Some((zoom, depth - 1)),
        }
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        if let Some(outer) = self.tree.as_ref().and_then(|tree| self.outer(tree)) {
            self.go_to(outer, cx);
        }
    }

    fn level(&mut self, tree: &Arc<Tree>) -> (Rc<Level>, Bubbles) {
        let place = (self.zoom, self.depth);
        let key = (tree_key(tree), place, self.learned.is_some());
        if self.level.as_ref().is_none_or(|l| l.key != key) {
            let level = Rc::new(Level::of(tree, place));
            let fills = self.learned.as_ref().map_or(&[][..], |l| &l.fills);
            let bubbles = Rc::new(level.bubbles(tree, fills));
            self.level = Some(Shown { key, level, bubbles });
        }
        let shown = self.level.as_ref().expect("made above");
        (shown.level.clone(), shown.bubbles.clone())
    }

    fn chosen(&self) -> Option<Item> {
        if self.on_rest {
            Some(Item::Rest)
        } else {
            self.selected.map(Item::Node)
        }
    }

    fn pick(&mut self, item: Item, scroll: ScrollStrategy, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.clone() else { return };
        let (level, _) = self.level(&tree);
        let Some(row) = level.row(item) else { return };
        match item {
            Item::Node(id) => self.select(Some(id), cx),
            Item::Rest => {
                self.select(None, cx);
                self.on_rest = true;
            }
        }
        self.list.scroll_to_item(row, scroll);
    }

    fn open(&mut self, item: Item, cx: &mut Context<Self>) {
        match item {
            Item::Node(id) if self.tree.as_ref().is_some_and(|t| t.openable(id)) => self.zoom_to(id, cx),
            Item::Node(_) => {}
            Item::Rest => self.go_to((self.zoom, self.depth + 1), cx),
        }
    }

    /// Only the side that said what is pointed at may take it back, as the pointer enters one before it leaves the other.
    fn point(&mut self, over: Over, item: Option<Item>, cx: &mut Context<Self>) {
        let next = match item {
            Some(item) => Some((over, item)),
            None if self.pointed.is_some_and(|(o, _)| o == over) => None,
            None => return,
        };
        if next != self.pointed {
            self.pointed = next;
            cx.notify();
        }
    }

    /// Switches to the map with `node` selected and its folder open.
    fn reveal(&mut self, node: u32, cx: &mut Context<Self>) {
        self.select(Some(node), cx);
        self.set_mode(Mode::Map, cx);
    }

    fn clicked(&mut self, tile: Tile, clicks: usize, cx: &mut Context<Self>) {
        self.select(Some(tile.node), cx);
        if clicks >= 2 && tile.opens() && self.tree.as_ref().is_some_and(|t| t.openable(tile.node)) {
            self.zoom_to(tile.node, cx);
        }
        cx.notify();
    }

    fn ask_trash(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.clone() else { return };
        let n = tree.node(id);
        let name = tree.name(id).to_string();
        let mut detail = bytes(n.bytes as f64);
        if n.is(DIR) {
            detail.push_str(&format!(", {}", counted(n.items.saturating_sub(1))));
        }
        let this = cx.entity().downgrade();
        let agreed = move |window: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| this.trash(id, window, cx)).ok();
        };
        item::ask_trash(&name, &detail, agreed, window, cx);
    }

    fn trash(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.clone() else { return };
        let path = tree.path(id);
        let name = tree.name(id).to_string();
        if item::trash(&path, &name, window, cx) {
            let mut patched = (*tree).clone();
            patched.remove(id);
            let patched = Arc::new(patched);
            diskmap::store(patched.clone());
            let parent = tree.node(id).parent;
            let gone = |n: u32| tree.lineage(n).contains(&id);
            if gone(self.zoom) {
                self.enter((parent, 0));
            }
            while self.depth > 0 && Level::of(&patched, (self.zoom, self.depth)).len() == 0 {
                self.depth -= 1;
            }
            if self.trail.0.iter().any(|(n, _)| gone(*n)) {
                self.trail = (vec![(self.zoom, self.depth)], 0);
            }
            self.tree = Some(patched);
            self.learn(cx);
            self.select((self.mode != Mode::Map).then_some(parent), cx);
        }
        cx.notify();
    }

    pub fn show_folder(&mut self, folder: &Path, cx: &mut Context<Self>) {
        let own = self.tree.as_ref().and_then(|tree| node_at(tree, folder));
        let node = own.or_else(|| {
            let (tree, node) = holding(folder)?;
            self.choose(tree.root_path().to_path_buf(), cx);
            Some(node)
        });
        let Some(node) = node else { return };
        self.set_mode(Mode::Map, cx);
        if self.tree.as_ref().is_some_and(|tree| tree.openable(node)) {
            self.zoom_to(node, cx);
        } else if node != ROOT {
            self.reveal(node, cx);
        }
    }
}

impl DiskMap {
    fn header(&self, narrow: bool, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let this = cx.entity().downgrade();
        let fs = self.live.read(cx).latest.as_ref().and_then(|s| s.fs.clone());
        let mut mounts: Vec<(String, String)> = fs
            .iter()
            .flat_map(|fs| fs.values())
            .flat_map(|f| {
                f.mounts.iter().map(move |m| {
                    (
                        m.clone(),
                        format!("{m}    {} · {}", f.fstype, bytes(f.total_bytes as f64)),
                    )
                })
            })
            .collect();
        mounts.sort();
        if !mounts.iter().any(|(m, _)| Path::new(m) == self.root) {
            let root = self.root.display().to_string();
            mounts.insert(0, (root.clone(), root));
        }
        let current = self.root.clone();
        let scanning = self.scan.clone();
        let volume = labelled(
            Button::new("disk-map-volume")
                .ghost()
                .small()
                .icon(Icon::new(IconName::HardDrive))
                .tooltip("Choose the filesystem to map")
                .disabled(scanning.is_some()),
            root_name(&self.root, if narrow { 16 } else { 40 }),
            cx,
        )
        .dropdown_menu(move |mut menu, _, _| {
            for (mount, label) in &mounts {
                let this = this.clone();
                let mount = PathBuf::from(mount);
                let checked = mount == current;
                menu = menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(checked)
                        .on_click(move |_, _, cx| {
                            this.update(cx, |this, cx| this.choose(mount.clone(), cx)).ok();
                        }),
                );
            }
            menu
        });
        let (scan, said) = match &scanning {
            Some(scan) => {
                let stopping = scan.progress.cancelled();
                let items = compact(scan.progress.items.load(Ordering::Relaxed));
                let stop = Button::new("disk-map-cancel")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::X))
                    .map(|b| crate::ui::widgets::button::named(b, "Stop scanning and map what has been found"))
                    .disabled(stopping)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(scan) = &this.scan {
                            scan.progress.cancel();
                        }
                        cx.notify();
                    }));
                let verb = if stopping { "Stopping" } else { "Scanning" };
                (labelled(stop, "Stop", cx), format!("{verb}… {items} items"))
            }
            None => {
                let again = Button::new("disk-map-rescan")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::RefreshCw))
                    .tooltip("Scan this filesystem again")
                    .on_click(cx.listener(|this, _, _, cx| this.rescan(cx)));
                let label = if self.tree.is_some() { "Rescan" } else { "Scan" };
                (labelled(again, label, cx), self.scanned_ago())
            }
        };
        let modes = {
            let this = cx.entity().downgrade();
            segmented(
                "disk-map-mode",
                Mode::ALL.iter().map(|m| (*m, m.label())),
                &self.mode,
                move |mode, _, cx| {
                    this.update(cx, |this, cx| this.set_mode(mode, cx)).ok();
                },
                cx,
            )
        };
        let wide = !narrow || self.mode != Mode::Blocks;
        toolbar::toolbar(cx)
            .children(views::switch(Tab::Disk, cx))
            .child(volume)
            .child(scan)
            .when(wide, |d| {
                d.child(footnote(said, cx).font_features(t.numbers.clone()).min_w_0().truncate())
            })
            .child(div().flex_1())
            .when(self.mode == Mode::Blocks && self.tree.is_some(), |d| {
                d.child(self.colour_menu(cx))
            })
            .child(modes.flex_shrink_0())
    }

    fn waiting(&self, cx: &Context<Self>) -> AnyElement {
        match &self.error {
            Some(error) => state::state(State::Failed, "The scan failed", error.clone(), cx),
            None => state::state(
                State::Nothing,
                format!("Nothing scanned in {}", self.root.display()),
                "Scan it to see what takes the space.",
                cx,
            ),
        }
        .into_any_element()
    }
}

impl Render for DiskMap {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.unfocused) {
            self.focus.focus(window, cx);
        }
        let narrow = (window.viewport_size().width / window.rem_size()) * 16. < NARROW;
        let still = self.still || cx.reduce_motion() || paused(cx);
        let body = match (self.tree.clone(), self.scan.clone()) {
            (None, Some(scan)) => self.scanning(&scan, narrow, still, cx).into_any_element(),
            (None, None) => self.waiting(cx),
            (Some(tree), _) => {
                let content = match self.mode {
                    Mode::Map => {
                        let page = self.page(&tree, narrow, still, cx).into_any_element();
                        return self.whole(narrow, Some(self.space(&tree, cx)), page, cx);
                    }
                    Mode::Blocks => self.blocks(&tree, cx).into_any_element(),
                    Mode::Largest | Mode::Oldest => self.table(&tree, cx).into_any_element(),
                    Mode::Kinds => self.kinds_view(&tree, cx).into_any_element(),
                };
                layout::place(None, Some(&self.rail), window, cx);
                let rail = self
                    .shown
                    .filter(|id| (*id as usize) < tree.nodes.len() && sidebar::showing(&self.rail, cx))
                    .map(|id| self.rail(&tree, id, cx).into_any_element());
                let page = div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(content)
                    .child(sidebar::sidebar(&self.rail, rail, window, cx))
                    .into_any_element();
                return self.whole(narrow, Some(self.space(&tree, cx)), page, cx);
            }
        };
        self.whole(narrow, None, body, cx)
    }
}

impl DiskMap {
    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let map = self.mode == Mode::Map;
        // a button that has the keys keeps its own Enter
        if map && self.focus.is_focused(window) && self.list_key(e, cx) {
            return;
        }
        match e.keystroke.key.as_str() {
            _ if e.keystroke.modifiers.modified() => {}
            "space" if self.focus.is_focused(window) => {
                let chosen = self.tree.as_ref().zip(self.selected);
                let known = chosen.and_then(|(tree, id)| page::known(tree, level::Item::Node(id), cx));
                if let Some(known) = known {
                    known.toggle(cx);
                }
            }
            "escape" if self.chosen().is_some() && (!map || (self.zoom, self.depth) == (ROOT, 0)) => {
                self.select(None, cx)
            }
            "escape" => self.back(cx),
            "backspace" if map || self.mode == Mode::Blocks => self.back(cx),
            _ => {}
        }
    }

    fn whole(&self, narrow: bool, space: Option<gpui::Div>, body: AnyElement, cx: &Context<Self>) -> gpui::Div {
        let side_button = |d: gpui::Div, direction| {
            d.on_mouse_down(
                MouseButton::Navigate(direction),
                cx.listener(move |this, _, _, cx| {
                    if this.walked(direction, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
        };
        let d = side_button(div(), NavigationDirection::Back);
        side_button(d, NavigationDirection::Forward)
            .on_action(cx.listener(|this, _: &GoBack, _, cx| {
                if !this.walked(NavigationDirection::Back, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &GoForward, _, cx| {
                if !this.walked(NavigationDirection::Forward, cx) {
                    cx.propagate();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| this.key(e, window, cx)))
            .child(self.header(narrow, cx))
            .children(space)
            .child(body)
            .children(free_space::foot(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::testing::tree;
    use super::*;

    #[test]
    fn a_folder_is_offered_on_the_map_only_where_the_scan_went() {
        let mut scanned = tree(&[
            ("home", 0, Kind::Folder),
            ("home/sam", 0, Kind::Folder),
            ("home/sam/a", 5, Kind::Document),
            ("home/sam/nas", 0, Kind::Folder),
        ]);
        scanned.nodes[3].flags |= OTHER_FS;
        let at = |path: &str| node_at(&scanned, &scanned.root_path().join(path));
        assert_eq!(at("sam"), Some(1));
        assert_eq!(at("sam/nas"), None, "its contents were not looked at");
        assert_eq!(at("sam/a"), None, "a file is not a folder to open");
        assert_eq!(at("sam/new"), None, "made since the scan");
        assert_eq!(node_at(&scanned, Path::new("/elsewhere")), None);
    }

    /// Every test finds the scan of the same root, so one at a time.
    fn keep(scanned: Tree) -> std::sync::MutexGuard<'static, ()> {
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let turn = ONE.lock().unwrap_or_else(|e| e.into_inner());
        diskmap::store(Arc::new(scanned));
        turn
    }

    #[gpui::test]
    fn the_details_lie_over_the_list_where_there_is_no_room_beside_it(cx: &mut gpui::TestAppContext) {
        let mut scanned = tree(&[("home", 0, Kind::Folder), ("home/a", 5, Kind::Document)]);
        scanned.nodes[0].name = std::ffi::OsStr::new(DEFAULT_ROOT).into();
        let _kept = keep(scanned);
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::ui::theme::install(Default::default(), Default::default(), cx);
        });
        let live = cx.new(|_| Live::default());
        let feed = cx.new(|_| ProcessFeed::default());
        let (map, cx) = cx.add_window_view(|_, cx| DiskMap::new(live, feed, cx));
        map.update(cx, |map, cx| {
            map.set_mode(Mode::Largest, cx);
            map.select(Some(1), cx);
        });
        let taken = |width: f32, cx: &mut gpui::VisualTestContext| {
            cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(520.)));
            cx.run_until_parked();
            // the panel slides by the real clock
            std::thread::sleep(Duration::from_millis(200));
            map.read_with(cx, |map, cx| map.rail.read(cx).width())
        };
        assert_eq!(taken(1280., cx), gpui::px(RAIL.default));
        assert_eq!(
            taken(600., cx),
            gpui::px(0.),
            "over the list, which keeps the whole window"
        );
    }

    #[gpui::test]
    fn back_goes_through_the_folders_before_it_leaves_the_page(cx: &mut gpui::TestAppContext) {
        let mut scanned = tree(&[
            ("home", 0, Kind::Folder),
            ("home/sam", 0, Kind::Folder),
            ("home/sam/a", 5, Kind::Document),
            ("home/b", 5, Kind::Document),
        ]);
        scanned.nodes[0].name = std::ffi::OsStr::new(DEFAULT_ROOT).into();
        let _kept = keep(scanned);
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::ui::theme::install(Default::default(), Default::default(), cx);
        });
        let live = cx.new(|_| Live::default());
        let feed = cx.new(|_| ProcessFeed::default());
        let (map, cx) = cx.add_window_view(|_, cx| DiskMap::new(live, feed, cx));
        map.update(cx, |map, cx| map.set_mode(Mode::Map, cx));
        cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));
        cx.run_until_parked();
        let middle = gpui::point(gpui::px(800.), gpui::px(360.));
        let left = Rc::new(Cell::new(0));
        let leaving = left.clone();
        cx.update(|_, cx| {
            cx.on_action(move |_: &GoBack, _| leaving.set(leaving.get() + 1));
        });
        let at = |cx: &mut gpui::VisualTestContext| map.read_with(cx, |map, _| map.zoom);
        let press = |direction, cx: &mut gpui::VisualTestContext| {
            cx.simulate_mouse_move(middle, None, gpui::Modifiers::default());
            cx.simulate_mouse_down(middle, MouseButton::Navigate(direction), gpui::Modifiers::default());
            cx.run_until_parked();
        };

        map.update(cx, |map, cx| map.zoom_to(1, cx));
        cx.run_until_parked();
        press(NavigationDirection::Back, cx);
        assert_eq!(at(cx), ROOT, "the side button goes to the folder before");
        press(NavigationDirection::Forward, cx);
        assert_eq!(at(cx), 1);
        cx.dispatch_action(GoBack);
        assert_eq!((at(cx), left.get()), (ROOT, 0), "so do the keys");
        cx.dispatch_action(GoBack);
        assert_eq!(
            (at(cx), left.get()),
            (ROOT, 1),
            "from the first folder it leaves the page"
        );

        map.update(cx, |map, cx| map.zoom_to(1, cx));
        cx.run_until_parked();
        let beside = gpui::point(gpui::px(1265.), gpui::px(300.));
        cx.simulate_click(beside, gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(at(cx), ROOT, "a press beside the bubbles goes up");

        map.update(cx, |map, cx| {
            map.zoom_to(1, cx);
            map.set_mode(Mode::Largest, cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(GoBack);
        assert_eq!(
            left.get(),
            2,
            "the lists are of all folders, so Back is the app's there"
        );
    }

    #[test]
    fn a_long_scan_root_is_known_by_its_end() {
        assert_eq!(root_name(Path::new("/home"), 16), "/home");
        assert_eq!(root_name(Path::new("/run/media/sam/Backup 2026"), 16), "…/Backup 2026");
    }

    #[test]
    fn a_view_saved_by_another_version_still_opens_a_map() {
        for mode in Mode::ALL {
            assert_eq!(Mode::named(Some(mode.label())), mode);
        }
        assert_eq!(Mode::named(None), Mode::Map);
        assert_eq!(Mode::named(Some("Rings")), Mode::Map);
    }
}
