mod rank;
mod recent;
mod sources;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, Focusable, InteractiveElement, IntoElement, ParentElement, Render,
    ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Task, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder,
};
use gpui_component::input::{InputEvent, InputState, MoveDown, MovePageDown, MovePageUp, MoveUp};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use crate::data::live::Live;
use crate::data::prefs::prefs;
use crate::screens::processes::Icons;
use crate::ui::actions::commands;
use crate::ui::context::{Link, Subject};
use crate::ui::looks::Looks as _;
use crate::ui::settings;
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::app_icon::{self, card};
use crate::ui::widgets::keys::keys;
use crate::ui::widgets::rows::{cell, row, rows};
use crate::ui::widgets::sheet::sheet;
use crate::ui::widgets::state::{self, reading, spinner};
use crate::ui::widgets::toolbar::{field, status_bar};
use rank::{Score, score};
use recent::Recent;
use sources::{Entry, Go, Kind, Source};

const CARD: f32 = 16.;
const WIDTH: f32 = 680.;
const HEIGHT: f32 = 460.;
const WORD: f32 = 6.75 * BODY;
const PAGE: isize = 12;

struct Palette {
    input: Entity<InputState>,
    query: String,
    /// The query before it was put in lower case, as a path needs it.
    typed: String,
    entries: Vec<Entry>,
    /// Places in `entries`, the best first.
    found: Vec<usize>,
    selected: usize,
    /// The selection was moved, so what is listed may no longer change its order under it.
    moved: bool,
    recent: Recent,
    waiting: Vec<Source>,
    unread: Vec<(&'static str, String)>,
    scroll: UniformListScrollHandle,
    _reads: Vec<Task<()>>,
}

pub fn open(live: Entity<Live>, window: &mut Window, cx: &mut App) {
    Icons::want(cx);
    let commands = commands();
    let can = |c: &crate::ui::actions::Binding| !c.on_screen || window.is_action_available(c.action.as_ref(), cx);
    let mut entries = {
        let prefs = prefs().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        sources::own(&commands, can, &prefs)
    };
    entries.extend(sources::hardware(live.read(cx)));
    let absent = live.read(cx).latest.is_none();
    let view = cx.new(|cx| Palette::new(entries, absent, window, cx));
    let input = view.read(cx).input.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        sheet(dialog, view.clone(), (WIDTH, HEIGHT), window, cx)
    });
    input.read(cx).focus_handle(cx).focus(window, cx);
    #[cfg(debug_assertions)]
    cx.set_global(DevInput(input));
}

#[cfg(debug_assertions)]
struct DevInput(Entity<InputState>);

#[cfg(debug_assertions)]
impl gpui::Global for DevInput {}

/// Development aid: opens the palette once the first readings are in, with `text` typed.
#[cfg(debug_assertions)]
pub fn open_with<T: 'static>(text: String, window: &mut Window, cx: &mut Context<T>) {
    cx.spawn_in(window, async move |_, cx| {
        cx.background_executor().timer(std::time::Duration::from_secs(4)).await;
        cx.update(crate::ui::shell::find).ok();
        cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
        cx.update(|window, cx| {
            let input = cx.global::<DevInput>().0.clone();
            input.update(cx, |s, cx| {
                s.set_value(text.clone(), window, cx);
                cx.emit(InputEvent::Change);
            });
        })
        .ok();
    })
    .detach();
}

impl Palette {
    fn new(entries: Vec<Entry>, absent: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find a screen, service, process, setting…"));
        cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let typed = input.read(cx).value().trim().to_owned();
                    if typed != this.typed {
                        this.query = typed.to_lowercase();
                        this.typed = typed;
                        this.rank();
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => this.choose(this.selected, window, cx),
                _ => {}
            },
        )
        .detach();
        let reads = Source::ALL
            .into_iter()
            .map(|source| {
                let read = cx.background_executor().spawn(async move { source.read() });
                cx.spawn(async move |this, cx| {
                    let answer = read.await;
                    #[cfg(debug_assertions)]
                    if std::env::var_os("SYSMAN_DEV_PALETTE_HOLD").is_some() {
                        return;
                    }
                    this.update(cx, |this, cx| {
                        this.answered(source, answer);
                        cx.notify();
                    })
                    .ok();
                })
            })
            .collect();
        let missing = absent.then(|| {
            (
                "disks, adapters and metrics",
                "the collector sent nothing yet".to_owned(),
            )
        });
        let mut this = Self {
            input,
            query: String::new(),
            typed: String::new(),
            entries,
            found: Vec::new(),
            selected: 0,
            moved: false,
            recent: recent::read(cx),
            waiting: Source::ALL.to_vec(),
            unread: missing.into_iter().collect(),
            scroll: UniformListScrollHandle::new(),
            _reads: reads,
        };
        this.rank();
        this
    }

    fn answered(&mut self, source: Source, answer: Result<Vec<Entry>, String>) {
        self.waiting.retain(|s| *s != source);
        let from = self.entries.len();
        match answer {
            Ok(entries) => self.entries.extend(entries),
            Err(e) => self.unread.push((source.label(), e)),
        }
        if self.query.is_empty() && !self.moved {
            self.rank();
        } else {
            let late = self.ranked(from);
            self.found.extend(late);
        }
    }

    fn rank(&mut self) {
        self.entries.retain(|e| e.kind != Kind::Path);
        let home = std::env::var_os("HOME").map(Into::into);
        self.entries.extend(sources::paths(&self.typed, home));
        self.found = self.ranked(0);
        (self.selected, self.moved) = (0, false);
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    /// The entries after `from` that match, the best first; with nothing typed, those chosen before come first.
    fn ranked(&self, from: usize) -> Vec<usize> {
        let query = self.query.as_str();
        // with a colon only a port is meant
        let (colon, digits) = query.strip_prefix(':').map_or((false, query), |digits| (true, digits));
        let number: Option<u32> = digits.parse().ok();
        let mut found: Vec<_> = (from..self.entries.len())
            .filter_map(|i| {
                let e = &self.entries[i];
                let recent = self.recent.place(&e.id);
                let score = if query.is_empty() {
                    (recent.is_some() || matches!(e.kind, Kind::Here | Kind::Screen | Kind::Action)).then_some(None)
                } else {
                    let words = || score(query, &e.text, &e.beside);
                    match (e.kind, number) {
                        (Kind::Path, _) => Some(Score::EXACT),
                        (Kind::Port, Some(n)) => (e.number == Some(n)).then_some(Score::EXACT),
                        (Kind::Pid, Some(n)) => (!colon && e.number == Some(n)).then_some(Score::EXACT),
                        (Kind::Pid, None) => None,
                        (Kind::Remote, _) if number.is_some() || !query.contains(['.', ':']) => None,
                        // its detail holds a PID, which has an entry of its own
                        (Kind::Process, Some(_)) => score(query, &e.text, &Default::default()),
                        _ => words(),
                    }
                    .map(Some)
                }?;
                let exact_number = number.is_some() && e.number.is_some();
                let began = !query.is_empty() && !exact_number && !e.text.begins(query);
                let place = (recent.unwrap_or(usize::MAX), began, e.kind);
                let length = if query.is_empty() { 0 } else { e.name.len() };
                Some((score, place, length, i))
            })
            .collect();
        found.sort_by(|a, b| {
            let name = |i: usize| &self.entries[i].name;
            let order = (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2));
            order.then_with(|| {
                if a.2 == 0 {
                    a.3.cmp(&b.3)
                } else {
                    name(a.3).cmp(name(b.3))
                }
            })
        });
        let mut listed = HashMap::new();
        found
            .into_iter()
            .map(|(.., i)| i)
            .filter(|&i| {
                let kind = self.entries[i].kind;
                let n: &mut usize = listed.entry(kind).or_default();
                *n += 1;
                !kind.handful() || *n <= sources::FEW
            })
            .collect()
    }

    /// Text that names nothing is offered to the log, once everything has been asked.
    fn offers_logs(&self) -> bool {
        self.found.is_empty() && !self.query.is_empty() && self.waiting.is_empty()
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = self.found.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(by).min(last);
        self.moved = true;
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn choose(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.input.read(cx).value().trim().to_owned();
        let go = match self.found.get(at).map(|&i| &self.entries[i]) {
            Some(entry) => {
                recent::chosen(&entry.id, cx);
                entry.go.clone()
            }
            None if self.offers_logs() => Go::Link(Tab::Logs, View::Main, Subject::LogQuery(typed)),
            None => return,
        };
        // gives the keys back to the screen, which an action is then sent to
        window.close_dialog(cx);
        match go {
            Go::Screen(tab, view) => navigate(tab, view, Link::default(), cx),
            Go::Link(tab, view, subject) => navigate(tab, view, subject.into(), cx),
            Go::Setting(place) => settings::open_place(place, cx),
            Go::Run(i) => {
                if let Some(command) = commands().into_iter().nth(i) {
                    window.dispatch_action(command.action, cx);
                }
            }
        }
    }

    fn line(&self, at: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let e = &self.entries[self.found[at]];
        row(("found", at), at == self.selected, cx)
            .child(match &e.behind {
                Some(behind) => card(Icons::index(cx).who(behind.who()), e.icon, CARD),
                None => app_icon::room(CARD)
                    .flex()
                    .justify_center()
                    .child(Icon::new(e.icon).small().text_color(t.text_secondary))
                    .into_any_element(),
            })
            .child(div().flex_shrink_0().max_w_1_2().truncate().child(e.name.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text_secondary)
                    .child(e.detail.clone()),
            )
            .when(!e.keys.is_empty(), |d| d.child(keys(&e.keys, cx)))
            .child(cell(e.word, WORD, cx))
            .on_click(cx.listener(move |this, _, window, cx| this.choose(at, window, cx)))
            .into_any_element()
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.offers_logs() {
            let typed = self.input.read(cx).value().trim().to_owned();
            let detail = "Screens, actions, settings, services, processes, users, ports, connections, log sources, \
                          disks, adapters, metrics and saved filters were looked through.";
            let logs = row("search-logs", true, cx)
                .child(
                    Icon::new(IconName::FileText)
                        .small()
                        .text_color(theme(cx).text_secondary),
                )
                .child(div().min_w_0().truncate().child(format!("Search logs for “{typed}”")))
                .on_click(cx.listener(|this, _, window, cx| this.choose(0, window, cx)));
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(div().pt(rem_px(2.)).text_size(theme(cx).caption).child(logs))
                .child(state::state(
                    state::State::Nothing,
                    "Nothing here has that name",
                    detail,
                    cx,
                ))
                .into_any_element();
        }
        if self.found.is_empty() {
            return reading(self.reading(), cx).into_any_element();
        }
        let me = cx.entity().downgrade();
        rows(
            "palette",
            self.found.len(),
            &self.scroll,
            move |range, _, cx| {
                me.update(cx, |this, cx| range.map(|at| this.line(at, cx)).collect())
                    .unwrap_or_default()
            },
            cx,
        )
        .into_any_element()
    }

    fn reading(&self) -> String {
        let names: Vec<&str> = self.waiting.iter().map(|s| s.label()).collect();
        format!("Reading {}…", names.join(", "))
    }

    fn status(&self, cx: &App) -> impl IntoElement {
        let t = theme(cx);
        let hint = |key: &'static str, what: &'static str| {
            div()
                .flex()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap(rem_px(5.))
                .child(keys(key, cx))
                .child(what)
        };
        let unread = (!self.unread.is_empty()).then(|| {
            let names: Vec<&str> = self.unread.iter().map(|(name, _)| *name).collect();
            let why: Vec<String> = self.unread.iter().map(|(name, e)| format!("{name}: {e}")).collect();
            let why = SharedString::from(why.join("\n"));
            div()
                .id("palette-unread")
                .min_w_0()
                .truncate()
                .text_color(t.ink(t.orange))
                .child(format!("Could not read {}", names.join(", ")))
                .tooltip(move |window, cx| Tooltip::new(why.clone()).build(window, cx))
        });
        let waiting = !self.waiting.is_empty() && !self.found.is_empty();
        status_bar(cx)
            .when(waiting, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .min_w_0()
                        .items_center()
                        .gap(rem_px(6.))
                        .child(spinner(cx))
                        .child(div().min_w_0().truncate().child(self.reading())),
                )
            })
            .children(unread)
            .child(div().flex_1())
            .child(hint("enter", "Open"))
            .child(hint("escape", "Close"))
    }
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let head = field(IconName::Search, Some(&self.input), Vec::new(), None, cx).max_w_full();
        div()
            .size_full()
            .flex()
            .flex_col()
            // the field would keep these to itself
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(-1, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(1, cx)))
            .capture_action(cx.listener(|this, _: &MovePageUp, _, cx| this.step(-PAGE, cx)))
            .capture_action(cx.listener(|this, _: &MovePageDown, _, cx| this.step(PAGE, cx)))
            .child(div().flex().flex_row().flex_shrink_0().p(rem_px(10.)).child(head))
            .child(div().flex().flex_col().flex_1().min_h_0().child(self.body(cx)))
            .child(self.status(cx))
    }
}
