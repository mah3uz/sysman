use std::rc::Rc;
use std::sync::Arc;

use gpui::Role;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, relative,
};

use super::kinds::kind_colour;
use super::{DiskMap, Mode, compact, date, now_s, share, tree_key};
use crate::charts::format::bytes;
use crate::data::diskmap::{Kind, ROOT, Tree};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::segmented::segmented;

pub(super) const ROW_LIMIT: usize = 200;
/// The list rows' text and height.
pub(super) const ROW_TEXT: f32 = 14.;
pub(super) const ROW_H: f32 = 30.;

pub(super) const AGE_CHOICES: [(&str, i64); 3] = [("Over 6 months", 182), ("Over 1 year", 365), ("Over 2 years", 730)];
pub(super) const SIZE_CHOICES: [(&str, u64); 3] =
    [("Any size", 0), ("Over 10 MB", 10 << 20), ("Over 100 MB", 100 << 20)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Col {
    Name,
    Size,
    Modified,
    Kind,
    Location,
}

#[derive(Clone, PartialEq)]
pub(super) struct RowsKey {
    tree: usize,
    mode: Mode,
    age: usize,
    size: usize,
    kind: Option<Kind>,
}

/// Bytes and items per kind, largest first.
pub(super) type KindTotals = Rc<Vec<(Kind, u64, u64)>>;

fn hline(cx: &App) -> Div {
    let t = theme(cx);
    div().h(t.hairline_width).flex_shrink_0().bg(t.hairline)
}

pub(super) fn swatch(color: Hsla, side: f32) -> Div {
    div().size(rem_px(side)).flex_shrink_0().rounded(px(2.)).bg(color)
}

impl DiskMap {
    fn rows(&mut self, tree: &Arc<Tree>) -> Rc<Vec<u32>> {
        let key = RowsKey {
            tree: tree_key(tree),
            mode: self.mode,
            age: self.age,
            size: self.min_size,
            kind: self.kind,
        };
        if let Some((k, rows)) = &self.rows
            && *k == key
        {
            return rows.clone();
        }
        let cutoff = now_s() - AGE_CHOICES[self.age].1 * 86_400;
        let min = SIZE_CHOICES[self.min_size].1;
        let kind = self.kind;
        let rows = Rc::new(match self.mode {
            Mode::Oldest => tree.largest(
                tree.files().filter(|id| {
                    let n = tree.node(*id);
                    n.modified > 0 && n.modified < cutoff && n.bytes >= min
                }),
                ROW_LIMIT,
            ),
            Mode::Kinds => tree.largest(tree.files().filter(|id| Some(tree.node(*id).kind) == kind), ROW_LIMIT),
            _ => tree.largest(tree.files(), ROW_LIMIT),
        });
        self.rows = Some((key, rows.clone()));
        rows
    }

    fn kind_totals(&mut self, tree: &Arc<Tree>) -> KindTotals {
        if let Some((k, totals)) = &self.kinds
            && *k == tree_key(tree)
        {
            return totals.clone();
        }
        let totals = Rc::new(tree.kinds());
        self.kinds = Some((tree_key(tree), totals.clone()));
        totals
    }
}

impl DiskMap {
    fn header_cell(&self, col: Col, label: &'static str, cx: &Context<Self>) -> gpui::Stateful<gpui::Div> {
        let t = theme(cx);
        let (current, desc) = self.sort;
        let arrow = match (current == col, desc) {
            (true, true) => " ↓",
            (true, false) => " ↑",
            _ => "",
        };
        div()
            .id(("disk-map-col", col as usize))
            .role(Role::ColumnHeader)
            .aria_label(match (current == col, desc) {
                (true, true) => format!("{label}, sorted, largest first"),
                (true, false) => format!("{label}, sorted, smallest first"),
                _ => label.to_owned(),
            })
            .tab_index(0)
            .focus_visible(|d| d.underline())
            .whitespace_nowrap()
            .overflow_hidden()
            .text_color(if current == col { t.text } else { t.text_secondary })
            .hover(|d| d.text_color(t.text))
            .child(format!("{label}{arrow}"))
            .on_click(cx.listener(move |this, _, _, cx| {
                let desc = if this.sort.0 == col {
                    !this.sort.1
                } else {
                    !matches!(col, Col::Name | Col::Location | Col::Kind)
                };
                this.sort = (col, desc);
                cx.notify();
            }))
    }

    pub(super) fn table(&mut self, tree: &Arc<Tree>, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let mut rows: Vec<u32> = self.rows(tree).to_vec();
        let (col, desc) = self.sort;
        let parent_path = |id: u32| tree.path(tree.node(id).parent).display().to_string();
        match col {
            Col::Name => rows.sort_by_key(|id| tree.name(*id).to_lowercase()),
            Col::Size => rows.sort_by_key(|id| tree.node(*id).bytes),
            Col::Modified => rows.sort_by_key(|id| tree.node(*id).modified),
            Col::Kind => rows.sort_by_key(|id| tree.node(*id).kind.label()),
            Col::Location => rows.sort_by_cached_key(|id| parent_path(*id)),
        }
        if desc {
            rows.reverse();
        }
        let total = tree.node(ROOT).bytes;
        let count = if rows.len() >= ROW_LIMIT {
            format!("Top {}", rows.len())
        } else if rows.len() == 1 {
            "1 file".into()
        } else {
            format!("{} files", rows.len())
        };
        let controls: AnyElement = match self.mode {
            Mode::Oldest => {
                let this = cx.entity().downgrade();
                let this2 = this.clone();
                div()
                    .flex()
                    .flex_row()
                    .gap(rem_px(10.))
                    .child(segmented(
                        "disk-map-age",
                        AGE_CHOICES.iter().enumerate().map(|(i, (l, _))| (i, *l)),
                        &self.age,
                        move |i, _, cx| {
                            this.update(cx, |this, cx| {
                                this.age = i;
                                cx.notify();
                            })
                            .ok();
                        },
                        cx,
                    ))
                    .child(segmented(
                        "disk-map-size",
                        SIZE_CHOICES.iter().enumerate().map(|(i, (l, _))| (i, *l)),
                        &self.min_size,
                        move |i, _, cx| {
                            this2
                                .update(cx, |this, cx| {
                                    this.min_size = i;
                                    cx.notify();
                                })
                                .ok();
                        },
                        cx,
                    ))
                    .into_any_element()
            }
            Mode::Kinds => div()
                .text_size(t.panel_title)
                .font_weight(t.weight_semibold)
                .child(self.kind.map_or("", |k| k.label()))
                .into_any_element(),
            _ => div()
                .text_size(t.caption)
                .text_color(t.text_secondary)
                .child("The largest files in the scan")
                .into_any_element(),
        };
        let widths = |d: gpui::Stateful<gpui::Div>, c: Col| match c {
            Col::Name => d.flex_1().min_w(rem_px(180.)),
            Col::Size => d.w(rem_px(96.)).flex().justify_end(),
            Col::Modified => d.w(rem_px(124.)).pl(rem_px(16.)),
            Col::Kind => d.w(rem_px(170.)),
            Col::Location => d.flex_1().min_w(rem_px(160.)),
        };
        let header = div()
            .flex()
            .flex_row()
            .gap(rem_px(10.))
            .px(rem_px(16.))
            .py(rem_px(7.))
            .text_size(t.panel_title)
            .font_weight(t.weight_semibold)
            .child(widths(self.header_cell(Col::Name, "Name", cx), Col::Name))
            .child(widths(self.header_cell(Col::Size, "Size", cx), Col::Size))
            .child(
                div()
                    .w(rem_px(64.))
                    .flex()
                    .justify_end()
                    .text_color(t.text_secondary)
                    .child("Share"),
            )
            .child(widths(self.header_cell(Col::Modified, "Modified", cx), Col::Modified))
            .child(widths(self.header_cell(Col::Kind, "Kind", cx), Col::Kind))
            .child(widths(self.header_cell(Col::Location, "Location", cx), Col::Location));
        let selected = self.selected;
        let body = rows.iter().enumerate().map(|(i, &id)| {
            let n = tree.node(id);
            let cell = |id: &'static str, c: Col| widths(div().id(id), c);
            div()
                .id(("disk-map-row", id as usize))
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(10.))
                .h(rem_px(ROW_H))
                .px(rem_px(16.))
                .text_size(rem_px(ROW_TEXT))
                .when(i % 2 == 1, |d| d.bg(t.text.opacity(0.025)))
                .when(selected == Some(id), |d| d.bg(t.selection))
                .hover(|d| d.bg(t.card_hover))
                .child(
                    cell("n", Col::Name)
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem_px(8.))
                        .overflow_hidden()
                        .child(swatch(kind_colour(n.kind), 10.))
                        .child(
                            div()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(tree.name(id).to_string()),
                        ),
                )
                .child(
                    cell("s", Col::Size)
                        .font_features(t.numbers.clone())
                        .child(bytes(n.bytes as f64)),
                )
                .child(
                    div()
                        .w(rem_px(64.))
                        .flex()
                        .justify_end()
                        .text_color(t.text_secondary)
                        .font_features(t.numbers.clone())
                        .child(share(n.bytes, total)),
                )
                .child(
                    cell("m", Col::Modified)
                        .text_color(t.text_secondary)
                        .font_features(t.numbers.clone())
                        .child(if n.modified > 0 { date(n.modified) } else { "–".into() }),
                )
                .child(
                    cell("k", Col::Kind)
                        .text_color(t.text_secondary)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(n.kind.label()),
                )
                .child(
                    cell("l", Col::Location)
                        .text_color(t.text_secondary)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(parent_path(id)),
                )
                .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                    if e.click_count() >= 2 {
                        this.reveal(id, cx);
                    } else {
                        this.select(Some(id), cx);
                    }
                }))
        });
        let empty = rows.is_empty();
        let empty_text = match self.mode {
            Mode::Oldest => "No files that old and that large. Widen the filters to see more.",
            Mode::Kinds => "The scan found no files of this kind.",
            _ => "The scan found no files here.",
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .px(rem_px(16.))
                    .py(rem_px(8.))
                    .child(controls)
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(t.caption)
                            .text_color(t.text_secondary)
                            .font_features(t.numbers.clone())
                            .child(count),
                    ),
            )
            .child(hline(cx))
            .child(header)
            .child(hline(cx))
            .child(if empty {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(t.caption)
                    .text_color(t.text_secondary)
                    .child(empty_text)
                    .into_any_element()
            } else {
                div()
                    .id("disk-map-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(body)
                    .into_any_element()
            })
    }

    pub(super) fn kinds_view(&mut self, tree: &Arc<Tree>, cx: &Context<Self>) -> impl IntoElement {
        let totals = self.kind_totals(tree);
        if self.kind.is_none_or(|k| !totals.iter().any(|(x, _, _)| *x == k)) {
            self.kind = totals.first().map(|(k, _, _)| *k);
        }
        let t = theme(cx);
        let all = tree.node(ROOT).bytes.max(1);
        let current = self.kind;
        let list = totals.iter().map(|&(kind, b, n)| {
            let color = kind_colour(kind);
            div()
                .id(("disk-map-kind", kind as usize))
                .flex()
                .flex_col()
                .gap(rem_px(5.))
                .px(rem_px(12.))
                .py(rem_px(9.))
                .rounded(rem_px(6.))
                .when(current == Some(kind), |d| d.bg(t.selection))
                .hover(|d| d.bg(t.card_hover))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem_px(8.))
                        .text_size(rem_px(ROW_TEXT))
                        .child(swatch(color, 10.))
                        .child(div().flex_1().child(kind.label()))
                        .child(div().font_features(t.numbers.clone()).child(bytes(b as f64))),
                )
                .child(
                    div().h(rem_px(5.)).rounded_full().bg(t.text.opacity(0.10)).child(
                        div()
                            .h_full()
                            .rounded_full()
                            .bg(color)
                            .w(relative((b as f64 / all as f64) as f32)),
                    ),
                )
                .child(
                    div()
                        .text_size(t.panel_title - px(1.))
                        .text_color(t.text_secondary)
                        .font_features(t.numbers.clone())
                        .child(format!(
                            "{} · {} {}",
                            share(b, all),
                            compact(n),
                            if n == 1 { "item" } else { "items" }
                        )),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.kind = Some(kind);
                    cx.notify();
                }))
        });
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .child(
                div()
                    .id("disk-map-kinds")
                    .w(rem_px(300.))
                    .flex_shrink_0()
                    .overflow_y_scroll()
                    .p(rem_px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(list),
            )
            .child(div().w(t.hairline_width).bg(t.hairline))
            .child(self.table(tree, cx))
    }
}
