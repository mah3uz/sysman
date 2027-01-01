use std::collections::HashMap;
use std::ops::Range;

use gpui::{
    AnyElement, App, Context, Div, FollowMode, InteractiveElement, IntoElement, ListAlignment, ListOffset, ListState,
    ParentElement, SharedString, Styled, Window, div, prelude::FluentBuilder, px,
};

use super::Asked;
use super::assistant::Talking;
use super::{COLUMN, Help, Question, earlier, question};
use crate::data::assist::{Body, CardState};
use crate::data::logs::now_us;
use crate::ui::theme::sizes::{BODY, line};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::layout::stacked_in;
use crate::ui::widgets::text::{body_said, caption_said};

const WHO: f32 = 5.75 * BODY;
const LINE: f32 = line(BODY) + 4.;
const OVERDRAW: f32 = 400.;
/// A long text is drawn in pieces, so that only what is in sight is laid out.
const PIECE: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Row {
    Start,
    /// Of when what follows is.
    Then,
    Asked(usize),
    /// A piece of what was said after a question, of which only the text is left.
    Said(usize, usize, Range<usize>),
    Cut,
    Continue,
    Offer,
    LeftOut,
    Item(u64),
    /// A piece of what the assistant wrote.
    Words(u64, Range<usize>),
    /// One quiet line: a step, or a question that was answered.
    Step(u64),
    Working,
    Ending,
}

struct Placed {
    row: Row,
    /// Who says it and since when, where that changes.
    who: Option<(SharedString, u64)>,
}

pub(super) struct Page {
    pub list: ListState,
    rows: Vec<Placed>,
    pieces: (u64, HashMap<u64, Vec<Range<usize>>>),
    talks: bool,
}

impl Page {
    pub fn new() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            rows: vec![],
            pieces: Default::default(),
            talks: false,
        }
    }

    pub fn place(&self, row: &Row) -> Option<usize> {
        self.rows.iter().position(|r| r.row == *row)
    }

    pub fn show(&self, row: &Row) {
        if let Some(item_ix) = self.place(row) {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
    }

    fn set(&mut self, rows: Vec<Placed>) {
        let same = |(a, b): &(&Placed, &Placed)| a.row == b.row;
        let front = self.rows.iter().zip(&rows).take_while(same).count();
        let back = self.rows[front..].iter().rev().zip(rows[front..].iter().rev());
        let back = back.take_while(same).count();
        let (old, new) = (front..self.rows.len() - back, rows.len() - back - front);
        if !old.is_empty() || new > 0 {
            self.list.splice(old, new);
        }
        self.rows = rows;
    }
}

fn pieces(text: &str) -> Vec<Range<usize>> {
    let (mut out, mut from) = (vec![], 0);
    while text.len() - from > PIECE {
        let near = text.ceil_char_boundary(from + PIECE);
        // a text without line breaks is cut at a space, and one without spaces anywhere
        let far = text.floor_char_boundary((near + PIECE).min(text.len()));
        let rest = &text[near..far];
        let (to, next) = match rest.find('\n').or_else(|| rest.find(' ')) {
            Some(at) => (near + at, near + at + 1),
            None => (far, far),
        };
        out.push(from..to);
        from = next;
    }
    out.push(from..text.len());
    out
}

pub(super) fn column(cx: &App) -> Div {
    div()
        .w_full()
        .max_w(rem_px(COLUMN))
        .mx_auto()
        .px(theme(cx).page_padding)
}

impl Help {
    /// Brings the rows of the page in line with what there is to show.
    pub(super) fn arrange(&mut self, cx: &mut Context<Self>) {
        let assistant = self.assistant.read(cx);
        let mut rows = vec![];
        let mut row = |row, who| rows.push(Placed { row, who });
        if assistant.talk.asked.is_empty() {
            row(Row::Start, None);
        }
        let talking = assistant.talking.as_ref();
        let talk = &assistant.talk;
        if talk.asked.first().is_some_and(Asked::is_text) {
            row(Row::Then, None);
        }
        let oldest = talk.asked.iter().take_while(|a| a.is_text()).count();
        let cut = talk.kept.as_ref().is_some_and(|kept| kept.cut).then_some(oldest);
        for (i, asked) in talk.asked.iter().enumerate() {
            row(Row::Asked(i), None);
            let lives = talking.filter(|t| t.of == asked.at_us).map(Talking::first_line);
            let ask = talk.text(i);
            let lines = ask
                .iter()
                .flat_map(|ask| ask.talk.iter().take(lives.unwrap_or(usize::MAX)));
            let mut last = None;
            for (n, line) in lines.enumerate() {
                let says = ask.map(|ask| earlier::who(ask, line.by)).unwrap_or_default();
                let mut who = (last.as_ref() != Some(&says)).then(|| (says.clone(), line.at_us));
                for piece in pieces(&line.text) {
                    row(Row::Said(i, n, piece), who.take());
                }
                last = Some(says);
            }
            if cut == Some(i + 1) {
                row(Row::Cut, None);
            }
        }
        if let Some(talking) = talking {
            if self.page.pieces.0 != assistant.revision {
                let long = talking.assist.items().filter_map(|item| match &item.body {
                    Body::Words(words) if words.text.len() > PIECE => Some((item.key, pieces(&words.text))),
                    _ => None,
                });
                self.page.pieces = (assistant.revision, long.collect());
            }
            if talking.assist.left_out() {
                row(Row::LeftOut, None);
            }
            let name: SharedString = talking.assist.name.clone().into();
            let (you, sysman): (SharedString, SharedString) = ("You".into(), "sysman".into());
            let mut last: Option<SharedString> = None;
            let mut waits = false;
            for item in talking.assist.items() {
                let says = match &item.body {
                    Body::Sent { by_user: true, .. } => &you,
                    Body::Sent { .. } | Body::Found(_) => &sysman,
                    _ => &name,
                };
                let mut who = (last.as_ref() != Some(says)).then(|| (says.clone(), talking.at_us(item.key)));
                match &item.body {
                    // one after the other, so that a new one never takes the place of the one that is read
                    Body::Card(card) if card.state == CardState::Open && std::mem::replace(&mut waits, true) => {
                        continue;
                    }
                    Body::Words(words) => match self.page.pieces.1.get(&item.key) {
                        Some(pieces) => {
                            let pieces = pieces.iter().cloned();
                            pieces.for_each(|piece| row(Row::Words(item.key, piece), who.take()));
                        }
                        None => row(Row::Words(item.key, 0..words.text.len()), who),
                    },
                    Body::Step(_) => row(Row::Step(item.key), who),
                    Body::Card(card) if card.state != CardState::Open => row(Row::Step(item.key), who),
                    _ => row(Row::Item(item.key), who),
                }
                last = Some(says.clone());
            }
            if talking.ending().is_some() {
                row(Row::Ending, None);
            } else if talking.working() && !waits {
                row(Row::Working, None);
            }
        }
        if assistant.offer.is_some() {
            row(Row::Offer, None);
        } else if talking.is_none() {
            let answered = talk.asked.last().filter(|a| a.done);
            if answered.is_some_and(|a| matches!(a.question, Question::Cause(_))) {
                row(Row::Continue, None);
            }
        }
        let talks = talking.is_some();
        self.page.set(rows);
        if talks != std::mem::replace(&mut self.page.talks, talks) {
            self.page
                .list
                .set_follow_mode(if talks { FollowMode::Tail } else { FollowMode::Normal });
            if talks {
                self.bring = None;
                self.page.list.scroll_to_end();
            }
        }
        if std::mem::take(&mut self.at_end) {
            self.bring = None;
            self.page.list.scroll_to_end();
        }
    }

    pub(super) fn row(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(placed) = self.page.rows.get(i) else {
            return div().into_any_element();
        };
        let (row, who) = (placed.row.clone(), placed.who.clone());
        let before = i.checked_sub(1).map(|i| &self.page.rows[i].row);
        let gap = match (&row, before) {
            (Row::Start | Row::Asked(_), _) => 0.,
            _ if who.is_some() => 20.,
            (Row::Words(key, _), Some(Row::Words(before, _))) if key == before => 0.,
            (Row::Said(i, n, _), Some(Row::Said(before, line, _))) if (i, n) == (before, line) => 0.,
            (Row::Step(_), Some(Row::Step(_))) => 2.,
            _ => 12.,
        };
        let last = i + 1 == self.page.rows.len();
        let inner = match &row {
            Row::Start => return div().child(self.start(window, cx)).into_any_element(),
            Row::Asked(i) => return self.entry(*i, window, cx),
            Row::Then => self.then(cx),
            Row::Said(i, line, piece) => self.said_then(*i, *line, piece, cx),
            Row::Cut => self.cut(cx),
            Row::Continue => self.continue_with(cx),
            Row::Offer => self.offered(window, cx),
            Row::LeftOut => caption_said("What came first was left out to save memory.", cx).into_any_element(),
            Row::Words(key, piece) => self.words(*key, piece, cx),
            Row::Item(key) | Row::Step(key) => self.item(*key, window, cx),
            Row::Working => self.working(cx),
            Row::Ending => self.ended(cx),
        };
        let alone = self.page.rows.get(i + 1).is_none_or(|next| next.who.is_some());
        let said = spoken_by(who, inner, stacked_in(self.across, window), alone, cx)
            .pt(rem_px(gap))
            .when(last, |d| d.pb(rem_px(20.)));
        div().id(("help-row", i)).child(said).into_any_element()
    }
}

/// Who says it, beside the text or above it. `alone` when no other text of theirs follows.
pub(super) fn spoken_by(
    who: Option<(SharedString, u64)>,
    text: impl IntoElement,
    stacked: bool,
    alone: bool,
    cx: &App,
) -> Div {
    let t = theme(cx);
    let name = who.map(|(name, at_us)| {
        let at = question::when(at_us, now_us());
        div()
            .when(stacked, |d| d.flex().flex_row().items_baseline().gap(rem_px(8.)))
            .child(
                body_said(name, cx)
                    .font_weight(t.weight_semibold)
                    .text_color(t.text_secondary),
            )
            .child(caption_said(at, cx).font_features(t.numbers.clone()))
    });
    let text = div().flex_1().min_w_0().child(text);
    column(cx).flex().map(|d| match stacked {
        true => d.flex_col().gap(rem_px(4.)).children(name).child(text.w_full()),
        false => d
            .flex_row()
            .items_start()
            .gap(rem_px(12.))
            .child(
                div()
                    .w(rem_px(WHO))
                    // or it would hold the next text away from a short first one
                    .when(!alone, |d| d.h(rem_px(LINE)))
                    .flex_shrink_0()
                    .children(name),
            )
            .child(text),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_text_is_cut_into_pieces_that_hold_all_of_it() {
        for text in ["ü ".repeat(9000), "ü".repeat(9000), "a line of a text\n".repeat(900)] {
            let all = pieces(&text);
            assert!(all.len() > 3 && all.iter().all(|p| p.len() <= 2 * PIECE + 8), "{all:?}");
            for pair in all.windows(2) {
                let between = &text[pair[0].end..pair[1].start];
                assert!(["", " ", "\n"].contains(&between), "{between:?} is not shown");
            }
            assert_eq!((all[0].start, all.last().unwrap().end), (0, text.len()));
        }
    }
}
