use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, HighlightStyle, InteractiveElement, IntoElement, ParentElement,
    ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, StyledText, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Selectable, Sizable};
use gpui_kit_assets::IconName;

use super::list::{DATED_TIME_WIDTH, SOURCE_WIDTH, TIME_WIDTH, divider, priority_label, priority_tone};
use super::menu::{Choice, choice_menu};
use super::model::{self, Level, Span, clock, thousands};
use super::strip::{ERRORS_LEAST, levels, progress_line};
use super::{Logs, chips, scan_failed};
use crate::data::logs::similar::{self as data, Group, Groups, New, Progress, WARNING};
use crate::data::logs::time::{self, write};
use crate::data::logs::{Chosen, Moment, Part, Query, now_us, without_times};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::hairline_bottom;
use crate::ui::widgets::mark::row_mark;
use crate::ui::widgets::rows::{ListKey, ROW, cell, row, rows, step};
use crate::ui::widgets::state::{State, reading, spinner, state};
use crate::ui::widgets::table::{Col, fitting, toggle_sort};
use crate::ui::widgets::text::{caption, footnote, mono};
use crate::ui::widgets::timeline::rooted_bars;

const WAIT: Duration = Duration::from_millis(250);
const CHART: f32 = 14.;
const MARKS_FADED: f32 = 0.55;
/// What a row takes besides its columns, and the space beside each of those.
const EDGES: f32 = 41.;
const GAP: f32 = 10.;
const DAY_AND_TIME: &str = "%b %-d %H:%M";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Since {
    Boot,
    Yesterday,
    Update,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    Count,
    Chart,
    Source,
    Message,
    First,
    Last,
}

impl Column {
    const ALL: [Column; 6] = [
        Column::Count,
        Column::Chart,
        Column::Source,
        Column::Message,
        Column::First,
        Column::Last,
    ];
    const NEEDED: [Column; 6] = [
        Column::Message,
        Column::Count,
        Column::Source,
        Column::Chart,
        Column::Last,
        Column::First,
    ];
    const NEW: [Column; 4] = [Column::First, Column::Source, Column::Message, Column::Count];
}

impl Col for Column {
    fn key(self) -> &'static str {
        self.label()
    }

    fn label(self) -> &'static str {
        match self {
            Column::Count => "Count",
            Column::Chart => "Over time",
            Column::Source => "Source",
            Column::Message => "Message",
            Column::First => "First seen",
            Column::Last => "Last seen",
        }
    }

    fn width(self) -> f32 {
        match self {
            Column::Count => 52.,
            Column::Chart => 72.,
            Column::Source => SOURCE_WIDTH,
            Column::Message => 180.,
            Column::First | Column::Last => DATED_TIME_WIDTH,
        }
    }

    fn numeric(self) -> bool {
        matches!(self, Column::Count | Column::First | Column::Last)
    }
}

/// What the groups on screen were read for.
#[derive(Debug, Clone, PartialEq)]
struct Ask {
    scan: u64,
    query: Query,
    new: bool,
}

enum Found {
    All(Arc<Groups>),
    /// Without anything from before there is nothing to be new since.
    New(Option<New>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    Group(usize),
    Update(usize),
    Rest,
}

/// Stops being read when nothing waits for it.
struct Reading(Arc<Progress>);

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.stop.set();
    }
}

/// The filter a group was opened with, and the text to go back to.
struct Opened {
    pattern: String,
    before: String,
}

pub(super) struct Similar {
    pub on: bool,
    /// Only the warnings and errors that were not there before the range.
    pub new: bool,
    asked: Option<Ask>,
    reading: Option<Reading>,
    found: Option<Result<Found, String>>,
    stopped: bool,
    /// How many entries the filter showed when they were read.
    entries: u64,
    since_us: u64,
    sort: (Column, bool),
    lines: Arc<Vec<Line>>,
    cursor: Option<(String, String)>,
    list: UniformListScrollHandle,
    opened: Option<Opened>,
    updated_us: Option<u64>,
    looking: bool,
    note: Option<String>,
}

impl Similar {
    pub fn showing(on: bool, new: bool) -> Similar {
        Similar {
            on,
            new,
            asked: None,
            reading: None,
            found: None,
            stopped: false,
            entries: 0,
            since_us: 0,
            sort: (Column::Count, true),
            lines: Arc::default(),
            cursor: None,
            list: UniformListScrollHandle::new(),
            opened: None,
            updated_us: None,
            looking: false,
            note: None,
        }
    }

    fn groups(&self) -> Option<&Groups> {
        match self.found.as_ref()?.as_ref().ok()? {
            Found::All(groups) => Some(groups),
            Found::New(new) => new.as_ref().map(|n| &n.groups),
        }
    }

    fn group(&self, line: usize) -> Option<&Group> {
        match self.lines.get(line)? {
            Line::Group(i) => self.groups()?.list.get(*i),
            _ => None,
        }
    }

    fn at(&self) -> Option<usize> {
        let (source, text) = self.cursor.as_ref()?;
        let same = |i: &usize| self.group(*i).is_some_and(|g| g.source == *source && g.text == *text);
        (0..self.lines.len()).find(same)
    }

    fn arrange(&mut self) {
        let lines = match &self.found {
            Some(Ok(Found::All(groups))) => {
                let mut lines = sorted(&groups.list, self.sort);
                lines.extend((groups.rest > 0).then_some(Line::Rest));
                lines
            }
            Some(Ok(Found::New(Some(new)))) => with_updates(new),
            _ => vec![],
        };
        self.lines = Arc::new(lines);
    }
}

fn sorted(groups: &[Group], (by, descending): (Column, bool)) -> Vec<Line> {
    let mut order: Vec<usize> = (0..groups.len()).collect();
    order.sort_by(|&a, &b| {
        let (a, b) = (&groups[a], &groups[b]);
        let first = match by {
            Column::Count | Column::Chart => a.count.cmp(&b.count),
            Column::Source => a.source.cmp(&b.source),
            Column::Message => a.text.cmp(&b.text),
            Column::First => a.first_us.cmp(&b.first_us),
            Column::Last => a.last_us.cmp(&b.last_us),
        };
        let first = if descending { first.reverse() } else { first };
        first.then(b.last_us.cmp(&a.last_us))
    });
    order.into_iter().map(Line::Group).collect()
}

/// In the order they were first seen, each under the package change that came before it.
fn with_updates(new: &New) -> Vec<Line> {
    let mut out = vec![];
    let mut said = None;
    for line in sorted(&new.groups.list, (Column::First, false)) {
        let Line::Group(i) = line else { continue };
        let first_us = new.groups.list[i].first_us;
        let before = new.updates.iter().rposition(|u| u.from_us <= first_us);
        if before.is_some() && before != said {
            out.extend(before.map(Line::Update));
            said = before;
        }
        out.push(line);
    }
    out
}

impl Logs {
    pub(super) fn show_similar(&mut self, on: bool, cx: &mut Context<Self>) {
        self.similar.on = on;
        self.similar.opened = None;
        self.sync_inspector(cx);
        self.read_similar(cx);
        cx.notify();
    }

    fn ask(&self) -> Ask {
        Ask {
            scan: self.view.key.scan,
            query: self.query.clone(),
            new: self.similar.new,
        }
    }

    fn uncomparable(&self) -> bool {
        self.similar.new && self.files_name().is_some()
    }

    /// Reads once for a range and query: what arrives meanwhile would only move the rows.
    pub(super) fn read_similar(&mut self, cx: &mut Context<Self>) {
        let key = self.view.key;
        let ready = key.settled && !self.stale() && key.query == self.query_gen && !self.view.items.is_empty();
        if !self.similar.on || !ready || self.uncomparable() {
            return;
        }
        let ask = self.ask();
        if self.similar.asked.as_ref() == Some(&ask) {
            return;
        }
        let progress = Arc::new(Progress::default());
        let across = (self.since_us(), self.view.across.1);
        let ids = data::newest_first(self.scan.index().len() as u32);
        let mut query = self.query.clone();
        if ask.new {
            query.only.max_priority = Some(query.only.max_priority.map_or(WARNING, |p| p.min(WARNING)));
        }
        let chosen = Chosen {
            scan: self.scan.clone(),
            query,
            hits: self.search.as_ref().map(|s| s.hits().clone()),
            ids,
        };
        let new = ask.new;
        self.similar.asked = Some(ask);
        self.similar.reading = Some(Reading(progress.clone()));
        self.similar.found = None;
        self.similar.stopped = false;
        self.similar.entries = self.view.entries;
        self.similar.since_us = across.0;
        self.similar.arrange();
        let task = {
            let progress = progress.clone();
            cx.background_executor().spawn(async move {
                match new {
                    true => data::read_new(&chosen, across, &progress).map(Found::New),
                    false => data::read(&chosen, across, &progress).map(|g| Found::All(Arc::new(g))),
                }
            })
        };
        let mine = |this: &Self, of: &Arc<Progress>| {
            let reading = this.similar.reading.as_ref();
            reading.is_some_and(|r| Arc::ptr_eq(&r.0, of))
        };
        let watched = progress.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(WAIT).await;
                let go = this.update(cx, |this, cx| {
                    let go = mine(this, &watched);
                    if go {
                        if let Some(groups) = watched.so_far() {
                            this.similar.found = Some(Ok(Found::All(groups)));
                            this.similar.arrange();
                        }
                        cx.notify();
                    }
                    go
                });
                if !go.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                if !mine(this, &progress) {
                    return;
                }
                let stopped = progress.stop.is_set();
                this.similar.reading = None;
                this.similar.stopped = stopped;
                // what was not compared to the end would call things new that are not
                this.similar.found = (!(stopped && new)).then(|| found.map_err(|e| format!("{e:#}")));
                this.similar.arrange();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn read_similar_again(&mut self, cx: &mut Context<Self>) {
        self.similar.asked = None;
        self.read_similar(cx);
        cx.notify();
    }

    pub(super) fn new_since(&mut self, since: Since, cx: &mut Context<Self>) {
        self.similar.note = None;
        match since {
            Since::Boot => self.set_span(Span::ThisBoot, cx),
            Since::Yesterday => self.use_times("since:yesterday", vec![], cx),
            Since::Update => return self.new_since_update(cx),
        }
        self.show_new(true, cx);
    }

    fn show_new(&mut self, new: bool, cx: &mut Context<Self>) {
        self.similar.new = new;
        self.show_similar(true, cx);
    }

    fn new_since_update(&mut self, cx: &mut Context<Self>) {
        self.similar.looking = true;
        cx.notify();
        let task = cx.background_executor().spawn(async { data::last_update(now_us()) });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                this.similar.looking = false;
                match found {
                    Ok(us) => {
                        this.similar.updated_us = Some(us);
                        this.use_times(&format!("since:{}", write(&Moment::at(us), &this.tz)), vec![], cx);
                        this.show_new(true, cx);
                    }
                    Err(why) => this.similar.note = Some(why),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Where the range on screen begins, or the entries kept of it.
    fn since_us(&self) -> u64 {
        let index = self.scan.index();
        let oldest = index.rows().first().filter(|_| index.dropped() > 0);
        oldest.map_or(self.view.across.0, |r| r.t_us.max(self.view.across.0))
    }

    fn since_name(&self) -> String {
        let from = self.since_us();
        let at = clock(from, DAY_AND_TIME, &self.tz);
        if self.controls.window.is_some() || from != self.view.across.0 {
            return at;
        }
        match &self.span {
            Span::ThisBoot => return "the previous boot".into(),
            Span::Boot(_) => return format!("the boot before {}", self.scope_name()),
            _ => {}
        }
        let yesterday = time::read("yesterday", now_us(), &self.tz).map(|t| t.at.us);
        match Some(from) {
            from if from == yesterday => "yesterday".into(),
            from if from == self.similar.updated_us => "the last update".into(),
            _ => at,
        }
    }

    fn open_group(&mut self, line: usize, cx: &mut Context<Self>) {
        let Some(group) = self.similar.group(line) else { return };
        let (choice, source) = (alike(group), group.from.clone());
        let before = self.text.clone();
        self.similar.cursor = Some((group.source.clone(), group.text.clone()));
        self.similar.on = false;
        self.similar.opened = Some(Opened {
            pattern: choice.value.clone(),
            before,
        });
        let source = source.map(|s| Choice::new("Source", Part::Key("source"), s));
        self.only_these(&source.into_iter().chain([choice]).collect::<Vec<_>>(), cx);
        self.sync_inspector(cx);
    }

    fn close_group(&mut self, cx: &mut Context<Self>) {
        let Some(opened) = self.similar.opened.take() else {
            return;
        };
        self.edit(opened.before, cx);
        self.show_similar(true, cx);
    }

    fn copy_group(&self, line: usize, cx: &mut Context<Self>) {
        if let Some(group) = self.similar.group(line) {
            cx.write_to_clipboard(ClipboardItem::new_string(group.text.clone()));
        }
    }

    /// Whether the key did something here.
    pub(super) fn similar_key(&mut self, key: ListKey, cx: &mut Context<Self>) -> bool {
        let at = self.similar.at();
        match (key, at) {
            (ListKey::Step(by), _) => {
                let similar = &mut self.similar;
                let group = |i| similar.group(i).is_some();
                let from = at.or((by == -1).then_some(similar.lines.len()));
                let Some(to) = step(from, similar.lines.len(), by, group) else {
                    return true;
                };
                let id = similar.group(to).map(|g| (g.source.clone(), g.text.clone()));
                similar.cursor = id;
                similar.list.scroll_to_item(to, ScrollStrategy::Nearest);
            }
            (ListKey::Open, Some(i)) => self.open_group(i, cx),
            (ListKey::Copy, Some(i)) => self.copy_group(i, cx),
            (ListKey::Close, Some(_)) => self.similar.cursor = None,
            _ => return false,
        }
        cx.notify();
        true
    }

    pub(super) fn back_to_similar(&self, cx: &Context<Self>) -> Option<Div> {
        let opened = self.similar.opened.as_ref()?;
        if !chips::has(&self.text, &Part::Pattern, |p| p == opened.pattern) {
            return None;
        }
        let back = Button::new("logs-similar-back")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::ChevronLeft))
            .label("Similar messages")
            .tooltip("Back to the groups, with the filter as it was")
            .on_click(cx.listener(|this, _, _, cx| this.close_group(cx)));
        let words = caption(format!("Lines like {}", model::pattern_words(&opened.pattern)), cx);
        let bar = bar().child(back).child(words.flex_1().min_w_0().truncate());
        Some(hairline_bottom(bar, theme(cx)))
    }

    pub(super) fn similar(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let head = self.similar_head(cx);
        let body = self.similar_body(window, cx);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(head)
            .child(body)
            .into_any_element()
    }

    fn similar_head(&self, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let similar = &self.similar;
        let progress = similar.reading.as_ref().map(|r| &r.0);
        let current = similar.asked.as_ref() == Some(&self.ask());
        let words = if similar.looking {
            "Looking for the last package update…".to_string()
        } else if !current {
            String::new()
        } else if let Some(p) = progress {
            self.progress_words(p)
        } else {
            self.found_words()
        };
        let small = |id, label| Button::new(id).outline().xsmall().flex_shrink_0().label(label);
        let action = match progress {
            Some(p) if current => {
                let p = p.clone();
                Some(small("logs-similar-cancel", "Cancel").on_click(move |_, _, _| p.stop.set()))
            }
            None if current && (similar.stopped || similar.entries != self.view.entries) => Some(
                small("logs-similar-again", "Read again")
                    .tooltip(match similar.stopped {
                        true => "Read from the newest entry again",
                        false => "Entries have come in since these were read",
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.read_similar_again(cx))),
            ),
            _ => None,
        };
        let share = progress
            .filter(|p| current && !p.is_earlier())
            .map(|p| (p.done() as f32 / self.view.entries.max(1) as f32).min(1.));
        let first = bar()
            .relative()
            .children((similar.looking || (progress.is_some() && current)).then(|| spinner(cx)))
            .child(
                footnote(words, cx)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_features(t.numbers.clone()),
            )
            .children(action)
            .child(self.new_button(cx))
            .children(similar.new.then(|| {
                Button::new("logs-new-off")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::X))
                    .tooltip("Show every message again")
                    .on_click(cx.listener(|this, _, _, cx| this.show_new(false, cx)))
            }))
            .children(share.map(|f| progress_line(f, t)));
        let notes = similar.note.iter().cloned();
        let notes = notes.chain(self.compared_words().filter(|_| current && !similar.lines.is_empty()));
        let notes: Vec<Div> = notes.map(|n| caption(n, cx)).collect();
        let notes = (!notes.is_empty()).then(|| {
            div()
                .px(rem_px(14.))
                .pb(rem_px(6.))
                .flex()
                .flex_col()
                .gap(rem_px(2.))
                .children(notes)
        });
        hairline_bottom(div().flex().flex_col().flex_shrink_0(), t)
            .child(first)
            .children(notes)
    }

    fn progress_words(&self, p: &Progress) -> String {
        if p.is_earlier() {
            let n = thousands(p.done());
            return format!("Reading what came before… {n} warnings and errors");
        }
        let of = format!("{} of {}", thousands(p.done()), thousands(self.view.entries));
        let back = self.similar.groups().map(|g| self.at_time(g.oldest_us));
        let back = back.map_or_else(String::new, |at| format!(", back to {at}"));
        format!("Reading… {of} entries{back}")
    }

    fn found_words(&self) -> String {
        let Some(groups) = self.similar.groups() else {
            return String::new();
        };
        let n = groups.list.len();
        if self.similar.new {
            let kinds = if n == 1 { "kind" } else { "kinds" };
            return match n {
                0 => String::new(),
                _ => format!(
                    "{} new {kinds} of warnings and errors since {}",
                    thousands(n as u64),
                    self.since_name()
                ),
            };
        }
        let kinds = if n == 1 { "message" } else { "messages" };
        let mut out = format!(
            "{} different {kinds} in {} entries",
            thousands(n as u64),
            thousands(groups.messages)
        );
        if self.similar.stopped {
            out += &format!(" · stopped at {}", self.at_time(groups.oldest_us));
        }
        if groups.rest > 0 {
            out += &format!(" · {} of them in everything else", thousands(groups.rest));
        }
        if groups.gone > 0 {
            out += &format!(" · {} have left the journal", thousands(groups.gone));
        }
        out
    }

    /// What was compared, and with what.
    fn compared_words(&self) -> Option<String> {
        let Some(Ok(Found::New(Some(new)))) = &self.similar.found else {
            return None;
        };
        let at = |us| clock(us, DAY_AND_TIME, &self.tz);
        let (n, since) = (thousands(new.earlier), at(self.similar.since_us));
        let from = at(new.earlier_from_us);
        let mut out = match new.to_journal_start {
            true => format!("Compared with {n} warnings and errors from {from}, where the journal starts, to {since}."),
            false => {
                format!("Compared with the {n} warnings and errors before {since}, back to {from}, and no older ones.")
            }
        };
        if self.own_only() {
            out += " Only your own entries can be read.";
        }
        if !without_times(&self.text).is_empty() || self.level() != Level::All {
            out += " Only what the filter shows is listed.";
        }
        if new.incomplete {
            out += " Some new ones may be missing: there were more kinds than are told apart.";
        }
        Some(out)
    }

    fn at_time(&self, us: u64) -> String {
        clock(us, self.time_format(), &self.tz)
    }

    fn dated(&self) -> bool {
        !model::same_day(self.view.range.0, self.view.range.1, &self.tz)
    }

    fn time_format(&self) -> &'static str {
        if self.dated() { "%b %-d %H:%M:%S" } else { "%H:%M:%S" }
    }

    fn new_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let on = self.similar.new;
        let label = match on {
            true => format!("New since {}", self.since_name()),
            false => "New since…".to_string(),
        };
        let logs = cx.entity().downgrade();
        Button::new("logs-new-since")
            .ghost()
            .xsmall()
            .flex_shrink_0()
            .icon(Icon::new(IconName::Sparkles))
            .label(label)
            .selected(on)
            .tooltip("Warnings and errors of kinds that were not there before a time")
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
                let since = |label: &'static str, since: Since| {
                    let logs = logs.clone();
                    PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        logs.update(cx, |l, cx| l.new_since(since, cx)).ok();
                    })
                };
                let logs = logs.clone();
                let chosen = PopupMenuItem::new("A chosen time…").on_click(move |_, window, cx| {
                    let open = |l: &mut Logs, cx: &mut Context<Logs>| {
                        l.show_new(true, cx);
                        l.open_picker(window, cx);
                    };
                    logs.update(cx, open).ok();
                });
                menu.label("New warnings and errors since")
                    .item(since("The previous boot", Since::Boot))
                    .item(since("Yesterday", Since::Yesterday))
                    .item(since("The last package update", Since::Update))
                    .item(chosen)
            })
    }

    fn similar_body(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let similar = &self.similar;
        if self.first || self.view.items.is_empty() || scan_failed(&self.scan.state()).is_some() {
            return self.list(cx);
        }
        if self.uncomparable() {
            let why = "Log files are not read as far back as what came before. Take them out to compare the journal.";
            return state(State::Nothing, "This can't be compared", why, cx).into_any_element();
        }
        let current = similar.asked.as_ref() == Some(&self.ask());
        let again = || {
            Button::new("logs-similar-retry")
                .small()
                .outline()
                .label("Read again")
                .on_click(cx.listener(|this, _, _, cx| this.read_similar_again(cx)))
        };
        if !current {
            return reading(format!("Reading {}…", self.sources_name()), cx).into_any_element();
        }
        if !similar.lines.is_empty() {
            return self.similar_list(window, cx);
        }
        let (title, detail) = match &similar.found {
            None if similar.stopped => {
                let why = "What came before was not read to its end, so nothing can be called new.";
                return state(State::Nothing, "Stopped", why, cx)
                    .child(again())
                    .into_any_element();
            }
            None => return reading("Reading messages…", cx).into_any_element(),
            Some(Err(why)) => {
                return state(State::Failed, "The messages could not be read", why.clone(), cx)
                    .child(again())
                    .into_any_element();
            }
            Some(Ok(Found::All(groups))) if groups.gone > 0 => {
                ("These entries are no longer in the journal".to_string(), String::new())
            }
            Some(Ok(Found::All(_))) => (
                "No messages to put together".to_string(),
                "Package changes have no message.".to_string(),
            ),
            Some(Ok(Found::New(None))) => (
                "Nothing to compare with".to_string(),
                format!(
                    "The journal has nothing from before {}.",
                    clock(similar.since_us, DAY_AND_TIME, &self.tz)
                ),
            ),
            Some(Ok(Found::New(Some(new)))) => {
                let since = self.since_name();
                let title = match (new.groups.messages, new.incomplete) {
                    (0, _) => format!("No warnings or errors since {since}"),
                    (_, false) => format!("No new warnings or errors since {since}"),
                    (_, true) => format!("No new warnings or errors found since {since}"),
                };
                let n = new.groups.messages;
                let looked = (n > 0).then(|| format!("{} warnings and errors were looked at.", thousands(n)));
                let words = looked.into_iter().chain(self.compared_words());
                (title, words.collect::<Vec<_>>().join(" "))
            }
        };
        state(State::Nothing, title, detail, cx).into_any_element()
    }

    fn similar_list(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let columns = if self.similar.new {
            Column::NEW.to_vec()
        } else {
            let gaps = EDGES + GAP * Column::ALL.len() as f32;
            fitting(&Column::ALL, &Column::NEEDED, 3, self.list_width(window, cx) - gaps)
        };
        let head = self.column_heads(&columns, cx);
        let lines = self.similar.lines.clone();
        let list = rows(
            "logs-similar",
            lines.len(),
            &self.similar.list,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let at = this.similar.at();
                range
                    .filter_map(|i| this.similar_row(i, at == Some(i), &columns, cx))
                    .collect()
            }),
            cx,
        );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(head)
            .child(list)
            .into_any_element()
    }

    fn column_heads(&self, columns: &[Column], cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let (sorted, descending) = self.similar.sort;
        let sorts = !self.similar.new;
        let time = self.time_width();
        div()
            .h(rem_px(ROW))
            .flex_shrink_0()
            .px(rem_px(14.))
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(GAP))
            .text_size(t.small_caption)
            .text_color(t.text_tertiary)
            .child(row_mark(priority_tone(7), t))
            .children(columns.iter().map(|&column| {
                let arrow = (sorts && column == sorted).then(|| {
                    Icon::new(if descending {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronUp
                    })
                    .xsmall()
                });
                div()
                    .id(column.key())
                    .flex()
                    .flex_row()
                    .items_center()
                    .map(|d| match column {
                        Column::Message => d.flex_1().min_w_0(),
                        Column::First | Column::Last => d.flex_shrink_0().w(rem_px(time)),
                        _ => d.flex_shrink_0().w(rem_px(column.width())),
                    })
                    .when(column == Column::Count, |d| d.justify_end())
                    .child(column.label())
                    .children(arrow)
                    .when(sorts && column != Column::Chart, |d| {
                        d.cursor_pointer().hover(|d| d.text_color(t.text)).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.similar.sort = toggle_sort(this.similar.sort, column);
                                this.similar.arrange();
                                this.similar.list.scroll_to_item(0, ScrollStrategy::Top);
                                cx.notify();
                            },
                        ))
                    })
            }))
    }

    /// At the default text size.
    pub(super) fn list_width(&self, window: &Window, cx: &App) -> f32 {
        let beside = self.left.read(cx).width() + self.right.read(cx).width();
        f32::from(window.viewport_size().width - beside) * 16. / f32::from(window.rem_size())
    }

    fn time_width(&self) -> f32 {
        if self.dated() { DATED_TIME_WIDTH } else { TIME_WIDTH }
    }

    fn similar_row(&self, i: usize, cursor: bool, columns: &[Column], cx: &Context<Self>) -> Option<AnyElement> {
        match self.similar.lines.get(i)? {
            Line::Group(_) => Some(self.group_row(i, self.similar.group(i)?, cursor, columns, cx)),
            Line::Update(u) => {
                let Some(Ok(Found::New(Some(new)))) = &self.similar.found else {
                    return None;
                };
                let update = new.updates.get(*u)?;
                let at = clock(update.from_us, DAY_AND_TIME, &self.tz);
                Some(divider(format!("{at} · {}", update.says()), false, cx).into_any_element())
            }
            Line::Rest => {
                let rest = self.similar.groups()?.rest;
                Some(self.rest_row(rest, cx))
            }
        }
    }

    fn rest_row(&self, n: u64, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        div()
            .h(rem_px(ROW))
            .px(rem_px(14.))
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(GAP))
            .child(row_mark(priority_tone(7), t))
            .child(cell(thousands(n), Column::Count.width(), cx).text_right())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text_secondary)
                    .child("Everything else: messages of more kinds than are told apart here"),
            )
            .into_any_element()
    }

    fn group_row(&self, i: usize, g: &Group, cursor: bool, columns: &[Column], cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let time = self.time_width();
        let cells = columns.iter().map(|column| match column {
            Column::Count => cell(thousands(g.count), column.width(), cx)
                .text_right()
                .text_color(t.text)
                .into_any_element(),
            Column::Chart => {
                let stacks = g
                    .bars
                    .iter()
                    .map(|b| [b.errors, b.warnings, b.notices, b.info].map(u64::from));
                let colours = levels(t).map(|(_, colour, _)| colour);
                rooted_bars(
                    ("logs-similar-bars", i),
                    stacks,
                    colours,
                    [ERRORS_LEAST, 0., 0., 0.],
                    cx,
                )
                .flex_none()
                .w(rem_px(column.width()))
                .h(rem_px(CHART))
                .cursor_pointer()
                .into_any_element()
            }
            Column::Source => cell(g.source.clone(), column.width(), cx).truncate().into_any_element(),
            Column::Message => {
                let dim = HighlightStyle {
                    fade_out: Some(MARKS_FADED),
                    ..Default::default()
                };
                let text = StyledText::new(g.text.clone()).with_highlights(g.marks.iter().map(|m| (m.clone(), dim)));
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(t.mono.clone())
                    .child(text)
                    .into_any_element()
            }
            Column::First => cell(self.at_time(g.first_us), time, cx).into_any_element(),
            Column::Last => cell(self.at_time(g.last_us), time, cx).into_any_element(),
        });
        let tip = self.group_tip(g);
        row(("logs-similar-row", i), cursor, cx)
            .on_click(cx.listener(move |this, _, _, cx| this.open_group(i, cx)))
            .child(row_mark(priority_tone(g.worst), t))
            .children(cells)
            .tooltip(move |window, cx| {
                let tip = tip.clone();
                Tooltip::element(move |_, cx| {
                    let [example, facts] = &tip;
                    div()
                        .max_w(rem_px(520.))
                        .flex()
                        .flex_col()
                        .gap(rem_px(4.))
                        .child(mono(example.clone(), cx))
                        .child(caption(facts.clone(), cx))
                })
                .build(window, cx)
            })
            .context_menu({
                let logs = cx.entity().downgrade();
                move |menu, window, cx| {
                    let (opens, copies) = (logs.clone(), logs.clone());
                    let open = PopupMenuItem::new("Show its lines").icon(Icon::new(IconName::List));
                    let menu = menu.item(open.on_click(move |_, _, cx| {
                        opens.update(cx, |l, cx| l.open_group(i, cx)).ok();
                    }));
                    let choice = |l: &Logs| l.similar.group(i).map(alike).into_iter().collect();
                    let menu = choice_menu(menu.separator(), &logs, choice, window, cx);
                    let copy = PopupMenuItem::new("Copy").icon(Icon::new(IconName::Copy));
                    menu.separator().item(copy.on_click(move |_, _, cx| {
                        copies.update(cx, |l, cx| l.copy_group(i, cx)).ok();
                    }))
                }
            })
            .into_any_element()
    }

    /// One of the messages, and what the row may have had no room for.
    fn group_tip(&self, g: &Group) -> [SharedString; 2] {
        let at = |us| self.at_time(us);
        let facts = match g.count {
            1 => format!(
                "{} · {} · seen once, {}",
                g.source,
                priority_label(g.worst),
                at(g.first_us)
            ),
            n => format!(
                "{} · {} · {} times · first seen {} · last {}",
                g.source,
                priority_label(g.worst),
                thousands(n),
                at(g.first_us),
                at(g.last_us)
            ),
        };
        [g.example.clone().into(), facts.into()]
    }
}

fn bar() -> Div {
    div()
        .flex()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap(rem_px(8.))
        .min_h(rem_px(30.))
        .px(rem_px(14.))
}

fn alike(g: &Group) -> Choice {
    Choice::new("Similar text", Part::Pattern, g.pattern())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::super::testing::{entries, focus, open, shown};
    use super::*;
    use crate::data::logs::similar::Update;
    use crate::ui::shell::settle;

    const SECOND: u64 = 1_000_000;

    /// A log file, as the made-up journal has no messages to read.
    fn grouped(cx: &mut TestAppContext) -> (tempfile::TempDir, Entity<Logs>, &mut VisualTestContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap().join("shop.log");
        let said = [
            "INFO order 1 was paid",
            "INFO order 22 was paid",
            "ERROR the till is stuck",
            "INFO order 3 was paid",
        ];
        let line = |(i, text): (usize, &&str)| {
            let at = now_us() - (10 - i as u64) * SECOND;
            format!("{} {text}\n", jiff::Timestamp::from_microsecond(at as i64).unwrap())
        };
        fs::write(&path, said.iter().enumerate().map(line).collect::<String>()).unwrap();
        let (logs, cx) = open(entries(), cx);
        logs.update(cx, |l, cx| l.edit(format!("file:{}", path.display()), cx));
        settle(cx);
        logs.update(cx, |l, cx| l.show_similar(true, cx));
        settle(cx);
        (dir, logs, cx)
    }

    fn groups(logs: &Entity<Logs>, cx: &VisualTestContext) -> Vec<(u64, String)> {
        logs.read_with(cx, |l, _| {
            let group = |i| l.similar.group(i).map(|g| (g.count, g.text.clone()));
            (0..l.similar.lines.len()).filter_map(group).collect()
        })
    }

    #[gpui::test]
    fn a_group_opens_as_its_lines_and_back_leads_to_the_groups_again(cx: &mut TestAppContext) {
        let (_dir, logs, cx) = grouped(cx);
        let all = groups(&logs, cx);
        assert_eq!(
            all,
            [
                (3, "order ‹#› was paid".to_string()),
                (1, "the till is stuck".to_string())
            ]
        );
        let before = logs.read_with(cx, |l, _| l.text.clone());
        focus(&logs, cx);
        cx.simulate_keystrokes("down enter");
        assert_eq!(shown(&logs, cx), 3, "as many lines as the group said");
        logs.read_with(cx, |l, _| assert!(!l.similar.on));
        logs.update(cx, |l, cx| l.close_group(cx));
        settle(cx);
        assert_eq!(groups(&logs, cx), all);
        logs.read_with(cx, |l, _| assert_eq!(l.text, before));
    }

    #[gpui::test]
    fn a_hidden_group_leaves_the_others(cx: &mut TestAppContext) {
        let (_dir, logs, cx) = grouped(cx);
        logs.update(cx, |l, cx| {
            let choice = l.similar.group(0).map(alike).unwrap();
            l.choose(super::super::menu::Verb::Hide, &choice, cx);
        });
        settle(cx);
        assert_eq!(groups(&logs, cx), [(1, "the till is stuck".to_string())]);
    }

    #[gpui::test]
    fn a_log_file_is_never_said_to_have_nothing_new(cx: &mut TestAppContext) {
        let (_dir, logs, cx) = grouped(cx);
        logs.update(cx, |l, cx| l.show_new(true, cx));
        settle(cx);
        logs.read_with(cx, |l, _| {
            assert!(l.uncomparable(), "what came before is not read of a file");
            assert!(l.similar.asked.as_ref().is_some_and(|a| !a.new), "and it was not tried");
        });
    }

    #[gpui::test]
    fn the_keys_move_in_the_groups_and_leave_the_picked_line_alone(cx: &mut TestAppContext) {
        let (_dir, logs, cx) = grouped(cx);
        focus(&logs, cx);
        cx.simulate_keystrokes("down down down");
        logs.read_with(cx, |l, _| {
            assert_eq!(l.similar.at(), Some(1), "the last group holds");
            assert_eq!(l.selected, None);
        });
        cx.simulate_keystrokes("ctrl-c");
        let copied = cx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(copied.as_deref(), Some("the till is stuck"));
        cx.simulate_keystrokes("escape");
        logs.read_with(cx, |l, _| assert_eq!(l.similar.at(), None));
    }

    #[test]
    fn an_update_stands_once_above_what_was_first_seen_after_it() {
        let group = |first_us: u64| Group {
            text: first_us.to_string(),
            marks: vec![],
            source: "app".into(),
            from: None,
            example: String::new(),
            worst: 4,
            count: 1,
            first_us,
            last_us: first_us,
            bars: Default::default(),
        };
        let update = |from_us| Update {
            from_us,
            what: String::new(),
            more: 0,
            upgrade: true,
        };
        let new = New {
            groups: Groups {
                list: [45, 5, 40].map(group).into(),
                ..Default::default()
            },
            updates: [10, 20, 60].map(update).into(),
            ..Default::default()
        };
        assert_eq!(
            with_updates(&new),
            [Line::Group(1), Line::Update(1), Line::Group(2), Line::Group(0)],
            "the last one before it, and none that nothing new followed"
        );
    }
}
