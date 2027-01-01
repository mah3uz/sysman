use crate::ui::widgets::ring::press;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, div, prelude::FluentBuilder, px,
};
use gpui_component::tooltip::Tooltip;
use gpui_kit_assets::IconName;
use journal::Entry;
use journal::categories::{source, unit_and_run};

use super::list::priority_tone;
use super::runs::unit_shown;
use super::{Inspected, Logs, model, with_fetcher};
use crate::data::logs::time::{Offset, Stamp};
use crate::data::logs::{Around, End, Index, NEAR_MAX, Reach, Row, Side, Stop, entry_hash};
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::inspector::section;
use crate::ui::widgets::mark::row_mark_said;
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::text::{caption, mono};

const NEAREST: Reach = Reach::Entries(6);
const SECOND: u64 = 1_000_000;
pub(super) const REACHES: [(Reach, &str); 4] = [
    (NEAREST, "Nearest"),
    (Reach::Within(2 * SECOND), "±2 s"),
    (Reach::Within(10 * SECOND), "±10 s"),
    (Reach::Within(60 * SECOND), "±1 min"),
];
const OFFSET_WIDTH: f32 = 5.25 * BODY;
const CLOCK_OFFSET_WIDTH: f32 = 7.5 * BODY;
const SOURCE_WIDTH: f32 = 7.25 * BODY;
const TIP_CHARS: usize = 1000;

/// One entry near the selected one, measured from it.
struct Line {
    stamp: Stamp,
    offset: String,
    hash: u64,
    priority: u8,
    source: SharedString,
    message: SharedString,
    /// How the manager starts its lines about the selected entry's unit, for the entries of that unit.
    unit: Option<String>,
}

pub(super) struct Lines {
    of: Stamp,
    before: Vec<Line>,
    after: Vec<Line>,
    start: End,
    end: End,
}

/// What is around the selected entry, and the way to stop reading it.
pub(super) struct Near {
    stop: Stop,
    read: Option<Result<Option<Lines>, String>>,
}

impl Drop for Near {
    fn drop(&mut self) {
        self.stop.set();
    }
}

/// An entry without a boot has only the clock to measure from, which is said once for all its lines.
fn offset(of: Stamp, to: Stamp) -> String {
    let offset = of.to(to);
    let by_clock = offset.by_clock && of.boot.is_some();
    Offset { by_clock, ..offset }.signed()
}

fn line(e: &Entry, of: Stamp, unit: Option<&str>) -> Line {
    let stamp = Stamp::of(e);
    Line {
        stamp,
        offset: offset(of, stamp),
        hash: entry_hash(e),
        priority: e.priority(),
        source: source(e).to_string().into(),
        message: model::plain(e.message())
            .chars()
            .take(TIP_CHARS)
            .collect::<String>()
            .into(),
        unit: unit.filter(|u| unit_and_run(e).0 == Some(u)).map(|u| format!("{u}: ")),
    }
}

/// Package changes and log files are not in the journal, so what is nearest in the index is put between its entries.
fn beside<'a>(
    index: &Index,
    rows: impl Iterator<Item = &'a Row>,
    of: Stamp,
    side: &Side,
    reach: Reach,
    unit: Option<&str>,
) -> Vec<Line> {
    let furthest = side.entries.last().map(|e| e.t_us.abs_diff(of.t_us));
    let within = match reach {
        Reach::Within(us) if side.end != End::Cut => us,
        Reach::Entries(n) if side.entries.len() < n => u64::MAX,
        _ => furthest.unwrap_or(0),
    };
    let near = rows
        .filter(|r| !r.in_journal())
        .take_while(|r| r.t_us.abs_diff(of.t_us) <= within)
        .take(NEAR_MAX);
    near.filter_map(|r| {
        if let Some(held) = index.held(r) {
            return Some(line(&held.entry(), of, unit));
        }
        let stamp = Stamp {
            t_us: r.t_us,
            boot: None,
        };
        Some(Line {
            stamp,
            offset: offset(of, stamp),
            hash: r.hash,
            priority: r.priority,
            source: "packages".into(),
            message: model::transaction_line(index.transaction(r)?).into(),
            unit: None,
        })
    })
    .collect()
}

fn lines(around: Around, row: usize, reach: Reach, unit: Option<&str>, index: &Index) -> Lines {
    let Around { of, before, after } = around;
    let most = match reach {
        Reach::Entries(n) => n,
        Reach::Within(_) => NEAR_MAX,
    };
    let side = |side: &Side, others: Vec<Line>| {
        let mut lines: Vec<Line> = side.entries.iter().map(|e| line(e, of, unit)).collect();
        if !others.is_empty() {
            lines.extend(others);
            lines.sort_by_key(|l| l.stamp.t_us.abs_diff(of.t_us));
        }
        let cut = lines.len() > most && reach != Reach::Entries(most);
        lines.truncate(most);
        (lines, if cut { End::Cut } else { side.end })
    };
    let (earlier, later) = index.rows().split_at(row.min(index.len()));
    let (mut before, start) = side(&before, beside(index, earlier.iter().rev(), of, &before, reach, unit));
    let (after, end) = side(&after, beside(index, later.iter().skip(1), of, &after, reach, unit));
    before.reverse();
    Lines {
        of,
        before,
        after,
        start,
        end,
    }
}

impl Lines {
    fn by_clock(&self) -> bool {
        let mut all = self.before.iter().chain(&self.after);
        self.of.boot.is_some() && all.any(|l| self.of.to(l.stamp).by_clock)
    }

    fn notes(&self, reach: Reach, own_only: bool) -> Vec<String> {
        let mut out = vec![];
        if own_only {
            out.push("Only your own entries are here: the system journal may not be read.".into());
        }
        if self.before.is_empty() && self.after.is_empty() && self.start != End::Cut && self.end != End::Cut {
            let within = REACHES.iter().find(|(r, _)| *r == reach && *r != NEAREST);
            out.push(match within {
                Some((_, label)) => format!("Nothing else was logged within {}.", label.trim_start_matches('±')),
                None => "Nothing else is in the journal.".into(),
            });
        }
        if self.start == End::Journal {
            out.push("The journal starts here: what came before was removed or never kept.".into());
        }
        if self.start == End::Cut || self.end == End::Cut {
            out.push(format!(
                "There was more in this time: only the nearest are shown, {NEAR_MAX} at most each side."
            ));
        }
        if self.of.boot.is_none() {
            out.push("Measured by the computer's clock.".into());
        }
        if self.by_clock() {
            out.push(
                "“clock”: from another boot, the package log or a log file, measured by the computer's clock.".into(),
            );
        }
        out
    }
}

impl Logs {
    pub(super) fn set_reach(&mut self, reach: Reach, cx: &mut Context<Self>) {
        self.reach = reach;
        self.read_near(cx);
        cx.notify();
    }

    /// Reads around the selected entry; what an earlier call still reads is stopped.
    pub(super) fn read_near(&mut self, cx: &mut Context<Self>) {
        let Some(i) = self.inspected.as_ref().filter(|i| i.is_there()) else {
            self.near = None;
            return;
        };
        let stop = Stop::default();
        let kept = self.near.take().and_then(|mut n| n.read.take());
        self.near = Some(Near {
            stop: stop.clone(),
            read: kept,
        });
        let (row, reach) = (i.row, self.reach);
        let entry = i.entry.clone();
        let (scan, fetcher) = (self.scan.clone(), self.fetcher.clone());
        let task = cx.background_executor().spawn({
            let stop = stop.clone();
            async move {
                let read = with_fetcher(scan.clone(), &fetcher, |f| f.around(row, reach, &stop));
                let read = read.and_then(|r| r).map_err(|e| format!("{e:#}"))?;
                let unit = entry
                    .as_deref()
                    .and_then(|e| unit_and_run(e).0)
                    .filter(|u| unit_shown(u));
                Ok(read.map(|a| lines(a, row as usize, reach, unit, &scan.index())))
            }
        });
        cx.spawn(async move |this, cx| {
            let read = task.await;
            this.update(cx, |this, cx| {
                if let Some(near) = this.near.as_mut().filter(|_| !stop.is_set()) {
                    near.read = Some(read);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn select_near(&mut self, key: (u64, u64), cx: &mut Context<Self>) {
        let row = super::find(&self.scan.index(), key);
        match row {
            Some(row) => {
                self.select(Some(row), cx);
                self.reveal(row);
            }
            None => self.open_at(key.0, cx),
        }
    }

    pub(super) fn around_section(&self, i: &Inspected, cx: &Context<Self>) -> Option<AnyElement> {
        let near = self.near.as_ref()?;
        let t = theme(cx);
        let this = cx.entity().downgrade();
        let reach = segmented(
            "logs-reach",
            REACHES,
            &self.reach,
            move |reach, _, cx| {
                this.update(cx, |this, cx| this.set_reach(reach, cx)).ok();
            },
            cx,
        );
        let out = section(IconName::ListTree, "Around this entry", cx).child(div().flex().child(reach));
        let lines = match &near.read {
            None => return Some(out.child(caption("Reading…", cx)).into_any_element()),
            Some(Err(e)) => {
                let text = format!("What was around it could not be read: {e}");
                return Some(out.child(caption(text, cx)).into_any_element());
            }
            Some(Ok(None)) => {
                let text = "The entry has left the journal, and what was around it with it.";
                return Some(out.child(caption(text, cx)).into_any_element());
            }
            Some(Ok(Some(lines))) => lines,
        };
        let width = if lines.by_clock() {
            CLOCK_OFFSET_WIDTH
        } else {
            OFFSET_WIDTH
        };
        let me = match (i.entry.as_deref(), &i.transaction) {
            (Some(e), _) => Line {
                offset: "0 s".into(),
                ..line(e, lines.of, unit_and_run(e).0.filter(|u| unit_shown(u)))
            },
            (None, transaction) => Line {
                stamp: lines.of,
                offset: "0 s".into(),
                hash: 0,
                priority: 6,
                source: "packages".into(),
                message: transaction
                    .as_ref()
                    .map(model::transaction_line)
                    .unwrap_or_default()
                    .into(),
                unit: None,
            },
        };
        let unit = me
            .unit
            .as_deref()
            .map(|u| format!(" Bold: {}.", model::short_unit(u.trim_end_matches(": "))));
        let head = format!("No filter applies here.{}", unit.unwrap_or_default());
        let before = lines.before.len();
        let rows = lines
            .before
            .iter()
            .chain([&me])
            .chain(&lines.after)
            .enumerate()
            .map(|(n, l)| {
                let mine = n == before;
                let key = (l.stamp.t_us, l.hash);
                let first = l.message.trim_start().lines().next().unwrap_or_default();
                let first = l
                    .unit
                    .as_deref()
                    .and_then(|u| first.strip_prefix(u))
                    .unwrap_or(first)
                    .to_string();
                let name = format!(
                    "{}, {}: {first}",
                    model::clock(l.stamp.t_us, "%H:%M:%S", &self.tz),
                    l.source
                );
                let tip = SharedString::from(format!(
                    "{} · {}\n{}",
                    model::clock(l.stamp.t_us, "%b %-d %H:%M:%S%.6f", &self.tz),
                    l.source,
                    l.message
                ));
                div()
                    .id(("logs-near", n))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(7.))
                    .h(rem_px(19.))
                    .px(rem_px(4.))
                    .rounded(rem_px(4.))
                    .text_size(t.caption)
                    .when(mine, |d| d.bg(t.row_selected))
                    .when(!mine, |d| {
                        press(d, name, t.blue)
                            .cursor_pointer()
                            .hover(|d| d.bg(t.card_hover))
                            .on_click(cx.listener(move |this, _, _, cx| this.select_near(key, cx)))
                    })
                    .child(row_mark_said("logs-near-level", priority_tone(l.priority), t))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(rem_px(width))
                            .text_right()
                            .text_color(t.text_secondary)
                            .font_features(t.numbers.clone())
                            .child(l.offset.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(rem_px(SOURCE_WIDTH))
                            .truncate()
                            .text_color(t.text_secondary)
                            .when(l.unit.is_some(), |d| {
                                d.text_color(t.text).font_weight(t.weight_semibold)
                            })
                            .child(l.source.clone()),
                    )
                    .child(
                        mono(first, cx)
                            .text_size(t.caption)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(l.priority >= 6 && !mine, |d| d.text_color(t.text.opacity(0.72))),
                    )
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            });
        let notes = lines
            .notes(self.reach, self.own_only())
            .into_iter()
            .map(|n| caption(n, cx));
        Some(
            out.child(caption(head, cx))
                .child(div().flex().flex_col().gap(px(1.)).children(rows))
                .children(notes)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t_us: u64) -> Stamp {
        Stamp {
            t_us,
            boot: Some((1, t_us)),
        }
    }

    fn read(start: End, end: End) -> Lines {
        let side = |end| Side { entries: vec![], end };
        let around = Around {
            of: at(10),
            before: side(start),
            after: side(end),
        };
        lines(around, 0, NEAREST, None, &Index::default())
    }

    #[test]
    fn what_is_missing_around_an_entry_is_said_and_not_left_to_look_like_quiet() {
        let two = Reach::Within(2 * SECOND);
        let quiet = read(End::Reached, End::Reached).notes(two, false);
        assert_eq!(quiet, ["Nothing else was logged within 2 s."]);
        let rotated = read(End::Journal, End::Reached).notes(NEAREST, false);
        assert!(rotated.iter().any(|n| n.starts_with("The journal starts here")));
        let cut = read(End::Cut, End::Reached).notes(two, false);
        assert!(
            !cut.iter().any(|n| n.starts_with("Nothing")),
            "nothing read is not nothing logged"
        );
        let own = read(End::Reached, End::Reached).notes(two, true);
        assert!(own[0].contains("may not be read"));
    }
}
