pub(crate) mod actions;
mod around;
mod bookmarks;
mod charts;
mod chips;
mod command;
mod compare;
mod explain;
mod export;
mod facets;
mod files;
mod findings;
mod gaps;
mod inspector;
mod kept;
mod lanes;
mod list;
mod menu;
pub(crate) mod model;
mod picker;
mod recorded;
mod report;
mod runs;
mod selection;
mod similar;
mod sources;
mod strip;
mod suggest;
#[cfg(test)]
pub(crate) mod testing;
pub(crate) mod toolbar;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gpui::{
    AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    ParentElement, Render, ScrollStrategy, SharedString, Styled, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use jiff::tz::TimeZone;
use journal::Entry;
use journal::findings::{FindingKind, Severity};
use journal::packages::{Manager, Transaction};

use self::menu::Verb;
use crate::data::dismissed::{Dismissed, Until, finding_key, seen_until};
use crate::data::logs::files::LogFilesPref;
use crate::data::logs::time::Stamp;
use crate::data::logs::{
    self as data, BootEnd, BootSummary, Bucket, CategoryCounts, Chosen, Fetcher, Field, Lane, People, Problem, Query,
    Reach, Scan, ScanState, Search, Split, Status, Stop, now_us, only, without_times,
};
use crate::data::prefs::prefs;
use crate::screens::processes::Icons;
use crate::ui::actions::{
    BookmarkRow, CopyRow, FollowLog, GoToTime, HideApp, NextError, NextFinding, OnlyApp, PreviousError,
    PreviousFinding, SelectAbove, SelectAll, SelectBelow, SelectRow,
};
use crate::ui::context::{Link, Subject};
use crate::ui::shell::paused;
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::theme;
use crate::ui::widgets::layout;
use crate::ui::widgets::range::{Period, Ranges, Scope, picked};
use crate::ui::widgets::rows::{LIST_CONTEXT, ListKey, list_key};
use crate::ui::widgets::sidebar::{self, Side, Sidebar, Toggled, Widths};
use crate::ui::widgets::timeline::Brush;
use charts::Charts;
use explain::Explanation;
use facets::Facets;
use gaps::Text;
use kept::{Back, Kept};
use model::{
    Controls, FACETS_KEY, FINDINGS_KEY, FacetsPref, FindingsPref, GAPS_KEY, GapsPref, Item, LANES_KEY, LanesPref,
    SAVED_KEY, Saved, SavedFilter, Span,
};
use recorded::{Ask, Recorded};
use selection::Several;
use similar::Similar;
use strip::Strip;
use suggest::Suggest;

const SIDEBAR: Widths = Widths::new(18.75 * BODY, 200., 360.);
const INSPECTOR: Widths = Widths::new(352., 280., 600.);
const BUCKETS: usize = 120;
const LANE_BUCKETS: usize = 240;
const POLL: Duration = Duration::from_millis(200);
const DEBOUNCE: Duration = Duration::from_millis(250);
const HOUR_US: u64 = 3600 * 1_000_000;
const LINE_CACHE: usize = 4096;
const LINE_CHARS: usize = 400;

/// One finding, or several folded together, as a card shows it, copied out of the index.
#[derive(Debug, Clone)]
struct Card {
    /// Places in [`data::Index::findings`], newest first, which is what [`Query::findings`] takes.
    members: Vec<usize>,
    kind: FindingKind,
    severity: Severity,
    title: String,
    evidence: String,
    count: usize,
    first_us: u64,
    last_us: u64,
    /// The process it is about, for a crash or OOM kill on its own.
    pid: Option<u32>,
    unit: Option<String>,
    /// What its members are about, each with up to when it has been seen once the card is dismissed.
    subjects: BTreeMap<String, Until>,
}

impl Card {
    /// The unit that failed and when it last did, which stay the same from one scan to the next.
    fn failing(&self) -> Option<(String, u64)> {
        runs::is_failure(self.kind).then(|| Some((self.unit.clone()?, self.last_us)))?
    }
}

/// What a computed [`View`] was computed from; a different key means it is out of date.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Key {
    scan: u64,
    query: u64,
    rows: usize,
    dropped: usize,
    hits: usize,
    settled: bool,
    lanes: bool,
    split: Option<Field>,
    dismissals: u64,
}

/// The query's results over the index, computed on the background executor whenever the query changes or the
/// index grows, so a frame never walks the index.
#[derive(Default)]
struct View {
    key: Key,
    items: Arc<Vec<Item>>,
    entries: u64,
    counts: CategoryCounts,
    buckets: Vec<Bucket>,
    /// Filled only while the lanes view is open.
    lanes: Arc<Vec<Lane>>,
    range: (u64, u64),
    /// The part of `range` the strip and the lanes draw, its end not included.
    across: (u64, u64),
    split: Option<Split>,
    boots: Vec<BootSummary>,
    /// The findings with an entry the query shows.
    cards: Vec<Card>,
    /// Those of the findings the query shows that the user dismissed.
    dismissed: Vec<Card>,
    /// How many more cards there are without the query.
    outside: usize,
    /// The card the query is narrowed to, whatever the rest of it says.
    chosen: Option<Card>,
    /// Every finding as a card of its own, by its place in [`data::Index::findings`].
    singles: Vec<Card>,
    tallies: Vec<(FindingKind, usize, usize)>,
    packages: Option<&'static str>,
    /// Accounts the query names that this computer does not know.
    unknown: Vec<Problem>,
    /// Account names by user id, for every user who wrote an entry.
    people: HashMap<u32, String>,
    /// Where the journal starts, when that is after the range does.
    starts_us: Option<u64>,
    files: Vec<data::files::FileRead>,
    /// Computed after the scan's first pass, so the findings and boot ends are in.
    scanned: bool,
}

struct Inspected {
    row: u32,
    entry: Option<Arc<Entry>>,
    transaction: Option<Transaction>,
    explanation: Option<Explanation>,
    error: Option<String>,
    /// The finding this entry is part of, by its place in [`data::Index::findings`].
    finding: Option<usize>,
    /// The process the entry is about: a crash's pid, or an OOM kill's victim.
    pid: Option<u32>,
}

impl Inspected {
    fn is_there(&self) -> bool {
        self.entry.is_some() || self.transaction.is_some()
    }
}

#[cfg(debug_assertions)]
#[derive(Default)]
struct Dev {
    select: Option<String>,
    finding: Option<usize>,
    hover: Option<usize>,
    /// `open`, `from|to` or `around|moment`, as typed into the range picker.
    picker: Option<String>,
    /// `backtrace` opens the selected crash's sheet; `restart` shows the restart confirmation, never running it;
    /// `nopolkit` shows what a restart without a polkit agent says.
    action: Option<String>,
    typed: Option<String>,
    /// `right,x,y`, `left,x,y`, `alt,x,y`, `ctrl,x,y`, `shift,x,y`, `move,x,y`, `drag,x,y,x,y` or `key,down`, separated by `;`.
    events: Option<String>,
}

/// A scan started while an older one's results are on screen; they stay until this one has enough to replace them.
struct Next {
    scan: Arc<Scan>,
    search: Option<Arc<Search>>,
    view: Option<View>,
}

/// A row to select once the scan reaches it, asked for by another screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    /// Waiting for the boot list to pick the scope.
    Scope(u64),
    Row(u64),
}

pub struct Logs {
    logs: data::Logs,
    scan: Arc<Scan>,
    search: Option<Arc<Search>>,
    next: Option<Next>,
    /// Until the first scan has been read, which is shown whole and at its newest entries.
    first: bool,
    /// The replaced scan's cards, kept until the scan on screen has its own.
    held: Option<Vec<Card>>,
    dismissed: Dismissed,
    /// How often it changed.
    dismissals: u64,
    /// The dismissed cards are on screen in place of the others.
    aside: bool,
    /// The latest scan started, which [`Logs::next`] holds until it is on screen.
    scan_gen: u64,
    query_gen: u64,
    span: Span,
    /// What was picked before the query's times took over.
    before: Span,
    /// The shared range as last followed or set here.
    seen: Option<Period>,
    /// [`Query::time_text`] of the times the span follows.
    times: String,
    /// Clock-change notes of the times the picker wrote, which the written text no longer shows.
    picked: Vec<String>,
    /// Set when a jump landed away from the time asked for.
    nearest: Option<SharedString>,
    picker: Option<picker::Picker>,
    picker_open: bool,
    /// Where a [`Span::Last`] scope starts, fixed when its scan began.
    from_us: u64,
    /// The whole query as text: [`Logs::chips`], then [`Logs::draft`].
    text: String,
    chips: String,
    draft: String,
    parsed: Query,
    controls: Controls,
    query: Query,
    view: View,
    computing: bool,
    watching: bool,
    status: Option<Status>,
    fetcher: Arc<Mutex<Option<Fetcher>>>,
    /// First lines by their entry's time and hash, which outlive the row ids of any one scan, with when they came.
    lines: HashMap<(u64, u64), Text>,
    wanted: Vec<u32>,
    in_flight: HashSet<u32>,
    selected: Option<u32>,
    several: Several,
    similar: Similar,
    marks: bookmarks::Marks,
    inspected: Option<Inspected>,
    /// Stops what is read for the selected row once another is selected.
    stop: Stop,
    reach: Reach,
    near: Option<around::Near>,
    about: runs::About,
    /// What was read of each failed unit, with the scan it was read for.
    failing: HashMap<(String, u64), (u64, runs::Failing)>,
    gaps: bool,
    measured: Option<gaps::Measured>,
    /// The inspector folded away by its toggle while something is selected.
    folded: bool,
    follow: bool,
    left: Entity<Sidebar>,
    right: Entity<Sidebar>,
    findings_collapsed: bool,
    findings_all: bool,
    boots_all: bool,
    saved: Vec<SavedFilter>,
    naming: Option<Entity<InputState>>,
    input: Option<Entity<InputState>>,
    /// Put [`Logs::text`] in the search field on the next frame, which has the window that takes.
    fill_input: bool,
    message: Option<Entity<TextareaState>>,
    message_row: Option<u32>,
    typed: u64,
    people: Arc<People>,
    facets: Facets,
    files: files::LogFiles,
    suggest: Suggest,
    list: UniformListScrollHandle,
    /// Scroll to the newest row once the next results are in.
    stick: bool,
    keys: FocusHandle,
    brush: Brush,
    strip: Strip,
    charts: Charts,
    /// The lane and bucket of the mark under the pointer.
    lane_hover: Option<(usize, usize)>,
    entry_rec: Option<Recorded>,
    finding_rec: Option<Recorded>,
    /// Readings before each boot end, by its time: `None` while read, `Some(None)` when history has nothing.
    readings: HashMap<u64, Option<Option<recorded::Last>>>,
    lanes_rec: Option<Recorded>,
    pending: Option<Pending>,
    back: Option<Back>,
    /// The copy button showing its feedback, by row.
    copied: Option<(u32, &'static str)>,
    restart: Option<(u32, actions::Restart)>,
    /// A restart failed because no polkit agent could ask for the password; later confirmations say so up front.
    no_agent: bool,
    /// [`data::Index::dropped`] when the row ids in hand were taken.
    dropped: usize,
    tz: TimeZone,
    #[cfg(debug_assertions)]
    dev: Dev,
}

impl Logs {
    pub fn new(kept: Option<Kept>, link: &Link, cx: &mut Context<Self>) -> Self {
        Icons::want(cx);
        let left = cx.new(|_| Sidebar::new("logs.left", Side::Left, SIDEBAR));
        let right = cx.new(|_| Sidebar::on_demand("logs.right", Side::Right, INSPECTOR).or_under());
        cx.subscribe(&right, |this: &mut Self, sidebar, _: &Toggled, cx| {
            // its own hide button folds it away just as the toolbar's toggle does
            let collapsed = sidebar.read(cx).collapsed();
            if collapsed == this.inspector_open() {
                this.folded = collapsed;
                cx.notify();
            }
        })
        .detach();
        let (saved, findings, lanes, facets, gaps, files) = {
            let p = prefs().lock().unwrap_or_else(PoisonError::into_inner);
            (
                p.get::<Saved>(SAVED_KEY).unwrap_or_default().filters,
                p.get::<FindingsPref>(FINDINGS_KEY).unwrap_or_default(),
                p.get::<LanesPref>(LANES_KEY).unwrap_or_default(),
                p.get::<FacetsPref>(FACETS_KEY).unwrap_or_default(),
                p.get::<GapsPref>(GAPS_KEY).unwrap_or_default(),
                p.get::<LogFilesPref>(LogFilesPref::KEY).unwrap_or_default(),
            )
        };
        let status = cx.background_executor().spawn(async { data::status() });
        cx.spawn(async move |this, cx| {
            let status = status.await;
            this.update(cx, |this, cx| {
                this.status = Some(status);
                // its banner takes room from the list, which would no longer be at its end
                this.stick |= this.list.is_scrolled_to_end() == Some(true);
                cx.notify();
            })
            .ok();
        })
        .detach();
        let mut logs = data::Logs::default();
        let now = now_us();
        #[cfg(debug_assertions)]
        let fresh = kept.is_none();
        let tz = TimeZone::system();
        let kept = kept.unwrap_or_default().at(link);
        // a moment, or times in the question, open at theirs
        let asks = |text: &str| Query::parse(text, now, &tz).window().is_some();
        let own = link.at_us.is_some() || matches!(&link.subject, Some(Subject::LogQuery(q)) if asks(q));
        let kept = kept.following(picked(Scope::Logs, cx), own, &tz);
        let (chips, draft) = chips::parted(&kept.text, &tz);
        let text = chips::joined(&chips, &draft);
        let parsed = Query::parse(&text, now, &tz);
        let before = match kept.span {
            Span::Exact { .. } => Span::ThisBoot,
            ref s => s.clone(),
        };
        let span = model::span_for(&parsed, &kept.span, &before, now);
        let scope = span.scope(now).with_files(files::asked(&parsed, 1));
        let controls = kept.controls(&scope);
        let from_us = start(&scope, now);
        let scan = logs.scan(scope);
        scan.set_follow(kept.follow);
        let mut this = Self {
            logs,
            scan,
            search: None,
            next: None,
            first: true,
            held: None,
            dismissed: Dismissed::load(),
            dismissals: 0,
            aside: false,
            scan_gen: 0,
            query_gen: 0,
            span,
            before,
            seen: kept.seen,
            times: parsed.time_text(&tz),
            picked: vec![],
            nearest: None,
            picker: None,
            picker_open: false,
            from_us,
            text,
            chips,
            draft,
            parsed,
            controls,
            query: Query::default(),
            view: View::default(),
            computing: false,
            watching: false,
            status: None,
            fetcher: Arc::default(),
            lines: HashMap::new(),
            wanted: vec![],
            in_flight: HashSet::new(),
            selected: None,
            several: Several::default(),
            similar: Similar::showing(kept.similar, kept.new),
            marks: Default::default(),
            inspected: None,
            stop: Stop::default(),
            reach: around::REACHES[0].0,
            near: None,
            about: Default::default(),
            failing: HashMap::new(),
            gaps: gaps.shown,
            measured: None,
            folded: kept.folded,
            follow: kept.follow,
            left,
            right,
            findings_collapsed: findings.collapsed,
            findings_all: false,
            boots_all: false,
            saved,
            naming: None,
            input: None,
            fill_input: false,
            message: None,
            message_row: None,
            typed: 0,
            people: Arc::default(),
            facets: Facets::load(&facets),
            files: files::LogFiles::load(files),
            suggest: Suggest::default(),
            list: UniformListScrollHandle::new(),
            stick: true,
            keys: cx.focus_handle(),
            brush: Brush::default(),
            strip: Strip::load(lanes.split.as_deref()),
            charts: Charts::load(&lanes),
            lane_hover: None,
            entry_rec: None,
            finding_rec: None,
            readings: HashMap::new(),
            lanes_rec: None,
            pending: None,
            back: None,
            copied: None,
            restart: None,
            no_agent: false,
            dropped: 0,
            tz,
            #[cfg(debug_assertions)]
            dev: Dev::default(),
        };
        #[cfg(debug_assertions)]
        if fresh {
            this.dev_setup(cx);
        }
        this.refilter(cx);
        if kept.files_open {
            this.open_files(cx);
        }
        if let Some(t_us) = kept.at_us {
            this.open_at(t_us, cx);
        } else {
            this.stick = kept.back.top_us.is_none();
            this.back = Some(kept.back);
        }
        this.recompute(cx);
        this.watch(cx);
        this.load_marks(cx);
        cx.observe_global::<Ranges>(Self::follow_range).detach();
        if export::saving(cx).is_some() {
            this.watch_saving(cx);
        }
        this
    }

    /// Screenshot aids: `SYSMAN_DEV_LOGS_QUERY` (search text), `_RANGE` (`5min` … `7day`), `_BOOT` (`-1`, …),
    /// `_FINDING` (the nth card, once the scan ends), `_SELECT` (`error`, or rows back from the newest),
    /// `_ACCESS=own` (read as if only the user's own journal were readable), `_COREDUMP=missing`, `_JOURNAL=none`,
    /// `_PACKAGES=dnf` (the "can't tell" notes), `_CAP` (a lower row cap), `_PICKER` (see [`Dev::picker`]), `_AT` (open at the entry this many seconds
    /// ago), `_HOVER` (hover the busiest mark of this lane), `_ACTION` (see [`Dev::action`]) and `_SWITCH`
    /// (`7day@6`: change to that range after so many seconds).
    /// `_FILES` opens the list of log files and this program in it, `_ROOT` is where they are looked for in place of `/`.
    /// `_TYPED` goes into the field and keeps the focus; `_GAPS` shows the times between rows, `_REACH` is the nth reach around the entry; `_EVENTS` (see [`Dev::events`]) are sent once the scan ends; `_SLOW` saves files slowly.
    /// `_SIMILAR` shows similar messages together: `1`, or those new since `boot`, `yesterday` or `update`.
    #[cfg(debug_assertions)]
    fn dev_setup(&mut self, cx: &mut Context<Self>) {
        use crate::ui::widgets::range::Range;
        let var = |name: &str| std::env::var(format!("SYSMAN_DEV_LOGS_{name}")).ok();
        if let Some(r) = var("RANGE") {
            let range = Range::ALL.into_iter().find(|x| x.label().replace(' ', "") == r);
            if let Some(range) = range {
                self.set_span(Span::Last(range), cx);
            }
        }
        if let Some(back) = var("BOOT").and_then(|b| b.trim_start_matches('-').parse::<usize>().ok()) {
            let boots = crate::data::logs::open_journal()
                .and_then(|mut j| j.boots())
                .unwrap_or_default();
            if let Some(b) = boots.len().checked_sub(back + 1).and_then(|i| boots.get(i)) {
                self.set_span(
                    if back == 0 {
                        Span::ThisBoot
                    } else {
                        Span::Boot(b.id.clone())
                    },
                    cx,
                );
            }
        }
        if let Some(text) = var("QUERY") {
            self.text = text;
            self.apply_text(cx);
        }
        if let Some(since) = var("SIMILAR") {
            self.similar.on = true;
            match since.as_str() {
                "boot" => self.new_since(similar::Since::Boot, cx),
                "yesterday" => self.new_since(similar::Since::Yesterday, cx),
                "update" => self.new_since(similar::Since::Update, cx),
                _ => {}
            }
        }
        if let Some(program) = var("FILES") {
            self.dev_files(program, cx);
        }
        self.dev.select = var("SELECT");
        self.dev.finding = var("FINDING").and_then(|f| f.parse().ok());
        self.dev.hover = var("HOVER").and_then(|l| l.parse().ok());
        self.dev.action = var("ACTION");
        self.dev.picker = var("PICKER");
        self.dev.typed = var("TYPED");
        self.dev.events = var("EVENTS");
        self.gaps |= var("GAPS").is_some();
        if let Some(n) = var("REACH").and_then(|n| n.parse::<usize>().ok()) {
            self.reach = around::REACHES[n].0;
        }
        if let Some(ago) = var("AT").and_then(|s| s.parse::<u64>().ok()) {
            self.open_at(now_us().saturating_sub(ago * 1_000_000), cx);
        }
        if let Some((r, after)) = var("SWITCH").as_deref().and_then(|s| s.split_once('@'))
            && let Some(range) = Range::ALL.into_iter().find(|x| x.label().replace(' ', "") == r)
            && let Ok(after) = after.parse::<f32>()
        {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs_f32(after)).await;
                this.update(cx, |this, cx| this.set_span(Span::Last(range), cx)).ok();
            })
            .detach();
        }
    }

    #[cfg(debug_assertions)]
    fn dev_apply(&mut self, cx: &mut Context<Self>) {
        if !self.view.key.settled {
            return;
        }
        if let Some(li) = self.dev.hover
            && let Some(lane) = self.view.lanes.get(li)
        {
            let busiest = lane.counts.iter().enumerate().max_by_key(|(_, c)| **c).map(|(b, _)| b);
            self.lane_hover = busiest.map(|b| (li, b));
        }
        if let Some(n) = self.dev.finding.take()
            && let Some(card) = self.view.cards.get(n)
        {
            self.set_finding(Some(card.members.clone()), cx);
            return;
        }
        let Some(how) = self.dev.select.take() else { return };
        let rows: Vec<u32> = self
            .view
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Entry(v) => Some(v.row),
                Item::BootEnd(_) => None,
            })
            .collect();
        let row = match how.parse::<usize>() {
            Ok(back) => rows.len().checked_sub(back + 1).map(|i| rows[i]),
            Err(_) => {
                let index = self.scan.index();
                rows.iter()
                    .rev()
                    .copied()
                    .find(|&r| index.row(r).is_some_and(|r| r.priority <= 3))
            }
        };
        if let Some(row) = row {
            self.select(Some(row), cx);
            self.reveal(row);
        }
    }

    #[cfg(debug_assertions)]
    fn dev_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view.key.settled
            && let Some(typed) = self.dev.picker.take()
        {
            self.open_picker(window, cx);
            self.type_in_picker(&typed, window, cx);
        }
        if self.view.key.settled
            && let Some(typed) = self.dev.typed.take()
            && let Some(input) = self.input.clone()
        {
            input.read(cx).focus_handle(cx).focus(window, cx);
            self.set_draft(typed.clone(), window, cx);
            self.typed(typed, window, cx);
        }
        if self.view.key.settled
            && let Some(events) = self.dev.events.take()
        {
            dev_events(events, window, cx);
        }
        let Some(i) = self.inspected.as_ref().filter(|i| Some(i.row) == self.selected) else {
            return;
        };
        match self.dev.action.take().as_deref() {
            Some("backtrace") => {
                if let Some(e) = i.entry.as_deref().filter(|e| actions::is_crash(e)) {
                    actions::open_backtrace(e, window, cx);
                }
            }
            Some("restart") => self.restart = Some((i.row, actions::Restart::Confirm)),
            Some("nopolkit") => {
                self.no_agent = true;
                self.restart = Some((i.row, actions::Restart::NoAgent));
            }
            _ => {}
        }
    }

    fn ensure_widgets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.is_none() {
            let text = self.draft.clone();
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Search, or type app: unit: user:")
                    .default_value(text)
            });
            cx.subscribe_in(
                &input,
                window,
                |this, input, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        let value = input.read(cx).value().to_string();
                        this.typed(value, window, cx);
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        this.open_suggestions(false, cx);
                        this.finish(true, window, cx);
                        this.apply_text(cx);
                    }
                    InputEvent::Focus => this.open_suggestions(true, cx),
                },
            )
            .detach();
            self.input = Some(input);
        }
        if std::mem::take(&mut self.fill_input)
            && let Some(input) = &self.input
        {
            let text = self.draft.clone();
            input.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        self.ensure_picker(window, cx);
        if self.message.is_none() {
            self.message = Some(cx.new(|cx| {
                let mut s = TextareaState::new(window, cx).auto_grow(1, 40);
                s.set_readonly(true, cx);
                s
            }));
        }
        let shown = self
            .inspected
            .as_ref()
            .filter(|i| Some(i.row) == self.selected)
            .map(|i| i.row);
        if shown != self.message_row
            && let Some(message) = &self.message
        {
            self.message_row = shown;
            let text = self
                .inspected
                .as_ref()
                .map(inspector::shown_message)
                .unwrap_or_default();
            message.update(cx, |s, cx| s.set_value(text, window, cx));
        }
    }

    fn debounce(&mut self, cx: &mut Context<Self>) {
        self.typed += 1;
        let typed = self.typed;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            this.update(cx, |this, cx| {
                if this.typed == typed && !this.half_typed(cx) {
                    this.apply_text(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn apply_text(&mut self, cx: &mut Context<Self>) {
        if self.read_text(cx) {
            // times taken out again give the others their live range back, not the whole boot
            if self.times.is_empty() && self.span == Span::ThisBoot {
                self.go_live(cx);
            } else {
                self.share(cx);
            }
        }
    }

    /// Takes the text as the query. `true` where the times in it changed, and with them the span.
    fn read_text(&mut self, cx: &mut Context<Self>) -> bool {
        self.typed += 1;
        self.adopt_text();
        let parsed = Query::parse(&self.text, now_us(), &self.tz);
        if parsed == self.parsed && parsed.time_notes() == self.parsed.time_notes() {
            return false;
        }
        let times = parsed.time_text(&self.tz);
        let files = parsed.only.files != self.parsed.only.files;
        self.parsed = parsed;
        if files {
            self.files.reach = 1;
        }
        if times == self.times {
            match files {
                true => self.rescan(cx),
                false => self.refilter(cx),
            }
            return false;
        }
        let had_none = self.times.is_empty();
        self.times = times;
        self.picked.clear();
        self.nearest = None;
        let span = model::span_for(&self.parsed, &self.span, &self.before, now_us());
        if had_none || !matches!(self.span, Span::Exact { .. }) {
            self.before = self.span.clone();
        }
        self.span = span;
        self.pending = self.parsed.around.map(|n| Pending::Row(n.at.us));
        self.rescan(cx);
        true
    }

    /// Puts `times` in the query in place of any it had.
    fn use_times(&mut self, times: &str, notes: Vec<String>, cx: &mut Context<Self>) {
        let rest = without_times(&self.text);
        self.edit(chips::joined(&rest, times), cx);
        self.picked = notes;
        cx.notify();
    }

    /// The time the cap banner offers the hour around: the oldest entry kept, unless the range is that narrow.
    fn hour_around(&self) -> Option<u64> {
        let (from, to) = self.view.range;
        let oldest = self.scan.index().rows().first().map(|r| r.t_us);
        oldest.filter(|_| to.saturating_sub(from) > HOUR_US)
    }

    fn show_hour_around(&mut self, us: u64, cx: &mut Context<Self>) {
        let us = us - us % 1_000_000;
        let bound = |us| data::time::write(&data::Moment::at(us), &self.tz);
        let times = format!(
            "since:{} until:{}",
            bound(us.saturating_sub(HOUR_US / 2)),
            bound(us + HOUR_US / 2)
        );
        self.use_times(&times, vec![], cx);
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let query = self.controls.apply(self.parsed.clone());
        if query == self.query {
            return;
        }
        let restart = query.search() != self.query.search();
        self.query = query;
        if restart {
            let search = self.logs.search(&self.query);
            match &mut self.next {
                Some(next) => next.search = search,
                None => self.search = search,
            }
        }
        self.query_gen += 1;
        self.stick = true;
        self.drop_several(cx);
        self.recompute(cx);
        self.watch(cx);
        cx.notify();
    }

    fn set_controls(&mut self, f: impl FnOnce(&mut Controls), cx: &mut Context<Self>) {
        f(&mut self.controls);
        self.refilter(cx);
    }

    fn set_finding(&mut self, finding: Option<Vec<usize>>, cx: &mut Context<Self>) {
        self.set_controls(|c| c.finding = finding, cx);
        match self
            .shown_card()
            .map(|c| Ask::over(secs(c.first_us), secs(c.last_us), c.pid))
        {
            Some(ask) => self.record(ask, |l| &mut l.finding_rec, cx),
            None => self.finding_rec = None,
        }
    }

    /// The cards "Worth a look" has on screen.
    fn listed(&self) -> &[Card] {
        match self.aside {
            true => &self.view.dismissed,
            false => &self.view.cards,
        }
    }

    /// The card the list is narrowed to: a folded one, or a single finding picked from the inspector.
    fn shown_card(&self) -> Option<&Card> {
        let shown = self.controls.finding.as_ref()?;
        self.view
            .cards
            .iter()
            .chain(&self.view.dismissed)
            .chain(&self.view.chosen)
            .find(|c| &c.members == shown)
            .or(match shown[..] {
                [one] => self.view.singles.get(one),
                _ => None,
            })
    }

    /// A boot end's evidence is what sysman last recorded before the cut, once read, as its last journal line
    /// rarely tells why.
    fn evidence(&self, card: &Card) -> String {
        if card.kind != FindingKind::BootWithoutShutdown {
            return self.failing_evidence(card).unwrap_or_else(|| card.evidence.clone());
        }
        match self.readings.get(&card.last_us) {
            Some(Some(Some(last))) => last.line(&self.tz),
            Some(Some(None)) => format!("Not recorded by sysman · {}", card.evidence),
            _ => card.evidence.clone(),
        }
    }

    fn read_readings(&mut self, cx: &mut Context<Self>) {
        let cuts: Vec<u64> = self
            .listed()
            .iter()
            .filter(|c| c.kind == FindingKind::BootWithoutShutdown && !self.readings.contains_key(&c.last_us))
            .map(|c| c.last_us)
            .collect();
        for cut in cuts {
            self.readings.insert(cut, None);
            let next = self.view.boots.iter().map(|b| b.first_us).filter(|&f| f > cut).min();
            let until = next.map_or(secs(cut) + 300, secs);
            let task = cx
                .background_executor()
                .spawn(async move { recorded::last_before(secs(cut) - 1800, until) });
            cx.spawn(async move |this, cx| {
                let last = task.await;
                this.update(cx, |this, cx| {
                    this.readings.insert(cut, Some(last));
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// Picks the scope holding `t_us` and selects the row nearest it once the scan gets there.
    fn open_at(&mut self, t_us: u64, cx: &mut Context<Self>) {
        self.pending = Some(Pending::Scope(t_us));
        let boots = cx.background_executor().spawn(async {
            crate::data::logs::open_journal()
                .and_then(|mut j| j.boots())
                .unwrap_or_default()
        });
        cx.spawn(async move |this, cx| {
            let boots = boots.await;
            this.update(cx, |this, cx| {
                if this.pending != Some(Pending::Scope(t_us)) {
                    return;
                }
                let at = boots.iter().position(|b| b.first_us <= t_us && t_us <= b.last_us);
                let span = match at {
                    Some(i) if i + 1 < boots.len() => Span::Boot(boots[i].id.clone()),
                    // the running boot, or a time no boot covers, which the running boot is the best guess for
                    _ => Span::ThisBoot,
                };
                this.pending = Some(Pending::Row(t_us));
                this.set_follow(false, cx);
                this.show_span(span, cx);
                this.settle_pending(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Selects the row nearest the asked-for time once the scan has read past it.
    fn settle_pending(&mut self, cx: &mut Context<Self>) {
        let Some(Pending::Row(t_us)) = self.pending else { return };
        // not the scan's own state: it can end before the rows it read last are in the view
        let running = !self.view.key.settled;
        if self.view.key.scan != self.scan_gen {
            return;
        }
        let exact = self.wanted_line();
        let nearest = {
            let index = self.scan.index();
            let reached = self
                .entry_rows()
                .last()
                .and_then(|(_, r)| index.row(r))
                .is_some_and(|r| r.t_us >= t_us);
            if running && !reached {
                return;
            }
            self.entry_rows()
                .filter_map(|(_, r)| index.row(r).map(|row| (r, row.t_us.abs_diff(t_us))))
                .min_by_key(|(_, d)| *d)
                .map(|(r, _)| r)
        };
        if let Some(row) = exact.or(nearest) {
            self.pending = None;
            self.marks.wanted = None;
            let got = self.scan.index().row(row).map(|r| r.t_us);
            let got = got.filter(|_| exact.is_none());
            self.nearest = got.and_then(|got| model::nearest_note(t_us, got)).map(Into::into);
            self.select(Some(row), cx);
            self.reveal(row);
        } else if !running {
            self.pending = None;
        }
    }

    /// CPU and temperature behind the lanes, re-read only when the scope has moved by more than a sliver.
    fn record_lanes(&mut self, cx: &mut Context<Self>) {
        let (from, to) = (secs(self.view.across.0), secs(self.view.across.1));
        if to <= from {
            return;
        }
        let fresh = self.lanes_rec.as_ref().is_some_and(|r| {
            let (a, b) = r.ask.span;
            a == from && (b - to).abs() <= (to - from) / 100
        });
        if !fresh {
            let ask = Ask {
                span: (from, to),
                marks: vec![],
                pid: None,
                points: LANE_BUCKETS as u32,
            };
            self.record(ask, |l| &mut l.lanes_rec, cx);
        }
    }

    /// A range picked here, which the other screens are given too.
    fn set_span(&mut self, span: Span, cx: &mut Context<Self>) {
        self.show_span(span, cx);
        self.share(cx);
    }

    fn show_span(&mut self, span: Span, cx: &mut Context<Self>) {
        self.nearest = None;
        // picking a range takes the place of the query's times
        if !self.times.is_empty() {
            self.text = without_times(&self.text);
            self.adopt_text();
            self.parsed = Query::parse(&self.text, now_us(), &self.tz);
            self.times.clear();
            self.picked.clear();
        } else if span == self.span {
            return;
        }
        self.span = span;
        self.rescan(cx);
    }

    fn rescan(&mut self, cx: &mut Context<Self>) {
        let now = now_us();
        let files = files::asked(&self.parsed, self.files.reach);
        let scope = self.span.scope(now).with_files(files);
        self.from_us = start(&scope, now);
        let scan = self.logs.scan(scope);
        scan.set_follow(self.follow);
        self.scan_gen += 1;
        self.back = None;
        self.drop_several(cx);
        // finding indexes and the strip's slice belong to the old index
        self.controls.finding = None;
        self.finding_rec = None;
        self.lane_hover = None;
        self.controls.window = None;
        self.query = self.controls.apply(self.parsed.clone());
        let search = self.logs.search(&self.query);
        self.next = Some(Next {
            scan,
            search,
            view: None,
        });
        self.recompute(cx);
        self.watch(cx);
        cx.notify();
    }

    /// The scan being read, whether or not its results are on screen yet.
    fn reading(&self) -> &Arc<Scan> {
        self.next.as_ref().map_or(&self.scan, |n| &n.scan)
    }

    fn searching(&self) -> Option<&Arc<Search>> {
        match &self.next {
            Some(n) => n.search.as_ref(),
            None => self.search.as_ref(),
        }
        .filter(|s| s.state().is_running())
    }

    /// Whether what is on screen is the older scan's, waiting for [`Logs::next`].
    fn stale(&self) -> bool {
        self.next.is_some()
    }

    /// The newer scan's view replaces the older one once it is complete: the scan reads oldest first, so the
    /// newest entries the list opens at come last.
    fn ready(&self, view: &View) -> bool {
        view.key.settled || self.view.items.is_empty() || self.first
    }

    fn offer(&mut self, view: View, cx: &mut Context<Self>) {
        if self.ready(&view) {
            self.promote(view, cx);
        } else if let Some(next) = &mut self.next {
            next.view = Some(view);
            cx.notify();
        }
    }

    /// Puts the newer scan on screen, keeping the selected entry when it has it too and the older scan's cards
    /// until its own findings are in.
    fn promote(&mut self, view: View, cx: &mut Context<Self>) {
        let Some(next) = self.next.take() else { return };
        let carried = self.selected.and_then(|r| carry(&self.scan, &next.scan, r));
        match (self.selected, carried) {
            (Some(_), None) => self.select(None, cx),
            (Some(old), Some(new)) => {
                self.selected = Some(new);
                if let Some(i) = self.inspected.as_mut().filter(|i| i.row == old) {
                    i.row = new;
                    i.finding = view
                        .scanned
                        .then(|| {
                            let index = next.scan.index();
                            index
                                .findings()
                                .iter()
                                .position(|f| f.entries.contains(&(new as usize)))
                        })
                        .flatten();
                }
                if self.message_row == Some(old) {
                    self.message_row = Some(new);
                }
                if let Some((r, _)) = &mut self.restart {
                    *r = new;
                }
                self.copied = None;
            }
            _ => {}
        }
        let listed = match self.aside {
            true => &mut self.view.dismissed,
            false => &mut self.view.cards,
        };
        self.held = (!view.scanned).then(|| std::mem::take(listed));
        self.scan = next.scan;
        self.search = next.search;
        self.fetcher = Arc::default();
        self.dropped = view.key.dropped;
        self.wanted.clear();
        self.in_flight.clear();
        self.stick = carried.is_none();
        self.apply_view(view, cx);
        if let Some(row) = carried {
            self.reveal(row);
        }
    }

    fn forget_rows(&mut self, cx: &mut Context<Self>) {
        self.wanted.clear();
        self.in_flight.clear();
        self.select(None, cx);
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        self.rescan(cx);
    }

    fn set_follow(&mut self, on: bool, cx: &mut Context<Self>) {
        self.follow = on;
        self.scan.set_follow(on);
        if let Some(next) = &self.next {
            next.scan.set_follow(on);
        }
        if on {
            self.stick = true;
            self.list.scroll_to_bottom();
        }
        self.watch(cx);
        cx.notify();
    }

    fn following(&self) -> bool {
        self.follow && self.span.reaches_now() && !self.follow_capped()
    }

    fn own_only(&self) -> bool {
        self.status
            .is_some_and(|s| s.access == journal::reader::Access::OwnOnly)
    }

    fn follow_capped(&self) -> bool {
        self.scan.state() == ScanState::FollowCapped
    }

    /// The scan and search the next view is computed from.
    fn target(&self) -> (&Arc<Scan>, Option<&Arc<Search>>) {
        match &self.next {
            Some(n) => (&n.scan, n.search.as_ref()),
            None => (&self.scan, self.search.as_ref()),
        }
    }

    fn key(&self) -> Key {
        let (scan, search) = self.target();
        let searching = search.is_some_and(|s| s.state().is_running());
        Key {
            scan: self.scan_gen,
            query: self.query_gen,
            rows: scan.index().len(),
            dropped: scan.index().dropped(),
            hits: search.map_or(0, |s| s.hits().len()),
            settled: !scan.state().is_running() && !searching,
            lanes: self.lanes_open(),
            split: self.strip.split.filter(|_| !self.lanes_open()),
            dismissals: self.dismissals,
        }
    }

    /// The key of the latest view computed for [`Logs::target`].
    fn latest(&self) -> Key {
        match &self.next {
            Some(n) => n.view.as_ref().map_or_else(Key::default, |v| v.key),
            None => self.view.key,
        }
    }

    fn recompute(&mut self, cx: &mut Context<Self>) {
        if self.computing {
            return;
        }
        self.computing = true;
        let key = self.key();
        let (scan, search) = self.target();
        let (scan, search, query, span, from) = (
            scan.clone(),
            search.cloned(),
            self.query.clone(),
            self.span.clone(),
            self.from_us,
        );
        let (people, dismissed) = (self.people.clone(), self.dismissed.clone());
        let task = cx
            .background_executor()
            .spawn(async move { compute(&scan, search.as_deref(), &query, &span, from, key, &people, &dismissed) });
        cx.spawn(async move |this, cx| {
            let view = task.await;
            this.update(cx, |this, cx| {
                this.computing = false;
                if view.key.scan != this.scan_gen {
                    this.recompute(cx);
                    return;
                }
                let now = this.key();
                let asked = |k: &Key| (k.query, k.lanes, k.split, k.dismissals);
                let requery = asked(&view.key) != asked(&now);
                if this.stale() {
                    this.offer(view, cx);
                } else {
                    this.apply_view(view, cx);
                }
                // growth is picked up by the poll at its own pace; a new query should not wait for it
                if requery {
                    this.recompute(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn apply_view(&mut self, view: View, cx: &mut Context<Self>) {
        let at_end = self.list.is_scrolled_to_end().unwrap_or(true);
        let fresh_query = view.key.query != self.view.key.query;
        self.view = view;
        self.settle_split();
        self.first &= !self.view.key.settled;
        if self.view.scanned {
            self.held = None;
            self.aside &= !self.view.dismissed.is_empty();
            if self.controls.finding.is_some() && self.shown_card().is_none() {
                self.set_finding(None, cx);
            }
            self.read_readings(cx);
            self.read_failing(cx);
        }
        match self.selected {
            // without the entry in it, a new query's list starts at its newest row
            Some(row) if fresh_query && self.reveal(row) => self.stick = false,
            _ if self.stick || (at_end && self.following()) => self.list.scroll_to_bottom(),
            _ => {}
        }
        if self.lanes_open() && !self.view.lanes.is_empty() {
            self.record_lanes(cx);
        }
        self.count_several(cx);
        self.settle_pending(cx);
        self.put_back(cx);
        self.count_facets(cx);
        self.count_chart(cx);
        self.count_suggestions(cx);
        self.read_similar(cx);
        #[cfg(debug_assertions)]
        self.dev_apply(cx);
        cx.notify();
    }

    /// Polls the scan and search while either runs or follows, recomputing as the index grows.
    fn watch(&mut self, cx: &mut Context<Self>) {
        if self.watching {
            return;
        }
        self.watching = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let go = this.update(cx, |this, cx| this.poll(cx)).unwrap_or(false);
                if !go {
                    break;
                }
            }
        })
        .detach();
    }

    fn poll(&mut self, cx: &mut Context<Self>) -> bool {
        let dropped = self.scan.index().dropped();
        if dropped != self.dropped {
            self.dropped = dropped;
            self.forget_rows(cx);
        }
        let key = self.key();
        self.target().0.set_hidden(paused(cx));
        let state = self.target().0.state();
        if key != self.latest() {
            self.recompute(cx);
        }
        if state.is_running() || self.searching().is_some() {
            // the progress line moves even when no batch landed
            cx.notify();
        }
        let live = state.is_running() || state.is_following() || !key.settled || self.computing || key != self.latest();
        if !live {
            self.watching = false;
        }
        live
    }

    fn select(&mut self, row: Option<u32>, cx: &mut Context<Self>) {
        if row == self.selected {
            return self.drop_several(cx);
        }
        self.several = Several::default();
        self.focus_row(row, cx);
    }

    /// Moves the row the keys start from, and leaves those picked as they are.
    fn focus_row(&mut self, row: Option<u32>, cx: &mut Context<Self>) {
        if row == self.selected {
            return;
        }
        self.selected = row;
        self.inspected = None;
        self.stop.set();
        self.stop = Stop::default();
        self.near = None;
        self.about = Default::default();
        self.restart = None;
        self.entry_rec = None;
        if row.is_some() {
            self.stick = false;
        }
        self.read_selected(cx);
        self.sync_inspector(cx);
        cx.notify();
    }

    fn read_selected(&mut self, cx: &mut Context<Self>) {
        let unread = self
            .selected
            .filter(|_| self.inspected.is_none() && !self.several.many());
        if let Some(row) = unread {
            self.inspect(row, cx);
        }
    }

    fn has_details(&self) -> bool {
        !self.similar.on && (self.selected.is_some() || self.several.many())
    }

    fn inspector_open(&self) -> bool {
        self.has_details() && !self.folded
    }

    fn sync_inspector(&mut self, cx: &mut Context<Self>) {
        let open = self.inspector_open();
        self.right.update(cx, |s, cx| s.set_collapsed(!open, cx));
    }

    fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        self.folded = !self.folded;
        self.sync_inspector(cx);
        cx.notify();
    }

    fn inspect(&mut self, row: u32, cx: &mut Context<Self>) {
        let (scan, fetcher) = (self.scan.clone(), self.fetcher.clone());
        let stop = self.stop.clone();
        let task = cx
            .background_executor()
            .spawn(async move { read_entry(scan, &fetcher, row, &stop) });
        let scan = self.scan.clone();
        cx.spawn(async move |this, cx| {
            let inspected = task.await;
            this.update(cx, |this, cx| {
                if Arc::ptr_eq(&this.scan, &scan) && this.selected == Some(row) {
                    let t = this.scan.index().row(row).map(|r| secs(r.t_us));
                    if let Some(t) = t.filter(|_| inspected.transaction.is_none()) {
                        this.record(Ask::around(t, inspected.pid), |l| &mut l.entry_rec, cx);
                    }
                    this.inspected = Some(inspected);
                    this.read_near(cx);
                    this.read_about(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Asks for the messages of the rows on screen; only the latest ask is kept, so a fast scroll does not queue
    /// up every row it passed.
    fn want_lines(&mut self, rows: Vec<(u32, (u64, u64))>, cx: &mut Context<Self>) {
        self.wanted = rows
            .into_iter()
            .filter(|(r, key)| !self.lines.contains_key(key) && !self.in_flight.contains(r))
            .map(|(r, _)| r)
            .collect();
        self.fetch_lines(cx);
    }

    fn fetch_lines(&mut self, cx: &mut Context<Self>) {
        if !self.in_flight.is_empty() || self.wanted.is_empty() {
            return;
        }
        let rows = std::mem::take(&mut self.wanted);
        self.in_flight.extend(rows.iter().copied());
        let (scan, fetcher) = (self.scan.clone(), self.fetcher.clone());
        let task = cx
            .background_executor()
            .spawn(async move { read_lines(scan, &fetcher, &rows) });
        let scan = self.scan.clone();
        cx.spawn(async move |this, cx| {
            let lines = task.await;
            this.update(cx, |this, cx| {
                if this.lines.len() > LINE_CACHE {
                    this.lines.clear();
                }
                let now = Instant::now();
                let texts = lines.into_iter().map(|(key, line, boot)| {
                    let text = Text { line, boot, at: now };
                    (key, text)
                });
                this.lines.extend(texts);
                if Arc::ptr_eq(&this.scan, &scan) {
                    this.in_flight.clear();
                    this.fetch_lines(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn entry_rows(&self) -> impl Iterator<Item = (usize, u32)> + '_ {
        self.view.items.iter().enumerate().filter_map(|(i, item)| match item {
            Item::Entry(v) => Some((i, v.row)),
            Item::BootEnd(_) => None,
        })
    }

    fn reveal(&self, row: u32) -> bool {
        let at = self.entry_rows().find(|(_, r)| *r == row);
        if let Some((i, _)) = at {
            self.list.scroll_to_item(i, ScrollStrategy::Center);
        }
        at.is_some()
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some((i, row)) = self.row_from(self.selected, by) {
            self.move_to(row, cx);
            self.list.scroll_to_item(i, ScrollStrategy::Nearest);
        }
    }

    /// The next error from the selected line in that direction, else from the end that direction starts at.
    fn step_error(&mut self, by: isize, cx: &mut Context<Self>) {
        let rows: Vec<(usize, u32)> = self.entry_rows().collect();
        let at = self.selected.and_then(|s| rows.iter().position(|(_, r)| *r == s));
        let found = {
            let index = self.scan.index();
            let error = |(_, row): &&(usize, u32)| index.row(*row).is_some_and(|r| r.priority <= 3);
            match by > 0 {
                true => rows.iter().skip(at.map_or(0, |i| i + 1)).find(error).copied(),
                false => rows[..at.unwrap_or(rows.len())].iter().rev().find(error).copied(),
            }
        };
        if let Some((i, row)) = found {
            self.move_to(row, cx);
            self.list.scroll_to_item(i, ScrollStrategy::Center);
        }
    }

    fn step_finding(&mut self, by: isize, cx: &mut Context<Self>) {
        let shown = self.controls.finding.as_ref();
        let cards = self.listed();
        let at = shown.and_then(|shown| cards.iter().position(|c| &c.members == shown));
        let to = match at {
            Some(i) => i.saturating_add_signed(by),
            None if by > 0 => 0,
            None => cards.len().saturating_sub(1),
        };
        if let Some(members) = cards.get(to).map(|c| c.members.clone())
            && at != Some(to)
        {
            self.set_finding(Some(members), cx);
        }
    }

    fn choose_app(&mut self, verb: Verb, cx: &mut Context<Self>) {
        let choices = self.selected.map(|row| self.row_choices(row));
        if let Some(app) = choices.and_then(|c| c.into_iter().next()) {
            self.choose(verb, &app, cx);
        }
    }

    fn set_findings_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        self.findings_collapsed = collapsed;
        prefs()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set(FINDINGS_KEY, &FindingsPref { collapsed });
        cx.notify();
    }

    fn save_filters(&self) {
        prefs().lock().unwrap_or_else(PoisonError::into_inner).set(
            SAVED_KEY,
            &Saved {
                filters: self.saved.clone(),
            },
        );
    }

    fn typing(&self, window: &Window, cx: &gpui::App) -> bool {
        [self.input.as_ref(), self.naming.as_ref(), self.facets.search()]
            .into_iter()
            .flatten()
            .any(|i| i.read(cx).focus_handle(cx).contains_focused(window, cx))
            || self.note_focused(window, cx)
    }
}

#[cfg(debug_assertions)]
fn dev_events(events: String, window: &mut Window, cx: &mut Context<Logs>) {
    use gpui::{Keystroke, Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point, px};
    let send = async move |_: gpui::WeakEntity<Logs>, cx: &mut gpui::AsyncWindowContext| {
        for event in events.split(';') {
            cx.background_executor().timer(Duration::from_millis(600)).await;
            let parts: Vec<&str> = event.split(',').collect();
            let at = |i: usize| parts.get(i).and_then(|n| n.parse().ok()).map_or(px(0.), px);
            let (position, button) = match parts[0] {
                "key" => {
                    if let Some(key) = parts.get(1).and_then(|k| Keystroke::parse(k).ok()) {
                        cx.update(|window, cx| window.dispatch_keystroke(key, cx)).ok();
                    }
                    continue;
                }
                "right" => (point(at(1), at(2)), Some(MouseButton::Right)),
                "left" | "alt" | "ctrl" | "shift" => (point(at(1), at(2)), Some(MouseButton::Left)),
                _ => (point(at(1), at(2)), None),
            };
            if parts[0] == "drag" {
                let to = point(at(3), at(4));
                let (button, modifiers) = (MouseButton::Left, Modifiers::default());
                let drag = [
                    PlatformInput::MouseDown(MouseDownEvent {
                        button,
                        position,
                        modifiers,
                        click_count: 1,
                        first_mouse: false,
                    }),
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: to,
                        modifiers,
                        pressed_button: Some(button),
                    }),
                    PlatformInput::MouseUp(MouseUpEvent {
                        button,
                        position: to,
                        modifiers,
                        click_count: 1,
                    }),
                ];
                for input in drag {
                    cx.update(|window, cx| window.dispatch_event(input, cx)).ok();
                }
                continue;
            }
            let modifiers = Modifiers {
                alt: parts[0] == "alt",
                control: parts[0] == "ctrl",
                shift: parts[0] == "shift",
                ..Default::default()
            };
            let mut inputs = vec![PlatformInput::MouseMove(MouseMoveEvent {
                position,
                modifiers,
                pressed_button: None,
            })];
            if let Some(button) = button {
                inputs.push(PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                }));
                inputs.push(PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position,
                    modifiers,
                    click_count: 1,
                }));
            }
            for input in inputs {
                cx.update(|window, cx| window.dispatch_event(input, cx)).ok();
            }
        }
    };
    cx.spawn_in(window, send).detach();
}

/// The query's results over the index. Hits are copied out first: holding the search's lock while waiting on
/// the index's could deadlock with the search thread, which takes them the other way round.
#[allow(clippy::too_many_arguments)]
fn compute(
    scan: &Scan,
    search: Option<&Search>,
    q: &Query,
    span: &Span,
    from_us: u64,
    key: Key,
    people: &People,
    dismissed: &Dismissed,
) -> View {
    let now = now_us();
    let scanned = !scan.state().is_running();
    let hits: Option<Vec<u32>> = search.map(|s| s.hits().clone());
    let hits = hits.as_deref();
    let index = scan.index();
    let matches = index.matching(q, hits);
    let counts = index.category_counts(q, hits);
    let boots = index.boot_summaries();
    let first = index.rows().first().map_or(now, |r| r.t_us);
    let range = match span {
        Span::Last(_) => (from_us, now),
        Span::ThisBoot => (boots.iter().find(|b| b.current).map_or(first, |b| b.first_us), now),
        Span::Boot(id) => boots
            .iter()
            .find(|b| &b.id == id)
            .map_or((first, now), |b| (b.first_us, b.last_us + 1)),
        &Span::Exact { from_us, to_us } => (if from_us == 0 { first } else { from_us }, to_us.unwrap_or(now)),
    };
    let asked_from = match span {
        Span::Last(_) | Span::Exact { .. } => Some(range.0),
        _ => None,
    };
    let starts_us = boots
        .first()
        .map(|b| b.first_us)
        .filter(|&s| scanned && asked_from.is_some_and(|from| s > from));
    let from = q.since.map_or(range.0, |m| m.us.max(range.0));
    let to = q.until.map_or(range.1, |m| m.us.min(range.1));
    let across = (from, to.max(from) + 1);
    let bars = data::buckets_in(across, BUCKETS);
    let buckets = index.histogram(q, hits, across.0, across.1, bars);
    let split = key.split.map(|f| index.split(f, q, hits, across, bars));
    let lanes = if key.lanes {
        let marks = data::buckets_in(across, LANE_BUCKETS);
        Arc::new(index.lanes(q, hits, across.0, across.1, marks))
    } else {
        Arc::default()
    };
    let by_id: HashMap<&str, usize> = boots.iter().enumerate().map(|(i, b)| (b.id.as_str(), i)).collect();
    let items = model::items(
        &matches.rows,
        |r| index.row(r).and_then(|r| by_id.get(index.boot_id(r)).copied()),
        |b| !boots[b].current && boots[b].end != BootEnd::Running,
    );
    let findings = index.findings();
    let mut any = q.clone();
    any.findings = None;
    let inside = index.findings_shown(&any, hits);
    let seen = |&i: &usize| dismissed.hides_event(&finding_key(&findings[i]), findings[i].last_us);
    let (old, new): (Vec<_>, Vec<_>) = model::grouped(findings)
        .into_iter()
        .map(|members| members.into_iter().partition::<Vec<_>, _>(seen))
        .unzip();
    let within = |groups: Vec<Vec<usize>>| {
        let groups = groups
            .into_iter()
            .map(|m| m.into_iter().filter(|&i| inside[i]).collect());
        let groups = groups.filter(|m: &Vec<usize>| !m.is_empty());
        groups.map(|members| card(findings, members)).collect::<Vec<_>>()
    };
    let all = new.iter().filter(|m| !m.is_empty()).count();
    let cards = within(new);
    let outside = all - cards.len();
    let known = |m: &&Vec<usize>| !m.is_empty() && m.iter().all(|&i| i < findings.len());
    let chosen = q.findings.as_ref().filter(known).map(|m| card(findings, m.clone()));
    let singles = (0..findings.len()).map(|i| card(findings, vec![i])).collect();
    let packages = index.transactions().first().map(|t| match t.manager {
        Manager::Pacman => "pacman.log",
        Manager::Dpkg => "dpkg.log",
        Manager::Apt => "apt history",
        Manager::Dnf => "dnf history",
        Manager::Zypp => "zypper history",
        Manager::Nix => "Nix generations",
    });
    View {
        key,
        items: Arc::new(items),
        entries: matches.entries,
        counts,
        buckets,
        lanes,
        range,
        across,
        split,
        tallies: model::tallies(findings),
        boots,
        cards,
        dismissed: within(old),
        outside,
        chosen,
        singles,
        packages,
        unknown: q.unknown_names(),
        people: people.of(index.uids()),
        starts_us,
        files: scan.files(),
        scanned,
    }
}

/// `members` are newest first, as [`model::grouped`] gives them.
fn card(findings: &[journal::findings::Finding], members: Vec<usize>) -> Card {
    let f = &findings[members[0]];
    let same: Vec<usize> = members
        .iter()
        .copied()
        .filter(|&i| findings[i].kind == f.kind)
        .collect();
    let events = same.iter().map(|&i| findings[i].count).sum();
    let folded = same.len() > 1;
    Card {
        kind: f.kind,
        severity: f.severity,
        title: if folded {
            model::folded_title(f, same.len(), events)
        } else {
            f.title.clone()
        },
        evidence: match data::end_note(f) {
            Some(note) if f.kind == FindingKind::BootWithoutShutdown => format!("{} · {note}", f.evidence),
            _ => f.evidence.clone(),
        },
        count: events,
        first_us: members
            .iter()
            .map(|&i| findings[i].first_us)
            .min()
            .unwrap_or(f.first_us),
        last_us: f.last_us,
        pid: if folded { None } else { victim(f) },
        unit: f.data.get("unit").cloned(),
        // oldest first, so that the newest of each says up to when
        subjects: members
            .iter()
            .rev()
            .map(|&i| (finding_key(&findings[i]), seen_until(&findings[i])))
            .collect(),
        members,
    }
}

fn secs(us: u64) -> i64 {
    (us / 1_000_000) as i64
}

fn victim(f: &journal::findings::Finding) -> Option<u32> {
    matches!(f.kind, FindingKind::Crash | FindingKind::OomKill)
        .then(|| f.data.get("pid")?.parse().ok())
        .flatten()
}

fn with_fetcher<T>(
    scan: Arc<Scan>,
    fetcher: &Mutex<Option<Fetcher>>,
    f: impl FnOnce(&mut Fetcher) -> T,
) -> anyhow::Result<T> {
    let mut slot = fetcher.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.is_none() {
        *slot = Some(Fetcher::new(scan));
    }
    Ok(f(slot.as_mut().expect("set above")))
}

/// The same entry in another scan's index, found by its time and hash.
fn carry(from: &Scan, to: &Scan, row: u32) -> Option<u32> {
    let key = from.index().row(row).map(line_key)?;
    find(&to.index(), key)
}

fn find(index: &data::Index, key: (u64, u64)) -> Option<u32> {
    let at = index.rows().iter().position(|r| line_key(r) == key)?;
    u32::try_from(at).ok()
}

fn start(scope: &data::Scope, now: u64) -> u64 {
    match scope.span {
        data::Span::Range { from_us, .. } => from_us,
        data::Span::Boot(_) => now,
    }
}

pub(super) fn line_key(row: &data::Row) -> (u64, u64) {
    (row.t_us, row.hash)
}

type Read = ((u64, u64), SharedString, Option<(u128, u64)>);

fn read_lines(scan: Arc<Scan>, fetcher: &Mutex<Option<Fetcher>>, rows: &[u32]) -> Vec<Read> {
    let keys: HashMap<u32, (u64, u64)> = {
        let index = scan.index();
        rows.iter()
            .filter_map(|&r| Some((r, line_key(index.row(r)?))))
            .collect()
    };
    let packages: Vec<(u32, String)> = {
        let index = scan.index();
        rows.iter()
            .filter_map(|&r| {
                index
                    .row(r)
                    .and_then(|row| index.transaction(row))
                    .map(|t| (r, model::transaction_line(t)))
            })
            .collect()
    };
    let journal: Vec<u32> = rows
        .iter()
        .copied()
        .filter(|r| !packages.iter().any(|(p, _)| p == r))
        .collect();
    let mut out: Vec<(u32, SharedString, _)> = packages.into_iter().map(|(r, s)| (r, s.into(), None)).collect();
    let read = with_fetcher(scan, fetcher, |f| {
        journal
            .iter()
            .map(|&r| {
                let (line, boot) = match f.entry(r) {
                    Ok(Some(e)) => (first_line(e.message()), Stamp::of(&e).boot),
                    Ok(None) => ("(no longer in the journal)".into(), None),
                    Err(e) => (format!("(could not read: {e})"), None),
                };
                (r, SharedString::from(line), boot)
            })
            .collect::<Vec<_>>()
    });
    match read {
        Ok(lines) => out.extend(lines),
        Err(e) => out.extend(
            journal
                .iter()
                .map(|&r| (r, format!("(could not open the journal: {e})").into(), None)),
        ),
    }
    out.into_iter()
        .filter_map(|(r, line, boot)| Some((*keys.get(&r)?, line, boot)))
        .collect()
}

fn first_line(message: &str) -> String {
    let message = model::plain(message);
    let line = message.trim_start().lines().next().unwrap_or("").trim_end();
    let mut out: String = line.chars().take(LINE_CHARS).collect();
    if out.len() < line.len() || message.contains('\n') {
        out.push('…');
    }
    out
}

fn read_entry(scan: Arc<Scan>, fetcher: &Mutex<Option<Fetcher>>, row: u32, stop: &Stop) -> Inspected {
    let (transaction, finding, victim) = {
        let index = scan.index();
        let findings = index.findings();
        let finding = findings.iter().position(|f| f.entries.contains(&(row as usize)));
        (
            index.row(row).and_then(|r| index.transaction(r)).cloned(),
            finding,
            finding.and_then(|f| victim(&findings[f])),
        )
    };
    let mut out = Inspected {
        row,
        entry: None,
        transaction,
        explanation: None,
        error: None,
        finding,
        pid: victim,
    };
    if out.transaction.is_some() {
        return out;
    }
    let read = with_fetcher(scan, fetcher, |f| -> anyhow::Result<_> {
        // a held arrow key leaves a queue of rows no one looks at any more
        anyhow::ensure!(!stop.is_set(), "another entry was selected");
        Ok((f.entry(row)?, f.catalog(row).ok().flatten()))
    });
    match read.and_then(|r| r) {
        Ok((entry, catalog)) => {
            let pid = entry.as_ref().and_then(|e| e.get("COREDUMP_PID")?.parse().ok());
            out.pid = pid.or(out.pid);
            out.entry = entry;
            out.explanation = catalog.as_deref().and_then(explain::parse);
        }
        Err(e) => out.error = Some(format!("{e:#}")),
    }
    out
}

impl Render for Logs {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_widgets(window, cx);
        self.ensure_note(window, cx);
        layout::place(Some(&self.left), Some(&self.right), window, cx);
        #[cfg(debug_assertions)]
        self.dev_action(window, cx);
        let toolbar = self.toolbar(window, cx).into_any_element();
        let banner = self.banner(cx);
        let sources = sidebar::showing(&self.left, cx).then(|| self.sources(cx).into_any_element());
        let sources = sidebar::sidebar(&self.left, sources, window, cx);
        let header = self.header(window, cx).into_any_element();
        let lines = !self.similar.on;
        let findings = lines.then(|| self.findings(window, cx)).flatten();
        let strip = self.over_time(window, cx);
        let strip = div().flex_shrink_0().relative().child(strip).when(self.stale(), |d| {
            d.opacity(list::STALE)
                .child(div().id("logs-strip-stale").absolute().inset_0().occlude())
        });
        let group = self.finding_header(cx);
        let list = match lines {
            true => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .children(self.back_to_similar(cx))
                .child(self.list(cx))
                .into_any_element(),
            false => self.similar(window, cx),
        };
        let inspector = sidebar::showing(&self.right, cx).then(|| self.inspector(cx));
        let inspector = sidebar::sidebar(&self.right, inspector, window, cx);
        let under = self.right.read(cx).is_under();
        let (below, beside) = if under {
            (Some(inspector), None)
        } else {
            (None, Some(inspector))
        };
        // both have their use before an entry is chosen, and a short window has no room for them with its details
        let whole = !(under && charts::short(window));
        let status = self.status_bar(cx).into_any_element();
        let t = theme(cx);
        let keys = self.keys.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(t.window)
            .track_focus(&self.keys)
            .key_context(LIST_CONTEXT)
            .on_action(cx.listener(|this, _: &GoToTime, window, cx| this.open_picker(window, cx)))
            .when(self.span.reaches_now() && !self.follow_capped(), |d| {
                d.on_action(cx.listener(|this, _: &FollowLog, _, cx| this.set_follow(!this.follow, cx)))
            })
            .when(lines && !self.listed().is_empty(), |d| {
                d.on_action(cx.listener(|this, _: &NextFinding, _, cx| this.step_finding(1, cx)))
                    .on_action(cx.listener(|this, _: &PreviousFinding, _, cx| this.step_finding(-1, cx)))
            })
            .when(lines && self.selected.is_some(), |d| {
                d.on_action(cx.listener(|this, _: &HideApp, _, cx| this.choose_app(Verb::Hide, cx)))
                    .on_action(cx.listener(|this, _: &OnlyApp, _, cx| this.choose_app(Verb::Only, cx)))
            })
            .when(lines, |d| {
                d.on_action(cx.listener(|this, _: &NextError, _, cx| this.step_error(1, cx)))
                    .on_action(cx.listener(|this, _: &PreviousError, _, cx| this.step_error(-1, cx)))
            })
            .when(lines, |d| {
                d.on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
                    .on_action(cx.listener(|this, _: &SelectAbove, _, cx| this.extend_by(-1, cx)))
                    .on_action(cx.listener(|this, _: &SelectBelow, _, cx| this.extend_by(1, cx)))
            })
            .when(!lines, |d| {
                d.on_action(cx.listener(|this, _: &CopyRow, _, cx| {
                    this.similar_key(ListKey::Copy, cx);
                }))
            })
            .when(lines && self.selected.is_some(), |d| {
                d.on_action(cx.listener(|this, _: &SelectRow, _, cx| this.mark_row(cx)))
                    .on_action(cx.listener(|this, _: &BookmarkRow, window, cx| this.toggle_mark(window, cx)))
            })
            .when(self.has_details(), |d| {
                d.on_action(cx.listener(|this, _: &CopyRow, window, cx| this.copy_selected(window, cx)))
            })
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if this.typing(window, cx) {
                    return;
                }
                match list_key(e) {
                    Some(key) if this.similar.on => {
                        if !this.similar_key(key, cx) {
                            return;
                        }
                    }
                    Some(ListKey::Close) if this.has_details() => this.select(None, cx),
                    Some(ListKey::Step(by)) if e.keystroke.modifiers.shift => this.extend_by(by, cx),
                    Some(ListKey::Step(by)) => this.step(by, cx),
                    Some(ListKey::Open) if this.keys.is_focused(window) && this.has_details() && this.folded => {
                        this.toggle_inspector(cx)
                    }
                    Some(ListKey::Menu) if this.has_details() => crate::ui::widgets::rows::open_menu(window),
                    Some(ListKey::Copy) if this.has_details() => this.copy_selected(window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(toolbar)
            .children(self.problem_line(cx))
            .children(banner)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(sources)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            // so the arrow keys and Escape reach this screen after a row is clicked
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| keys.focus(window, cx))
                            .child(header)
                            // above what a slice adds or takes away, or it would move under the pointer
                            .children(whole.then_some(strip))
                            .children(findings.filter(|_| whole))
                            .children(group)
                            .child(list)
                            .children(below),
                    )
                    .children(beside),
            )
            .child(status)
    }
}

fn scan_failed(state: &ScanState) -> Option<&str> {
    match state {
        ScanState::Failed(e) => Some(e),
        _ => None,
    }
}
