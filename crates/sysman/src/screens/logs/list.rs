use std::ops::Range;
use std::time::Duration;

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, IntoElement, Modifiers, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::Button;
use gpui_component::menu::ContextMenuExt;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::bookmarks::mark_key;
use super::menu::choice_menu;
use super::model::{self, Item};
use super::{Logs, line_key, scan_failed};
use crate::data::logs::{BootEnd, BootSummary};
use crate::ui::shell::paused;
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::mark::{Tone, count_said, row_mark_said, tipped};
use crate::ui::widgets::rows::{ROW, cell, row, rows};
use crate::ui::widgets::state::{State, reading, state};
use crate::ui::widgets::text::mono;

/// What is on screen while a newer scan reads, see [`Logs::stale`].
pub(super) const STALE: f32 = 0.6;
const FADE: Duration = Duration::from_millis(160);

pub(super) const TIME_WIDTH: f32 = 4.5 * BODY;
pub(super) const DATED_TIME_WIDTH: f32 = 8.75 * BODY;
pub(super) const SOURCE_WIDTH: f32 = 10.5 * BODY;
const GAP_WIDTH: f32 = 7.5 * BODY;

/// Info and debug stay unmarked so the eye goes to what matters.
pub(super) fn priority_tone(p: u8) -> Tone {
    match p {
        0..=3 => Tone::Bad,
        4 => Tone::Warning,
        5 => Tone::Notice,
        _ => Tone::Quiet,
    }
}

pub(super) fn priority_label(p: u8) -> &'static str {
    match p {
        0 => "Emergency",
        1 => "Alert",
        2 => "Critical",
        3 => "Error",
        4 => "Warning",
        5 => "Notice",
        6 => "Info",
        _ => "Debug",
    }
}

/// What one list row needs from the index, read while its lock is held only briefly.
struct Line {
    item: Item,
    key: (u64, u64),
    t_us: u64,
    priority: u8,
    source: SharedString,
    marked: bool,
}

impl Logs {
    pub(super) fn list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let help = |label| Button::new("logs-empty-action").small().outline().label(label);
        if let Some(e) = scan_failed(&self.scan.state()) {
            return state(State::Failed, "The journal could not be read", e.to_string(), cx)
                .child(help("Try again").on_click(cx.listener(|this, _, _, cx| this.retry(cx))))
                .into_any_element();
        }
        let items = self.view.items.clone();
        if items.is_empty() || self.first {
            if !self.view.key.settled || self.first {
                return reading(format!("Reading {}…", self.sources_name()), cx).into_any_element();
            }
            if let Some(why) = self.empty_files(cx) {
                return why;
            }
            if !self.query.is_empty() {
                return state(
                    State::Nothing,
                    "No entries match",
                    "Try a wider range, a lower priority or fewer filters.",
                    cx,
                )
                .child(help("Clear filters").on_click(cx.listener(|this, _, _, cx| this.clear_filters(cx))))
                .into_any_element();
            }
            let title = if self.status.is_some_and(|s| s.no_journal) {
                "No systemd journal found on this system".to_string()
            } else {
                format!("Nothing was logged in {}", self.scope_name())
            };
            return state(State::Nothing, title, "", cx).into_any_element();
        }
        // the list is laid out only after its first frame, so keep asking until it is at the end
        if self.stick {
            self.list.scroll_to_bottom();
            if self.view.scanned && self.list.is_scrolled_to_end() == Some(true) {
                self.stick = false;
            }
        }
        let dated = !model::same_day(self.view.range.0, self.view.range.1, &self.tz);
        rows(
            "logs-list",
            items.len(),
            &self.list,
            cx.processor(move |this, range: Range<usize>, window, cx| this.rows(&items, range, dated, window, cx)),
            cx,
        )
        .when(self.stale(), |d| d.opacity(STALE))
        .into_any_element()
    }

    pub(super) fn clear_filters(&mut self, cx: &mut Context<Self>) {
        self.controls = Default::default();
        self.edit(String::new(), cx);
        self.refilter(cx);
    }

    fn rows(
        &mut self,
        items: &[Item],
        range: Range<usize>,
        dated: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let lines: Vec<Line> = {
            let index = self.scan.index();
            items[range.start.min(items.len())..range.end.min(items.len())]
                .iter()
                .map(|&item| {
                    let row = match item {
                        Item::Entry(v) => index.row(v.row).copied(),
                        Item::BootEnd(_) => None,
                    };
                    let last = match item {
                        Item::Entry(v) if v.count > 1 => index.row(v.last),
                        _ => row.as_ref(),
                    };
                    let marked = row
                        .zip(last)
                        .and_then(|(r, last)| self.marks.of(mark_key(&r), last.t_us));
                    Line {
                        item,
                        marked: marked.is_some(),
                        key: row.as_ref().map_or((0, 0), line_key),
                        t_us: row.map_or(0, |r| r.t_us),
                        priority: row.map_or(6, |r| r.priority),
                        source: row.map_or_else(SharedString::default, |r| index.name(r.source).to_string().into()),
                    }
                })
                .collect()
        };
        let mut wanted: Vec<(u32, (u64, u64))> = lines
            .iter()
            .filter_map(|l| match l.item {
                Item::Entry(v) => Some((v.row, l.key)),
                Item::BootEnd(_) => None,
            })
            .collect();
        if self.gaps {
            let index = self.scan.index();
            let above = Self::above(items, range.start.min(items.len()));
            let last = lines.iter().filter_map(|l| match l.item {
                Item::Entry(v) if v.count > 1 => Some(v.last),
                _ => None,
            });
            let more = above.into_iter().chain(last);
            wanted.extend(more.filter_map(|row| Some((row, line_key(index.row(row)?)))));
        }
        self.want_lines(wanted, cx);
        let fading = lines
            .iter()
            .any(|l| self.lines.get(&l.key).is_some_and(|text| text.at.elapsed() < FADE));
        if fading && !paused(cx) {
            window.request_animation_frame();
        }
        lines
            .into_iter()
            .enumerate()
            .map(|(i, line)| match line.item {
                Item::Entry(_) => self.entry_row(items, range.start + i, line, dated, cx),
                Item::BootEnd(b) => self.boot_divider(b, cx),
            })
            .collect()
    }

    fn entry_row(&self, items: &[Item], ix: usize, line: Line, dated: bool, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let Item::Entry(v) = line.item else {
            unreachable!("called for entries")
        };
        let cursor = self.selected == Some(v.row);
        let selected = self.several.contains(v.row) || (cursor && !self.several.many());
        let gap = self.gaps.then(|| self.gap(items, ix, v.row).unwrap_or_default());
        let message = self.lines.get(&line.key).map(|text| {
            let shown = if paused(cx) {
                1.
            } else {
                (text.at.elapsed().as_secs_f32() / FADE.as_secs_f32()).min(1.)
            };
            (text.line.clone(), shown)
        });
        let entry = v.row;
        let time = model::clock(line.t_us, if dated { "%b %-d %H:%M:%S" } else { "%H:%M:%S" }, &self.tz);
        let severity = match line.priority {
            0..=3 => ", error",
            4 => ", warning",
            5 => ", notice",
            _ => "",
        };
        let marked = if line.marked { ", bookmarked" } else { "" };
        let again = format!("The same message {} times in a row", v.count);
        let repeated = match v.count {
            0 | 1 => String::new(),
            _ => format!(", {again}"),
        };
        let said = message.as_ref().map_or_else(String::new, |(m, _)| format!(": {m}"));
        row(("logs-row", ix), selected, cx)
            .aria_label(format!("{time}, {}{severity}{said}{marked}{repeated}", line.source))
            .when(cursor && !selected, |d| d.bg(t.card_hover))
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| this.click_row(entry, e.modifiers(), cx)))
            .child(row_mark_said("logs-level", priority_tone(line.priority), t))
            .child(cell(time, if dated { DATED_TIME_WIDTH } else { TIME_WIDTH }, cx))
            .children(gap.map(|gap| cell(gap, GAP_WIDTH, cx).text_right().whitespace_nowrap()))
            .child(cell(line.source, SOURCE_WIDTH, cx).truncate())
            .child(match message {
                Some((m, shown)) => {
                    mono(m, cx)
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .opacity(shown)
                        .text_color(if line.priority >= 6 {
                            t.text.opacity(0.72)
                        } else {
                            t.text
                        })
                }
                None => div().flex_1().min_w_0(),
            })
            .when(line.marked, |d| {
                let icon = Icon::new(IconName::Bookmark).xsmall().text_color(t.ink(t.blue));
                d.child(tipped(div().flex_shrink_0().child(icon), "Bookmarked"))
            })
            .when(v.count > 1, |d| {
                d.child(
                    count_said(format!("×{}", v.count), again, cx)
                        .px(rem_px(5.))
                        .font_weight(t.weight_medium),
                )
            })
            .test_support()
            .context_menu({
                let logs = cx.entity().downgrade();
                move |menu, window, cx| {
                    let picked = |l: &Logs| l.several.many() && l.several.contains(entry);
                    if logs.upgrade().is_some_and(|l| picked(l.read(cx))) {
                        return Self::several_menu(menu, &logs, cx);
                    }
                    let menu = choice_menu(menu, &logs, |l| l.row_choices(entry), window, cx);
                    let menu = Self::entry_items(menu.separator(), &logs, entry);
                    let menu = match logs.upgrade() {
                        Some(l) => menu.item(l.read(cx).mark_item(entry, logs.clone())),
                        None => menu,
                    };
                    Self::measure_item(menu, logs.clone(), entry)
                }
            })
            .into_any_element()
    }

    pub(super) fn click_row(&mut self, row: u32, keys: Modifiers, cx: &mut Context<Self>) {
        match (keys.shift, keys.secondary()) {
            (true, _) => self.extend_to(row, cx),
            (_, true) => self.toggle_row(row, cx),
            _ => self.select(Some(row), cx),
        }
    }

    /// The end of a finished boot: how it ended, in red when it never shut down.
    fn boot_divider(&self, b: usize, cx: &Context<Self>) -> AnyElement {
        let boots: &[BootSummary] = &self.view.boots;
        let Some(boot) = boots.get(b) else {
            return div().h(rem_px(ROW)).into_any_element();
        };
        let name = model::boot_label(b, boots);
        let at = model::clock(boot.last_us, "%b %-d %H:%M:%S", &self.tz);
        let mut text = match boot.end {
            BootEnd::Abrupt => format!("{name} ended without shutdown at {at}"),
            BootEnd::Clean => format!("{name} shut down at {at}"),
            _ => format!("{name} ends at {at}"),
        };
        if let Some(note) = boot.note.as_deref().filter(|_| boot.end == BootEnd::Abrupt) {
            text.push_str(&format!(" · {note}"));
        }
        if let Some(next) = boots.get(b + 1) {
            let gap = match boot.end {
                BootEnd::Abrupt => model::next_boot(boot, next),
                _ => model::off_time(boot, next).to_lowercase(),
            };
            text.push_str(&format!(" · {gap}"));
        }
        let abrupt = boot.end == BootEnd::Abrupt;
        divider(text, abrupt, cx).into_any_element()
    }
}

pub(super) fn divider(text: String, bad: bool, cx: &App) -> Div {
    let t = theme(cx);
    let colour = if bad { t.red } else { t.text_tertiary };
    let rule = || div().flex_1().min_w(rem_px(10.)).h(px(1.)).bg(colour.opacity(0.35));
    div()
        .w_full()
        .h(rem_px(ROW))
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(10.))
        .px(rem_px(14.))
        .text_size(t.caption)
        .text_color(if bad { t.ink(t.red) } else { t.text_secondary })
        .child(rule())
        .when(bad, |d| d.child(Icon::new(IconName::TriangleAlert).xsmall()))
        .child(div().min_w_0().truncate().child(text))
        .child(rule())
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use crate::screens::logs::testing::{entries, open};
    use crate::ui::widgets::met;

    #[gpui::test]
    fn a_rows_stripe_and_name_say_its_level(cx: &mut TestAppContext) {
        let (_, cx) = open(entries(), cx);
        let said: Vec<String> = met(cx).iter().filter_map(|e| e.label().map(str::to_owned)).collect();
        assert!(said.iter().any(|l| l == "Warning"), "{said:?}");
        assert!(said.iter().any(|l| l.contains("kernel, warning")), "{said:?}");
    }
}
