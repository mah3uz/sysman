use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui::{App, Context, Div, IntoElement, ParentElement, Styled, Window, div, prelude::FluentBuilder};

use super::kinds::{file_icon, tint};
use super::level::rest;
use super::page::{Row, bubbles_side, list_side, path_head, row};
use super::space::{bar, filesystem_of};
use super::{DiskMap, compact};
use crate::charts::bubbles::{Bubble, Bubbles, Show, bubbles, own};
use crate::charts::format::bytes;
use crate::data::diskmap::{Scan, Top};
use crate::screens::disk::item;
use crate::ui::theme::theme;
use crate::ui::widgets::meter::Part;
use crate::ui::widgets::rows;
use crate::ui::widgets::state;
use crate::ui::widgets::text::{footnote, mono};

const STEP: Duration = Duration::from_millis(500);
const LISTED: usize = 200;

#[derive(Default)]
pub(super) struct Growth {
    at: Option<Instant>,
    path: PathBuf,
    tops: Rc<Vec<Top>>,
    items: Bubbles,
}

impl Growth {
    fn follow(&mut self, scan: &Scan, now: Instant) {
        if self.at.is_some_and(|at| now.duration_since(at) < STEP) {
            return;
        }
        let level = scan.progress.level();
        let mut order: Vec<(usize, Top)> = level.tops.into_iter().enumerate().collect();
        order.retain(|(_, top)| top.bytes > 0);
        order.sort_by_key(|(_, top)| std::cmp::Reverse(top.bytes));
        self.items = Rc::new(grown(&order));
        self.tops = Rc::new(order.into_iter().map(|(_, top)| top).collect());
        self.path = level.path;
        self.at = Some(now);
    }
}

fn grown(order: &[(usize, Top)]) -> Vec<Bubble> {
    let sizes: Vec<u64> = order.iter().map(|(_, top)| top.bytes).collect();
    let own = own(&sizes);
    let bubbles = order[..own].iter().map(|(i, top)| Bubble {
        key: *i as u32,
        value: top.bytes,
        name: top.name.clone().into(),
        size: bytes(top.bytes as f64).into(),
        icon: file_icon(top.kind).path(),
        colour: tint(Some(top.kind)),
        many: 0,
        counting: !top.done,
    });
    let (left, small): (usize, u64) = (order.len() - own, sizes[own..].iter().sum());
    let rest = (left > 0).then(|| rest(left, small, format!("{} smaller items", compact(left as u64)).into()));
    bubbles.chain(rest).collect()
}

impl DiskMap {
    pub(super) fn scanning(&mut self, scan: &Arc<Scan>, narrow: bool, still: bool, cx: &Context<Self>) -> Div {
        self.growth.follow(scan, Instant::now());
        let t = theme(cx);
        let progress = &scan.progress;
        let found = progress.bytes.load(Ordering::Relaxed);
        let fs = self.live.read(cx).latest.as_ref().and_then(|s| s.fs.clone());
        let fs = fs.as_ref().and_then(|fs| filesystem_of(fs, &self.root)).cloned();
        let mut parts = vec![Part {
            colour: t.blue,
            name: "Found so far".into(),
            bytes: found,
            detail: None,
            fills: true,
        }];
        if let Some(f) = &fs {
            parts.push(Part {
                colour: t.text_secondary.opacity(0.45),
                name: "Used, not seen so far".into(),
                bytes: f.used_bytes.saturating_sub(found),
                detail: None,
                fills: true,
            });
            parts.push(Part {
                colour: t.text.opacity(0.16),
                name: "Free".into(),
                bytes: f.avail_bytes,
                detail: None,
                fills: false,
            });
        }
        // without a filesystem of its own there is nothing to compare what was found with
        let whole = fs.as_ref().map_or(u64::MAX, |f| f.total_bytes);
        let growth = &self.growth;
        let path = if growth.path.as_os_str().is_empty() {
            self.root.display().to_string()
        } else {
            growth.path.display().to_string()
        };
        let done = growth.tops.iter().filter(|top| top.done).count();
        let finished = format!("{done} of {} counted", compact(growth.tops.len() as u64));
        let head = path_head(cx)
            .child(div().flex_1())
            .child(
                div()
                    .font_weight(t.weight_semibold)
                    .text_color(t.text)
                    .child(path.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .child(footnote(finished, cx).font_features(t.numbers.clone())),
            );
        let page = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(bar(parts, whole, div(), cx));
        let reading = progress.current().display().to_string();
        let foot = item::strip(cx).child(state::spinner(cx)).child(item::told(
            "Reading".into(),
            format!(
                "{} folders · {} items",
                compact(progress.folders.load(Ordering::Relaxed)),
                compact(progress.items.load(Ordering::Relaxed))
            ),
            mono(reading, cx).truncate().text_color(t.text_secondary),
            cx,
        ));
        if growth.items.is_empty() {
            return page
                .child(head)
                .child(state::reading(format!("Listing {path}…"), cx))
                .child(foot);
        }
        let show = Show {
            folder: (growth.path.clone(), 0),
            items: growth.items.clone(),
            growing: true,
            pointed: None,
            selected: None,
            ticked: Vec::new(),
            still,
        };
        let chart = bubbles(self.stage.clone(), show, |_, _| {}, |_, _, _| {});
        page.child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .when(!narrow, |d| {
                    d.child(list_side(false, cx).child(self.found(growth.tops.clone(), cx)))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(head)
                        .child(bubbles_side(chart, Vec::new(), None, cx).min_h_0()),
                ),
        )
        .child(foot)
    }

    fn found(&self, tops: Rc<Vec<Top>>, cx: &Context<Self>) -> Div {
        let total: u64 = tops.iter().map(|top| top.bytes).sum();
        let count = tops.len().min(LISTED);
        let build = move |range: Range<usize>, _: &mut Window, cx: &mut App| {
            let rows = range.map(|i| {
                let top = &tops[i];
                let size = bytes(top.bytes as f64);
                let look = Row {
                    icon: file_icon(top.kind),
                    colour: tint(Some(top.kind)),
                    name: top.name.clone().into(),
                    note: if top.done { "" } else { "counting" }.into(),
                    front: None,
                    mark: None,
                    size: size.into(),
                    share: top.bytes as f32 / total.max(1) as f32,
                    end: None,
                    counting: !top.done,
                };
                row(i, look, false, false, cx).into_any_element()
            });
            rows.collect()
        };
        rows::rows("disk-map-found", count, &self.list, build, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::charts::bubbles::REST;
    use crate::data::diskmap::Kind;

    fn top(name: &str, bytes: u64, done: bool) -> Top {
        Top {
            name: name.into(),
            bytes,
            kind: Kind::Folder,
            dir: true,
            done,
        }
    }

    #[test]
    fn what_is_found_so_far_is_all_in_the_bubbles() {
        let mut order = vec![(4, top("Videos", 9_000_000, false)), (0, top("Music", 1_000_000, true))];
        order.extend((10..40).map(|i| (i, top("x", 10, true))));
        let bubbles = grown(&order);
        assert_eq!(bubbles.len(), 3);
        assert_eq!(bubbles[0].key, 4, "it keeps its key while others overtake it");
        assert!(bubbles[0].counting && !bubbles[1].counting);
        assert_eq!((bubbles[2].key, bubbles[2].many, bubbles[2].value), (REST, 30, 300));
    }
}
