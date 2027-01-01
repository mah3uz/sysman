use std::rc::Rc;

use gpui::{
    Bounds, Context, Hsla, InteractiveElement, IntoElement, MouseMoveEvent, ParentElement, PathBuilder, Pixels,
    StatefulInteractiveElement, Styled, Window, div, point, prelude::FluentBuilder, px, relative,
};
use journal::categories::Category;

use super::Logs;
use super::charts::{NOTE, short};
use super::list::{priority_label, priority_tone};
use super::model::{self, thousands};
use super::sources::category_icon;
use crate::charts::format::temperature;
use crate::data::history::Bucket;
use crate::data::logs::{BootEnd, bucket_span};
use crate::data::marks;
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::hairline_bottom;
use crate::ui::widgets::legend;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, tipped};
use crate::ui::widgets::timeline::{self, LANE, Lanes, brushable, lane_label, mark_at, mark_tip};

const LABELS: f32 = 11.5 * BODY;
const FLAGS: f32 = 15.;
/// Between a boot rule and its label.
const FLAG_MARGIN: f32 = 4.;
const MARK_WORDS: usize = 32;
// From idle to throttling on every CPU sysman reads, in °C.
const COOLEST: f64 = 20.;
const WARMTH: f64 = 80.;

struct Overlay {
    cpu: Rc<[Bucket]>,
    temp: Rc<[Bucket]>,
    width_s: f64,
    span_s: (f64, f64),
    cpu_fill: Hsla,
    temp_line: Hsla,
}

impl Overlay {
    /// CPU as a faint area and temperature as a line, over the full height.
    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        let (left, width) = (f32::from(bounds.left()), f32::from(bounds.size.width));
        let (top, height) = (f32::from(bounds.top()), f32::from(bounds.size.height));
        let (from, to) = self.span_s;
        let x = |b: &Bucket| left + width * (((b.t as f64 + self.width_s / 2.) - from) / (to - from).max(1.)) as f32;
        let runs = |data: &[Bucket]| {
            let mut runs: Vec<Vec<Bucket>> = Vec::new();
            let mut last = i64::MIN / 2;
            for b in data
                .iter()
                .filter(|b| b.t as f64 >= from - self.width_s && b.t as f64 <= to)
            {
                if (b.t - last) as f64 > self.width_s * 3. {
                    runs.push(Vec::new());
                }
                last = b.t;
                if let Some(run) = runs.last_mut() {
                    run.push(*b);
                }
            }
            runs
        };
        let bottom = top + height;
        for run in runs(&self.cpu).iter().filter(|r| r.len() > 1) {
            let y = |v: f64| top + height * (1. - (v / 100.).clamp(0., 1.) as f32);
            let mut area = PathBuilder::fill();
            area.move_to(point(px(x(&run[0])), px(bottom)));
            for b in run {
                area.line_to(point(px(x(b)), px(y(b.avg))));
            }
            area.line_to(point(px(x(&run[run.len() - 1])), px(bottom)));
            area.close();
            if let Ok(path) = area.build() {
                window.paint_path(path, self.cpu_fill);
            }
        }
        for run in runs(&self.temp).iter().filter(|r| r.len() > 1) {
            let y = |v: f64| top + height * (1. - ((v - COOLEST) / WARMTH).clamp(0., 1.) as f32);
            let mut line = PathBuilder::stroke(px(1.25));
            line.move_to(point(px(x(&run[0])), px(y(run[0].avg))));
            for b in &run[1..] {
                line.line_to(point(px(x(b)), px(y(b.avg))));
            }
            if let Ok(path) = line.build() {
                window.paint_path(path, self.temp_line);
            }
        }
    }
}

impl Logs {
    /// A click on a mark: the list narrows to that bucket of that lane.
    pub(super) fn narrow_to_mark(&mut self, (li, b): (usize, usize), cx: &mut Context<Self>) {
        let Some(category) = self.view.lanes.get(li).map(|l| l.category) else {
            return;
        };
        self.zoom(Some(bucket_span(b, self.view.across, self.bars_across())), cx);
        self.set_category(Some(category), cx);
    }

    /// The strip opened out: a lane per category with its marks, what sysman recorded behind them and the boots as
    /// rules.
    pub(super) fn lanes(&self, window: &mut Window, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let (from, to) = self.view.across;
        let frac = |us: u64| {
            if to <= from {
                0.
            } else {
                (us.saturating_sub(from) as f32 / (to - from) as f32).clamp(0., 1.)
            }
        };
        let inside = |us: u64| us > from && us < to;
        let lanes = self.view.lanes.clone();
        let boots = &self.view.boots;
        let mut rules = Vec::new();
        let mut flags = Vec::new();
        for (i, boot) in boots.iter().enumerate().rev() {
            if inside(boot.first_us) {
                rules.push((frac(boot.first_us), t.green.opacity(0.7)));
                let full = model::boot_label(i, boots);
                let short = if boot.current {
                    "Current".to_string()
                } else {
                    full.trim_start_matches("Boot ").to_string()
                };
                flags.push((
                    frac(boot.first_us),
                    [full, short],
                    t.green,
                    false,
                    u8::from(!boot.current),
                ));
            }
            if inside(boot.last_us) && !boot.current && boot.end != BootEnd::Running {
                let lost = boot.end == BootEnd::Abrupt;
                rules.push((frac(boot.last_us), if lost { t.red } else { t.faint.opacity(0.6) }));
                if lost {
                    let label = format!(
                        "Ended without shutdown {}",
                        model::clock(boot.last_us, "%H:%M:%S", &self.tz)
                    );
                    flags.push((frac(boot.last_us), [label, "No shutdown".into()], t.red, true, 0));
                }
            }
        }
        for mark in marks::shown().iter() {
            let us = mark.t.max(0) as u64 * 1_000_000;
            if !inside(us) {
                continue;
            }
            rules.push((frac(us), t.blue));
            let mut words: String = mark.words.chars().take(MARK_WORDS).collect();
            if words.is_empty() {
                words = format!("Marked {}", model::clock(us, "%H:%M:%S", &self.tz));
            }
            flags.push((frac(us), [words, "Mark".into()], t.blue, false, 2));
        }
        flags.sort_by_key(|f| f.4);
        let width = f32::from(self.brush.area().size.width);
        let mut style = window.text_style();
        style.font_family = t.font.clone();
        style.font_weight = t.weight_medium;
        style.font_features = t.numbers.clone();
        let margin = f32::from(rem_px(FLAG_MARGIN).to_pixels(window.rem_size()));
        let measured: Vec<Placed> = flags
            .iter_mut()
            .map(|(f, texts, _, right, _)| {
                let w = texts.clone().map(|text| {
                    let run = style.to_run(text.len());
                    f32::from(
                        window
                            .text_system()
                            .shape_line(text.into(), t.small_caption, &[run], None)
                            .width,
                    )
                });
                let (at, widths) = (*f * width, w.map(|w| w + margin));
                *right |= at + widths[0] > width;
                Placed {
                    at,
                    widths,
                    right: *right,
                }
            })
            .collect();
        let chosen = place(&measured, margin * 1.5);
        if width <= 0. {
            // the strip's width is known only once it has painted
            window.request_animation_frame();
        }
        let dropped: Vec<_> = flags
            .iter()
            .zip(&chosen)
            .filter(|(_, c)| width > 0. && c.is_none())
            .map(|((f, [full, _], ..), _)| (*f, full.clone()))
            .collect();
        let flags: Vec<_> = flags
            .into_iter()
            .zip(chosen)
            .filter(|_| width > 0.)
            .filter_map(|((f, [full, short], colour, right, _), c)| {
                c.map(|c| (f, if c == 0 { full } else { short }, colour, right))
            })
            .collect();
        let data = self.lanes_rec.as_ref().and_then(|r| r.data());
        let recorded = data.filter(|d| !d.is_empty());
        let overlay = recorded.map(|d| Overlay {
            cpu: d.cpu.clone(),
            temp: d.temp.clone(),
            width_s: d.width_s,
            span_s: (from as f64 / 1e6, to as f64 / 1e6),
            cpu_fill: t.blue.opacity(0.16),
            temp_line: t.orange.opacity(0.7),
        });
        let worst = lanes.clone();
        let levels: Vec<_> = (0..=7)
            .map(|p| match priority_tone(p) {
                Tone::Quiet => t.text_secondary,
                tone => tone.colour(t),
            })
            .collect();
        let surface = Lanes {
            lanes: lanes.clone(),
            count: Category::ALL.len(),
            colour: Box::new(move |lane, b| levels[usize::from(worst[lane].worst[b].min(7))]),
            rules,
            hover: self.lane_hover,
        }
        .element(move |bounds, window| {
            if let Some(overlay) = overlay {
                overlay.paint(bounds, window);
            }
        });
        let labels = Category::ALL.into_iter().enumerate().map(|(li, c)| {
            let n: u64 = lanes
                .get(li)
                .map_or(0, |l| l.counts.iter().map(|&c| u64::from(c)).sum());
            lane_label(category_icon(c), c.label(), thousands(n), None, t)
        });
        let flags = flags.into_iter().map(|(f, text, colour, right)| {
            div()
                .absolute()
                .top_0()
                .map(|d| {
                    if right {
                        d.right(relative(1. - f)).mr(rem_px(FLAG_MARGIN))
                    } else {
                        d.left(relative(f)).ml(rem_px(FLAG_MARGIN))
                    }
                })
                .text_size(t.small_caption)
                .font_weight(t.weight_medium)
                .text_color(t.ink(colour))
                .font_features(t.numbers.clone())
                .whitespace_nowrap()
                .child(text)
        });
        let slice = self.slice().map(|s| {
            timeline::slice(s)
                .top_0()
                .bottom_0()
                .border_l_1()
                .border_r_1()
                .border_color(t.blue)
                .bg(t.blue.opacity(0.10))
        });
        let tip = self.lane_hover.and_then(|(li, b)| {
            let lane = self.view.lanes.get(li)?;
            let count = *lane.counts.get(b)?;
            let (a, z) = bucket_span(b, self.view.across, lane.counts.len());
            let worst = priority_label(*lane.worst.get(b)?).to_lowercase();
            let text = format!(
                "{} {} · {} · worst: {worst} · {}",
                thousands(u64::from(count)),
                if count == 1 { "entry" } else { "entries" },
                lane.category.label(),
                model::between(a, z + 1, &self.tz),
            );
            Some(mark_tip((li, b), lane.counts.len(), text, cx))
        });
        let temperatures = format!(
            "CPU temperature {}–{}",
            temperature(COOLEST, 0),
            temperature(COOLEST + WARMTH, 0)
        );
        // in a small window the way back from a slice needs the room more
        let explained = !(short(window) && self.controls.window.is_some());
        let legend = div()
            .min_w_0()
            .h(rem_px(NOTE))
            .line_height(rem_px(NOTE))
            .overflow_hidden()
            .whitespace_nowrap()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_x(rem_px(12.))
            .text_size(t.caption)
            .text_color(t.text_secondary)
            .child(legend::item(legend::band(t.blue.opacity(0.3)), "CPU 0–100%"))
            .child(legend::item(legend::line(t.orange), temperatures))
            .child(div().text_color(t.text_tertiary).child(match data {
                Some(d) if d.is_empty() => "not recorded then",
                _ => "recorded by sysman",
            }));
        let area = div()
            .id("logs-lanes-area")
            .relative()
            .h(rem_px(LANE * Category::ALL.len() as f32))
            .rounded(rem_px(4.))
            .overflow_hidden()
            .when(self.lane_hover.is_some(), |d| d.cursor_pointer())
            .when(self.lane_hover.is_none(), |d| d.cursor_col_resize())
            .child(surface)
            .children(slice)
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered && this.lane_hover.is_some() {
                    this.lane_hover = None;
                    cx.notify();
                }
            }));
        let area = brushable(area, |this| &mut this.brush, Self::brushed, cx).on_mouse_move(cx.listener(
            |this, e: &MouseMoveEvent, _, cx| {
                let hover = match this.brush.dragged() {
                    Some(_) => None,
                    None => mark_at(&this.view.lanes, this.brush.area(), e.position),
                };
                if hover != this.lane_hover {
                    this.lane_hover = hover;
                    cx.notify();
                }
            },
        ));
        hairline_bottom(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(rem_px(4.))
                .px(rem_px(14.))
                .pt(rem_px(6.))
                .pb(rem_px(6.)),
            t,
        )
        .child(
            self.panel_head(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(10.))
                    .child(self.trail("Drag across to zoom in · click a mark for its entries", cx))
                    .children(explained.then_some(legend)),
                cx,
            ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .child(
                    div()
                        .w(rem_px(LABELS))
                        .flex_shrink_0()
                        .pt(rem_px(FLAGS))
                        .children(labels),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().relative().h(rem_px(FLAGS)).children(flags))
                        .child(
                            div()
                                .relative()
                                .child(area)
                                .children(dropped.into_iter().map(|(f, words)| {
                                    let line = div()
                                        .absolute()
                                        .top_0()
                                        .bottom_0()
                                        .left(relative(f))
                                        .ml(px(-3.))
                                        .w(px(7.));
                                    tipped(line, words)
                                }))
                                .children(tip),
                        )
                        .child(timeline::ticks(model::ticks(from, to, &self.tz), cx).mt(rem_px(2.))),
                ),
        )
    }
}

/// A label above the lanes, in pixels: the rule it hangs from, its widths (full then short, margin included) and
/// whether it reads leftwards from the rule.
struct Placed {
    at: f32,
    widths: [f32; 2],
    right: bool,
}

/// Which form of each label fits (0 full, 1 short) or `None` where neither does, placing them in order so the
/// earlier ones win; `gap` is the least space kept between two labels.
fn place(labels: &[Placed], gap: f32) -> Vec<Option<usize>> {
    let mut taken: Vec<(f32, f32)> = Vec::new();
    labels
        .iter()
        .map(|l| {
            let form = (0..2).find(|&i| {
                let w = l.widths[i];
                let span = if l.right { (l.at - w, l.at) } else { (l.at, l.at + w) };
                taken.iter().all(|&(a, b)| span.1 + gap <= a || span.0 >= b + gap)
            })?;
            let w = l.widths[form];
            taken.push(if l.right { (l.at - w, l.at) } else { (l.at, l.at + w) });
            Some(form)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crowded_boot_labels_shorten_or_drop_rather_than_overlap() {
        let label = |at: f32, right: bool| Placed {
            at,
            widths: [50., 20.],
            right,
        };
        // a power loss and the current boot first, then older boots newest first, 25 px apart
        let labels = [
            label(100., true),
            label(200., false),
            label(175., false),
            label(150., false),
            label(125., false),
            label(20., false),
        ];
        let placed = place(&labels, 6.);
        assert_eq!(placed[0], Some(0), "the power loss keeps its full label");
        assert_eq!(placed[1], Some(0), "so does the current boot");
        assert_eq!(placed[2], None, "too close to the current boot even for the short form");
        assert_eq!(placed[3], Some(1), "room for the short form only");
        assert_eq!(placed[4], None, "its short form would touch the one before it");
        assert_eq!(placed[5], Some(1), "the power loss's label reaches back to 50");
        let spans: Vec<(f32, f32)> = labels
            .iter()
            .zip(&placed)
            .filter_map(|(l, p)| {
                let w = l.widths[(*p)?];
                Some(if l.right { (l.at - w, l.at) } else { (l.at, l.at + w) })
            })
            .collect();
        for (i, a) in spans.iter().enumerate() {
            for b in &spans[i + 1..] {
                assert!(a.1 + 6. <= b.0 || b.1 + 6. <= a.0, "{a:?} and {b:?} overlap");
            }
        }
    }
}
