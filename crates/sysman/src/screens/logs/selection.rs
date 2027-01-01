use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{AnyElement, Context, IntoElement, ParentElement, ScrollStrategy, Styled, div};
use gpui_kit_assets::IconName;

use super::list::{priority_label, priority_tone};
use super::model::{self, Item, thousands};
use super::{Chosen, Logs, only};
use crate::data::logs::time::elapsed;
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::callout::tile;
use crate::ui::widgets::inspector::{fact, facts_card, inspector, section, sections, title};
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::status;
use crate::ui::widgets::rows;
use crate::ui::widgets::sidebar_list::item_count;

const SOURCES: usize = 6;

/// Rows picked beside the one the details follow, as ranges of row ids: what is in one is what the query shows of it.
#[derive(Default)]
pub(super) struct Several {
    ids: Vec<Range<u32>>,
    anchor: Option<u32>,
    /// Rows are being marked one by one, so moving to the next keeps those marked.
    marking: bool,
    rows: usize,
    entries: u64,
    summary: Option<Summary>,
    version: usize,
}

struct Summary {
    first_us: u64,
    last_us: u64,
    by_priority: [u64; 8],
    /// The largest first.
    sources: Vec<(String, u64)>,
    distinct: usize,
}

impl Several {
    pub fn contains(&self, row: u32) -> bool {
        let at = self.ids.partition_point(|r| r.end <= row);
        self.ids.get(at).is_some_and(|r| r.contains(&row))
    }

    /// With fewer than two the details show the entry itself.
    pub fn many(&self) -> bool {
        self.rows > 1
    }

    pub fn entries(&self) -> u64 {
        self.entries
    }

    pub fn ids(&self) -> &[Range<u32>] {
        &self.ids
    }

    fn toggle(&mut self, row: Range<u32>) {
        if !self.contains(row.start) {
            self.ids.push(row);
            self.ids.sort_unstable_by_key(|r| r.start);
            return;
        }
        let rest = |r: &Range<u32>| [r.start..row.start.min(r.end), row.end.max(r.start)..r.end];
        self.ids = self.ids.iter().flat_map(rest).filter(|r| !r.is_empty()).collect();
    }

    fn count(&mut self, items: &[Item]) {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let picked = items.iter().filter_map(|i| match i {
            Item::Entry(v) if self.contains(v.row) => Some(u64::from(v.count)),
            _ => None,
        });
        (self.rows, self.entries) = picked.fold((0, 0), |(rows, all), n| (rows + 1, all + n));
        self.version = NEXT.fetch_add(1, Ordering::Relaxed);
        self.summary = None;
    }
}

fn ids_of(item: &Item) -> Option<Range<u32>> {
    match item {
        Item::Entry(v) => Some(v.row..v.last + 1),
        Item::BootEnd(_) => None,
    }
}

impl Summary {
    fn of(chosen: &Chosen) -> Option<Summary> {
        let (mut first_us, mut last_us, mut by_priority) = (u64::MAX, 0, [0; 8]);
        let mut sources: HashMap<u32, u64> = HashMap::new();
        chosen.each_row(|_, r| {
            (first_us, last_us) = (first_us.min(r.t_us), last_us.max(r.t_us));
            by_priority[usize::from(r.priority.min(7))] += 1;
            *sources.entry(r.source).or_default() += 1;
        });
        let index = chosen.scan.index();
        let name = |(id, n): (u32, u64)| (index.name(id).to_string(), n);
        let mut sources: Vec<(String, u64)> = sources.into_iter().map(name).collect();
        sources.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let distinct = sources.len();
        sources.truncate(SOURCES);
        (last_us > 0).then_some(Summary {
            first_us,
            last_us,
            by_priority,
            sources,
            distinct,
        })
    }
}

impl Logs {
    fn ids_at(&self, row: u32) -> Option<Range<u32>> {
        let ids = self.view.items.iter().filter_map(ids_of);
        ids.into_iter().find(|r| r.contains(&row))
    }

    pub(super) fn drop_several(&mut self, cx: &mut Context<Self>) {
        if self.several.ids.is_empty() {
            return;
        }
        self.several = Several::default();
        self.read_selected(cx);
        self.sync_inspector(cx);
        cx.notify();
    }

    /// Adds the row to those picked, or takes it out again.
    pub(super) fn toggle_row(&mut self, row: u32, cx: &mut Context<Self>) {
        if self.several.ids.is_empty()
            && let Some(ids) = self.selected.filter(|s| *s != row).and_then(|s| self.ids_at(s))
        {
            self.several.toggle(ids);
        }
        self.several.marking = false;
        self.toggle_ids(row, cx);
        match (self.several.rows, self.several.ids.first()) {
            (0, _) => self.select(None, cx),
            (1, Some(only)) => self.select(Some(only.start), cx),
            _ => self.focus_row(Some(row), cx),
        }
    }

    pub(super) fn mark_row(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.selected else { return };
        self.several.marking = true;
        self.toggle_ids(row, cx);
        if self.several.rows == 0 {
            self.drop_several(cx);
        }
        self.read_selected(cx);
        self.sync_inspector(cx);
    }

    fn toggle_ids(&mut self, row: u32, cx: &mut Context<Self>) {
        if let Some(ids) = self.ids_at(row) {
            self.several.toggle(ids);
        }
        self.several.anchor = Some(row);
        self.count_several(cx);
    }

    /// Everything from the row last picked by itself to this one, in place of what was picked.
    pub(super) fn extend_to(&mut self, row: u32, cx: &mut Context<Self>) {
        let anchor = self.several.anchor.or(self.selected).unwrap_or(row);
        let (Some(a), Some(b)) = (self.ids_at(anchor), self.ids_at(row)) else {
            return self.select(Some(row), cx);
        };
        if a == b {
            return self.select(Some(row), cx);
        }
        self.several.ids = only(a.start.min(b.start)..a.end.max(b.end));
        self.several.anchor = Some(anchor);
        self.several.marking = false;
        self.count_several(cx);
        self.focus_row(Some(row), cx);
    }

    pub(super) fn extend_by(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some((i, row)) = self.row_from(self.selected, by) {
            self.extend_to(row, cx);
            self.list.scroll_to_item(i, ScrollStrategy::Nearest);
        }
    }

    pub(super) fn select_all(&mut self, cx: &mut Context<Self>) {
        let last = self.view.items.iter().rev().find_map(ids_of);
        let Some(last) = last else { return };
        self.several = Several::default();
        self.several.ids = only(0..last.end);
        self.count_several(cx);
        self.sync_inspector(cx);
    }

    /// A plain move goes to one row, except while rows are being marked.
    pub(super) fn move_to(&mut self, row: u32, cx: &mut Context<Self>) {
        match self.several.marking {
            true => self.focus_row(Some(row), cx),
            false => self.select(Some(row), cx),
        }
    }

    pub(super) fn count_several(&mut self, cx: &mut Context<Self>) {
        if self.several.ids.is_empty() && self.several.rows == 0 {
            return;
        }
        let items = self.view.items.clone();
        self.several.count(&items);
        cx.notify();
        if !self.several.many() {
            return;
        }
        let version = self.several.version;
        let chosen = self.chosen(self.several.ids.clone());
        let task = cx.background_executor().spawn(async move { Summary::of(&chosen) });
        cx.spawn(async move |this, cx| {
            let summary = task.await;
            this.update(cx, |this, cx| {
                if this.several.version == version {
                    this.several.summary = summary;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn chosen(&self, ids: Vec<Range<u32>>) -> Chosen {
        Chosen {
            scan: self.scan.clone(),
            query: self.query.clone(),
            hits: self.search.as_ref().map(|s| s.hits().clone()),
            ids,
        }
    }

    pub(super) fn row_from(&self, from: Option<u32>, by: isize) -> Option<(usize, u32)> {
        let entry = |i: usize| ids_of(&self.view.items[i]).map(|r| r.start);
        let at = from
            .and_then(|s| self.entry_rows().find(|(_, r)| *r == s))
            .map(|(i, _)| i);
        let next = rows::step(at, self.view.items.len(), by, |i| entry(i).is_some())?;
        Some((next, entry(next)?))
    }

    pub(super) fn several_panel(&self, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let summary = self.several.summary.as_ref();
        let span = summary.map(|s| model::between(s.first_us, s.last_us, &self.tz));
        let this = cx.entity().downgrade();
        let head = title(
            tile(IconName::List, t.blue),
            format!("{} entries selected", thousands(self.several.entries)),
            span.unwrap_or_else(|| "Reading…".into()),
            move |_, cx| {
                this.update(cx, |this, cx| this.select(None, cx)).ok();
            },
            cx,
        );
        let facts = summary.map(|s| {
            let levels = (0..).zip(s.by_priority).filter(|(_, n)| *n > 0);
            let levels = levels.map(|(p, n)| {
                let text = format!("{} {}", priority_label(p), thousands(n));
                status(priority_tone(p).colour(t), text)
            });
            facts_card(cx)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_x(rem_px(12.))
                        .gap_y(rem_px(4.))
                        .text_size(t.body)
                        .children(levels),
                )
                .child(fact("Lasts", elapsed(s.last_us.saturating_sub(s.first_us)), LABEL, cx))
        });
        let sources = summary.map(|s| {
            let line = |(name, n): &(String, u64)| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(8.))
                    .text_size(t.body)
                    .child(div().flex_1().min_w_0().truncate().child(model::plain(name)))
                    .child(item_count(thousands(*n), cx))
            };
            let rest = s.distinct - s.sources.len();
            let more = (rest > 0).then(|| crate::ui::widgets::text::caption(format!("and {rest} more"), cx));
            section(IconName::Layers, "Where they come from", cx)
                .gap(rem_px(5.))
                .children(s.sources.iter().map(line))
                .children(more)
        });
        inspector("logs-inspector", cx)
            .child(
                sections()
                    .p(rem_px(14.))
                    .child(head)
                    .children(facts)
                    .child(self.export_section(cx))
                    .children(sources),
            )
            .into_any_element()
    }
}

const LABEL: f32 = 5.5 * BODY;

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    use super::super::testing::{entries, focus, open, shown};
    use super::*;
    use crate::data::logs::{fake, now_us};
    use crate::ui::shell::settle;

    #[test]
    fn a_row_taken_out_of_a_range_splits_it() {
        let mut s = Several {
            ids: only(0..100),
            ..Default::default()
        };
        s.toggle(40..43);
        assert_eq!(s.ids, [0..40, 43..100]);
        assert!(!s.contains(42) && s.contains(43));
        s.toggle(40..43);
        assert!((0..100).all(|i| s.contains(i)), "and is back in once picked again");
    }

    fn picked(logs: &gpui::Entity<Logs>, cx: &VisualTestContext) -> (Vec<u32>, u64) {
        logs.read_with(cx, |l, _| {
            let rows = l.entry_rows().map(|(_, r)| r).filter(|r| l.several.contains(*r));
            (rows.collect(), l.several.entries)
        })
    }

    #[gpui::test]
    fn one_row_is_selected_as_ever_and_the_details_follow_it(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        focus(&logs, cx);
        cx.simulate_keystrokes("end up up");
        settle(cx);
        logs.read_with(cx, |l, _| {
            assert_eq!(l.selected, Some(9));
            assert!(!l.several.many() && l.several.ids.is_empty());
            assert_eq!(l.inspected.as_ref().map(|i| i.row), Some(9));
        });
    }

    #[gpui::test]
    fn shift_and_the_arrows_pick_a_run_and_an_arrow_alone_goes_back_to_one(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        focus(&logs, cx);
        cx.simulate_keystrokes("end shift-up shift-up shift-up shift-down");
        assert_eq!(picked(&logs, cx), (vec![9, 10, 11], 3), "back over the last of them");
        cx.simulate_keystrokes("up");
        settle(cx);
        assert_eq!(picked(&logs, cx).1, 0);
        logs.read_with(cx, |l, _| {
            assert_eq!((l.selected, l.inspected.as_ref().map(|i| i.row)), (Some(8), Some(8)));
        });
    }

    #[gpui::test]
    fn m_marks_rows_that_are_apart(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        focus(&logs, cx);
        cx.simulate_keystrokes("home m down down m");
        assert_eq!(picked(&logs, cx), (vec![0, 2], 2), "moving on keeps what is marked");
        cx.simulate_keystrokes("m");
        assert_eq!(picked(&logs, cx).0, [0]);
        cx.simulate_keystrokes("escape");
        assert_eq!(picked(&logs, cx).0, [0; 0]);
        logs.read_with(cx, |l, _| assert_eq!(l.selected, None));
    }

    #[gpui::test]
    fn typing_an_x_or_a_b_writes_it(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        focus(&logs, cx);
        cx.simulate_keystrokes("home");
        cx.update(|window, cx| {
            let input = logs.read(cx).input.clone().unwrap();
            gpui::Focusable::focus_handle(input.read(cx), cx).focus(window, cx);
        });
        cx.simulate_input("xb");
        cx.simulate_keystrokes("ctrl-a");
        logs.read_with(cx, |l, cx| {
            assert_eq!(l.input.as_ref().unwrap().read(cx).value(), "xb");
            assert!(l.several.ids.is_empty(), "Ctrl+A selects the text of the field");
        });
    }

    #[gpui::test]
    fn everything_is_a_range_that_new_lines_do_not_join_and_another_filter_ends(cx: &mut TestAppContext) {
        let mut all = entries();
        let (logs, cx) = open(all.clone(), cx);
        focus(&logs, cx);
        cx.simulate_keystrokes("ctrl-a");
        logs.read_with(cx, |l, _| {
            assert_eq!(l.several.ids, only(0..12), "never an id for each row")
        });
        all.push(fake::entry(now_us(), 6, "web", "one more was served", &[]));
        logs.update(cx, |l, cx| {
            fake::add(&l.scan, &all[12..]);
            l.recompute(cx);
        });
        settle(cx);
        assert_eq!(shown(&logs, cx), 13);
        assert_eq!(picked(&logs, cx).1, 12, "what was picked is what is copied");
        logs.update(cx, |l, cx| {
            l.text = "source:web".into();
            l.apply_text(cx);
        });
        settle(cx);
        assert_eq!(picked(&logs, cx).1, 0);
    }

    #[gpui::test]
    fn a_folded_row_counts_as_all_its_lines(cx: &mut TestAppContext) {
        let now = now_us();
        let line = |i: u64, text: &str| fake::entry(now - (10 - i) * 1_000_000, 4, "web", text, &[]);
        let same = (1..5).map(|i| line(i, "slow"));
        let all = std::iter::once(line(0, "start")).chain(same).chain([line(5, "end")]);
        let (logs, cx) = open(all.collect(), cx);
        focus(&logs, cx);
        cx.simulate_keystrokes("home shift-down");
        assert_eq!(picked(&logs, cx), (vec![0, 1], 5));
        logs.read_with(cx, |l, _| {
            let mut read = 0;
            l.chosen(l.several.ids.clone()).each_row(|_, _| read += 1);
            assert_eq!(read, 5, "and all of them are read");
        });
    }

    #[gpui::test]
    fn a_click_with_ctrl_adds_a_row_and_one_with_shift_a_run(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        focus(&logs, cx);
        logs.update(cx, |l, cx| {
            l.click_row(2, Modifiers::default(), cx);
            l.click_row(6, Modifiers::control(), cx);
        });
        assert_eq!(picked(&logs, cx).0, [2, 6]);
        logs.update(cx, |l, cx| l.click_row(8, Modifiers::shift(), cx));
        assert_eq!(picked(&logs, cx).0, [6, 7, 8]);
        logs.update(cx, |l, cx| l.click_row(3, Modifiers::default(), cx));
        assert_eq!(picked(&logs, cx).0, [0; 0]);
        logs.read_with(cx, |l, _| assert_eq!(l.selected, Some(3)));
    }
}
