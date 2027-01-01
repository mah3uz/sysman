use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Task,
    Window, div, prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;

use super::Security;
use super::list::when;
use super::signins::plural;
use crate::data::checks::{self as data, Check, How, Ignored, Kind, State};
use crate::data::logs::now_us;
use crate::ui::context::Link;
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::chip::{chip, words};
use crate::ui::widgets::inspector::{action, actions, fact, facts_card, section, sections, state_line};
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, dot, status};
use crate::ui::widgets::save::Export;
use crate::ui::widgets::sidebar_list::{group, item, item_count, sidebar_list};
use crate::ui::widgets::state::{self as state_view, command, reading, spinner};
use crate::ui::widgets::table::{self as grid, Held, Table, fitting, text};
use crate::ui::widgets::tally::{tallies, tally};
use crate::ui::widgets::text::{body, caption, footnote};
use crate::ui::widgets::toolbar::status_bar;

const LABELS: (f32, f32) = (5.5 * BODY, 10.25 * BODY);
const LETTER: f32 = 0.6 * BODY;
const EVIDENCE: usize = 16;

/// How a row is told: an ignored one keeps its state but is no longer counted with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Shown {
    Is(State),
    Ignored,
}

impl Shown {
    const ALL: [Self; 4] = [
        Self::Is(State::Look),
        Self::Is(State::Unknown),
        Self::Is(State::Fine),
        Self::Ignored,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Is(State::Look) => "Look at this",
            Self::Is(State::Unknown) => "Can't tell",
            Self::Is(State::Fine) => "Fine",
            Self::Ignored => "Ignored",
        }
    }

    fn tone(self) -> Tone {
        match self {
            Self::Is(State::Look) => Tone::Warning,
            Self::Is(State::Fine) => Tone::Good,
            Self::Is(State::Unknown) | Self::Ignored => Tone::Quiet,
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Is(State::Look) => IconName::Search,
            Self::Is(State::Unknown) => IconName::CircleSlash,
            Self::Is(State::Fine) => IconName::CircleCheck,
            Self::Ignored => IconName::CircleStop,
        }
    }
}

fn icon(kind: Kind) -> IconName {
    match kind {
        Kind::Ports => IconName::EthernetPort,
        Kind::Firewall | Kind::Confinement | Kind::SecureBoot => IconName::ShieldCheck,
        Kind::SshPassword | Kind::SshRoot => IconName::SquareTerminal,
        Kind::RootAccounts | Kind::Administrators => IconName::User,
        Kind::Preload => IconName::Layers,
        Kind::Programs => IconName::AppWindow,
        Kind::Updates => IconName::ArrowDown,
        Kind::Restart => IconName::RefreshCw,
        Kind::Disk => IconName::HardDrive,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Col {
    Check,
    State,
    Found,
}

impl grid::Col for Col {
    fn key(self) -> &'static str {
        self.label()
    }

    fn label(self) -> &'static str {
        match self {
            Self::Check => "Check",
            Self::State => "Result",
            Self::Found => "What was found",
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::Check => 164.,
            Self::State => 108.,
            Self::Found => 150.,
        }
    }

    fn share(self) -> f32 {
        f32::from(self == Self::Found)
    }

    fn leads(self) -> bool {
        self == Self::Check
    }
}

#[derive(Default)]
pub struct List {
    all: Vec<Check>,
    ignored: Ignored,
    pub only: Option<Shown>,
    words: Vec<String>,
    /// Into `all`, in the order they are shown.
    lines: Vec<usize>,
    pub selected: Option<Kind>,
    pub sort: Option<(Col, bool)>,
}

impl List {
    fn shown(&self, check: &Check) -> Shown {
        if self.ignored.holds(check) {
            Shown::Ignored
        } else {
            Shown::Is(check.state)
        }
    }

    fn count(&self, shown: Shown) -> usize {
        self.all.iter().filter(|c| self.shown(c) == shown).count()
    }

    fn rebuild(&mut self) {
        let fits = |c: &Check| {
            let text = format!("{} {} {}", c.kind.label(), c.found, self.shown(c).label()).to_lowercase();
            let text = c
                .evidence
                .iter()
                .fold(text, |t, (l, v)| format!("{t} {l} {v}").to_lowercase());
            self.only.is_none_or(|o| o == self.shown(c)) && self.words.iter().all(|w| text.contains(w))
        };
        let mut lines: Vec<usize> = (0..self.all.len()).filter(|&i| fits(&self.all[i])).collect();
        let (col, descending) = grid::Rows::sort(self);
        lines.sort_by(|&a, &b| {
            let (a, b) = (&self.all[a], &self.all[b]);
            let order = match col {
                Col::Check => a.kind.label().cmp(b.kind.label()),
                Col::State => (self.shown(a), a.kind).cmp(&(self.shown(b), b.kind)),
                Col::Found => a.found.to_lowercase().cmp(&b.found.to_lowercase()),
            };
            if descending { order.reverse() } else { order }
        });
        self.lines = lines;
    }

    fn at(&self, row: usize) -> Option<&Check> {
        self.all.get(*self.lines.get(row)?)
    }

    pub fn chosen(&self) -> Option<&Check> {
        let kind = self.selected?;
        self.lines.iter().map(|&i| &self.all[i]).find(|c| c.kind == kind)
    }

    pub fn copied(&self) -> Option<String> {
        self.chosen().map(|check| details(check, self.shown(check)))
    }

    pub fn export(&self) -> Export {
        let row = |&i: &usize| {
            let c = &self.all[i];
            let evidence: Vec<String> = c.evidence.iter().map(|(l, v)| format!("{l}: {v}")).collect();
            vec![
                c.kind.label().to_owned(),
                self.shown(c).label().to_owned(),
                c.found.clone(),
                evidence.join("; "),
                c.notes.join(" "),
            ]
        };
        Export {
            head: &["check", "result", "found", "evidence", "notes"],
            rows: self.lines.iter().map(row).collect(),
        }
    }
}

fn details(c: &Check, shown: Shown) -> String {
    let mut out = vec![format!("{}: {}", c.kind.label(), shown.label()), c.found.clone()];
    out.extend(c.evidence.iter().map(|(label, value)| format!("{label}: {value}")));
    out.extend(c.notes.clone());
    out.join("\n")
}

impl grid::Rows for List {
    type Col = Col;
    type Key = Kind;

    fn count(&self) -> usize {
        self.lines.len()
    }

    fn key(&self, row: usize) -> Option<Kind> {
        self.at(row).map(|c| c.kind)
    }

    fn selected(&self) -> Option<Kind> {
        self.selected
    }

    fn select(&mut self, key: Option<Kind>) {
        self.selected = key;
    }

    fn sort(&self) -> (Col, bool) {
        self.sort.unwrap_or((Col::State, false))
    }

    fn set_sort(&mut self, sort: (Col, bool)) {
        self.sort = Some(sort);
        self.rebuild();
    }

    fn name(&self, row: usize, _: &App) -> String {
        let Some(check) = self.at(row) else {
            return String::new();
        };
        let (label, state) = (check.kind.label(), self.shown(check).label());
        format!("{label}, {state}, {}", check.found)
    }

    fn cell(&self, row: usize, col: Col, cx: &mut Context<grid::State<Self>>) -> AnyElement {
        let Some(check) = self.at(row) else {
            return div().into_any_element();
        };
        let t = theme(cx);
        let shown = self.shown(check);
        let main = if shown == Shown::Ignored {
            t.text_secondary
        } else {
            t.text
        };
        match col {
            Col::Check => text(check.kind.label(), main),
            Col::Found => text(check.found.clone(), t.text_secondary),
            Col::State => div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .min_w_0()
                .child(dot(shown.tone().colour(t), 6.))
                .child(text(shown.label(), main))
                .into_any_element(),
        }
    }

    fn menu(&self, row: usize, menu: PopupMenu) -> PopupMenu {
        let Some(check) = self.at(row) else { return menu };
        let copied = details(check, self.shown(check));
        menu.item(
            PopupMenuItem::new("Copy details")
                .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))),
        )
    }

    fn empty(&self) -> &'static str {
        "No matching checks"
    }
}

/// Read when the section is first opened, then only when asked.
pub struct Checks {
    pub list: Held<List>,
    read_at: Option<u64>,
    reading: Option<Task<()>>,
}

impl Checks {
    pub fn new(only: Option<Shown>, selected: Option<Kind>, sort: Option<(Col, bool)>, words: Vec<String>) -> Self {
        Self {
            list: Held::new(List {
                ignored: Ignored::load(),
                only,
                selected,
                sort,
                words,
                ..List::default()
            }),
            read_at: None,
            reading: None,
        }
    }

    pub fn search(&mut self, words: Vec<String>, cx: &mut App) {
        self.list.with(cx, |l| {
            l.words = words;
            l.rebuild();
        });
    }
}

impl Security {
    pub(super) fn open_checks(&mut self, cx: &mut Context<Self>) {
        if self.checks.read_at.is_none() && self.checks.reading.is_none() {
            self.read_checks(cx);
        }
    }

    pub(super) fn read_checks(&mut self, cx: &mut Context<Self>) {
        let read = cx.background_executor().spawn(async { data::load() });
        self.checks.reading = Some(cx.spawn(async move |this, cx| {
            let all = read.await;
            this.update(cx, |this, cx| this.apply_checks(all, cx)).ok();
        }));
        cx.notify();
    }

    pub(super) fn apply_checks(&mut self, all: Vec<Check>, cx: &mut Context<Self>) {
        self.checks.reading = None;
        self.checks.read_at = Some(now_us());
        self.checks.list.with(cx, |l| {
            l.all = all;
            l.rebuild();
        });
        #[cfg(debug_assertions)]
        if let Ok(id) = std::env::var("SYSMAN_DEV_SECURITY_SELECT") {
            self.checks.list.with(cx, |l| {
                l.selected = l.all.iter().map(|c| c.kind).find(|k| k.id() == id);
            });
        }
        self.sync(cx);
        cx.notify();
    }

    fn show_only(&mut self, only: Option<Shown>, cx: &mut Context<Self>) {
        self.checks.list.with(cx, |l| {
            l.only = only;
            l.rebuild();
        });
        self.sync(cx);
        cx.notify();
    }

    pub(super) fn ignore(&mut self, kind: Kind, ignored: bool, cx: &mut Context<Self>) {
        self.checks.list.with(cx, |l| {
            if let Some(check) = l.all.iter().find(|c| c.kind == kind) {
                l.ignored.set(check, ignored);
            }
            l.rebuild();
        });
        self.sync(cx);
        cx.notify();
    }

    pub(super) fn checks_ready(&self) -> bool {
        self.checks.read_at.is_some()
    }

    pub(super) fn checks_chip(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let only = self.checks.list.read(cx).only?;
        let shown = chip(
            "security-only",
            theme(cx).selection,
            words("", only.label(), cx),
            "Remove this filter",
            cx.listener(|this, _, _, cx| this.show_only(None, cx)),
            cx,
        );
        Some(shown.into_any_element())
    }

    pub(super) fn checks_header(&self, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let list = self.checks.list.read(cx);
        let told = Shown::ALL.into_iter().filter_map(|shown| {
            let n = list.count(shown);
            let label = match shown {
                Shown::Is(State::Look) => "to look at",
                Shown::Is(State::Unknown) => "can't tell",
                Shown::Is(State::Fine) => "fine",
                Shown::Ignored => "ignored",
            };
            let tone = if n > 0 { shown.tone() } else { Tone::Quiet };
            let always = shown == Shown::Is(State::Look);
            (always || n > 0).then(|| tally(n.to_string(), label, Some(tone.colour(t)), cx))
        });
        let busy = self.checks.reading.is_some();
        tallies(cx).when(self.checks_ready(), |d| d.children(told)).child(
            div()
                .ml_auto()
                .flex()
                .flex_row()
                .items_center()
                .children(busy.then(|| spinner(cx)))
                .child(
                    Button::new("security-check-again")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::RefreshCw))
                        .disabled(busy)
                        .map(|b| crate::ui::widgets::button::named(b, "Check again"))
                        .on_click(cx.listener(|this, _, _, cx| this.read_checks(cx))),
                ),
        )
    }

    pub(super) fn checks_sidebar(&self, cx: &Context<Self>) -> AnyElement {
        let list = self.checks.list.read(cx);
        let entry = |id: &'static str, icon, label: &'static str, n: usize, only: Option<Shown>| {
            item(id, icon, label, list.only == only, cx)
                .child(item_count(n.to_string(), cx))
                .on_click(cx.listener(move |this, _, _, cx| this.show_only(only, cx)))
        };
        let states = Shown::ALL
            .into_iter()
            .filter(|s| *s != Shown::Ignored || list.count(*s) > 0);
        sidebar_list("security-checks", cx)
            .child(group("Checks", cx))
            .child(entry("checks-all", IconName::LayoutList, "All", list.all.len(), None))
            .children(states.map(|s| entry(s.label(), s.icon(), s.label(), list.count(s), Some(s))))
            .into_any_element()
    }

    pub(super) fn checks_body(&self, cx: &App) -> AnyElement {
        if !self.checks_ready() {
            return reading("Reading the settings of this computer…", cx).into_any_element();
        }
        let list = self.checks.list.read(cx);
        if list.lines.is_empty() {
            let detail = format!(
                "{} made; none of them fits the search and the filter.",
                plural(list.all.len() as u64, "check was", "checks were")
            );
            return state_view::state(state_view::State::Nothing, "Nothing matches", detail, cx).into_any_element();
        }
        let table = self.checks.list.state.as_ref().expect("built before the first draw");
        grid::table(table, &self.keys, cx).into_any_element()
    }

    pub(super) fn checks_status(&self, cx: &App) -> Div {
        let t = theme(cx);
        let (tone, text) = match (&self.checks.reading, self.checks.read_at) {
            (None, Some(at)) => (Tone::Good, format!("Read at {}", when(at))),
            _ => (Tone::Notice, "Reading".to_owned()),
        };
        status_bar(cx)
            .child(status(tone.colour(t), text).flex_shrink_0())
            .child(div().flex_1())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child("Read without administrator rights · nothing is changed from here"),
            )
    }

    pub(super) fn fit_checks(&mut self, room: gpui::Pixels, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(rows) = self.checks.list.pending.take() {
            let table = grid::state(Table::new(rows), None, window, cx);
            cx.observe(&table, |this, _, cx| this.sync(cx)).detach();
            self.checks.list.state = Some(table);
        }
        if let Some(state) = &self.checks.list.state {
            const ALL: [Col; 3] = [Col::Check, Col::State, Col::Found];
            let cols = fitting(&ALL, &ALL, 2, room / window.rem_size() * 16. - grid::SCROLLBAR);
            grid::fit(state, cols, room, window, cx);
        }
    }

    pub(super) fn check(&self, cx: &Context<Self>) -> AnyElement {
        let list = self.checks.list.read(cx);
        let Some(check) = list.chosen() else {
            return div().into_any_element();
        };
        let t = theme(cx);
        let (kind, shown) = (check.kind, list.shown(check));
        let read = format!("read at {}", when(self.checks.read_at.unwrap_or_default()));
        let copied = details(check, shown);
        let longest = check.evidence.iter().map(|(label, _)| label.chars().count()).max();
        let label_width = (longest.unwrap_or_default() as f32 * LETTER).clamp(LABELS.0, LABELS.1);
        let rest = check.evidence.len().saturating_sub(EVIDENCE);
        let go = match kind {
            Kind::Ports => Some((IconName::Network, "Open Connections", Tab::Network, View::Connections)),
            Kind::Programs => Some((IconName::List, "Open Processes", Tab::Processes, View::Main)),
            _ => None,
        };
        let how = if check.state == State::Unknown {
            "How to find out"
        } else {
            "How to change it"
        };
        let ignore = match shown {
            Shown::Is(State::Fine) => None,
            Shown::Ignored => Some(("Stop ignoring", false)),
            Shown::Is(_) => Some(("Ignore", true)),
        };
        sections()
            .child(self.head(icon(kind), kind.label().into(), "Security check".into(), cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rem_px(6.))
                    .child(state_line(shown.tone().colour(t), shown.label(), read, "", cx))
                    .child(body(check.found.clone(), cx).font_weight(t.weight_semibold)),
            )
            .when(!check.evidence.is_empty(), |d| {
                let facts = check.evidence.iter().take(EVIDENCE);
                d.child(
                    facts_card(cx)
                        .children(facts.map(|(label, value)| fact(label.clone(), value.clone(), label_width, cx)))
                        .children((rest > 0).then(|| caption(format!("and {rest} more"), cx))),
                )
            })
            .when(!check.notes.is_empty(), |d| {
                let notes = check.notes.iter().map(|n| caption(n.clone(), cx));
                d.child(div().flex().flex_col().gap(rem_px(4.)).children(notes))
            })
            .child(section(IconName::Info, "Why it matters", cx).child(footnote(kind.why(), cx).text_color(t.text)))
            .when(!check.how.is_empty(), |d| {
                let steps = check.how.iter().map(|h| match h {
                    How::Say(text) => footnote(text.clone(), cx).text_color(t.text),
                    How::Run(text) => div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem_px(4.))
                        .children(command(text.clone(), cx)),
                });
                d.child(section(IconName::Pencil, how, cx).children(steps))
            })
            .child(
                actions()
                    .children(go.map(|(icon, label, tab, view)| {
                        action("security-check-go", icon, label)
                            .on_click(move |_, _, cx| navigate(tab, view, Link::default(), cx))
                    }))
                    .children(ignore.map(|(label, ignored)| {
                        action("security-check-ignore", Shown::Ignored.icon(), label)
                            .on_click(cx.listener(move |this, _, _, cx| this.ignore(kind, ignored, cx)))
                    }))
                    .child(
                        action("security-check-copy", IconName::Copy, "Copy details").on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                        }),
                    ),
            )
            .when(ignore.is_some(), |d| {
                let text = if shown == Shown::Ignored {
                    "You chose to ignore this. It comes back by itself when something else is found."
                } else {
                    "Ignoring keeps it at the end of the list until something else is found."
                };
                d.child(caption(text, cx))
            })
            .into_any_element()
    }
}
