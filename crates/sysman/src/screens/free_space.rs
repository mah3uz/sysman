mod details;
mod foot;
pub(crate) mod known;
mod names;
mod review;
mod store;
#[cfg(test)]
mod tests;
mod work;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, FocusHandle, Focusable, Hsla, InteractiveElement, IntoElement,
    KeyDownEvent, ListAlignment, ListOffset, ListState, MouseButton, ParentElement, Pixels, Render, Role, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, div, list, prelude::FluentBuilder, px, relative,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::scroll::ScrollableElement;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

pub(crate) use self::foot::foot;
use self::store::{Look, Store, store};
use crate::charts::format::bytes;
use crate::data::desktop::{Program, Who};
use crate::data::free_space::{self, Group, Item, Removal, Way, item_at, projects, totals};
use crate::screens::disk_map::{modified_text, now_s};
use crate::screens::processes::Icons;
use crate::ui::looks::Looks as _;
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::sizes::{self, BODY, CAPTION};
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::views;
use crate::ui::widgets::app_icon::{card, no_app_icon, room};
use crate::ui::widgets::button::{button, labelled};
use crate::ui::widgets::folder::folder;
use crate::ui::widgets::mark::tipped;
use crate::ui::widgets::meter::{Part, named_meter, names};
use crate::ui::widgets::rows::{LIST_CONTEXT, ListKey, list_key, step};
use crate::ui::widgets::sidebar::{self, Side, Sidebar, Widths};
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::text::{body_said, footnote_said, said};
use crate::ui::widgets::tick::tick;
use crate::ui::widgets::toolbar::{status_bar, toolbar};
use crate::ui::widgets::{hairline_bottom, inspector, layout};
use gpui_component::tooltip::Tooltip;

const DETAILS: Widths = Widths::new(384., 320., 600.);
const MINUTE: Duration = Duration::from_secs(60);
const OVERDRAW: f32 = 400.;
const ROW: f32 = sizes::line(BODY) + sizes::line(CAPTION) + 7.;
const TICK: f32 = 16.;
const HOW: f32 = 222.;
const HOW_NARROW: f32 = 200.;
const AGE: f32 = 150.;
const SIZE: f32 = 104.;
/// Where the list is narrower than this, the age is only in the details.
const WITH_AGE: f32 = 940.;
/// Where it is narrower than this, how it goes stands under the name.
const WITH_HOW: f32 = 600.;
const GROUPS: [Group; 3] = [Group::ComesBack, Group::LosesPast, Group::LookFirst];
/// Several build folders stand under one line.
const SEVERAL: usize = 2;

const CARD: f32 = 22.;

struct Kind {
    icon: IconName,
    name: &'static str,
    says: &'static str,
}

fn kind(group: Group) -> Kind {
    let (icon, name, says) = match group {
        Group::ComesBack => (
            IconName::RotateCcw,
            "Comes back by itself",
            "Programs make or download it again when they need it.",
        ),
        Group::LosesPast => (
            IconName::Clock,
            "You only lose the past",
            "Nothing stops working. You can no longer look back.",
        ),
        Group::LookFirst => (
            IconName::Eye,
            "Look first",
            "You may still want this. Open each one before you decide.",
        ),
    };
    Kind { icon, name, says }
}

fn colour(group: Group, t: &Theme) -> Hsla {
    match group {
        Group::ComesBack => t.teal,
        Group::LosesPast => t.purple,
        Group::LookFirst => t.blue,
    }
}

fn way_icon(item: &Item) -> IconName {
    match item.handling().way {
        _ if item.handling().blocked.is_some() => IconName::CircleSlash,
        Way::Itself if matches!(item.removal, Removal::Tool { .. }) => IconName::SquareTerminal,
        Way::Itself => IconName::Trash,
        Way::ForGood => IconName::CircleX,
        Way::Command if matches!(item.removal, Removal::Command { root: true, .. }) => IconName::ShieldCheck,
        Way::Command => IconName::SquareTerminal,
        Way::Program => IconName::AppWindow,
        Way::ByItself => IconName::Clock,
    }
}

/// The program or tool whose card stands beside it.
fn who(item: &Item) -> Option<Who<'_>> {
    let runs = item.runs.as_deref()?;
    Some(Who::Program(Program::new(runs, "")))
}

/// On a plain card, for what is of no program that is known.
fn glyph(item: &Item) -> IconName {
    match item.id.as_str() {
        "trash" => IconName::Trash,
        "journal" => IconName::FileText,
        "core-dumps" => IconName::Skull,
        "packages" => IconName::Blocks,
        "kernels" => IconName::CircuitBoard,
        _ if item.program.is_some() => IconName::AppWindow,
        _ => IconName::Folder,
    }
}

fn plain(glyph: IconName) -> AnyElement {
    if matches!(glyph, IconName::Folder) {
        let place = room(CARD).flex().justify_center();
        return place.child(folder(None, CARD)).into_any_element();
    }
    no_app_icon(glyph, CARD)
}

fn beside(card: AnyElement, words: Stateful<Div>) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(10.))
        .child(card)
        .child(words.flex_1().min_w_0())
}

fn up_to(n: u64) -> String {
    format!("up to {}", bytes(n as f64))
}

fn size(item: &Item) -> String {
    item.bytes.map_or_else(|| "size not known".into(), up_to)
}

fn changed(at: SystemTime) -> String {
    let seconds = at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    match now_s() - seconds {
        // seconds would change the line with every look at it
        0..60 => "just now".into(),
        _ => modified_text(seconds, now_s()),
    }
}

fn counted_seconds(n: u64) -> String {
    format!("{n} second{}", if n == 1 { "" } else { "s" })
}

#[derive(Debug, Clone, PartialEq)]
enum Line {
    Group(Group),
    /// Nothing of this group was found so far.
    Empty(Group),
    /// The build folders of several projects.
    Fold,
    Item {
        id: String,
        inside: bool,
    },
}

impl Line {
    fn stops(&self) -> bool {
        matches!(self, Self::Fold | Self::Item { .. })
    }
}

fn lines(store: &Store, open: bool) -> Vec<Line> {
    let folders = projects(&store.items);
    let folds = folders.iter().map(|p| p.items.len()).sum::<usize>() >= SEVERAL;
    let built: Option<u64> = folds.then(|| folders.iter().map(|p| p.bytes).sum());
    let mut out = Vec::new();
    for group in GROUPS {
        let mine = store.items.iter().filter(|i| i.group == group);
        let mut lines = Vec::new();
        for item in mine.filter(|i| !folds || i.project.is_none()) {
            let line = Line::Item {
                id: item.id.clone(),
                inside: false,
            };
            lines.push((item.bytes, vec![line]));
        }
        if let Some(sum) = built.filter(|_| group == Group::LookFirst) {
            let children = folders
                .iter()
                .flat_map(|p| &p.items)
                .filter(|_| open)
                .map(|i| Line::Item {
                    id: i.id.clone(),
                    inside: true,
                });
            lines.push((Some(sum), [Line::Fold].into_iter().chain(children).collect()));
        }
        lines.sort_by_key(|l| std::cmp::Reverse(l.0.map(|b| b.max(1))));
        match lines.is_empty() {
            true if !store.looking() => {}
            true => out.extend([Line::Group(group), Line::Empty(group)]),
            false => {
                out.push(Line::Group(group));
                out.extend(lines.into_iter().flat_map(|l| l.1));
            }
        }
    }
    out
}

pub struct FreeSpace {
    store: Entity<Store>,
    keys: FocusHandle,
    list: ListState,
    lines: Vec<Line>,
    chosen: Option<Line>,
    open: bool,
    details: Entity<Sidebar>,
    /// A folder another screen asked for, once the look is done.
    wanted: Option<PathBuf>,
    unfocused: bool,
    worked: bool,
    rem: Pixels,
}

impl Focusable for FreeSpace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.keys.clone()
    }
}

impl FreeSpace {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Icons::want(cx);
        let store = store(cx);
        cx.observe(&store, |this: &mut Self, store, cx| {
            let work = store.read(cx).work.is_some();
            // the button that had the keys went with the result
            this.unfocused |= std::mem::replace(&mut this.worked, work) && !work;
            cx.notify();
        })
        .detach();
        let worked = store.read(cx).work.is_some();
        if store.read(cx).look == Look::Never {
            store.update(cx, |s, cx| s.look(cx));
        }
        cx.spawn(async move |this, cx| {
            // the page says how long ago things were
            loop {
                cx.background_executor().timer(MINUTE).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
        .detach();
        let details = cx.new(|_| Sidebar::on_demand("free-space.right", Side::Right, DETAILS));
        cx.observe(&details, |_, _, cx| cx.notify()).detach();
        Self {
            store,
            keys: cx.focus_handle(),
            list: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            lines: vec![],
            chosen: None,
            open: false,
            details,
            wanted: None,
            unfocused: true,
            worked,
            rem: px(16.),
        }
    }

    pub fn show_folder(&mut self, folder: &Path, cx: &mut Context<Self>) {
        self.wanted = Some(folder.to_path_buf());
        cx.notify();
    }

    fn find_wanted(&mut self, cx: &mut Context<Self>) {
        if self.store.read(cx).looking() {
            return;
        }
        let Some(folder) = self.wanted.take() else { return };
        let found = item_at(&self.store.read(cx).items, &folder).map(|(i, _)| (i.id.clone(), i.project.is_some()));
        if let Some((id, project)) = found {
            self.open |= project;
            self.arrange(cx);
            let line = self
                .lines
                .iter()
                .find(|l| matches!(l, Line::Item { id: i, .. } if *i == id));
            self.choose(line.cloned(), cx);
        }
    }

    fn arrange(&mut self, cx: &mut Context<Self>) {
        let lines = lines(self.store.read(cx), self.open);
        let front = self.lines.iter().zip(&lines).take_while(|(a, b)| a == b).count();
        let back = self.lines[front..].iter().rev().zip(lines[front..].iter().rev());
        let back = back.take_while(|(a, b)| a == b).count();
        let (old, new) = (front..self.lines.len() - back, lines.len() - back - front);
        if !old.is_empty() || new > 0 {
            self.list.splice(old, new);
        }
        self.lines = lines;
        if self.chosen.as_ref().is_some_and(|l| !self.lines.contains(l)) {
            self.choose(None, cx);
        }
    }

    fn choose(&mut self, line: Option<Line>, cx: &mut Context<Self>) {
        let shows = matches!(line, Some(Line::Item { .. }));
        self.show(line, shows, cx);
    }

    fn show(&mut self, line: Option<Line>, details: bool, cx: &mut Context<Self>) {
        if let Some(ix) = line.as_ref().and_then(|l| self.lines.iter().position(|o| o == l)) {
            self.list.scroll_to_reveal_item(ix);
        }
        self.chosen = line;
        self.details.update(cx, |s, cx| s.set_collapsed(!details, cx));
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let at = self
            .chosen
            .as_ref()
            .and_then(|c| self.lines.iter().position(|l| l == c));
        let next = step(at, self.lines.len(), by, |i| self.lines[i].stops());
        let Some(ix) = next else { return };
        let line = self.lines[ix].clone();
        // moving through the list keeps the details open or closed as they are
        let shows = self.details.read(cx).open() && matches!(line, Line::Item { .. });
        self.show(Some(line), shows, cx);
        if ix == self.lines.iter().position(Line::stops).unwrap_or(0) {
            self.list.scroll_to(ListOffset::default());
        }
    }

    fn unfold(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        cx.notify();
    }

    fn chosen_item<'a>(&self, cx: &'a App) -> Option<&'a Item> {
        match &self.chosen {
            Some(Line::Item { id, .. }) => self.store.read(cx).items.iter().find(|i| i.id == *id),
            _ => None,
        }
    }

    fn press_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.keys.is_focused(window) {
            return;
        }
        let item = self.chosen_item(cx).cloned();
        match (e.keystroke.key.as_str(), list_key(e)) {
            ("space", _) => match (&self.chosen, &item) {
                (Some(Line::Fold), _) => self.unfold(cx),
                (_, Some(item)) => self.toggle(&item.id, cx),
                _ => return,
            },
            ("right", _) if self.chosen == Some(Line::Fold) && !self.open => self.unfold(cx),
            ("left", _) if self.chosen == Some(Line::Fold) && self.open => self.unfold(cx),
            (_, Some(ListKey::Step(by))) => self.step(by, cx),
            (_, Some(ListKey::Open)) => match &self.chosen {
                Some(Line::Fold) => self.unfold(cx),
                line => self.choose(line.clone(), cx),
            },
            (_, Some(ListKey::Copy)) => match item {
                Some(item) => {
                    let paths = item.paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>();
                    let text = item.handling().command.unwrap_or_else(|| match paths.is_empty() {
                        true => item.name.clone(),
                        false => paths.join("\n"),
                    });
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                }
                None => return,
            },
            (_, Some(ListKey::Close)) if self.details.read(cx).open() => {
                self.details.update(cx, |s, cx| s.set_collapsed(true, cx))
            }
            (_, Some(ListKey::Close)) if self.chosen.is_some() => self.choose(None, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn toggle(&self, id: &str, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            let on = !s.is_ticked(id);
            s.tick(id, on, cx);
        });
    }

    fn tools(&self, cx: &Context<Self>) -> Div {
        let store = self.store.read(cx);
        let ghost = |id: &'static str, icon: IconName, label: &'static str| {
            labelled(Button::new(id).ghost().small().icon(Icon::new(icon)), label, cx)
        };
        let bar = toolbar(cx).children(views::switch(Tab::Disk, cx));
        match store.look {
            Look::Going(since) => bar
                .child(
                    ghost("free-space-stop", IconName::X, "Stop")
                        .on_click(cx.listener(|this, _, _, cx| this.store.update(cx, |s, cx| s.stop_looking(cx)))),
                )
                .child(spinner(cx))
                .child(footnote_said(
                    format!("Looking, {} so far", counted_seconds(since.elapsed().as_secs())),
                    cx,
                )),
            Look::Never => bar,
            Look::Done { at, stopped, .. } => {
                let when = changed(at);
                let text = match stopped {
                    true => format!("Stopped {when}, so there may be more"),
                    false => format!("Looked {when}"),
                };
                bar.when(!store.clearing(), |d| {
                    d.child(
                        ghost("free-space-again", IconName::RefreshCw, "Look again")
                            .on_click(cx.listener(|this, _, _, cx| this.store.update(cx, |s, cx| s.look(cx)))),
                    )
                })
                .child(footnote_said(text, cx))
            }
        }
    }

    fn sum(&self, nothing: bool, cx: &App) -> Option<Div> {
        let t = theme(cx);
        let store = self.store.read(cx);
        let space = store.home.as_ref().and_then(|d| Some((d, d.space?)));
        let all = totals(&store.items);
        let here = |i: &&Item| match (&i.disk, &store.home) {
            (Some(disk), Some(home)) => disk.same(home),
            _ => true,
        };
        let away = totals(store.items.iter().filter(|i| !here(i))).all();
        let (bold, rest) = if let (true, Some((_, s))) = (nothing, space) {
            (format!("{} used.", bytes((s.total - s.free) as f64)), String::new())
        } else if store.looking() {
            let bold = format!("Up to {} so far.", bytes(all.all() as f64));
            (bold, "More may follow; nothing is changed by looking.".into())
        } else {
            let made = format!(
                "Programs make {} of it again by themselves when they need it.",
                bytes(all.comes_back as f64)
            );
            let rest = match away {
                0 => made,
                n => format!("{made} {} of it is on another disk.", bytes(n as f64)),
            };
            (format!("Up to {} could go.", bytes(all.all() as f64)), rest)
        };
        let words = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_baseline()
            .gap_x(rem_px(5.))
            .flex_1()
            .min_w_0()
            .child(body_said(bold, cx).font_weight(t.weight_semibold))
            .child(body_said(rest, cx).text_color(t.text_secondary));
        let free = space.map(|(_, s)| {
            div()
                .flex_shrink_0()
                .flex()
                .flex_row()
                .gap(rem_px(4.))
                .child(
                    footnote_said(bytes(s.free as f64), cx)
                        .text_color(t.text)
                        .font_weight(t.weight_semibold),
                )
                .child(footnote_said(format!("free of {}", bytes(s.total as f64)), cx))
        });
        let parts = space.map(|(_, s)| {
            let found = totals(store.items.iter().filter(here));
            let used = (s.total - s.free).saturating_sub(found.all());
            let part = |colour, name: &'static str, bytes, fills| Part {
                colour,
                name: name.into(),
                bytes,
                detail: None,
                fills,
            };
            let sizes = [found.comes_back, found.loses_past, found.look_first];
            let mut parts = vec![part(t.text_tertiary, "Everything else", used, true)];
            parts.extend(
                GROUPS
                    .iter()
                    .zip(sizes)
                    .map(|(&g, bytes)| part(colour(g, t), kind(g).name, bytes, true)),
            );
            parts.retain(|p| p.bytes > 0);
            parts.push(part(t.text.opacity(0.16), "Free", s.free, false));
            (parts, s.total)
        });
        (space.is_some() || !store.items.is_empty()).then(|| {
            hairline_bottom(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap(rem_px(7.))
                    .px(rem_px(14.))
                    .pt(rem_px(8.))
                    .pb(rem_px(9.))
                    .font_features(t.numbers.clone()),
                t,
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(rem_px(8.))
                    .child(words)
                    .children(free),
            )
            .children(
                parts
                    .iter()
                    .flat_map(|(parts, total)| [named_meter(parts, *total, cx), names(parts, cx)]),
            )
        })
    }

    fn line(&self, ix: usize, room: f32, cx: &mut Context<Self>) -> AnyElement {
        match self.lines[ix].clone() {
            Line::Group(group) => self.heading(group, cx).into_any_element(),
            Line::Empty(_) => footnote_said("Nothing found yet", cx)
                .pl(rem_px(42.))
                .py(rem_px(10.))
                .into_any_element(),
            Line::Fold => self.fold(room, cx),
            Line::Item { id, inside } => self.item(&id, inside, room, cx),
        }
    }

    fn heading(&self, group: Group, cx: &App) -> Div {
        let t = theme(cx);
        let of = kind(group);
        let mine = || self.store.read(cx).items.iter().filter(move |i| i.group == group);
        let sum = totals(mine()).all();
        let unknown = match mine().filter(|i| i.bytes.is_none()).count() {
            0 => String::new(),
            1 => "and one not known".into(),
            n => format!("and {n} not known"),
        };
        let line = div()
            .w_full()
            .h(rem_px(34.))
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(8.))
            .pl(rem_px(14.))
            .pr(rem_px(24.))
            .bg(t.card);
        hairline_bottom(line, t)
            .child(
                Icon::new(of.icon)
                    .size(rem_px(14.))
                    .flex_shrink_0()
                    .text_color(t.ink(colour(group, t))),
            )
            .child(body_said(of.name, cx).flex_shrink_0().font_weight(t.weight_semibold))
            .child(footnote_said(of.says, cx).flex_1().min_w_0().truncate())
            .when(sum > 0, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap(rem_px(3.))
                        .text_size(t.caption)
                        .text_color(t.text_secondary)
                        .font_features(t.numbers.clone())
                        .id("sum")
                        .role(Role::Label)
                        .aria_label(format!("{}: {} {unknown}", of.name, up_to(sum)))
                        .child(div().text_size(t.caption).child("up to"))
                        .child(
                            div()
                                .text_color(t.text)
                                .font_weight(t.weight_semibold)
                                .child(bytes(sum as f64)),
                        )
                        .when(!unknown.is_empty(), |d| d.child(unknown)),
                )
            })
    }

    fn largest(&self, cx: &App) -> u64 {
        let store = self.store.read(cx);
        let built = projects(&store.items).iter().map(|p| p.bytes).sum::<u64>();
        let items = store.items.iter().filter_map(|i| i.bytes);
        items.chain([built]).max().unwrap_or(1).max(1)
    }

    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        line: Line,
        label: String,
        front: AnyElement,
        words: Div,
        how: Option<(Option<IconName>, String, Hsla)>,
        age: Option<String>,
        (bytes_, group): (Option<u64>, Group),
        room: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = theme(cx);
        let selected = self.chosen.as_ref() == Some(&line);
        let inside = matches!(line, Line::Item { inside: true, .. });
        let name = match &line {
            Line::Item { id, .. } => format!("free-space-{id}"),
            _ => "free-space-fold".into(),
        };
        let how = how.map(|(icon, text, ink)| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(7.))
                .min_w_0()
                .text_size(t.caption)
                .text_color(t.text_secondary)
                .children(icon.map(|i| Icon::new(i).size(rem_px(13.)).flex_shrink_0().text_color(ink)))
                .child(div().min_w_0().truncate().child(text))
        });
        let beside = room >= WITH_HOW;
        let (how, under) = match beside {
            true => (how, None),
            false => (None, how),
        };
        let with_age = room >= WITH_AGE;
        let amount = match bytes_ {
            None => footnote_said("Size not known", cx).text_right(),
            Some(n) => div()
                .flex()
                .flex_col()
                .items_end()
                .gap(rem_px(3.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap(rem_px(3.))
                        .font_features(t.numbers.clone())
                        .child(div().text_size(t.caption).text_color(t.text_secondary).child("up to"))
                        .child(div().text_size(t.body).child(bytes(n as f64))),
                )
                .child(tipped(
                    div().w_full().py(px(3.)).my(px(-3.)).child(
                        div().w_full().h(px(2.)).rounded_full().bg(t.text.opacity(0.08)).child(
                            div()
                                .h_full()
                                .min_w(px(2.))
                                .rounded_full()
                                .bg(colour(group, t))
                                .w(relative((n as f64 / self.largest(cx) as f64) as f32)),
                        ),
                    ),
                    "Compared with the largest here",
                )),
        };
        let clicked = line.clone();
        div()
            .id(gpui::SharedString::from(name))
            .role(Role::Row)
            .aria_label(label)
            .aria_selected(selected)
            .w_full()
            .min_h(rem_px(ROW))
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(12.))
            .py(rem_px(3.))
            .pl(rem_px(if inside { 42. } else { 14. }))
            .pr(rem_px(24.))
            .cursor_pointer()
            .when(selected, |d| d.bg(t.row_selected))
            .when(!selected, |d| d.hover(|d| d.bg(t.card)))
            .child(div().w(rem_px(TICK)).flex_shrink_0().child(front))
            .child(words.flex_1().min_w_0().children(under))
            .when(beside, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .w(rem_px(if with_age { HOW } else { HOW_NARROW }))
                        .children(how),
                )
            })
            .when(with_age, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .w(rem_px(AGE))
                        .text_right()
                        .text_size(t.caption)
                        .text_color(t.text_secondary)
                        .font_features(t.numbers.clone())
                        .line_height(rem_px(sizes::line(CAPTION)))
                        .truncate()
                        .children(age),
                )
            })
            .child(div().flex_shrink_0().w(rem_px(SIZE)).child(amount))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.keys.focus(window, cx);
                if clicked == Line::Fold {
                    this.unfold(cx);
                }
                this.choose(Some(clicked.clone()), cx);
            }))
    }

    fn words(name: String, says: String, cx: &App) -> Stateful<Div> {
        let t = theme(cx);
        let whole = SharedString::from(format!("{name}\n{says}"));
        div()
            .id("words")
            .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
            .flex()
            .flex_col()
            .gap(rem_px(1.))
            .child(
                div()
                    .text_size(t.body)
                    .line_height(rem_px(sizes::line(BODY)))
                    .truncate()
                    .child(name),
            )
            .child(
                div()
                    .text_size(t.caption)
                    .line_height(rem_px(sizes::line(CAPTION)))
                    .text_color(t.text_secondary)
                    .truncate()
                    .child(says),
            )
    }

    fn fold(&self, room: f32, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let store = self.store.read(cx);
        let folders = projects(&store.items);
        let (count, sum) = (folders.len(), folders.iter().map(|p| p.bytes).sum::<u64>());
        let items = || folders.iter().flat_map(|p| &p.items);
        let ticked = items().filter(|i| store.is_ticked(&i.id)).count();
        let name = format!("Build folders of {count} project{}", if count == 1 { "" } else { "s" });
        let how = match ticked {
            0 if self.open => String::new(),
            0 => "Open to choose".into(),
            n => format!("{n} of {} ticked", items().count()),
        };
        let says = "The next build starts from the beginning and takes longer.";
        let label = format!(
            "{name}, {}, {}. {says}",
            up_to(sum),
            if how.is_empty() { "open" } else { &how }
        );
        let icon = match self.open {
            true => IconName::ChevronDown,
            false => IconName::ChevronRight,
        };
        let front = Icon::new(icon).size(rem_px(14.)).text_color(t.text_secondary);
        let how = Some((None, how, t.text_secondary));
        self.row(
            Line::Fold,
            label,
            front.into_any_element(),
            beside(plain(IconName::Folder), Self::words(name, says.into(), cx)),
            how,
            None,
            (Some(sum), Group::LookFirst),
            room,
            cx,
        )
        .aria_expanded(self.open)
        .test_support()
        .into_any_element()
    }

    fn item(&self, id: &str, inside: bool, room: f32, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let store = self.store.read(cx);
        let Some(item) = store.items.iter().find(|i| i.id == id) else {
            return div().into_any_element();
        };
        let handling = item.handling();
        let (boxed, on) = (store.may_tick() && item.can_tick(), store.is_ticked(id));
        let age = item.newest.map(|at| format!("Changed {}", changed(at)));
        let warns = handling
            .blocked
            .iter()
            .map(|why| (IconName::CircleSlash, t.text_secondary, why.clone()));
        let orange = t.ink(t.orange);
        let warns = warns.chain(
            handling
                .warnings
                .iter()
                .map(|w| (IconName::TriangleAlert, orange, w.clone())),
        );
        let warns: Vec<_> = warns.collect();
        let mut label = format!("{}, {}, {}", item.name, size(item), handling.short);
        for part in age.iter().cloned().chain(boxed.then(|| match on {
            true => "ticked".into(),
            false => "not ticked".into(),
        })) {
            label = format!("{label}, {part}");
        }
        label = format!("{label}. {}", item.loses);
        for (_, _, text) in &warns {
            label = format!("{label} {text}");
        }
        let words = Self::words(item.name.clone(), item.loses.clone(), cx).children(warns.into_iter().map(
            |(icon, ink, text)| {
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(rem_px(5.))
                    .pt(rem_px(1.))
                    .text_size(t.caption)
                    .line_height(rem_px(sizes::line(CAPTION)))
                    .text_color(ink)
                    .child(Icon::new(icon).size(rem_px(12.)).mt(rem_px(2.)).flex_shrink_0())
                    .child(div().min_w_0().child(text))
            },
        ));
        let ink = match handling.way {
            Way::ForGood if handling.blocked.is_none() => t.ink(t.red),
            _ => t.text_secondary,
        };
        let how = Some((Some(way_icon(item)), handling.short, ink));
        let of = (item.bytes, item.group);
        let front = match boxed {
            true => {
                let (this, id) = (cx.entity().downgrade(), id.to_owned());
                let name = gpui::SharedString::from(format!("tick-{id}"));
                tick(name, format!("Tick {}", item.name), on, cx)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        this.update(cx, |this, cx| this.toggle(&id, cx)).ok();
                    })
                    .test_support()
                    .into_any_element()
            }
            false => div().into_any_element(),
        };
        let line = Line::Item {
            id: id.to_owned(),
            inside,
        };
        let icons = Icons::index(cx);
        let card = match who(item) {
            Some(who) => card(icons.who(who), IconName::AppWindow, CARD),
            None => plain(glyph(item)),
        };
        let words = beside(card, words);
        self.row(line, label, front, words, how, age, of, room, cx)
            .test_support()
            .into_any_element()
    }

    fn nothing(&self, cx: &App) -> Div {
        let t = theme(cx);
        let sum = totals(&self.store.read(cx).items).all();
        let text = format!(
            "sysman looked at app caches, downloaded packages, old logs, crash records, build folders, containers, \
             snapshots and the Trash. Together they hold {}.",
            bytes(sum as f64)
        );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(rem_px(10.))
            .px(rem_px(24.))
            .child(Icon::new(IconName::CircleCheck).size_6().text_color(t.ink(t.green)))
            .child(body_said("Nothing worth clearing", cx).font_weight(t.weight_semibold))
            .child(footnote_said(text, cx).max_w(rem_px(520.)).text_center())
            .child(
                button("free-space-map", "See what fills this disk", cx)
                    .icon(Icon::new(IconName::ChartArea))
                    .on_click(|_, _, cx| navigate(Tab::Disk, views::View::DiskMap, Default::default(), cx)),
            )
    }

    fn status(&self, nothing: bool, room: f32, cx: &App) -> Div {
        let store = self.store.read(cx);
        let (left, right) = match store.look {
            _ if store.looking() => (
                "You can tick when the look is done, so that lines don’t move under your pointer.".into(),
                None,
            ),
            Look::Done { took, .. } if nothing => {
                let took = counted_seconds(took.as_secs().max(1));
                (format!("Looked in {took}. Nothing was changed."), None)
            }
            _ => (
                "Nothing is ticked, and nothing goes before you have seen exactly what.".into(),
                Some("A box stands where sysman can do it. For the rest, open the line to see how."),
            ),
        };
        status_bar(cx)
            .child(div().min_w_0().truncate().child(said(left)))
            .child(div().flex_1())
            .children(
                right
                    .filter(|_| room >= 800.)
                    .map(|r| div().flex_shrink_0().child(said(r))),
            )
    }
}

impl Render for FreeSpace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.arrange(cx);
        self.find_wanted(cx);
        if std::mem::take(&mut self.unfocused) {
            self.keys.focus(window, cx);
        }
        if std::mem::replace(&mut self.rem, window.rem_size()) != window.rem_size() {
            self.list.remeasure();
        }
        let room = layout::place(None, Some(&self.details), window, cx) / window.rem_size() * 16.;
        let whole = window.viewport_size().width / window.rem_size() * 16.;
        let store = self.store.read(cx);
        let done = matches!(store.look, Look::Done { stopped: false, .. });
        let nothing = done && free_space::nothing_worth(&store.items);
        let details = sidebar::showing(&self.details, cx).then(|| {
            let content = self.chosen_item(cx).cloned().map(|item| self.about(&item, cx));
            inspector::inspector("free-space-details", cx)
                .children(content)
                .into_any_element()
        });
        let details = sidebar::sidebar(&self.details, details, window, cx);
        let keys = self.keys.clone();
        let rows = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .track_focus(&self.keys)
            .key_context(LIST_CONTEXT)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| keys.focus(window, cx))
            .child(
                list(
                    self.list.clone(),
                    cx.processor(move |this, ix: usize, _, cx| this.line(ix, room, cx)),
                )
                .size_full(),
            )
            .vertical_scrollbar(&self.list);
        let body = match nothing {
            true => self.nothing(cx).into_any_element(),
            false => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .child(rows)
                .child(details)
                .into_any_element(),
        };
        let foot = foot(cx).unwrap_or_else(|| self.status(nothing, whole, cx).into_any_element());
        div()
            .size_full()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::press_key))
            .child(self.tools(cx))
            .children(self.sum(nothing, cx))
            .child(body)
            .child(foot)
    }
}
