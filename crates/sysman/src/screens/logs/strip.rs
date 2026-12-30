use gpui::{Context, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px, relative};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::model::{self, Span, thousands};
use super::{Item, Logs};
use crate::data::logs::now_us;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::hairline_bottom;
use crate::ui::widgets::range::Range;
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::timeline::{self, Brushed, brushable};

impl Logs {
    /// How the scope reads mid-sentence: "this boot", "the last 24 hr", "boot −1".
    pub(super) fn scope_name(&self) -> String {
        self.span_name(&self.span)
    }

    pub(super) fn span_name(&self, span: &Span) -> String {
        match span {
            Span::Last(r) => format!("the last {}", r.label()),
            Span::ThisBoot => "this boot".into(),
            Span::Boot(id) => self.boot_name(id).to_lowercase(),
            Span::Exact { .. } => "the chosen range".into(),
        }
    }

    pub(super) fn boot_name(&self, id: &str) -> String {
        let boots = &self.view.boots;
        boots
            .iter()
            .position(|b| b.id == id)
            .map_or_else(|| "Earlier boot".into(), |i| model::boot_label(i, boots))
    }

    pub(super) fn header(&self, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let mut options: Vec<(Span, String)> = Range::ALL
            .into_iter()
            .map(|r| (Span::Last(r), r.label().to_string()))
            .collect();
        options.push((Span::ThisBoot, "This boot".into()));
        if let Span::Boot(id) = &self.span {
            options.push((self.span.clone(), self.boot_name(id)));
        }
        let this = cx.entity().downgrade();
        let reading = self.reading().state().is_running();
        let progress = if reading {
            let (from, to) = self.reading_range();
            let at = self.reading().position_us();
            Some(if from == 0 || at < from || to <= from {
                0.
            } else {
                ((at - from) as f32 / (to - from) as f32).clamp(0., 1.)
            })
        } else {
            self.searching()
                .map(|s| (s.rows_done() as f32 / self.view.key.rows.max(1) as f32).min(1.))
        };
        div()
            .relative()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .flex_shrink_0()
            .gap_x(rem_px(12.))
            .gap_y(rem_px(4.))
            .min_h(rem_px(38.))
            .px(rem_px(14.))
            .py(rem_px(4.))
            .child(
                segmented(
                    "logs-range",
                    options,
                    &self.span,
                    move |span, _, cx| {
                        this.update(cx, |this, cx| this.set_span(span, cx)).ok();
                    },
                    cx,
                )
                // beside an open inspector the ranges do not fit one line
                .flex_wrap()
                .min_w_0(),
            )
            .child(self.picker_button(cx))
            .children(progress.map(|_| spinner(cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(t.caption)
                    .text_color(t.text_secondary)
                    .font_features(t.numbers.clone())
                    .child(self.summary()),
            )
            .child(self.gaps_buttons(cx))
            .child(self.command_button(cx))
            .children(progress.map(|f| {
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(2.))
                    .bg(t.blue.opacity(0.12))
                    .child(div().h_full().w(relative(f)).bg(t.blue))
            }))
    }

    /// The span the scan being read covers, for its progress.
    fn reading_range(&self) -> (u64, u64) {
        if !self.stale() {
            return self.view.range;
        }
        let now = now_us();
        let boots = &self.view.boots;
        match &self.span {
            Span::Last(_) => (self.from_us, now),
            Span::ThisBoot => (boots.iter().find(|b| b.current).map_or(0, |b| b.first_us), now),
            Span::Boot(id) => boots
                .iter()
                .find(|b| &b.id == id)
                .map_or((0, now), |b| (b.first_us, b.last_us + 1)),
            Span::Exact { from_us, to_us } => (*from_us, to_us.unwrap_or(now)),
        }
    }

    pub(super) fn summary(&self) -> String {
        let reading = self.reading();
        let mut out = if reading.state().is_running() || self.stale() {
            let at = reading.position_us();
            let mut s = format!("Reading the journal · {} entries", thousands(reading.entries_read()));
            if at > 0 {
                s.push_str(&format!(" · at {}", model::clock(at, "%b %-d %H:%M:%S", &self.tz)));
            }
            s
        } else {
            let total = self.view.key.rows as u64;
            let shown = self.view.entries;
            let mut s = if self.query.is_empty() || shown == total {
                format!("{} entries in {}", thousands(shown), self.scope_name())
            } else {
                format!(
                    "{} of {} entries in {}",
                    thousands(shown),
                    thousands(total),
                    self.scope_name()
                )
            };
            let (from, to) = self.view.range;
            if to > from {
                let pattern = if model::same_day(from, to, &self.tz) {
                    "%H:%M:%S"
                } else {
                    "%b %-d %H:%M"
                };
                s.push_str(&format!(
                    " · {} – {}",
                    model::clock(from, pattern, &self.tz),
                    model::clock(to, pattern, &self.tz)
                ));
            }
            let rows = self.view.items.iter().filter(|i| matches!(i, Item::Entry(_))).count() as u64;
            if rows < shown {
                s.push_str(&format!(" · {} rows after folding", thousands(rows)));
            }
            s
        };
        if let Some(search) = self.searching() {
            let of = self.view.key.rows.max(1) as f64;
            out.push_str(&format!(
                " · searching messages {:.0}%",
                (search.rows_done() as f64 / of * 100.).min(100.)
            ));
        }
        out
    }

    pub(super) fn brushed(&mut self, brushed: Brushed, cx: &mut Context<Self>) {
        let (from, to) = self.view.range;
        match brushed {
            Brushed::Slice(a, b) if to > from => {
                let at = |f: f32| from + ((to - from) as f64 * f as f64) as u64;
                self.set_controls(|c| c.window = Some((at(a), at(b))), cx);
            }
            Brushed::DoubleClick => {
                self.set_controls(|c| c.window = None, cx);
                if self.lanes_open {
                    self.set_category(None, cx);
                }
            }
            _ => {
                if self.lanes_open
                    && let Some(mark) = self.lane_hover
                {
                    self.narrow_to_mark(mark, cx);
                }
            }
        }
    }

    /// The dragged-out or applied slice as fractions of the scope.
    pub(super) fn slice(&self) -> Option<(f32, f32)> {
        let (from, to) = self.view.range;
        match (self.brush.dragged(), self.controls.window) {
            (Some(drag), _) => Some(drag),
            (None, Some((a, b))) if to > from => {
                let f = |x: u64| (x.saturating_sub(from) as f32 / (to - from) as f32).clamp(0., 1.);
                Some((f(a), f(b)))
            }
            _ => None,
        }
    }

    /// Entries per bucket over the scope, stacked by priority, with the dragged slice outlined.
    pub(super) fn strip(&self, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let (from, to) = self.view.range;
        let stacks = self.view.buckets.iter();
        let stacks = stacks.map(|b| [b.info, b.notices, b.warnings, b.errors].map(u64::from));
        let colours = [t.text_tertiary.opacity(0.35), t.blue, t.orange, t.red];
        let bars = timeline::bars("logs-strip", stacks, colours, cx).children(self.slice().map(|s| {
            timeline::slice(s)
                .top(px(-2.))
                .bottom(px(-2.))
                .rounded(rem_px(3.))
                .border_1()
                .border_color(t.blue.opacity(0.8))
                .bg(t.blue.opacity(0.08))
        }));
        let bars = brushable(bars, |this| &mut this.brush, Self::brushed, cx).tooltip(|window, cx| {
            gpui_component::tooltip::Tooltip::new("Drag across to narrow the time · double-click to clear")
                .build(window, cx)
        });
        hairline_bottom(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(rem_px(3.))
                .px(rem_px(14.))
                .pt(rem_px(4.))
                .pb(rem_px(6.)),
            t,
        )
        .child(
            div().flex().flex_row().items_end().gap(rem_px(8.)).child(bars).child(
                Button::new("logs-lanes")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ChevronDown))
                    .tooltip("Lanes by category, with what sysman recorded")
                    .on_click(cx.listener(|this, _, _, cx| this.set_lanes_open(true, cx))),
            ),
        )
        .child(timeline::ticks(model::ticks(from, to, &self.tz), cx).mr(rem_px(30.)))
    }
}
