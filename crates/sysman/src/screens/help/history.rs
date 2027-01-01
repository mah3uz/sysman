#[cfg(test)]
mod tests;

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{
    AnyElement, AppContext, Context, DismissEvent, Div, Entity, EventEmitter, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, Role, ScrollStrategy, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Task, Window, div, prelude::FluentBuilder, px, size,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Escape, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_component::scroll::ScrollableElement;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable, VirtualListScrollHandle, v_virtual_list};
use gpui_kit_assets::IconName;
use jiff::civil::Date;
use jiff::{Timestamp, tz::TimeZone};

use super::assistant::{Assistant, assistant};
use crate::data::asks::{self, All, Head};
use crate::data::logs::now_us;
use crate::ui::settings;
use crate::ui::theme::sizes::{BODY, line};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::named;
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::mark::{Tone, ToneColour as _, dot};
use crate::ui::widgets::rows::{ListKey, list_key, menu_anchor, open_menu, step};
use crate::ui::widgets::sidebar::{Side, Sidebar, Widths};
use crate::ui::widgets::sidebar_list::{group, item, listed, more, naming, pane};
use crate::ui::widgets::text::{announced, caption_said};
use crate::ui::widgets::toolbar::search_field;

const WIDTHS: Widths = Widths::new(260., 220., 420.);
const PAUSE: Duration = Duration::from_millis(250);
const DAY: f32 = 34.;
const LINE: f32 = line(BODY) + 7.;
const EMPTY: &str = "What you ask is kept here, so that you can come back to it.";
const OFF: &str = "New conversations are not kept.";

/// The user chose a conversation or a new one, and wants to write.
pub struct Chosen;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    Day(&'static str),
    Talk(usize),
}

fn day(us: u64, tz: &TimeZone) -> Date {
    let at = Timestamp::from_microsecond(us as i64).unwrap_or_default();
    tz.to_datetime(at).date()
}

fn title_of(day: Date, today: Date) -> &'static str {
    match (today - day).get_days() {
        ..=0 => "Today",
        1 => "Yesterday",
        2..=7 => "Previous 7 days",
        _ => "Older",
    }
}

fn lines(talks: &[Head], found: Option<&[String]>, today: Date, tz: &TimeZone) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut under = "";
    for (i, talk) in talks.iter().enumerate() {
        if found.is_some_and(|found| !found.contains(&talk.id)) {
            continue;
        }
        let title = title_of(day(talk.last_us, tz), today);
        if title != under {
            lines.push(Line::Day(title));
            under = title;
        }
        lines.push(Line::Talk(i));
    }
    lines
}

struct Search {
    cancel: Arc<AtomicBool>,
    _found: Task<()>,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default, PartialEq)]
struct Seen {
    kept: u64,
    shown: Option<String>,
    at_work: Option<(String, bool)>,
}

impl Seen {
    fn of(assistant: &Assistant) -> Self {
        Self {
            kept: assistant.kept(),
            shown: assistant.shown().map(str::to_owned),
            at_work: assistant.at_work().map(|(id, waits)| (id.to_owned(), waits)),
        }
    }
}

pub struct History {
    assistant: Entity<Assistant>,
    pub sidebar: Entity<Sidebar>,
    seen: Seen,
    /// `None` until they were read.
    all: Option<Result<All, String>>,
    reading: Option<Task<()>>,
    lines: Vec<Line>,
    today: Date,
    reveal: bool,
    scroll: VirtualListScrollHandle,
    keys: FocusHandle,
    at: Option<String>,
    under_pointer: Option<String>,
    menu_of: Option<String>,
    renaming: Option<(String, Entity<InputState>)>,
    input: Option<Entity<InputState>>,
    search: Option<Search>,
    /// `None` when nothing is searched for.
    found: Option<Vec<String>>,
    active: Option<Subscription>,
}

impl EventEmitter<Chosen> for History {}

fn delete_question(title: &str, works: bool) -> Confirm {
    let what = match works {
        true => "The assistant that works in it is stopped.",
        false => "Its questions and answers are deleted.",
    };
    let stays = "Your cases stay. This can't be undone.";
    Confirm {
        title: format!("Delete “{title}”?").into(),
        explain: format!("{what} {stays}").into(),
        action: "Delete",
        danger: true,
    }
}

impl History {
    pub fn new(small: bool, cx: &mut Context<Self>) -> Self {
        let sidebar = cx.new(|_| match small {
            true => Sidebar::closed_at_first("ask.small.left", Side::Left, WIDTHS),
            false => Sidebar::new("ask.left", Side::Left, WIDTHS),
        });
        let assistant = assistant(cx);
        cx.observe(&assistant, |this: &mut Self, assistant, cx| {
            let now = Seen::of(assistant.read(cx));
            if now == this.seen {
                return;
            }
            let before = std::mem::replace(&mut this.seen, now);
            if before.shown != this.seen.shown {
                this.reveal = true;
                this.bring();
            }
            if before.kept != this.seen.kept {
                this.read(cx);
            }
            cx.notify();
        })
        .detach();
        let mut this = Self {
            seen: Seen::of(assistant.read(cx)),
            assistant,
            sidebar,
            all: None,
            reading: None,
            lines: Vec::new(),
            today: Date::default(),
            reveal: true,
            scroll: VirtualListScrollHandle::new(),
            keys: cx.focus_handle().tab_stop(true),
            at: None,
            under_pointer: None,
            menu_of: None,
            renaming: None,
            input: None,
            search: None,
            found: None,
            active: None,
        };
        this.read(cx);
        this
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let read = cx.background_executor().spawn(async { asks::list() });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let mut all = read.await;
            this.update(cx, |this, cx| {
                let only_here = this.assistant.read(cx).only_here();
                if !only_here.is_empty() {
                    let mut talks = all.unwrap_or_default();
                    talks.talks.extend(only_here);
                    talks.talks.sort_by_key(|talk| std::cmp::Reverse(talk.last_us));
                    all = Ok(talks);
                }
                this.all = Some(all);
                if this.found.is_some() {
                    this.look(Duration::ZERO, cx);
                }
                this.lay();
                cx.notify();
            })
            .ok();
        }));
    }

    fn talks(&self) -> &[Head] {
        match &self.all {
            Some(Ok(all)) => &all.talks,
            _ => &[],
        }
    }

    fn lay(&mut self) {
        let tz = TimeZone::system();
        self.today = day(now_us(), &tz);
        self.lines = lines(self.talks(), self.found.as_deref(), self.today, &tz);
        self.bring();
    }

    fn bring(&mut self) {
        if let Some(i) = self.line_of(self.seen.shown.as_deref()).filter(|_| self.reveal) {
            self.reveal = false;
            self.scroll_to(i);
        }
    }

    fn scroll_to(&self, line: usize) {
        let line = if line == 1 { 0 } else { line };
        self.scroll.scroll_to_item(line, ScrollStrategy::Nearest);
    }

    fn talk(&self, line: usize) -> Option<&Head> {
        match self.lines.get(line)? {
            Line::Talk(i) => self.talks().get(*i),
            Line::Day(_) => None,
        }
    }

    fn line_of(&self, id: Option<&str>) -> Option<usize> {
        let id = id?;
        (0..self.lines.len()).find(|&i| self.talk(i).is_some_and(|t| t.id == id))
    }

    /// The line that the keys are on: the one they were on last, else the one that is shown, else the first.
    fn reached(&self) -> Option<usize> {
        let at = self.line_of(self.at.as_deref());
        at.or_else(|| self.line_of(self.seen.shown.as_deref()))
            .or_else(|| (0..self.lines.len()).find(|&i| self.talk(i).is_some()))
    }

    fn look(&mut self, after: Duration, cx: &mut Context<Self>) {
        self.search = None;
        let words = self.input.as_ref().map(|i| i.read(cx).value().trim().to_owned());
        let Some(words) = words.filter(|w| !w.is_empty()) else {
            if self.found.take().is_some() {
                self.reveal = true;
                self.lay();
            }
            return cx.notify();
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let theirs = cancel.clone();
        let found = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            let look = async move { asks::search(&words, &theirs) };
            let found = cx.background_executor().spawn(look).await;
            this.update(cx, |this, cx| {
                this.found = Some(found.unwrap_or_default());
                this.lay();
                cx.notify();
            })
            .ok();
        });
        self.search = Some(Search { cancel, _found: found });
    }

    fn open(&mut self, id: &str, cx: &mut Context<Self>) {
        self.at = Some(id.to_owned());
        self.assistant.update(cx, |a, cx| a.show(id, cx));
        self.chosen(cx);
    }

    fn open_new(&mut self, cx: &mut Context<Self>) {
        self.at = None;
        self.assistant.update(cx, |a, cx| a.show_new(cx));
        self.chosen(cx);
    }

    fn chosen(&mut self, cx: &mut Context<Self>) {
        self.lower(cx);
        cx.emit(Chosen);
    }

    /// Takes the sidebar away where it lies over the talk; false when it does not.
    pub fn lower(&mut self, cx: &mut Context<Self>) -> bool {
        self.sidebar.update(cx, |s, cx| {
            let over = s.lifted().is_some();
            if over {
                s.toggle(cx);
            }
            over
        })
    }

    fn start_renaming(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(title) = self.talks().iter().find(|t| t.id == id).map(|t| t.title.clone()) else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => this.end_renaming(true, window, cx),
            // a look at another window is no reason to lose what was typed
            InputEvent::Blur if window.is_window_active() => {
                this.renaming = None;
                cx.notify();
            }
            _ => {}
        })
        .detach();
        input.update(cx, |s, cx| {
            s.focus(window, cx);
            s.select_all(window, cx);
        });
        self.at = Some(id.to_owned());
        self.renaming = Some((id.to_owned(), input));
        cx.notify();
    }

    fn end_renaming(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, input)) = self.renaming.take() else {
            return;
        };
        let title = input.read(cx).value().trim().to_owned();
        let before = self.talks().iter().find(|t| t.id == id);
        if keep && before.is_some_and(|t| t.title != title) {
            self.assistant.update(cx, |a, cx| a.rename(&id, &title, cx));
        }
        self.keys.focus(window, cx);
        cx.notify();
    }

    fn ask_to_delete(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line) = self.line_of(Some(id)) else { return };
        let Some(talk) = self.talk(line) else { return };
        let works = self.seen.at_work.as_ref().is_some_and(|(at, _)| at == id);
        let question = delete_question(&talk.title, works);
        let (this, id) = (cx.entity().downgrade(), id.to_owned());
        question.ask(
            move |_, cx| {
                this.update(cx, |this, cx| {
                    let near = |by| step(Some(line), this.lines.len(), by, |i| this.talk(i).is_some());
                    let next = near(1).filter(|&i| i != line).or_else(|| near(-1));
                    this.at = next.and_then(|i| this.talk(i)).map(|t| t.id.clone());
                    this.assistant.update(cx, |a, cx| a.remove(&id, cx));
                })
                .ok();
            },
            window,
            cx,
        );
    }

    /// Leaves what is being typed, then the search, then the sidebar itself; false when there is nothing to leave.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.renaming.is_some() {
            self.end_renaming(false, window, cx);
            return true;
        }
        let typed = self.input.clone().filter(|i| !i.read(cx).value().is_empty());
        if let Some(input) = typed {
            input.update(cx, |s, cx| s.set_value("", window, cx));
            self.look(Duration::ZERO, cx);
            return true;
        }
        self.lower(cx)
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.keys.is_focused(window) {
            return;
        }
        let Some(line) = self.reached() else { return };
        let Some(id) = self.talk(line).map(|t| t.id.clone()) else {
            return;
        };
        match (list_key(e), e.keystroke.key.as_str()) {
            (Some(ListKey::Step(by)), _) => {
                let next = step(Some(line), self.lines.len(), by, |i| self.talk(i).is_some());
                if let Some(next) = next {
                    self.at = self.talk(next).map(|t| t.id.clone());
                    self.scroll_to(next);
                }
            }
            (Some(ListKey::Open), _) => self.open(&id, cx),
            (Some(ListKey::Menu), _) => self.open_menu(&id, window),
            (_, "f2") => self.start_renaming(&id, window, cx),
            (_, "delete") => self.ask_to_delete(&id, window, cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn open_menu(&mut self, id: &str, window: &mut Window) {
        self.at = Some(id.to_owned());
        self.menu_of = self.at.clone();
        open_menu(window);
    }

    fn line(&self, i: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(talk) = self.talk(i) else {
            let day = match self.lines.get(i) {
                Some(Line::Day(day)) => day,
                _ => "",
            };
            return group(day, cx).h(rem_px(DAY)).into_any_element();
        };
        let id = talk.id.clone();
        if let Some((_, input)) = self.renaming.as_ref().filter(|(of, _)| *of == id) {
            return naming(input, cx).h(rem_px(LINE)).into_any_element();
        }
        let at_work = self.seen.at_work.as_ref().filter(|(at, _)| *at == id);
        let mark = at_work.map(|(_, waits)| match waits {
            true => (Tone::Notice, "Waits for your answer"),
            false => (Tone::Quiet, "The assistant is at work"),
        });
        let title: SharedString = talk.title.clone().into();
        let is = |of: &Option<String>| of.as_ref() == Some(&id);
        let is_reached = self.reached() == Some(i);
        let by_keys = is_reached && self.keys.is_focused(window) && window.last_input_was_keyboard();
        let menu_open = is(&self.menu_of);
        let has_button = by_keys || menu_open || is(&self.under_pointer);
        let said = match mark {
            Some((_, word)) => format!("{title}, {word}"),
            None => title.to_string(),
        };
        let button = has_button.then(|| {
            let id = id.clone();
            named(Button::new("history-menu"), "Rename or delete")
                .ghost()
                .xsmall()
                .tab_stop(false)
                .icon(Icon::new(IconName::Ellipsis))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_menu(&id, window);
                    cx.notify();
                }))
        });
        let mark = mark.map(|(tone, word)| {
            div()
                .id("history-mark")
                .p(rem_px(3.))
                .child(dot(tone.colour(theme(cx)), 6.))
                .tooltip(move |window, cx| Tooltip::new(word).build(window, cx))
        });
        let (opens, points, menu) = (id.clone(), id.clone(), cx.entity().downgrade());
        // while it is saved a conversation can be here twice, and two rows of one id share whether they are pointed at
        listed(
            format!("history-{i}-{id}"),
            title.clone(),
            is(&self.seen.shown),
            by_keys,
            cx,
        )
        .relative()
        .pr(rem_px(3.))
        .aria_label(said)
        .when(menu_open && !is(&self.seen.shown), |d| d.bg(theme(cx).card))
        .when(is_reached, |d| d.aria_active_descendant())
        .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
        .on_hover(cx.listener(move |this, over: &bool, _, cx| {
            if *over {
                this.under_pointer = Some(points.clone());
            } else if this.under_pointer.as_ref() == Some(&points) {
                this.under_pointer = None;
            }
            cx.notify();
        }))
        .on_click(cx.listener(move |this, _, _, cx| this.open(&opens, cx)))
        .children(mark)
        .children(button)
        .when(is_reached, |d| {
            // below the button, which would take the keys from the list
            let corner = div().absolute().bottom_0().right(rem_px(12.)).size(px(1.));
            d.child(corner.child(menu_anchor()))
        })
        .test_support()
        .context_menu(move |m, _, cx| {
            let of = |id: &str| (menu.clone(), id.to_owned());
            let (this, opened) = of(&id);
            this.update(cx, |this, cx| {
                this.menu_of = Some(opened);
                cx.notify();
            })
            .ok();
            cx.subscribe_self(move |_, _: &DismissEvent, cx| {
                this.update(cx, |this, cx| {
                    this.menu_of = None;
                    cx.notify();
                })
                .ok();
            })
            .detach();
            let ((renames, renamed), (deletes, deleted)) = (of(&id), of(&id));
            m.item(PopupMenuItem::new("Rename").on_click(move |_, window, cx| {
                renames
                    .update(cx, |this, cx| this.start_renaming(&renamed, window, cx))
                    .ok();
            }))
            .item(PopupMenuItem::new("Delete").on_click(move |_, window, cx| {
                deletes
                    .update(cx, |this, cx| this.ask_to_delete(&deleted, window, cx))
                    .ok();
            }))
        })
        .into_any_element()
    }

    fn list(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let height = |line: &Line| match line {
            Line::Day(_) => DAY,
            Line::Talk(_) => LINE,
        };
        let sizes = self.lines.iter().map(|line| {
            let height = rem_px(height(line)).to_pixels(window.rem_size());
            size(px(0.), height)
        });
        let build = |this: &mut Self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>| {
            let line = |i| div().px(rem_px(8.)).child(this.line(i, window, cx));
            range.map(line).collect::<Vec<_>>()
        };
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("history-list")
                    .role(Role::ListBox)
                    .aria_label("Conversations")
                    .track_focus(&self.keys)
                    .size_full()
                    .child(
                        v_virtual_list(cx.entity(), "history-lines", Rc::new(sizes.collect()), build)
                            .track_scroll(&self.scroll)
                            .pb(rem_px(8.)),
                    ),
            )
            .vertical_scrollbar(&self.scroll)
    }

    fn instead(&self) -> Option<SharedString> {
        match &self.all {
            None => Some(SharedString::default()),
            Some(Err(why)) => Some(why.clone().into()),
            Some(Ok(_)) if !self.lines.is_empty() => None,
            Some(Ok(_)) if self.found.is_some() => Some("Nothing found".into()),
            Some(Ok(all)) if all.broken.is_empty() && asks::on() => Some(EMPTY.into()),
            Some(Ok(_)) => Some(SharedString::default()),
        }
    }

    fn unread(&self) -> Option<String> {
        let Some(Ok(all)) = &self.all else { return None };
        match all.broken.len() {
            0 => None,
            1 => Some("One conversation can't be read. It is left as it is.".into()),
            n => Some(format!("{n} conversations can't be read. They are left as they are.")),
        }
    }

    fn notes(&self, cx: &Context<Self>) -> Div {
        let note = |text: SharedString| caption_said(text, cx).px(rem_px(16.)).py(rem_px(6.));
        div()
            .flex_shrink_0()
            .children(self.unread().map(|text| note(text.into())))
            .when(!asks::on(), |d| {
                d.child(
                    note(OFF.into()).child(
                        more("history-settings", "Change in Settings", cx)
                            .px_0()
                            .tab_index(0)
                            .on_click(|_, _, cx| settings::open_storage(cx))
                            .test_support(),
                    ),
                )
            })
    }

    fn ensure_widgets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.get_or_insert_with(|| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
            cx.subscribe(&input, |this: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.look(PAUSE, cx);
                }
            })
            .detach();
            input
        });
        self.active.get_or_insert_with(|| {
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.read(cx);
                }
            })
        });
    }
}

impl Render for History {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_widgets(window, cx);
        if self.today != day(now_us(), &TimeZone::system()) {
            self.lay();
        }
        let new = item("history-new", IconName::Plus, "New question", false, cx)
            .role(Role::Button)
            .on_click(cx.listener(|this, _, _, cx| this.open_new(cx)))
            .test_support();
        let top = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(rem_px(6.))
            .px(rem_px(8.))
            .pt(rem_px(8.))
            .child(new)
            .child(
                div()
                    .flex()
                    .child(search_field(self.input.as_ref(), Vec::new(), None, cx)),
            );
        let body = match self.instead() {
            Some(text) => div()
                .flex_1()
                .min_h_0()
                .child(caption_said(text, cx).px(rem_px(16.)).pt(rem_px(14.))),
            None => self.list(window, cx),
        };
        let found = self.found.as_ref().map(|_| {
            let count = self.lines.iter().filter(|l| matches!(l, Line::Talk(_))).count();
            match count {
                0 => "Nothing found".to_owned(),
                1 => "One conversation found".to_owned(),
                n => format!("{n} conversations found"),
            }
        });
        pane(cx)
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                if !this.escape(window, cx) {
                    cx.propagate();
                }
            }))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" && this.escape(window, cx) {
                    return cx.stop_propagation();
                }
                this.key(e, window, cx);
            }))
            .children(found.map(|said| announced("history-announce", said)))
            .child(top)
            .child(body)
            .child(self.notes(cx))
    }
}
