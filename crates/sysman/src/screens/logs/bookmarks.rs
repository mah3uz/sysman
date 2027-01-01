use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, Focusable, InteractiveElement, IntoElement, ListAlignment,
    ListState, ParentElement, Render, StatefulInteractiveElement, Styled, WeakEntity, Window, div, list, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::PopupMenuItem;
use gpui_component::notification::Notification;
use gpui_component::{Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;
use jiff::tz::TimeZone;
use journal::files::log::FILE;
use journal::reader::Journal;

use super::export::{clean, entries, message, time};
use super::list::{priority_label, priority_tone};
use super::model::{self, Item, thousands};
use super::{Chosen, Logs, files, report};
use crate::data::bookmarks::{self, Bookmark, Key};
use crate::data::logs::names::Names;
use crate::data::logs::{Of, Read, Row, Stop, Visible, still_there};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::hairline_bottom;
use crate::ui::widgets::inspector::{action, actions, section};
use crate::ui::widgets::mark::{badge, row_mark_said};
use crate::ui::widgets::sheet::{room, titled};
use crate::ui::widgets::state::{State, state};
use crate::ui::widgets::text::{caption, footnote, mono};
use crate::ui::widgets::text_sheet::{self, Head, Page};
use crate::ui::widgets::toolbar::field;

const AT_ONCE: u64 = 50;
const SETTLED: Duration = Duration::from_millis(400);
const WIDTH: f32 = 760.;
const HEIGHT: f32 = 460.;
const TEXT_LINES: usize = 3;
/// Checked against the journal in one go, so that the first answers do not wait for the last.
const CHECKED: usize = 25;

pub(super) fn mark_key(row: &Row) -> Key {
    // the number a package row has for a hash is another one after the next reading
    (row.t_us, if row.package { 0 } else { row.hash })
}

#[derive(Default)]
pub(super) struct Marks {
    all: Vec<Bookmark>,
    /// When each text was bookmarked, by its hash.
    times: HashMap<u64, Vec<u64>>,
    failed: Option<String>,
    version: usize,
    note: Option<(Key, Entity<InputState>)>,
    /// How often each note was changed; it is written once that stops.
    typed: Arc<Mutex<HashMap<Key, usize>>>,
    /// The entry a jump is for, among others of its time.
    pub wanted: Option<Key>,
}

impl Marks {
    fn put(&mut self, all: Vec<Bookmark>) {
        self.times.clear();
        for b in &all {
            let (t_us, hash) = b.key();
            self.times.entry(hash).or_default().push(t_us);
        }
        self.all = all;
        self.failed = None;
        self.version += 1;
    }

    fn get(&self, key: Key) -> Option<&Bookmark> {
        self.all.iter().find(|b| b.key() == key)
    }

    /// The bookmark of an entry, or of a repeat folded into it that came no later than `last_us`.
    pub fn of(&self, (t_us, hash): Key, last_us: u64) -> Option<Key> {
        let times = self.times.get(&hash)?;
        let at = times.iter().find(|t| (t_us..=last_us).contains(*t))?;
        Some((*at, hash))
    }
}

fn bookmark(read: &Read) -> Option<Bookmark> {
    let file = match &read.of {
        Of::Gone => return None,
        Of::Entry(e) => e.get(FILE).map(PathBuf::from),
        Of::Package(_) => None,
    };
    let (t_us, hash) = mark_key(&read.row);
    Some(Bookmark {
        t_us,
        hash: if hash == 0 { String::new() } else { format!("{hash:x}") },
        source: clean(&read.source),
        priority: read.row.priority,
        text: clean(&message(read)),
        note: String::new(),
        file,
    })
}

fn note_field(input: &Entity<InputState>, cx: &App) -> Div {
    field(IconName::PencilLine, Some(input), vec![], None, cx)
}

/// An incident as its bookmarks tell it.
fn timeline(all: &[Bookmark], tz: &TimeZone, mut names: Option<&mut Names>) -> String {
    let mut hide = |text: &str| match &mut names {
        Some(names) => names.hide(text),
        None => text.to_string(),
    };
    let mut out = vec!["# Timeline".to_string(), String::new()];
    if let (Some(first), Some(last)) = (all.first(), all.last()) {
        out.push(format!("{} to {}", time(first.t_us, tz), time(last.t_us, tz)));
    }
    for b in all {
        let (source, note, text) = (hide(&b.source), hide(&b.note), hide(&b.text));
        let head = format!(
            "## {} · {} · {}",
            time(b.t_us, tz),
            priority_label(b.priority),
            report::plain(&source)
        );
        out.extend([String::new(), head, String::new()]);
        if !note.is_empty() {
            out.extend([report::plain(&note), String::new()]);
        }
        report::fence(&[text], &mut out);
    }
    out.join("\n") + "\n"
}

fn timeline_page(all: &[Bookmark], tz: &TimeZone) -> Page {
    let mut names = Names::of_this_computer();
    for b in all {
        for text in [&b.text, &b.note, &format!("{}: {}", b.source, b.text)] {
            names.learn(text);
        }
    }
    Page {
        text: timeline(all, tz, None),
        without_names: Some(timeline(all, tz, Some(&mut names))),
    }
}

impl Logs {
    pub(super) fn load_marks(&self, cx: &mut Context<Self>) {
        let path = bookmarks::path();
        let read = cx.background_executor().spawn(async move { bookmarks::read(&path) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |this, cx| {
                match read {
                    Ok(all) => this.marks.put(all),
                    Err(why) => {
                        this.marks.failed = Some(why);
                        this.marks.version += 1;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn change_marks(
        &self,
        f: impl FnOnce(&mut Vec<Bookmark>) -> Result<(), String> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = bookmarks::path();
        let change = cx
            .background_executor()
            .spawn(async move { bookmarks::change(&path, f) });
        cx.spawn_in(window, async move |this, cx| {
            let changed = change.await;
            this.update_in(cx, |this, window, cx| {
                match changed {
                    Ok(all) => this.marks.put(all),
                    Err(why) => window.push_notification(Notification::error(why), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The line of the list that starts with `row`.
    fn line_of(&self, row: u32) -> Option<Visible> {
        let items = &self.view.items;
        let entry = |i: usize| match items[i] {
            Item::Entry(v) => Some((i, v)),
            Item::BootEnd(_) => None,
        };
        let (mut from, mut to) = (0, items.len());
        while from < to {
            let mid = (from + to) / 2;
            let (i, v) = entry(mid).or_else(|| entry(mid.checked_sub(1)?))?;
            match v.row.cmp(&row) {
                std::cmp::Ordering::Equal => return Some(v),
                std::cmp::Ordering::Less => from = mid + 1,
                std::cmp::Ordering::Greater => to = i,
            }
        }
        None
    }

    pub(super) fn marked(&self, row: u32) -> Option<Key> {
        let last = self.line_of(row).map_or(row, |v| v.last);
        let index = self.scan.index();
        let key = mark_key(index.row(row)?);
        self.marks.of(key, index.row(last)?.t_us)
    }

    /// `b`: bookmarks what is selected, or takes the bookmark of the one entry away.
    pub(super) fn toggle_mark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.several.many() {
            let (chosen, n) = self.exported();
            return self.mark(chosen, n, window, cx);
        }
        if let Some(row) = self.selected {
            self.toggle_mark_of(row, window, cx);
        }
    }

    pub(super) fn toggle_mark_of(&mut self, row: u32, window: &mut Window, cx: &mut Context<Self>) {
        match self.marked(row) {
            Some(key) => self.unmark(key, false, window, cx),
            None => self.mark(self.chosen_row(row), 1, window, cx),
        }
    }

    fn mark(&mut self, chosen: Chosen, n: u64, window: &mut Window, cx: &mut Context<Self>) {
        if n > AT_ONCE {
            let text = format!("{} are too many to bookmark. Select up to {AT_ONCE}.", entries(n));
            return window.push_notification(Notification::warning(text), cx);
        }
        let add = move |all: &mut Vec<Bookmark>| {
            let mut new = vec![];
            let each = |read: Read| {
                new.extend(bookmark(&read));
                Ok(())
            };
            chosen
                .read(false, &Stop::default(), each)
                .map_err(|e| format!("The entry could not be read: {e:#}"))?;
            if new.is_empty() {
                return Err("The entry is no longer in the journal.".into());
            }
            bookmarks::add(all, new)
        };
        self.change_marks(add, window, cx);
    }

    /// Asks first where words would be lost that are kept nowhere else.
    fn unmark(&mut self, key: Key, gone: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self.marks.get(key) else { return };
        let explain = match (b.note.is_empty(), gone) {
            (true, false) => return self.forget(key, window, cx),
            (true, true) => "The entry is not in the journal now, so its text is kept nowhere else.".to_string(),
            (false, _) => format!("Its note goes with it: “{}”", b.note),
        };
        let at = model::clock(b.t_us, "%b %-d %H:%M:%S", &self.tz);
        let this = cx.weak_entity();
        Confirm {
            title: format!("Remove the bookmark of {at}?").into(),
            explain: explain.into(),
            action: "Remove",
            danger: true,
        }
        .ask(
            move |window, cx| {
                this.update(cx, |this, cx| this.forget(key, window, cx)).ok();
            },
            window,
            cx,
        );
    }

    fn forget(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        let forget = move |all: &mut Vec<Bookmark>| {
            all.retain(|b| b.key() != key);
            Ok(())
        };
        self.change_marks(forget, window, cx);
    }

    fn set_note(&mut self, key: Key, note: String, window: &mut Window, cx: &mut Context<Self>) {
        bookmarks::set_note(&mut self.marks.all, key, &note);
        self.marks.version += 1;
        cx.notify();
        let typed = self.marks.typed.clone();
        let changes = move |by: usize| {
            let mut typed = typed.lock().unwrap_or_else(PoisonError::into_inner);
            let n = typed.entry(key).or_default();
            *n += by;
            *n
        };
        let mine = changes(1);
        let path = bookmarks::path();
        // not a task of this screen's: leaving it must not lose the last words
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(SETTLED).await;
            if changes(0) != mine {
                return;
            }
            let write = cx.background_executor().spawn(async move {
                bookmarks::change(&path, |all| {
                    bookmarks::set_note(all, key, &note);
                    Ok(())
                })
            });
            if let Err(why) = write.await {
                this.update_in(cx, |_, window, cx| {
                    window.push_notification(Notification::error(why), cx);
                })
                .ok();
            }
        })
        .detach();
    }

    fn note_input(&self, key: Key, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let note = self.marks.get(key).map(|b| b.note.clone()).unwrap_or_default();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("What happened here?")
                .default_value(note)
        });
        cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) {
                let note = input.read(cx).value().to_string();
                this.set_note(key, note, window, cx);
            }
        })
        .detach();
        input
    }

    /// Gives the details of a bookmarked entry a field for its note.
    pub(super) fn ensure_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self
            .selected
            .filter(|_| !self.several.many())
            .and_then(|row| self.marked(row));
        if key != self.marks.note.as_ref().map(|(key, _)| *key) {
            self.marks.note = key.map(|key| (key, self.note_input(key, window, cx)));
        }
    }

    pub(super) fn note_focused(&self, window: &Window, cx: &App) -> bool {
        let note = self.marks.note.as_ref();
        note.is_some_and(|(_, i)| i.read(cx).focus_handle(cx).contains_focused(window, cx))
    }

    pub(super) fn mark_section(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (key, input) = self.marks.note.as_ref()?;
        let key = *key;
        let remove = action("logs-unmark", IconName::X, "Remove")
            .on_click(cx.listener(move |this, _, window, cx| this.unmark(key, false, window, cx)));
        Some(
            section(IconName::Bookmark, "Bookmarked", cx)
                .gap(rem_px(6.))
                .child(note_field(input, cx))
                .child(actions().child(remove))
                .into_any_element(),
        )
    }

    pub(super) fn mark_item(&self, row: u32, logs: WeakEntity<Logs>) -> PopupMenuItem {
        let label = match self.marked(row) {
            Some(_) => "Remove bookmark",
            None => "Bookmark",
        };
        PopupMenuItem::new(label)
            .icon(Icon::new(IconName::Bookmark))
            .on_click(move |_, window, cx| {
                logs.update(cx, |l, cx| l.toggle_mark_of(row, window, cx)).ok();
            })
    }

    pub(super) fn marks_button(&self, cx: &Context<Self>) -> Button {
        Button::new("logs-bookmarks")
            .small()
            .icon(Icon::new(IconName::Bookmark))
            .map(|b| crate::ui::widgets::button::named(b, "Bookmarks"))
            .on_click(cx.listener(|this, _, window, cx| this.open_marks(window, cx)))
    }

    pub(super) fn open_marks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load_marks(cx);
        let logs = cx.entity();
        let shelf = cx.new(|cx| Shelf::new(&logs, &self.marks, cx));
        window.open_dialog(cx, move |dialog, window, cx| {
            // Enter in a note is the note's; it must not also close the dialog
            titled(dialog, "Bookmarks", shelf.clone(), WIDTH, window, cx).on_ok(|_, _, _| false)
        });
    }

    /// Shows the entry among those around it, or what is there now if it is gone.
    fn go_to_mark(&mut self, b: &Bookmark, cx: &mut Context<Self>) {
        self.clear_filters(cx);
        if let Some(file) = &b.file {
            self.edit(files::toggled("", file), cx);
        }
        self.marks.wanted = Some(b.key());
        self.open_at(b.t_us, cx);
    }

    /// The line that holds the entry a jump is for, once it is read.
    pub(super) fn wanted_line(&self) -> Option<u32> {
        let (t_us, hash) = self.marks.wanted?;
        let index = self.scan.index();
        let rows = index.rows();
        let from = rows.partition_point(|r| r.t_us < t_us);
        let same = rows[from..].iter().take_while(|r| r.t_us == t_us);
        let id = (from + same.clone().position(|r| mark_key(r) == (t_us, hash))?) as u32;
        let hash = rows[id as usize].hash;
        let holds = |v: &Visible| v.row <= id && id <= v.last && rows[v.row as usize].hash == hash;
        let lines = self.view.items.iter().filter_map(|i| match i {
            Item::Entry(v) => Some(v),
            Item::BootEnd(_) => None,
        });
        lines.into_iter().find(|v| holds(v)).map(|v| v.row)
    }
}

/// The list of all bookmarks, those whose entry is gone too.
struct Shelf {
    logs: WeakEntity<Logs>,
    list: ListState,
    version: usize,
    /// Whether each was found where it was read from; without an answer nothing is said.
    found: HashMap<Key, bool>,
    editing: Option<(Key, Entity<InputState>)>,
    stop: Stop,
}

impl Drop for Shelf {
    fn drop(&mut self) {
        self.stop.set();
    }
}

impl Shelf {
    fn new(logs: &Entity<Logs>, marks: &Marks, cx: &mut Context<Self>) -> Shelf {
        cx.observe(logs, |_, _, cx| cx.notify()).detach();
        let shelf = Shelf {
            logs: logs.downgrade(),
            list: ListState::new(marks.all.len(), ListAlignment::Top, px(400.)),
            version: marks.version,
            found: HashMap::new(),
            editing: None,
            stop: Stop::default(),
        };
        shelf.check(marks.all.clone(), cx);
        shelf
    }

    fn check(&self, all: Vec<Bookmark>, cx: &mut Context<Self>) {
        let stop = self.stop.clone();
        cx.spawn(async move |this, cx| {
            let mut journal: Option<Journal> = None;
            for some in all.chunks(CHECKED) {
                if stop.is_set() {
                    return;
                }
                let some = some.to_vec();
                let task = cx.background_executor().spawn(async move {
                    let mut found = vec![];
                    for b in &some {
                        let there = match &b.file {
                            Some(file) => file.try_exists().ok(),
                            None if b.in_journal() => still_there(&mut journal, b.key()).ok(),
                            None => None,
                        };
                        found.extend(there.map(|there| (b.key(), there)));
                    }
                    (journal, found)
                });
                let found;
                (journal, found) = task.await;
                let shown = this.update(cx, |this, cx| {
                    this.found.extend(found);
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    fn edit(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.logs.update(cx, |l, cx| l.note_input(key, window, cx));
        let Ok(input) = input else { return };
        cx.subscribe(&input, move |this, _, event: &InputEvent, cx| {
            let mine = this.editing.as_ref().is_some_and(|(k, _)| *k == key);
            if mine && matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.editing = None;
                this.resized();
                cx.notify();
            }
        })
        .detach();
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.editing = Some((key, input));
        self.resized();
        cx.notify();
    }

    /// Lines can have changed their height, which the list measures once.
    fn resized(&self) {
        let top = self.list.logical_scroll_top();
        self.list.reset(self.list.item_count());
        self.list.scroll_to(top);
    }

    fn line(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let logs = self.logs.upgrade();
        let Some((b, tz)) = logs.and_then(|l| {
            let l = l.read(cx);
            Some((l.marks.all.get(ix)?.clone(), l.tz.clone()))
        }) else {
            return div().into_any_element();
        };
        let t = theme(cx);
        let key = b.key();
        let gone = self.found.get(&key) == Some(&false);
        let missing = gone.then(|| {
            let text = match b.file {
                Some(_) => "Its file is gone",
                None => "Not in the journal now",
            };
            badge(text, t.text_secondary, cx).flex_shrink_0()
        });
        let editing = self.editing.as_ref().filter(|(k, _)| *k == key).map(|(_, i)| i.clone());
        let button = |id: &'static str, icon, tooltip: &'static str| {
            Button::new((id, ix))
                .ghost()
                .xsmall()
                .icon(Icon::new(icon))
                .map(|b| crate::ui::widgets::button::named(b, tooltip))
        };
        let buttons = div()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .child(
                button("logs-mark-note", IconName::PencilLine, "Write a note").on_click(cx.listener(
                    move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.edit(key, window, cx);
                    },
                )),
            )
            .child(
                button("logs-mark-remove", IconName::X, "Remove this bookmark").on_click(cx.listener(
                    move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.logs.update(cx, |l, cx| l.unmark(key, gone, window, cx)).ok();
                    },
                )),
            );
        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(8.))
            .child(row_mark_said("logs-mark-level", priority_tone(b.priority), t))
            .child(
                caption(model::clock(b.t_us, "%b %-d %Y %H:%M:%S", &tz), cx)
                    .flex_shrink_0()
                    .font_features(t.numbers.clone()),
            )
            .child(caption(b.source.clone(), cx).min_w_0().truncate())
            .children(missing)
            .child(div().flex_1())
            .child(buttons);
        let indent = |d: Div| d.pl(rem_px(11.));
        let note = match editing {
            Some(input) => Some(
                div()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(note_field(&input, cx)),
            ),
            None => (!b.note.is_empty()).then(|| {
                div()
                    .text_size(t.body)
                    .font_weight(t.weight_medium)
                    .child(b.note.clone())
            }),
        };
        let text = b.text.lines().take(TEXT_LINES).collect::<Vec<_>>().join("\n");
        hairline_bottom(div(), t)
            .id(("logs-mark", ix))
            .map(|d| {
                crate::ui::widgets::ring::stop(
                    d,
                    format!(
                        "Bookmark, {}: {}",
                        b.source,
                        if b.note.is_empty() { &b.text } else { &b.note }
                    ),
                    t.blue,
                )
            })
            .w_full()
            .flex()
            .flex_col()
            .gap(rem_px(3.))
            .px(rem_px(10.))
            .py(rem_px(7.))
            .cursor_pointer()
            .hover(|d| d.bg(t.card))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.logs.update(cx, |l, cx| l.go_to_mark(&b, cx)).ok();
                window.close_dialog(cx);
            }))
            .child(head)
            .children(note.map(indent))
            .child(indent(
                mono(text, cx)
                    .text_color(t.text.opacity(if gone { 0.6 } else { 0.8 }))
                    .line_clamp(TEXT_LINES)
                    .text_ellipsis(),
            ))
            .into_any_element()
    }
}

impl Render for Shelf {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(logs) = self.logs.upgrade() else {
            return div();
        };
        let (n, version, failed, tz) = {
            let l = logs.read(cx);
            (l.marks.all.len(), l.marks.version, l.marks.failed.clone(), l.tz.clone())
        };
        if version != self.version {
            self.version = version;
            if n == self.list.item_count() {
                self.resized();
            } else {
                self.list.reset(n);
                let all = logs.read(cx).marks.all.clone();
                let new = all.into_iter().filter(|b| !self.found.contains_key(&b.key()));
                self.check(new.collect(), cx);
            }
        }
        let room = room(HEIGHT, 0., window);
        let page = div().flex().flex_col().gap(rem_px(10.)).h(room);
        if let Some(why) = failed {
            let again = Button::new("logs-marks-again")
                .small()
                .outline()
                .label("Try again")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.logs.update(cx, |l, cx| l.load_marks(cx)).ok();
                }));
            let detail = format!("{why}. It is left as it is until it can be read.");
            return page.child(state(State::Failed, "The bookmarks cannot be read", detail, cx).child(again));
        }
        if n == 0 {
            let detail = "Press b on an entry to keep it here with a note. Its text stays when the journal drops it.";
            return page.child(state(State::Nothing, "No bookmarks", detail, cx));
        }
        let export = Button::new("logs-marks-timeline")
            .small()
            .icon(Icon::new(IconName::ClipboardList))
            .label("Timeline…")
            .on_click(cx.listener(move |this, _, window, cx| {
                let Some(logs) = this.logs.upgrade() else { return };
                let (all, tz) = (logs.read(cx).marks.all.clone(), tz.clone());
                let file = format!(
                    "timeline-{}.md",
                    model::clock(crate::data::logs::now_us(), "%Y%m%d-%H%M%S", &tz)
                );
                let task = cx
                    .background_executor()
                    .spawn(async move { Ok(timeline_page(&all, &tz)) });
                let head = Head {
                    title: "Timeline",
                    subtitle: "Markdown, in order of time".into(),
                    waiting: "Reading the bookmarks…",
                };
                text_sheet::preview(head, report::NOTE, file, task, window, cx);
            }));
        let count = match n {
            1 => "1 bookmark, kept with its text".to_string(),
            n => format!("{} bookmarks, kept with their text", thousands(n as u64)),
        };
        page.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(8.))
                .child(footnote(count, cx).flex_1())
                .child(export),
        )
        .child(
            list(
                self.list.clone(),
                cx.processor(|this, ix: usize, _, cx| this.line(ix, cx)),
            )
            .flex_1()
            .min_h_0(),
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::super::testing::{entries, focus, open, shown};
    use super::*;
    use crate::ui::shell::settle;

    fn stored(dir: &tempfile::TempDir) -> PathBuf {
        let path = dir.path().join("bookmarks.toml");
        bookmarks::INSTEAD.with(|p| *p.borrow_mut() = path.clone());
        path
    }

    fn gone() -> Bookmark {
        Bookmark {
            t_us: 1_700_000_000_000_000,
            hash: "abc".into(),
            source: "sshd".into(),
            priority: 3,
            text: "Accepted password for oscar from 192.168.1.9 port 22".into(),
            note: "the first sign of it".into(),
            file: None,
        }
    }

    /// Opens Logs on a log file of three lines, the last of them twice.
    fn on_a_file<'a>(dir: &tempfile::TempDir, cx: &'a mut TestAppContext) -> (Entity<Logs>, &'a mut VisualTestContext) {
        let path = dir.path().canonicalize().unwrap().join("shop.log");
        let at = |ago: u64| jiff::Timestamp::from_microsecond((crate::data::logs::now_us() - ago * 1_000_000) as i64);
        let line = |ago, text| format!("{} {text}\n", at(ago).unwrap());
        let text = [
            line(9, "INFO the shop opens"),
            line(6, "ERROR the till is empty"),
            line(5, "ERROR the till is empty"),
        ];
        std::fs::write(&path, text.concat()).unwrap();
        let (logs, cx) = open(entries(), cx);
        logs.update(cx, |l, cx| l.edit(files::toggled("", &path), cx));
        assert_eq!(shown(&logs, cx), 3);
        (logs, cx)
    }

    #[gpui::test]
    fn b_marks_the_row_again_takes_it_away_and_typing_a_note_does_neither(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = stored(&dir);
        let (logs, cx) = on_a_file(&dir, cx);
        let row = logs.read_with(cx, |l, _| l.entry_rows().last().unwrap().1);
        logs.update(cx, |l, cx| l.select(Some(row), cx));
        focus(&logs, cx);
        cx.simulate_keystrokes("b");
        settle(cx);
        let all = bookmarks::read(&path).unwrap();
        assert_eq!((all.len(), all[0].text.as_str()), (1, "the till is empty"));
        assert!(all[0].file.as_deref().is_some_and(|f| f.ends_with("shop.log")));
        assert!(
            logs.read_with(cx, |l, _| l.marked(row).is_some()),
            "the folded line shows it"
        );

        let input = logs.read_with(cx, |l, _| l.marks.note.as_ref().unwrap().1.clone());
        cx.update(|window, cx| input.read(cx).focus_handle(cx).focus(window, cx));
        cx.simulate_input("bob x");
        cx.executor().advance_clock(SETTLED * 2);
        settle(cx);
        let all = bookmarks::read(&path).unwrap();
        assert_eq!((all.len(), all[0].note.as_str()), (1, "bob x"));

        focus(&logs, cx);
        cx.simulate_keystrokes("b");
        settle(cx);
        assert_eq!(
            bookmarks::read(&path).unwrap().len(),
            1,
            "a note is not thrown away unasked"
        );
    }

    #[gpui::test]
    fn a_bookmark_whose_entry_has_left_the_journal_is_still_there_with_its_text(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = stored(&dir);
        bookmarks::change(&path, |all| bookmarks::add(all, vec![gone()])).unwrap();
        let (logs, cx) = open(entries(), cx);
        settle(cx);
        logs.read_with(cx, |l, _| assert_eq!(l.marks.all, [gone()]));
        logs.update_in(cx, |l, window, cx| l.open_marks(window, cx));
        settle(cx);
        cx.run_until_parked();
        let page = timeline_page(&[gone()], &TimeZone::UTC);
        assert!(page.text.contains("the first sign of it") && page.text.contains("oscar from 192.168.1.9"));
    }

    #[gpui::test]
    fn a_file_that_cannot_be_read_is_said_and_left_alone(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = stored(&dir);
        std::fs::write(&path, "not = [toml").unwrap();
        let (logs, cx) = on_a_file(&dir, cx);
        logs.read_with(cx, |l, _| assert!(l.marks.failed.is_some()));
        let row = logs.read_with(cx, |l, _| l.entry_rows().next().unwrap().1);
        logs.update_in(cx, |l, window, cx| l.toggle_mark_of(row, window, cx));
        settle(cx);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not = [toml");
    }

    #[gpui::test]
    fn a_jump_lands_on_the_line_that_holds_the_entry(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        stored(&dir);
        let (logs, cx) = on_a_file(&dir, cx);
        let (line, last) = logs.read_with(cx, |l, _| {
            let line = l.entry_rows().last().unwrap().1;
            (line, mark_key(l.scan.index().rows().last().unwrap()))
        });
        logs.update(cx, |l, _| l.marks.wanted = Some(last));
        assert_eq!(
            logs.read_with(cx, |l, _| l.wanted_line()),
            Some(line),
            "folded into the one before"
        );
        logs.update(cx, |l, _| l.marks.wanted = Some((last.0, 1)));
        assert_eq!(
            logs.read_with(cx, |l, _| l.wanted_line()),
            None,
            "another entry of that moment is not it"
        );
    }

    #[test]
    fn a_timeline_is_in_order_with_its_notes_and_can_do_without_names() {
        let mut later = gone();
        (later.t_us, later.note) = (later.t_us + 60_000_000, "oscar again".into());
        let page = timeline_page(&[gone(), later], &TimeZone::UTC);
        let place = |s: &str| page.text.rfind(s).unwrap();
        assert!(place("22:13:20.000 +00:00 · Error · sshd") < place("the first sign of it"));
        assert!(place("the first sign of it") < place("22:14:20.000"));
        let hidden = page.without_names.unwrap();
        assert!(!hidden.contains("oscar") && !hidden.contains("192.168"), "{hidden}");
        assert!(hidden.contains("user1 again"), "a note names people too");
    }
}
