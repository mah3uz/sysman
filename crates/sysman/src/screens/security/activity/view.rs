use std::rc::Rc;

use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, InteractiveElement, IntoElement, KeyDownEvent, MouseMoveEvent,
    ParentElement, Pixels, Point, Render, Role, SharedString, StatefulInteractiveElement, Styled, Window,
    accesskit::Live as Politeness, canvas, deferred, div, fill, pattern_slash, prelude::FluentBuilder, px,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable, Icon, Selectable, Sizable};
use gpui_kit_assets::IconName;
use jiff::tz::TimeZone;

use super::axis::{self, CELL, Drawn, Picture, Shape};
use super::doors::doors;
use super::list::{Col, TreeCol, What};
use super::words::{self, US};
use super::{Activity, Below};
use crate::charts::format::{plural, thousands};
use crate::charts::heatmap::{self, heatmap, shades};
use crate::charts::trend::clock;
use crate::data::activity::{self as data, Format, LANES, LaneKind, Mark, PerHour, SpanKind};
use crate::data::conn_history::Problem;
use crate::data::logs::now_us;
use crate::screens::logs::model::ticks;
use crate::screens::processes::Icons;
use crate::ui::actions::{CopyRow, ToggleDetails};
use crate::ui::shell::Tab;
use crate::ui::theme::sizes::{BODY, line};
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::views;
use crate::ui::widgets::app_icon::{self, who_icon};
use crate::ui::widgets::button::{button, named};
use crate::ui::widgets::chip::{chip, words as said};
use crate::ui::widgets::hairline_bottom;
use crate::ui::widgets::inspector::{self as panel, action, actions, copyable, fact, facts_card, sections, state_line};
use crate::ui::widgets::layout;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, status};
use crate::ui::widgets::range::{Scope, range_picker};
use crate::ui::widgets::ring::{press, ring};
use crate::ui::widgets::rows::{LIST_CONTEXT, ListKey, list_key, open_menu};
use crate::ui::widgets::save::{save_as, share_button};
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::sidebar;
use crate::ui::widgets::state::{State, banner, reading, spinner, state};
use crate::ui::widgets::table::{self as grid, fitting};
use crate::ui::widgets::tally::tallies;
use crate::ui::widgets::text::{caption, caption_said};
use crate::ui::widgets::timeline::{self, brushable, chosen, tip};
use crate::ui::widgets::toolbar::{inspector_button, status_bar, toolbar};

const LABELS: f32 = 15.25 * BODY;
const PAD: f32 = 14.;
const LANE: f32 = 26.;
const NOTE: f32 = line(BODY);
const HEAD: f32 = line(BODY);
const TIP: f32 = 380.;
const FACT: f32 = 7. * BODY;
const HOURS_MOST: i64 = 48;
const HOUR: i64 = 3600;
const TIP_PARTS: usize = 1000;

/// Where a lane is drawn, in units of the text size.
struct Room {
    top: f32,
    height: f32,
    note: Option<String>,
}

impl Activity {
    fn rooms(&self) -> Vec<Room> {
        let Some(read) = &self.read else { return Vec::new() };
        let mut top = 0.;
        let room = |lane: &data::Lane| {
            let empty = lane.total == 0;
            let height = if empty { timeline::LANE } else { LANE };
            let note = (!empty).then(|| words::notes(lane, &self.whose, read.from)).flatten();
            let at = top;
            top += height + if note.is_some() { NOTE } else { 0. };
            Room { top: at, height, note }
        };
        read.lanes.iter().map(room).collect()
    }

    fn item_at(&self, at: Point<Pixels>, scale: f32) -> Option<(usize, usize)> {
        let area = self.brush.area();
        let (x, y) = (f32::from(at.x - area.origin.x), f32::from(at.y - area.origin.y) / scale);
        let lane = self
            .rooms()
            .iter()
            .position(|r| (r.top..r.top + r.height).contains(&y))?;
        let items = &self.laid.as_ref()?.1;
        axis::nearest(items.get(lane)?, x, f32::from(area.size.width)).map(|i| (lane, i))
    }

    fn hovered(&mut self, at: Option<(usize, usize)>, cx: &mut Context<Self>) {
        if self.hover != at {
            self.hover = at;
            cx.notify();
        }
    }

    fn axis(&mut self, room: Pixels, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let read = self.read.clone()?;
        let scale = window.rem_size() / px(16.);
        let track = f32::from(room) - (LABELS + 2. * PAD) * scale;
        let items = self.items((track / (CELL * scale)).max(8.) as usize);
        let chosen_at = self.chosen_item(cx);
        let t = theme(cx);
        let (from, to) = (read.from * US, read.to * US);
        let part = |us: i64| ((us - from) as f64 / (to - from).max(1) as f64).clamp(0., 1.) as f32;
        let ticks = ticks(from.max(0) as u64, to.max(0) as u64, &TimeZone::system());
        let rooms = self.rooms();
        let spans: Vec<_> = read
            .spans
            .iter()
            .map(|s| (part(s.from_us), part(s.to_us), s))
            .filter(|(a, b, _)| b > a)
            .collect();
        let drawn = read
            .lanes
            .iter()
            .zip(&rooms)
            .zip(items.iter())
            .map(|((lane, room), items)| {
                let lasting = items.iter().filter_map(|i| {
                    let m = i.single(lane)?;
                    Some((i.middle(), part(m.end_us?)))
                });
                let before = lane.since.map(|s| (0., part(s * US))).filter(|(_, b)| *b > 0.);
                // the journal goes on without the collector
                let journal = matches!(lane.kind, LaneKind::SignIns | LaneKind::Rights);
                let idle = spans.iter().filter(|s| !journal || s.2.kind != SpanKind::NotRecorded);
                Drawn {
                    items: items.clone(),
                    lasting: lasting.filter(|(a, b)| b > a).collect(),
                    hatched: idle.map(|(a, b, _)| (*a, *b)).chain(before).collect(),
                    top: room.top * scale,
                    height: room.height * scale,
                }
            });
        let picture = Picture {
            lanes: drawn.collect(),
            ticks: ticks.iter().map(|t| t.0).collect(),
            hover: self.hover,
            chosen: chosen_at,
        };
        let last = rooms
            .last()
            .map_or(0., |r| r.top + r.height + r.note.as_ref().map_or(0., |_| NOTE));
        let line = |y: f32, text: String| {
            let line = div().absolute().left_0().right_0().top(rem_px(y)).flex().items_center();
            line.child(
                caption(text, cx)
                    .pl(rem_px(6.))
                    .min_w_0()
                    .truncate()
                    .text_color(t.text_secondary),
            )
        };
        let words = read.lanes.iter().zip(&rooms).flat_map(|(lane, room)| {
            let empty =
                (lane.total == 0).then(|| line(room.top, words::nothing(lane, &self.whose)).h(rem_px(room.height)));
            let note = room
                .note
                .clone()
                .map(|n| line(room.top + room.height, n).h(rem_px(NOTE)));
            [empty, note].into_iter().flatten()
        });
        let shown = self.hover.or(chosen_at.filter(|_| self.axis_keys.is_focused(window)));
        let shown = shown.filter(|_| self.brush.dragged().is_none());
        let tip = shown.and_then(|(lane, item)| {
            let item = items.get(lane)?.get(item)?;
            let place = tip((item.middle() * TIP_PARTS as f32) as usize, TIP_PARTS, cx);
            let (above, below) = (last - rooms[lane].top + 3., rooms[lane].top + rooms[lane].height + 3.);
            let place = match lane < LANES.len() / 2 {
                true => place.top(rem_px(below)),
                false => place.bottom(rem_px(above)),
            };
            Some(deferred(place.child(self.tip(LANES[lane], item, t))))
        });
        let name = format!(
            "What happened from {}. Left and right go along a lane, up and down between lanes, Enter opens",
            words::between(from, to)
        );
        let area = ring(div().id("activity-axis").track_focus(&self.axis_keys), t.blue)
            .role(Role::Group)
            .aria_label(name)
            .relative()
            .h(rem_px(last))
            .cursor_col_resize()
            .child(picture.element())
            .children(words)
            .children(self.brush.dragged().map(|part| chosen(part, cx)))
            .children(tip)
            .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                let at = this.item_at(e.position, scale);
                this.hovered(at, cx);
            }))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if !over {
                    this.hovered(None, cx);
                }
            }))
            .on_key_down(cx.listener(Self::axis_key));
        let area = brushable(area, |this| &mut this.brush, Self::brushed, cx).test_support();
        let labels = LANES.into_iter().zip(&rooms).map(|(kind, room)| {
            let tall = room.height + room.note.as_ref().map_or(0., |_| NOTE);
            div().h(rem_px(tall)).child(self.label(kind, room.height, cx))
        });
        Some(
            hairline_bottom(
                div()
                    .flex()
                    .flex_row()
                    .flex_shrink_0()
                    .px(rem_px(PAD))
                    .pt(rem_px(4.))
                    .pb(rem_px(5.)),
                t,
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .w(rem_px(LABELS))
                    .pt(rem_px(HEAD))
                    // the edge that is the axis's ring
                    .mt(px(1.))
                    .children(labels),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(head(&spans, track / scale, cx))
                    .child(area)
                    .child(timeline::ticks(ticks, cx).mt(rem_px(3.))),
            ),
        )
    }

    fn axis_key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match e.keystroke.key.as_str() {
            "left" => self.step_along(-1, cx),
            "right" => self.step_along(1, cx),
            "home" => self.step_along(isize::MIN, cx),
            "end" => self.step_along(isize::MAX, cx),
            "up" => self.step_lane(-1, cx),
            "down" => self.step_lane(1, cx),
            "enter" => match self.chosen_item(cx) {
                Some(at) => self.open_item(at, cx),
                None => return,
            },
            _ => return,
        }
        cx.stop_propagation();
    }

    fn label(&self, kind: LaneKind, height: f32, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = theme(cx);
        let total = self.read.as_ref().map_or(0, |r| r.lane(kind).total);
        let only = self.list.read(cx).only == Some(kind);
        let name = self.lane_said(kind, only);
        let quiet = total == 0;
        press(div().id(("activity-lane", kind as usize)), name, t.blue)
            .my_0()
            .h(rem_px(height))
            .mr(rem_px(8.))
            .px(rem_px(5.))
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(6.))
            .rounded(rem_px(4.))
            .text_size(t.body)
            .when(quiet, |d| d.text_color(t.text_secondary))
            .when(only, |d| d.bg(t.row_selected))
            .when(!only, |d| d.hover(|d| d.bg(t.card_hover)))
            .cursor_pointer()
            .child(
                Icon::new(words::icon(kind))
                    .size(rem_px(13.))
                    .flex_shrink_0()
                    .text_color(if quiet { t.faint } else { t.text_secondary }),
            )
            .child(div().flex_1().min_w_0().truncate().child(words::kind(kind)))
            .children((!quiet).then(|| {
                div()
                    .text_size(t.small_caption)
                    .text_color(t.text_secondary)
                    .font_features(t.numbers.clone())
                    .child(thousands(total as i64))
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.only(Some(kind), cx)))
            .test_support()
    }

    fn tip(&self, kind: LaneKind, item: &axis::Item, t: &Theme) -> Div {
        let mark = self.read.as_ref().and_then(|r| item.single(r.lane(kind)));
        let (when, what, more, how) = match mark {
            Some(m) => {
                let lasted = words::lasted(m).filter(|_| kind == LaneKind::Programs);
                let how = m.ended.map(|e| words::ended(kind, e)).into_iter();
                let how: Vec<_> = how.chain(lasted.map(|l| format!("lasted {l}"))).collect();
                (
                    words::moment(m.t_us),
                    m.title.clone(),
                    m.detail.clone(),
                    how.join(" · "),
                )
            }
            None => (
                words::between(item.from_us, item.to_us),
                words::many(kind, item.count),
                words::failed(item.failed).unwrap_or_default(),
                "Enter or a double-click shows this time closer".into(),
            ),
        };
        let quiet = |text: String| {
            let line = div().max_w(rem_px(TIP)).truncate().text_color(t.text_secondary);
            (!text.is_empty()).then(|| line.child(text))
        };
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(rem_px(8.))
                    .max_w(rem_px(TIP))
                    .child(div().flex_shrink_0().text_color(t.text_secondary).child(when))
                    .child(div().min_w_0().truncate().font_weight(t.weight_medium).child(what)),
            )
            .children(quiet(more))
            .children(quiet(how))
    }

    /// A node of its own, since all inside a live region is read out piece by piece.
    fn announcer(&self) -> Option<impl IntoElement + use<>> {
        Some(
            div()
                .id("activity-announce")
                .role(Role::Status)
                .aria_label(self.said.clone()?)
                .a11y_synthetic_children(|node| node.parent_node().set_live(Politeness::Polite))
                .absolute()
                .size_0()
                .test_support(),
        )
    }

    fn toolbar(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (selected, open) = (self.any_selected(cx), self.inspector_open(cx));
        toolbar(cx)
            .children(views::switch(Tab::Logs, cx))
            .child(self.subject_field(window, cx))
            .child(super::super::parts(
                super::super::Page::Activity,
                self.security.clone(),
                cx,
            ))
            .child(self.share(cx))
            .child(
                inspector_button(Button::new("security-inspector").small(), "mark", selected, open)
                    .ml_auto()
                    .selected(open)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_inspector(cx))),
            )
    }

    pub(super) fn exported(&self, format: Format) -> Option<(String, String)> {
        let read = self.read.as_ref()?;
        let (_, of) = words::whose(&self.whose, self.name.as_deref());
        let of: String = of
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || "-_.".contains(c) {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let now = clock((now_us() / US as u64) as f64, "%Y%m%d-%H%M%S");
        let ending = if format == Format::Text { "txt" } else { "jsonl" };
        let of = of.trim_matches(['-', '.']).to_lowercase();
        let text = data::export(read, format, &TimeZone::system());
        Some((format!("sysman-activity-{of}-{now}.{ending}"), text))
    }

    fn share(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let screen = cx.weak_entity();
        let nothing = self.read.is_none();
        named(share_button("activity-export"), "Copy or save all of this time")
            .disabled(nothing)
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
                let copy = screen.clone();
                let save = |label: &'static str, format: Format| {
                    let screen = screen.clone();
                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        let save = |this: &mut Self, cx: &mut Context<Self>| {
                            if let Some((name, text)) = this.exported(format) {
                                save_as(name, text, window, cx);
                            }
                        };
                        screen.update(cx, save).ok();
                    })
                };
                menu.item(PopupMenuItem::new("Copy as text").on_click(move |_, _, cx| {
                    let text = copy.read_with(cx, |this, _| this.exported(Format::Text));
                    if let Some((_, text)) = text.ok().flatten() {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                }))
                .item(save("Save as text…", Format::Text))
                .item(save("Save as JSON…", Format::JsonLines))
            })
    }

    fn times(&self, cx: &Context<Self>) -> Div {
        let back = self.outer.last().map(|outer| {
            button("activity-back", format!("Back to {}", outer.label()), cx)
                .xsmall()
                .icon(Icon::new(IconName::Undo2))
                .tooltip("Esc or a double-click on the empty axis goes back too")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.widen(cx);
                }))
        });
        tallies(cx).child(range_picker(Scope::Activity)).children(back).child(
            div()
                .ml_auto()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(10.))
                .child(legend(cx))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .children(self.reading.then(|| spinner(cx)))
                        .child(
                            named(Button::new("activity-again"), "Read it again")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::RefreshCw))
                                .disabled(self.reading)
                                .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
                        ),
                ),
        )
    }

    fn below_bar(&self, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let this = cx.weak_entity();
        let tree = self.has_tree().then_some((Below::Tree, "What started what"));
        let tabs = [(Below::List, "List")]
            .into_iter()
            .chain(tree)
            .chain([(Below::Hours, "Starts per hour")]);
        let pick = move |below, _: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| this.show_below(below, cx)).ok();
        };
        let list = self.list.read(cx);
        let only = list.only.filter(|_| self.below == Below::List).map(|kind| {
            chip(
                "activity-only",
                t.selection,
                said("only", words::kind(kind), cx),
                "Show every kind",
                cx.listener(|this, _, _, cx| this.only(None, cx)),
                cx,
            )
        });
        let hint = match self.below {
            Below::List if only.is_none() => Some("Click a kind above to list only that"),
            _ => None,
        };
        let most = self.hours.as_ref().filter(|_| self.below == Below::Hours);
        let most = most.map(|h| shades(t.blue, thousands(folded(h, self.span_s()).1 as i64), cx));
        hairline_bottom(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .flex_shrink_0()
                .items_center()
                .gap(rem_px(10.))
                .px(rem_px(PAD))
                .py(rem_px(6.)),
            t,
        )
        .child(segmented("activity-below", tabs, &self.below, pick, cx).flex_shrink_0())
        .children(only)
        .children(hint.map(|h| caption(h, cx).min_w_0().truncate()))
        .children(most)
    }

    fn span_s(&self) -> (i64, i64) {
        self.read.as_ref().map_or((0, 0), |r| (r.from, r.to))
    }

    fn below(&self, cx: &Context<Self>) -> AnyElement {
        let waits = |asked: u64| asked != self.asked;
        let failed = self.below_problem.as_ref().filter(|_| self.below != Below::List);
        if let Some(problem) = failed {
            return told(problem, cx).into_any_element();
        }
        match self.below {
            Below::List => {
                let list = self.list.read(cx);
                match &self.list.state {
                    Some(table) if !list.lines.is_empty() => grid::table(table, &self.keys, cx).into_any_element(),
                    _ => self.nothing(list.only, cx).into_any_element(),
                }
            }
            Below::Tree => {
                let tree = self.tree.read(cx);
                let limit = |read: &data::Tree| {
                    let more = (read.hidden > 0).then(|| {
                        let more = plural(read.hidden as usize, "program is", "programs are");
                        format!("{more} too deep or too many to show; a shorter time shows them")
                    });
                    let why = read.limit.as_ref().map(|l| words::why(l, &self.whose));
                    let said: Vec<_> = why.into_iter().chain(more).collect();
                    (!said.is_empty()).then(|| {
                        let line = caption_said(said.join(" · "), cx).text_color(theme(cx).text_secondary);
                        line.px(rem_px(PAD)).py(rem_px(4.)).flex_shrink_0()
                    })
                };
                match (&tree.read, &self.tree.state) {
                    (Some(_), Some(table)) if !tree.lines.is_empty() => div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .child(grid::table(table, &self.keys, cx))
                        .children(tree.read.as_ref().and_then(|r| limit(r)))
                        .into_any_element(),
                    (Some(read), _) if !waits(self.below_of.0) => {
                        let detail = read
                            .limit
                            .as_ref()
                            .map(|l| words::why(l, &self.whose))
                            .unwrap_or_default();
                        let title = "No programs in this time";
                        state(State::Nothing, title, detail, cx).into_any_element()
                    }
                    _ => reading("Reading what started what…", cx).into_any_element(),
                }
            }
            Below::Hours => match &self.hours {
                Some(hours) if !hours.hours.is_empty() => self.per_hour(hours, cx),
                Some(_) if !waits(self.below_of.1) => self.nothing(Some(LaneKind::Programs), cx).into_any_element(),
                _ => reading("Counting what started…", cx).into_any_element(),
            },
        }
    }

    fn nothing(&self, only: Option<LaneKind>, cx: &App) -> Div {
        let Some(read) = &self.read else {
            return reading("Reading what was recorded…", cx);
        };
        let lane = only.map(|k| read.lane(k));
        let detail = match lane {
            Some(lane) => lane
                .limit
                .as_ref()
                .map(|l| words::why(l, &self.whose))
                .unwrap_or_default(),
            None if read.lanes.iter().any(|l| l.limit.is_some()) => {
                "Above is said what was not recorded, which is not the same as nothing happening.".into()
            }
            None => String::new(),
        };
        let title = match lane {
            Some(lane) => format!("No {} in this time", lane.kind.name()),
            None => "Nothing in this time".to_owned(),
        };
        state(State::Nothing, title, detail, cx)
    }

    fn per_hour(&self, hours: &Rc<PerHour>, cx: &Context<Self>) -> AnyElement {
        let (from, to) = self.span_s();
        let (cells, most) = folded(hours, (from, to));
        let wide = wide(from, to) * HOUR;
        let first = from.div_euclid(HOUR) * HOUR;
        let begins = move |c: usize| first + c as i64 * wide;
        let every = cells.len().div_ceil(8).max(1);
        let pattern = if to - from > 2 * 86400 { "%b %-d" } else { "%H:%M" };
        let mut last = String::new();
        let columns: Vec<SharedString> = (0..cells.len())
            .map(|c| {
                let name = clock(begins(c) as f64, pattern);
                let shown = c.is_multiple_of(every) && name != last;
                if shown {
                    last.clone_from(&name);
                }
                if shown { name.into() } else { "".into() }
            })
            .collect();
        let others = hours.programs.len();
        let names = hours.programs.iter().cloned().chain(["All others".to_owned()]);
        let rows = names.enumerate().filter_map(|(p, name)| {
            let total: u64 = cells.iter().map(|c| c[p]).sum();
            let cell = |(c, counts): (usize, &Vec<u64>)| heatmap::Cell {
                share: Some(counts[p] as f32 / most.max(1) as f32),
                tip: format!(
                    "{name}: {}, {}",
                    plural(counts[p] as usize, "start", "starts"),
                    words::between(begins(c) * US, (begins(c) + wide) * US)
                )
                .into(),
                chosen: false,
            };
            (p < others || total > 0).then(|| heatmap::Row {
                label: name.clone().into(),
                cells: cells.iter().enumerate().map(cell).collect(),
            })
        });
        let screen = cx.weak_entity();
        let click = move |_: usize, c: usize, _: &mut Window, cx: &mut App| {
            let part = (begins(c).max(from) * US, (begins(c) + wide).min(to) * US);
            screen.update(cx, |this, cx| this.narrow(part.0, part.1, cx)).ok();
        };
        div()
            .id("activity-hours")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(rem_px(8.))
            .px(rem_px(PAD))
            .py(rem_px(10.))
            .child(heatmap(
                "activity-hour",
                &columns,
                rows.collect(),
                theme(cx).blue,
                click,
                cx,
            ))
            .child(caption_said(
                "Whole hours, also where the time begins or ends within one. A click shows that time closer.",
                cx,
            ))
            .into_any_element()
    }

    fn details(&self, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let this = cx.weak_entity();
        let close = move |_: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| this.unselect(cx)).ok();
        };
        let icon = |kind| {
            Icon::new(words::icon(kind))
                .size_5()
                .flex_shrink_0()
                .text_color(t.text_secondary)
        };
        if let Some((kind, m)) = self.selected_mark(cx) {
            let front = match data::who(kind, &m) {
                who @ Some(_) => who_icon(who, &Icons::index(cx), app_icon::TITLE),
                None => icon(kind).into_any_element(),
            };
            return self.mark_details(kind, &m, front, close, cx);
        }
        let list = self.list.read(cx);
        let Some((kind, What::Slice(at))) = list.chosen() else {
            return div();
        };
        let folded = self.read.as_ref().and_then(|r| r.lane(kind).folded.as_ref());
        let Some((slice, slice_s)) = folded.and_then(|f| Some((*f.slices.get(at)?, f.slice_s))) else {
            return div();
        };
        let key = self.shown;
        let facts = [
            ("From", exactly(slice.t_us)),
            ("Until", exactly(slice.t_us + slice_s * US)),
            ("Counted", thousands(slice.count as i64)),
        ];
        let failed = words::failed(slice.failed).map(|f| caption_said(f, cx));
        sections()
            .child(panel::title(
                icon(kind),
                words::many(kind, slice.count),
                words::kind(kind),
                close,
                cx,
            ))
            .child(facts_card(cx).children(facts.map(|(label, value)| fact(label, value, FACT, cx))))
            .children(failed)
            .child(caption_said(
                "There were too many in the whole time to show each. In a shorter time each has its own mark, \
                 unless only the count was kept.",
                cx,
            ))
            .child(actions().child(
                action("activity-closer", IconName::ZoomIn, "Show this time closer").on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(key) = key {
                            this.closer(key, cx);
                        }
                    },
                )),
            ))
    }

    fn mark_details(
        &self,
        kind: LaneKind,
        m: &Mark,
        icon: AnyElement,
        close: impl Fn(&mut Window, &mut App) + 'static,
        cx: &Context<Self>,
    ) -> Div {
        let t = theme(cx);
        let shape = Shape::of(kind, m.ended);
        let programs = kind == LaneKind::Programs;
        let word = match m.ended {
            Some(e) => words::ended(kind, e),
            None if programs => "Not recorded how it ended".into(),
            None => "Recorded".into(),
        };
        let tone = match (m.ended, shape) {
            (None, _) => Tone::Quiet,
            (_, Shape::Dot) => Tone::Good,
            (_, Shape::Ring) => Tone::Quiet,
            (_, Shape::Diamond) => Tone::Warning,
        };
        let connection = m.leads.connection.as_ref();
        let facts = [
            (if programs { "Began" } else { "Time" }, Some(exactly(m.t_us))),
            ("Ended", m.end_us.filter(|_| programs).map(exactly)),
            ("Lasted", words::lasted(m).filter(|_| programs)),
            ("PID", m.leads.process.map(|p| p.0.to_string())),
            ("Service", m.leads.unit.clone()),
            ("Address", connection.and_then(|c| c.remote).map(|a| a.to_string())),
            ("Port", connection.map(|c| c.port.to_string())),
            ("Program", connection.and_then(|c| c.program.clone())),
            ("Times", (m.count > 1).then(|| thousands(m.count as i64))),
        ];
        let facts = facts
            .into_iter()
            .filter_map(|(label, value)| Some(fact(label, value?, FACT, cx)));
        let copied = words::sentence(kind, m);
        let doors = doors(kind, m)
            .into_iter()
            .map(|door| action(door.id, door.icon, door.label).on_click(move |_, _, cx| door.open(cx)));
        let label = if programs { "Command" } else { "Detail" };
        sections()
            .child(panel::title(icon, m.title.clone(), words::kind(kind), close, cx))
            .child(state_line(
                tone.colour(t),
                word,
                words::lasted(m)
                    .filter(|_| programs)
                    .unwrap_or_else(|| words::kind(kind).into()),
                words::moment(m.t_us),
                cx,
            ))
            .when(!m.detail.is_empty(), |d| {
                d.child(copyable("activity-detail", label, Some(m.detail.clone()), "", cx))
            })
            .child(facts_card(cx).children(facts))
            .child(
                actions()
                    .children(doors)
                    .child(
                        action("activity-copy", IconName::Copy, "Copy details").on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                        }),
                    ),
            )
    }

    fn status(&self, cx: &App) -> Div {
        let t = theme(cx);
        let (tone, text) = match (self.reading, &self.problem) {
            (true, _) => (Tone::Notice, "Reading what was recorded".to_owned()),
            (_, Some(_)) => (Tone::Bad, "Not read".into()),
            _ => (Tone::Good, format!("Read at {}", words::moment(self.read_at as i64))),
        };
        let programs = self.read.as_ref().map(|r| r.lane(LaneKind::Programs));
        let since = programs.and_then(|p| p.since);
        let limits = match since {
            Some(since) => format!(
                "Programs are recorded since {}; one that ends at once can be missed",
                super::super::list::when((since * US) as u64)
            ),
            None => "No programs are recorded".into(),
        };
        status_bar(cx)
            .child(status(tone.colour(t), text).flex_shrink_0())
            .child(div().flex_1())
            .child(caption_said(limits, cx).min_w_0().truncate())
    }

    fn escaped(&mut self, cx: &mut Context<Self>) -> bool {
        if self.any_selected(cx) {
            self.unselect(cx);
            return true;
        }
        self.widen(cx)
    }

    fn branch(&mut self, open: bool, cx: &mut Context<Self>) {
        let row = self.tree.with(cx, |t| t.branch(open));
        if let (Some(row), Some(state)) = (row, &self.tree.state) {
            state.update(cx, |state, cx| state.scroll_to_row(row, cx));
        }
        self.tree_changed(cx);
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.typing(window, cx) {
            return;
        }
        let listed = self.keys.is_focused(window);
        let tree = self.below == Below::Tree;
        if tree && listed && ["left", "right"].contains(&e.keystroke.key.as_str()) {
            self.branch(e.keystroke.key == "right", cx);
            return cx.stop_propagation();
        }
        match list_key(e) {
            Some(ListKey::Close) => {
                if !self.escaped(cx) {
                    return;
                }
            }
            Some(ListKey::Open) if listed => self.open(cx),
            Some(ListKey::Copy) if self.any_selected(cx) => self.copy(cx),
            Some(ListKey::Menu) if listed => open_menu(window),
            Some(ListKey::Step(by)) if tree => self.tree.step(by, cx),
            Some(ListKey::Step(by)) if self.below == Below::List => self.list.step(by, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

fn exactly(us: i64) -> String {
    super::super::list::exactly(us.max(0) as u64)
}

/// How many hours are one column.
fn wide(from: i64, to: i64) -> i64 {
    let hours = (to - from.div_euclid(HOUR) * HOUR + HOUR - 1) / HOUR;
    let steps = [1, 2, 3, 4, 6, 12, 24];
    let fits = steps.into_iter().find(|s| hours <= HOURS_MOST * s);
    fits.unwrap_or(hours.div_euclid(HOURS_MOST) + 1)
}

/// The counts by column, and the most in one.
pub(super) fn folded(per: &PerHour, (from, to): (i64, i64)) -> (Vec<Vec<u64>>, u64) {
    let (first, wide) = (from.div_euclid(HOUR), wide(from, to));
    let count = ((to - 1).div_euclid(HOUR) - first) / wide + 1;
    let mut out = vec![vec![0; per.programs.len() + 1]; count.max(1) as usize];
    for hour in &per.hours {
        let at = (hour.t.div_euclid(HOUR) - first) / wide;
        if let Some(column) = usize::try_from(at).ok().and_then(|at| out.get_mut(at)) {
            column.iter_mut().zip(&hour.counts).for_each(|(sum, n)| *sum += n);
        }
    }
    let most = out.iter().flatten().copied().max().unwrap_or(0);
    (out, most)
}

/// Off, asleep and not recorded by their words, over what is hatched for them below.
fn head(spans: &[(f32, f32, &data::Span)], width: f32, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .relative()
        .h(rem_px(HEAD))
        .children(spans.iter().enumerate().map(|(i, (a, b, span))| {
            let word = words::span(span.kind);
            let fits = (b - a) * width > word.len() as f32 * 6.;
            let tip = format!("{word}, {}", words::between(span.from_us, span.to_us));
            div()
                .id(("activity-span", i))
                .role(Role::Label)
                .aria_label(tip.clone())
                .absolute()
                .top_0()
                .bottom_0()
                .map(|d| timeline::placed(d, *a, *b))
                .flex()
                .justify_center()
                .text_size(t.axis)
                .text_color(t.text_secondary)
                .overflow_hidden()
                .whitespace_nowrap()
                .children(fits.then_some(word))
                .when(!fits, |d| d.child(hatch(t)))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        }))
}

fn hatch(t: &Theme) -> impl IntoElement + use<> {
    let hatch = pattern_slash(t.text_tertiary.opacity(axis::HATCHED), 1., axis::HATCH);
    canvas(|_, _, _| {}, move |b, (), window, _| window.paint_quad(fill(b, hatch))).size_full()
}

fn legend(cx: &App) -> Div {
    let t = theme(cx);
    let entry = |mark: AnyElement, word: &'static str| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(4.))
            .child(mark)
            .child(word)
    };
    let mark = |shape: Shape| axis::mark(shape, shape.colour(t)).into_any_element();
    let bar = div()
        .w(rem_px(4.))
        .h(rem_px(10.))
        .rounded(px(1.))
        .bg(t.blue)
        .into_any_element();
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap_x(rem_px(12.))
        .text_size(t.caption)
        .text_color(t.text_secondary)
        .child(entry(mark(Shape::Dot), "One"))
        .child(entry(bar, "Several"))
        .child(entry(mark(Shape::Ring), "Failed"))
        .child(entry(mark(Shape::Diamond), "Refused or crashed"))
}

fn told(problem: &Problem, cx: &App) -> Div {
    match problem {
        Problem::NoHistory => state(
            State::Unavailable,
            "Nothing was recorded yet",
            "What happens here is written down by the collector, sysmand, while it runs.",
            cx,
        ),
        Problem::TooOld => state(
            State::Unavailable,
            "The history is from an older collector",
            crate::ui::widgets::state::needs_newer("These records")
                .trim_end_matches(':')
                .to_owned()
                + ".",
            cx,
        ),
        Problem::Failed(why) => state(State::Failed, "What was recorded could not be read", why.clone(), cx),
        Problem::Stopped => reading("Reading what was recorded…", cx),
    }
}

impl Render for Activity {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_widgets(window, cx);
        let room = layout::place(None, Some(&self.right), window, cx);
        let rems = f32::from(room) / (window.rem_size() / px(1.)) * 16.;
        if let Some(state) = &self.list.state {
            grid::fit(state, fitting(&Col::ALL, &Col::NEEDED, 3, rems), room, window, cx);
        }
        if let Some(state) = &self.tree.state {
            grid::fit(
                state,
                fitting(&TreeCol::ALL, &TreeCol::NEEDED, 3, rems),
                room,
                window,
                cx,
            );
        }
        let inspector = sidebar::showing(&self.right, cx).then(|| {
            panel::inspector("activity-details", cx)
                .child(self.details(cx))
                .into_any_element()
        });
        let inspector = sidebar::sidebar(&self.right, inspector, window, cx);
        let axis = self.axis(room, window, cx);
        let again = self.problem.as_ref().filter(|_| self.read.is_some()).map(|problem| {
            let why = match problem {
                Problem::Failed(why) => why.as_str(),
                _ => "there is no history now",
            };
            let text = format!("It could not be read again: {why}. This is what was read before.");
            banner(IconName::TriangleAlert, text, cx)
        });
        let main = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.times(cx))
            .children(again);
        let main = match (axis, &self.problem) {
            (Some(axis), _) => main.child(axis).child(self.below_bar(cx)).child(self.below(cx)),
            (None, Some(problem)) => main.child(told(problem, cx)),
            (None, None) => main.child(reading("Reading what was recorded…", cx)),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.keys)
            .key_context(LIST_CONTEXT)
            .when(self.any_selected(cx), |d| {
                d.on_action(cx.listener(|this, _: &ToggleDetails, _, cx| this.toggle_inspector(cx)))
                    .on_action(cx.listener(|this, _: &CopyRow, _, cx| this.copy(cx)))
            })
            .on_key_down(cx.listener(Self::key))
            .child(self.toolbar(window, cx))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(main)
                    .child(inspector),
            )
            .child(self.status(cx))
            .children(self.announcer())
    }
}
