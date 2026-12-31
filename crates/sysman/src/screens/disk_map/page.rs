use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, ClickEvent, ClipboardItem, Context, Div, Hsla, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    ScrollStrategy, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
    px, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::notification::Notification;
use gpui_component::{Disableable, Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use super::details::BADGES;
use super::kinds::{icon, kind_colour, tint};
use super::level::{Item, Level};
use super::{DiskMap, Learned, Over, compact, modified_text, now_s, share};
use crate::charts::bubbles::{Bubbles, REST, Show, bubbles};
use crate::charts::format::bytes;
use crate::data::diskmap::{self, DIR, FOLD, Kind, OTHER_FS, ROOT, Tree, UNREADABLE};
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::inspector::action;
use crate::ui::widgets::legend;
use crate::ui::widgets::ring::ring;
use crate::ui::widgets::rows::{self, ListKey};
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::state::{self, State};
use crate::ui::widgets::text::{caption, footnote, mono};
use crate::ui::widgets::{hairline_bottom, hairline_right, hairline_top};

const ROW: f32 = 30.;
/// Path parts shown before the ones in the middle become one.
const CRUMBS: usize = 5;
const WHO_MAX: f32 = 220.;

/// One line of the list, of a finished folder and of one still being scanned alike.
pub(super) struct Row {
    pub icon: IconName,
    pub colour: Option<Hsla>,
    pub name: SharedString,
    pub note: SharedString,
    pub size: SharedString,
    pub share: f32,
    pub end: Option<IconName>,
    pub counting: bool,
}

/// The icon's colour: that of its kind, a little nearer to the text so that it reads on either theme.
fn marked(colour: Option<Hsla>, t: &Theme) -> Hsla {
    match colour {
        Some(c) if t.mode.is_dark() => c,
        Some(c) => Hsla { l: c.l * 0.85, ..c },
        None => t.text_secondary,
    }
}

pub(super) fn row(index: usize, of: Row, selected: bool, pointed: bool, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    let quiet = if of.counting { t.text_tertiary } else { t.text_secondary };
    let words = div()
        .flex()
        .flex_row()
        .items_baseline()
        .gap(rem_px(10.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(t.panel_title)
                .child(of.name),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_size(t.small_caption)
                .text_color(t.text_tertiary)
                .child(of.note),
        )
        .child(
            div()
                .flex_shrink_0()
                .min_w(rem_px(58.))
                .text_right()
                .text_color(quiet)
                .child(of.size),
        );
    let bar = div().h(px(2.)).w_full().rounded_full().bg(t.text.opacity(0.06)).child(
        div()
            .h_full()
            .min_w(px(2.))
            .rounded_full()
            .bg(of.colour.unwrap_or(t.text_tertiary))
            .w(relative(of.share.clamp(0., 1.))),
    );
    div()
        .id(("disk-map-item", index))
        .w_full()
        .h(rem_px(ROW))
        .px(rem_px(14.))
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(10.))
        .when(selected, |d| d.bg(t.row_selected))
        .when(pointed && !selected, |d| d.bg(t.card_hover))
        .child(
            Icon::new(of.icon)
                .size(rem_px(16.))
                .flex_shrink_0()
                .text_color(marked(of.colour, t)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(rem_px(3.))
                .child(words)
                .child(bar),
        )
        .child(
            div().w(rem_px(14.)).flex_shrink_0().children(
                of.end
                    .map(|end| Icon::new(end).size(rem_px(14.)).text_color(t.text_tertiary)),
            ),
        )
}

/// The list's side, as wide as its names need and no wider.
pub(super) fn list_side(narrow: bool, cx: &App) -> Div {
    let side = div().h_full().flex().flex_col().min_h_0();
    if narrow {
        return side.flex_1().min_w_0();
    }
    hairline_right(side, theme(cx))
        .flex_shrink_0()
        .w(relative(0.32))
        .min_w(rem_px(340.))
        .max_w(rem_px(540.))
}

/// The bubbles' side, with what their colours mean below them.
pub(super) fn bubbles_side(chart: impl IntoElement, kinds: Vec<Option<Kind>>, cx: &App) -> Div {
    let t = theme(cx);
    let names = kinds.into_iter().map(|kind| match kind {
        Some(kind) => legend::item(legend::square(kind_colour(kind)), kind.label()),
        None => legend::item(legend::square(t.text.opacity(0.22)), "Mixed or other"),
    });
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .child(div().flex_1().min_h_0().px(rem_px(12.)).pt(rem_px(10.)).child(chart))
        .child(
            div()
                .flex_shrink_0()
                .min_h(rem_px(30.))
                .px(rem_px(14.))
                .py(rem_px(6.))
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_center()
                .gap_x(rem_px(14.))
                .gap_y(rem_px(2.))
                .text_size(t.small_caption)
                .text_color(t.text_secondary)
                .children(names),
        )
}

pub(super) fn strip(cx: &App) -> Div {
    hairline_top(
        div()
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .gap(rem_px(12.))
            .h(rem_px(54.))
            .px(rem_px(14.)),
        theme(cx),
    )
}

/// The parts of a long path that are shown, `None` where some are left out.
fn crumbs(line: &[u32]) -> Vec<Option<u32>> {
    if line.len() <= CRUMBS {
        return line.iter().copied().map(Some).collect();
    }
    let tail = &line[line.len() - (CRUMBS - 2)..];
    [Some(line[0]), None]
        .into_iter()
        .chain(tail.iter().copied().map(Some))
        .collect()
}

impl DiskMap {
    pub(super) fn page(&mut self, tree: &Arc<Tree>, narrow: bool, still: bool, cx: &mut Context<Self>) -> Div {
        let (level, items) = self.level(tree);
        let page = div().flex_1().min_h_0().flex().flex_col();
        if level.len() == 0 {
            let locked = tree.node(self.zoom).is(UNREADABLE);
            let path = tree.path(self.zoom).display().to_string();
            let empty = if locked {
                let why = format!("Your account may not list {path}, so its contents are not counted.");
                state::state(State::NotPermitted, "This folder could not be read", why, cx)
            } else {
                state::state(State::Nothing, "This folder is empty", path, cx)
            };
            return page
                .child(self.path_bar(tree, None, cx))
                .child(empty)
                .child(self.strip(tree, &level, narrow, cx));
        }
        let (list, map) = (!narrow || !self.bubbles_only, !narrow || self.bubbles_only);
        page.child(self.path_bar(tree, narrow.then_some(self.bubbles_only), cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .when(list, |d| {
                        d.child(list_side(narrow, cx).child(self.items(tree, level.clone(), cx)))
                    })
                    .when(map, |d| d.child(self.bubbles(tree, &level, items, still, cx))),
            )
            .children(self.who_uses(cx))
            .child(self.strip(tree, &level, narrow, cx))
    }

    pub(super) fn path_bar(&self, tree: &Tree, bubbles_only: Option<bool>, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let (trail, at) = (&self.trail.0, self.trail.1);
        let name = |id: u32| {
            if id == ROOT {
                self.root.display().to_string()
            } else {
                tree.name(id).to_string()
            }
        };
        let step = |id: &'static str, icon: IconName, to: Option<u32>, by: isize, word: &str| {
            let tooltip = match to {
                Some(to) => format!("{word} to {}", name(to)),
                None => word.to_string(),
            };
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(Icon::new(icon))
                .tooltip(tooltip)
                .disabled(to.is_none())
                .tab_stop(to.is_some())
                .on_click(cx.listener(move |this, _, _, cx| this.retrace(by, cx)))
        };
        let earlier = at.checked_sub(1).and_then(|i| trail.get(i)).copied();
        let later = trail.get(at + 1).copied();
        let line = tree.lineage(self.zoom);
        let parts = crumbs(&line);
        let hidden = line.len().checked_sub(CRUMBS - 1).map(|i| line[i]);
        let last = parts.len() - 1;
        let open = tree.node(self.zoom);
        let total = format!(
            "{} in {} items",
            bytes(open.bytes as f64),
            compact(open.items.saturating_sub(1))
        );
        bar(cx)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_shrink_0()
                    .child(step("disk-map-earlier", IconName::ChevronLeft, earlier, -1, "Back"))
                    .child(step("disk-map-later", IconName::ChevronRight, later, 1, "Forward")),
            )
            .children(parts.into_iter().enumerate().flat_map(|(i, part)| {
                let id = part.or(hidden).unwrap_or(ROOT);
                let text = part.map_or_else(|| "…".to_string(), name);
                let crumb = div()
                    .id(("disk-map-crumb", i))
                    .px(rem_px(4.))
                    .rounded(rem_px(4.))
                    .max_w(rem_px(260.))
                    .truncate()
                    .child(text);
                let crumb = if i == last {
                    crumb.font_weight(t.weight_semibold).text_color(t.text)
                } else {
                    ring(crumb, t.blue)
                        .cursor_pointer()
                        .hover(|d| d.text_color(t.text).bg(t.card_hover))
                        .on_click(cx.listener(move |this, _, _, cx| this.zoom_to(id, cx)))
                };
                let sep = (i > 0).then(|| {
                    Icon::new(IconName::ChevronRight)
                        .size(rem_px(12.))
                        .flex_shrink_0()
                        .text_color(t.text_tertiary)
                        .into_any_element()
                });
                sep.into_iter().chain([crumb.into_any_element()])
            }))
            .child(div().flex_1())
            .map(|d| match bubbles_only {
                None => d.child(footnote(total, cx).flex_shrink_0().font_features(t.numbers.clone())),
                Some(only) => {
                    let this = cx.entity().downgrade();
                    d.child(
                        segmented(
                            "disk-map-side",
                            [(false, "List"), (true, "Bubbles")],
                            &only,
                            move |only, _, cx| {
                                this.update(cx, |this, cx| {
                                    this.bubbles_only = only;
                                    cx.notify();
                                })
                                .ok();
                            },
                            cx,
                        )
                        .flex_shrink_0(),
                    )
                }
            })
    }

    fn items(&self, tree: &Arc<Tree>, level: Rc<Level>, cx: &Context<Self>) -> Div {
        let (tree, learned, unfolded) = (tree.clone(), self.learned.clone(), self.unfolded);
        let (chosen, pointed) = (self.chosen(), self.pointed);
        let count = level.rows(unfolded);
        let this = cx.entity().downgrade();
        let build = move |range: Range<usize>, _: &mut Window, cx: &mut App| {
            let made = range.filter_map(|i| {
                let item = level.item(i)?;
                let look = look(&tree, learned.as_deref(), &level, item, unfolded);
                // pointing at the bubble of the rest means its row, also while the rows below it are in sight
                let lit = pointed.is_some_and(|(_, p)| p == item);
                let (on_row, on_end, on_hover) = (this.clone(), this.clone(), this.clone());
                let opens = look.end.is_some();
                let row = row(i, look, chosen == Some(item), lit, cx)
                    .cursor_pointer()
                    .on_click(move |e: &ClickEvent, _, cx| {
                        on_row
                            .update(cx, |this, cx| {
                                if e.click_count() >= 2 {
                                    this.open(item, cx);
                                } else {
                                    this.pick(item, ScrollStrategy::Nearest, cx);
                                }
                            })
                            .ok();
                    })
                    .on_hover(move |over, _, cx| {
                        on_hover
                            .update(cx, |this, cx| this.point(Over::List, over.then_some(item), cx))
                            .ok();
                    })
                    .relative()
                    .when(opens, |d| {
                        d.child(
                            div()
                                .id("open")
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .right_0()
                                .w(rem_px(34.))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    on_end.update(cx, |this, cx| this.open(item, cx)).ok();
                                }),
                        )
                    });
                Some(row.into_any_element())
            });
            made.collect()
        };
        rows::rows("disk-map-list", count, &self.list, build, cx)
    }

    fn bubbles(&self, tree: &Tree, level: &Rc<Level>, items: Bubbles, still: bool, cx: &Context<Self>) -> Div {
        if items.is_empty() {
            let nothing = "What is in this folder has no bytes of its own on this disk.";
            return div()
                .flex_1()
                .flex()
                .child(state::state(State::Nothing, "Nothing here takes space", nothing, cx));
        }
        let mut kinds: Vec<Option<Kind>> = Vec::new();
        if let Some(learned) = &self.learned {
            for b in items.iter().filter(|b| b.key != REST) {
                let kind = learned.fills[b.key as usize].filter(|k| tint(Some(*k)).is_some());
                if !kinds.contains(&kind) {
                    kinds.push(kind);
                }
            }
        }
        kinds.sort_by_key(Option::is_none);
        let bubble = |item: Option<Item>| item.and_then(|i| level.bubble(i));
        let show = Show {
            folder: tree.path(self.zoom),
            items,
            growing: false,
            pointed: bubble(self.pointed.map(|(_, i)| i)),
            selected: bubble(self.chosen()),
            still,
        };
        let item = |key: Option<u32>| match key {
            Some(REST) => Some(Item::Rest),
            key => key.map(Item::Node),
        };
        let (pointing, pressing) = (cx.entity().downgrade(), cx.entity().downgrade());
        let chart = bubbles(
            self.stage.clone(),
            show,
            move |key, cx| {
                pointing
                    .update(cx, |this, cx| this.point(Over::Bubbles, item(key), cx))
                    .ok();
            },
            move |key, window, cx| {
                pressing
                    .update(cx, |this, cx| {
                        this.focus.focus(window, cx);
                        this.pressed(item(key), cx);
                    })
                    .ok();
            },
        );
        bubbles_side(chart, kinds, cx)
    }

    /// A folder's bubble opens it, a file's selects it, and that of the rest shows in the list what it holds.
    fn pressed(&mut self, item: Option<Item>, cx: &mut Context<Self>) {
        let Some(item) = item else {
            return self.select(None, cx);
        };
        match item {
            Item::Node(id) if self.tree.as_ref().is_some_and(|t| t.openable(id)) => self.zoom_to(id, cx),
            Item::Node(_) => self.pick(item, ScrollStrategy::Nearest, cx),
            Item::Rest => {
                self.unfolded = true;
                self.bubbles_only = false;
                self.pick(item, ScrollStrategy::Top, cx);
            }
        }
    }

    pub(super) fn list_key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let Some(tree) = self.tree.clone() else { return false };
        let (level, _) = self.level(&tree);
        let plain = !e.keystroke.modifiers.modified();
        let key = match e.keystroke.key.as_str() {
            "right" if plain => Some(ListKey::Open),
            "left" if plain => {
                self.back(cx);
                return true;
            }
            _ => rows::list_key(e),
        };
        match key {
            Some(ListKey::Step(by)) => {
                let count = level.rows(self.unfolded);
                let from = self.chosen().and_then(|item| level.row(item));
                if let Some(item) = rows::step(from, count, by, |_| true).and_then(|row| level.item(row)) {
                    self.pick(item, ScrollStrategy::Nearest, cx);
                }
            }
            Some(ListKey::Open) => {
                if let Some(item) = self.chosen() {
                    self.open(item, cx);
                }
            }
            Some(ListKey::Copy) => {
                let of = self.selected.unwrap_or(self.zoom);
                cx.write_to_clipboard(ClipboardItem::new_string(path_of(&tree, of).display().to_string()));
            }
            Some(ListKey::Close) | None => return false,
        }
        true
    }

    fn who_uses(&self, cx: &Context<Self>) -> Option<Div> {
        let who = self.who.clone()?;
        let close = Button::new("disk-map-who-close")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::X))
            .tooltip("Close")
            .on_click(cx.listener(|this, _, _, cx| {
                this.who = None;
                cx.notify();
            }));
        let panel = div().flex_shrink_0().flex().flex_row().items_start().gap(rem_px(12.));
        Some(
            hairline_top(panel, theme(cx))
                .p(rem_px(14.))
                .child(
                    div()
                        .id("disk-map-who-answer")
                        .flex_1()
                        .min_w_0()
                        .max_h(rem_px(WHO_MAX))
                        .overflow_y_scroll()
                        .child(who),
                )
                .child(close),
        )
    }

    /// What is selected, or else the open folder, and what can be done with it.
    fn strip(&self, tree: &Tree, level: &Level, narrow: bool, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let within = |bytes: u64, of: u64, name: &str| format!("{} of {name}", share(bytes, of));
        if self.on_rest {
            let facts = [
                bytes(level.rest_bytes as f64),
                within(level.rest_bytes, level.total, &self.name_of(tree, self.zoom)),
            ];
            let how = if self.unfolded {
                "Each is too small for a bubble. Enter folds them away."
            } else {
                "Each is too small for a bubble. Enter lists them."
            };
            return strip(cx)
                .child(
                    Icon::new(IconName::Ellipsis)
                        .size(rem_px(20.))
                        .text_color(t.text_secondary),
                )
                .child(told(level.rest_name(), facts.join(" · "), caption(how, cx), cx));
        }
        let id = self.selected.unwrap_or(self.zoom);
        let n = tree.node(id);
        let (dir, fold) = (n.is(DIR), n.is(FOLD));
        let fills = self
            .learned
            .as_ref()
            .and_then(|l| l.fills.get(id as usize).copied().flatten());
        let mut facts = vec![bytes(n.bytes as f64)];
        if id != ROOT {
            facts.push(within(
                n.bytes,
                tree.node(n.parent).bytes,
                &self.name_of(tree, n.parent),
            ));
        }
        if dir || fold {
            let items = n.items.saturating_sub(u64::from(dir));
            facts.push(format!(
                "{} {}",
                compact(items),
                if items == 1 { "item" } else { "items" }
            ));
        }
        match (dir, fills.filter(|k| tint(Some(*k)).is_some())) {
            (true, Some(kind)) => facts.push(format!("mostly {}", kind.label().to_lowercase())),
            (true, None) => {}
            (false, _) => facts.push(n.kind.label().to_lowercase()),
        }
        if n.modified > 0 {
            facts.push(format!("changed {}", modified_text(n.modified, now_s())));
        }
        let path = path_of(tree, id);
        let shown = path.display().to_string();
        let badges: Vec<&str> = BADGES.iter().filter(|(f, _)| n.is(*f)).map(|(_, text)| *text).collect();
        let note = match self.refusal.filter(|_| self.selected.is_some()) {
            _ if n.is(UNREADABLE) => Some("Not permitted to read, so its contents are not counted".to_string()),
            _ if n.is(OTHER_FS) => Some("Another filesystem: choose it at the top to map it".to_string()),
            Some(why) => Some(why.trim_end_matches('.').to_string()),
            None => (!badges.is_empty()).then(|| badges.join(", ")),
        };
        let copied = shown.clone();
        let place = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(4.))
            .text_color(t.text_secondary)
            .child(mono(shown, cx).min_w_0().truncate())
            .child(
                Button::new("disk-map-copy")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Copy))
                    .tooltip("Copy path")
                    .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))),
            )
            .children(note.map(|note| caption(note, cx).flex_shrink_0().text_color(t.text_tertiary)));
        let tint = tint(if dir { fills } else { Some(n.kind) });
        strip(cx)
            .child(
                Icon::new(icon(tree, id))
                    .size(rem_px(20.))
                    .flex_shrink_0()
                    .text_color(marked(tint, t)),
            )
            .child(told(self.name_of(tree, id).into(), facts.join(" · "), place, cx))
            .child(self.actions(id, path, fold, narrow, cx))
    }

    fn name_of(&self, tree: &Tree, id: u32) -> String {
        if id == ROOT {
            self.root.display().to_string()
        } else {
            tree.name(id).to_string()
        }
    }

    fn actions(&self, id: u32, path: PathBuf, fold: bool, narrow: bool, cx: &Context<Self>) -> Div {
        let button = |key: &'static str, icon: IconName, label: &'static str, tooltip: &'static str| {
            if narrow {
                Button::new(key).ghost().small().icon(Icon::new(icon)).tooltip(label)
            } else {
                action(key, icon, label).tooltip(tooltip)
            }
        };
        let (opened, revealed, asked) = (path.clone(), path.clone(), path);
        let refused = self.selected.is_none() || self.refusal.is_some();
        let trash = match (self.selected, self.refusal) {
            (None, _) => "Select something in the list first",
            (_, Some(why)) => why,
            _ => "Move it to the Trash in your home folder",
        };
        div()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap(rem_px(4.))
            .when(!fold, |d| {
                d.child(
                    button(
                        "disk-map-open",
                        IconName::ExternalLink,
                        "Open",
                        "Open with the default application",
                    )
                    .on_click(move |_, window, cx| {
                        if let Err(e) = diskmap::open(&opened) {
                            let failed = format!("Could not run xdg-open: {e}");
                            window.push_notification(Notification::error(failed), cx);
                        }
                    }),
                )
            })
            .child(
                button(
                    "disk-map-show",
                    IconName::FolderOpen,
                    "Show in file manager",
                    "Show where it is",
                )
                .on_click(move |_, _, _| diskmap::show_in_file_manager(&revealed)),
            )
            .when(!fold, |d| {
                d.child(
                    button(
                        "disk-map-who",
                        IconName::AppWindow,
                        "Who uses this…",
                        "Find the programs that have it open",
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.ask_who(asked.clone(), cx))),
                )
            })
            .child(
                button("disk-map-trash", IconName::Trash, "Move to Trash", trash)
                    .disabled(refused)
                    .tab_stop(!refused)
                    .on_click(cx.listener(move |this, _, window, cx| this.ask_trash(id, window, cx))),
            )
    }
}

/// The path of a thing on the disk; small files folded into one are where their folder is.
fn path_of(tree: &Tree, id: u32) -> PathBuf {
    let n = tree.node(id);
    tree.path(if n.is(FOLD) { n.parent } else { id })
}

/// A name with its facts over a second line.
pub(super) fn told(name: SharedString, facts: String, below: impl IntoElement, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(rem_px(1.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(rem_px(10.))
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(relative(0.5))
                        .truncate()
                        .text_size(t.panel_title)
                        .font_weight(t.weight_semibold)
                        .child(name),
                )
                .child(
                    footnote(facts, cx)
                        .min_w_0()
                        .truncate()
                        .font_features(t.numbers.clone()),
                ),
        )
        .child(below)
}

pub(super) fn bar(cx: &App) -> Div {
    let t = theme(cx);
    hairline_bottom(
        div()
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .gap(rem_px(4.))
            .h(rem_px(34.))
            .px(rem_px(10.))
            .pr(rem_px(14.))
            .text_size(t.caption)
            .text_color(t.text_secondary),
        t,
    )
}

fn look(tree: &Tree, learned: Option<&Learned>, level: &Level, item: Item, unfolded: bool) -> Row {
    let share = |bytes: u64| bytes as f32 / level.total.max(1) as f32;
    let id = match item {
        Item::Node(id) => id,
        Item::Rest => {
            return Row {
                icon: IconName::Ellipsis,
                colour: None,
                name: level.rest_name(),
                note: SharedString::default(),
                size: bytes(level.rest_bytes as f64).into(),
                share: share(level.rest_bytes),
                end: Some(if unfolded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                }),
                counting: false,
            };
        }
    };
    let n = tree.node(id);
    let items = n.items.saturating_sub(u64::from(n.is(DIR)));
    let note = match () {
        _ if n.is(UNREADABLE) => "not permitted".into(),
        _ if n.is(OTHER_FS) => "another filesystem".into(),
        _ if n.is(DIR) => format!("{} {}", compact(items), if items == 1 { "item" } else { "items" }),
        _ => String::new(),
    };
    Row {
        icon: icon(tree, id),
        colour: learned.and_then(|l| tint(l.fills[id as usize])),
        name: tree.name(id).to_string().into(),
        note: note.into(),
        size: bytes(n.bytes as f64).into(),
        share: share(n.bytes),
        end: tree.openable(id).then_some(IconName::ChevronRight),
        counting: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deep_path_keeps_its_start_and_where_one_is() {
        assert_eq!(crumbs(&[0, 1, 2]), [Some(0), Some(1), Some(2)]);
        assert_eq!(
            crumbs(&[0, 1, 2, 3, 4, 5, 6]),
            [Some(0), None, Some(4), Some(5), Some(6)],
            "the way back up one step is always there"
        );
    }
}
