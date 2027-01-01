use std::rc::Rc;

use gpui::{
    App, Div, Hsla, InteractiveElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder, px,
};
use gpui_component::tooltip::Tooltip;

use crate::ui::theme::sizes::{SMALL_CAPTION, line};
use crate::ui::theme::{rem_px, theme};

const LABEL: f32 = 8.5 * SMALL_CAPTION;
const CELL: f32 = line(SMALL_CAPTION);
const FAINTEST: f32 = 0.16;
const SHADES: usize = 5;

pub struct Cell {
    /// Of the highest count; `None` where nothing was measured, which is not a zero.
    pub share: Option<f32>,
    pub tip: SharedString,
    pub chosen: bool,
}

pub struct Row {
    pub label: SharedString,
    pub cells: Vec<Cell>,
}

/// Darker is more, in one hue. `columns` are the names above the cells, an empty one where there is no room for all.
pub fn heatmap(
    id: &'static str,
    columns: &[SharedString],
    rows: Vec<Row>,
    hue: Hsla,
    on_click: impl Fn(usize, usize, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let t = theme(cx);
    let on_click = Rc::new(on_click);
    let line = |label: SharedString| {
        div().flex().flex_row().gap(px(2.)).child(
            div()
                .w(rem_px(LABEL))
                .flex_shrink_0()
                .truncate()
                .text_color(t.text_secondary)
                .child(label),
        )
    };
    let head = line("".into()).children(columns.iter().map(|name| {
        let cell = div().flex_1().min_w_0().whitespace_nowrap().text_size(t.axis);
        cell.text_color(t.text_tertiary).child(name.clone())
    }));
    let rows = rows.into_iter().enumerate().map(|(r, row)| {
        line(row.label).children(row.cells.into_iter().enumerate().map(|(c, cell)| {
            let on_click = on_click.clone();
            let tip = cell.tip;
            div()
                .id(SharedString::from(format!("{id}-{r}-{c}")))
                .flex_1()
                .min_w_0()
                .h(rem_px(CELL))
                .rounded(px(2.))
                .map(|d| match cell.share {
                    None => d.border_1().border_color(gpui::transparent_black()),
                    Some(share) => d
                        .bg(shade(hue, share).unwrap_or(t.wash.opacity(0.05)))
                        .role(Role::Button)
                        .aria_label(tip.clone())
                        .cursor_pointer()
                        .border_1()
                        .border_color(if cell.chosen { t.text } else { gpui::transparent_black() })
                        .hover(|d| d.border_color(t.text_secondary))
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .on_click(move |_, window, cx| on_click(r, c, window, cx)),
                })
        }))
    });
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .text_size(t.small_caption)
        .line_height(rem_px(CELL))
        .font_features(t.numbers.clone())
        .child(head)
        .children(rows)
}

fn shade(hue: Hsla, share: f32) -> Option<Hsla> {
    (share > 0.).then(|| hue.opacity(FAINTEST + (1. - FAINTEST) * share.min(1.).sqrt()))
}

/// What the darkness of the cells means.
pub fn shades(hue: Hsla, most: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    let square = |colour: Hsla| div().size(rem_px(9.)).rounded(px(2.)).bg(colour);
    let steps = (0..SHADES).map(|i| (i as f32 / (SHADES - 1) as f32).powi(2));
    div()
        .flex()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap(px(2.))
        .text_size(t.small_caption)
        .text_color(t.text_secondary)
        .font_features(t.numbers.clone())
        .child(div().mr(rem_px(3.)).child("0"))
        .children(steps.map(|s| square(shade(hue, s).unwrap_or(t.wash.opacity(0.05)))))
        .child(div().ml(rem_px(3.)).child(most.into()))
}
