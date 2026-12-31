use gpui::{
    AnyElement, App, Background, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, div, prelude::FluentBuilder, px, relative,
};
use schema::history::{CRASH_LOG, History, KINDS, Kept};
use sysman_config::{Connections, Retention};

use super::{ROW_LABEL, footnote, group, group_title, row};
use crate::charts::format::{bytes, plural};
use crate::data::asks::count_and_size;
use crate::data::assist::kept_texts;
use crate::data::deletion::Problem;
use crate::data::history::db_path;
use crate::data::kept_files::{JournalUse, crash_log_bytes, journal_use};
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::button::button;
use crate::ui::widgets::legend::square;
use crate::ui::widgets::range::now_s;
use crate::ui::widgets::state;
use crate::ui::widgets::text::{caption_said, said};

mod asks;
mod before;
mod cases;
mod eraser;
mod question;
#[cfg(test)]
mod tests;

pub use eraser::Eraser;
use eraser::{moment, problem, progress};
pub use question::ask;

const VACUUM: &str = "sudo journalctl --vacuum-time=4weeks";
const HOUR: i64 = 3600;
const DAY: i64 = 86400;

fn name(kind: &str) -> &'static str {
    match kind {
        "points" => "Details of the last days",
        "minutes" => "Minutes",
        "quarters" => "Quarter hours",
        "processes" => "Processes",
        "connections" => "Connections",
        "events" => "Events",
        CRASH_LOG => "Crash log",
        _ => "Other",
    }
}

fn about(kind: &str) -> &'static str {
    match kind {
        "points" => "Every reading, as it was taken",
        "minutes" => "One average for each minute",
        "quarters" => "One average for each quarter of an hour",
        "processes" => "What each program used, and which programs started",
        "connections" => "Which addresses programs were connected to",
        "events" => "Crashes, alerts, updates and restarts",
        CRASH_LOG => "The last readings before a crash or power cut. Its size is fixed and not part of the limit",
        _ => "Names, and what is not counted yet",
    }
}

fn fill(kind: &str, t: &Theme) -> Background {
    let [points, minutes, quarters, processes, connections, other] = t.series();
    match kind {
        "points" => points,
        "minutes" => minutes,
        "quarters" => quarters,
        "processes" => processes,
        "connections" => connections,
        "events" => t.green.into(),
        CRASH_LOG => t.orange.into(),
        _ => other,
    }
}

fn kept_for(kind: &str, r: &Retention, c: &Connections) -> i64 {
    match kind {
        "points" => i64::from(r.raw_hours) * HOUR,
        "minutes" => i64::from(r.rollup_1m_days) * DAY,
        "quarters" => i64::from(r.rollup_15m_days) * DAY,
        "processes" => i64::from(r.proc_rollup_days) * DAY,
        "connections" => i64::from(c.days) * DAY,
        _ => i64::from(r.events_days) * DAY,
    }
}

/// Said of a kind that reaches less far back than it is set to, though older history shows that it could.
fn cut_short(kind: &str, kept: Kept, h: &History, r: &Retention, c: &Connections, now: i64) -> Option<String> {
    let set = kept_for(kind, r, c);
    let begun = h.kinds.values().filter_map(|k| k.oldest).min()?;
    let could = begun.max(now - set);
    // the collector removes a few hours at a time, and stops a little below its limits
    let short = kept.oldest? > could + (set / 10).max(3 * HOUR);
    let own = u64::from(c.max_mb) << 20;
    let limit = if h.used_bytes >= h.limit_bytes / 10 * 9 {
        "the size limit"
    } else if kind == "connections" && kept.bytes >= own / 10 * 7 {
        "its own size limit"
    } else {
        return None;
    };
    let set = match set {
        s if s % DAY == 0 => plural((s / DAY) as usize, "day", "days"),
        s => plural((s / HOUR) as usize, "hour", "hours"),
    };
    short.then(|| format!("Less than the {set} set, because of {limit}"))
}

/// To the minute while that can matter, then to the day.
pub(super) fn since(t: i64, now: i64) -> String {
    if now - t < 2 * DAY {
        return moment(t - t.rem_euclid(60), now);
    }
    let date = moment(t - t.rem_euclid(60), now);
    date.rsplit_once(' ').map_or(date.clone(), |(day, _)| day.to_owned())
}

struct Part {
    kind: &'static str,
    bytes: Option<u64>,
    back: Option<SharedString>,
    note: Option<SharedString>,
}

pub struct Storage {
    eraser: Entity<Eraser>,
    files: Option<Files>,
    reading: bool,
    /// Why the old texts are still there after a yes.
    not_forgotten: Option<String>,
    /// Why a conversation is still there after a yes.
    not_removed: Option<String>,
    /// Why the choice to keep them or not holds only for now.
    not_chosen: Option<String>,
}

struct Files {
    crash_log: Option<u64>,
    journal: Option<JournalUse>,
    cases: cases::Use,
    /// How many changes, and the bytes of their old texts.
    before: (usize, u64),
    /// How many conversations, and their bytes.
    asks: (usize, u64),
}

impl Storage {
    pub fn new(eraser: Entity<Eraser>, cx: &mut Context<Self>) -> Self {
        let mut done = eraser.read(cx).done();
        cx.observe(&eraser, move |this: &mut Self, eraser, cx| {
            let now = eraser.read(cx).done();
            if std::mem::replace(&mut done, now) != now && this.files.is_some() {
                this.read_files(cx);
            }
            cx.notify();
        })
        .detach();
        Self {
            eraser,
            files: None,
            reading: false,
            not_forgotten: None,
            not_removed: None,
            not_chosen: None,
        }
    }

    fn read_files(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.reading, true) {
            return;
        }
        let read = cx.background_executor().spawn(async {
            Files {
                crash_log: crash_log_bytes(&db_path()),
                journal: journal_use(),
                cases: cases::Use::read(),
                before: kept_texts(),
                asks: count_and_size(),
            }
        });
        cx.spawn(async move |this, cx| {
            let files = read.await;
            this.update(cx, |this, cx| {
                this.files = Some(files);
                this.reading = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn parts(&self, h: &History, now: i64, cx: &App) -> Vec<Part> {
        let live = self.eraser.read(cx).live.read(cx);
        let config = live.meta.as_ref().map(|m| &m.config);
        let set = |key: &str| config.and_then(|c| c.get(key)).cloned();
        let retention: Retention = set("retention")
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let connections: Connections = set("connections")
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let mut parts: Vec<Part> = KINDS
            .into_iter()
            .map(|kind| {
                let kept = h.kinds.get(kind).copied();
                Part {
                    kind,
                    bytes: kept.map(|k| k.bytes),
                    back: kept.map(|k| match k.oldest {
                        Some(oldest) => format!("back to {}", since(oldest, now)).into(),
                        None => "none when last counted".into(),
                    }),
                    note: kept
                        .and_then(|k| cut_short(kind, k, h, &retention, &connections, now))
                        .map(Into::into),
                }
            })
            .collect();
        parts.push(Part {
            kind: CRASH_LOG,
            bytes: self.files.as_ref().and_then(|f| f.crash_log),
            back: Some("some hours to days, not counted".into()),
            note: None,
        });
        let counted: u64 = h.kinds.values().map(|k| k.bytes).sum();
        if let Some(other) = h.used_bytes.checked_sub(counted).filter(|n| *n > 0) {
            parts.push(Part {
                kind: "other",
                bytes: Some(other),
                back: None,
                note: None,
            });
        }
        parts
    }

    pub fn page(&mut self, keeping: Vec<AnyElement>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.files.is_none() && !self.reading {
            self.read_files(cx);
            self.eraser.update(cx, |eraser, cx| eraser.check(cx));
        }
        let now = now_s();
        let history = self.eraser.read(cx).live.read(cx).meta.as_ref();
        let history = history.and_then(|m| m.history.clone());
        let mut recorded = Vec::new();
        if let Some(h) = &history {
            let parts = self.parts(h, now, cx);
            recorded.push(bar(h, &parts, cx));
            recorded.push(self.delete_row(now, cx));
            recorded.extend(parts.iter().map(|part| kind_row(part, cx)));
        } else {
            recorded.push(self.delete_row(now, cx));
        }
        let mut out = vec![group(recorded, cx).into_any_element()];
        out.extend(history.is_some().then(|| {
            let text = "Everything here is on this computer only. Sizes are counted every few hours.";
            footnote(text, cx).into_any_element()
        }));
        out.extend(keeping);
        out.extend(self.cases(cx));
        out.extend(self.asks(cx));
        out.extend(self.before(cx));
        out.extend(self.journal(now, cx));
        out
    }

    fn delete_row(&self, now: i64, cx: &Context<Self>) -> AnyElement {
        let eraser = self.eraser.read(cx);
        let blocked = eraser.blocked(cx);
        let last = eraser.last.as_ref().map(|job| progress(job, now, cx));
        let silent = eraser.problem.as_ref().filter(|p| **p == Problem::Silent);
        let says = silent.or(blocked.as_ref()).map(|p| problem(p, cx));
        let of = self.eraser.clone();
        let ask_row = blocked.is_none().then(|| {
            let delete = button("storage-delete", "Delete…", cx).on_click(move |_, window, cx| {
                ask(of.clone(), None, window, cx);
            });
            row("Delete recorded history", delete, cx)
        });
        div()
            .flex()
            .flex_col()
            .children(ask_row)
            .children((last.is_some() || says.is_some()).then(|| {
                div()
                    .px(rem_px(12.))
                    .py(rem_px(10.))
                    .flex()
                    .flex_col()
                    .gap(rem_px(10.))
                    .children(last)
                    .children(says)
            }))
            .into_any_element()
    }

    fn journal(&self, now: i64, cx: &App) -> Vec<AnyElement> {
        let value = |text: String| value(text, cx);
        let rows = match self.files.as_ref().map(|f| &f.journal) {
            None => vec![row("Size", value("Reading…".into()), cx)],
            Some(None) => vec![row("Size", value("No system log was found".into()), cx)],
            Some(Some(journal)) => {
                let back = journal.oldest.map_or("Not known".into(), |t| since(t, now));
                let command = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(4.))
                    .children(state::command(VACUUM, cx));
                vec![
                    row("Size", value(bytes(journal.bytes as f64)), cx),
                    row("Goes back to", value(back), cx),
                    row("Make it smaller", command, cx),
                ]
            }
        };
        vec![
            group_title("The system’s own log", cx).into_any_element(),
            group(rows, cx).into_any_element(),
            footnote(
                "The journal, which all programs write to. sysman reads it and never deletes from it. The command is \
                 for an administrator: it removes what is older than four weeks. Only files that are full go, so a \
                 little more can stay.",
                cx,
            )
            .into_any_element(),
        ]
    }
}

fn value(text: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .text_size(rem_px(ROW_LABEL))
        .text_color(t.text_secondary)
        .font_features(t.numbers.clone())
        .child(said(text))
}

fn bar(h: &History, parts: &[Part], cx: &App) -> AnyElement {
    let t = theme(cx);
    let crash_log = parts.iter().find(|p| p.kind == CRASH_LOG).and_then(|p| p.bytes);
    let whole = h.limit_bytes.max(h.used_bytes) + crash_log.unwrap_or(0);
    let piece = |part: &Part| {
        let share = part.bytes.unwrap_or(0) as f32 / whole.max(1) as f32;
        (share > 0.).then(|| {
            div()
                .flex_shrink_0()
                .h_full()
                .min_w(px(2.))
                .w(relative(share))
                .bg(fill(part.kind, t))
        })
    };
    let limit = match h.limit_set {
        true => "the limit you set",
        false => "the limit for a disk of this size",
    };
    let notes = [
        h.reduced
            .then_some("The disk is nearly full, so only quarter hours, events and alerts are recorded just now."),
        h.kinds
            .is_empty()
            .then_some("The parts are being counted. That takes a few minutes after the collector starts."),
    ];
    div()
        .px(rem_px(12.))
        .py(rem_px(12.))
        .flex()
        .flex_col()
        .gap(rem_px(8.))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_baseline()
                .gap_x(rem_px(12.))
                .child(
                    div()
                        .flex_1()
                        .text_size(t.card_value)
                        .font_weight(t.weight_semibold)
                        .font_features(t.numbers.clone())
                        .child(said(format!("{} of history", bytes(h.used_bytes as f64)))),
                )
                .child(caption_said(
                    format!("{} free on this disk", bytes(h.disk_free_bytes as f64)),
                    cx,
                )),
        )
        .child(
            div()
                .w_full()
                .h(rem_px(12.))
                .flex()
                .flex_row()
                .gap(px(1.))
                .rounded(rem_px(4.))
                .overflow_hidden()
                .bg(t.card_hover)
                .children(parts.iter().filter_map(piece)),
        )
        .child(caption_said(
            format!("At most {}, {limit}", bytes(h.limit_bytes as f64)),
            cx,
        ))
        .children(
            notes
                .into_iter()
                .flatten()
                .map(|note| caption_said(note, cx).text_color(t.ink(t.orange))),
        )
        .into_any_element()
}

fn kind_row(part: &Part, cx: &App) -> AnyElement {
    let t = theme(cx);
    div()
        .id(part.kind)
        .px(rem_px(12.))
        .py(rem_px(6.))
        .flex()
        .flex_row()
        .items_start()
        .gap(rem_px(9.))
        .child(square(fill(part.kind, t)).flex_shrink_0().mt(rem_px(4.)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().text_size(rem_px(ROW_LABEL)).child(said(name(part.kind))))
                .child(caption_said(about(part.kind), cx))
                .children(
                    part.note
                        .clone()
                        .map(|note| caption_said(note, cx).text_color(t.ink(t.orange))),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_end()
                .font_features(t.numbers.clone())
                .child(
                    div()
                        .text_size(rem_px(ROW_LABEL))
                        .when(part.bytes.is_none(), |d| d.text_color(t.text_secondary))
                        .child(said(part.bytes.map_or("Not counted yet".into(), |n| bytes(n as f64)))),
                )
                .children(part.back.clone().map(|back| caption_said(back, cx))),
        )
        .into_any_element()
}
