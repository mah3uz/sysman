use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, FollowMode, InteractiveElement, IntoElement, ListAlignment,
    ListOffset, ListState, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, Task, Window, div,
    prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::Asked;
use super::assistant::Talking;
use super::flow::{EVERY, Flow};
use super::{COLUMN, Help, Question, SAID, earlier, question};
use crate::data::asks::By;
use crate::data::assist::{Body, CardState, Item};
use crate::data::logs::now_us;
use crate::ui::assistants::mark;
use crate::ui::shell::resting;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::named;
use crate::ui::widgets::hairline;
use crate::ui::widgets::prose::{self, Block, Kind, blocks, grown};
use crate::ui::widgets::text::{body_said, caption_said};

/// Of the mark beside a name.
pub(super) const MARK: f32 = 18.;
/// Before somebody else speaks.
pub(super) const TURN: f32 = 26.;
const OVERDRAW: f32 = 1200.;

/// A text of the page: what was kept of a question, or an item of the talk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Text {
    Said(usize, usize),
    Words(u64),
}

/// The blocks of each text, found again only when it changed.
#[derive(Default)]
struct Cuts(HashMap<Text, (usize, Rc<[Block]>)>);

impl Cuts {
    fn of(&mut self, key: Text, text: &str) -> Rc<[Block]> {
        let known = self.0.entry(key).or_default();
        if known.0 != text.len() {
            let blocks = if known.0 < text.len() {
                grown(&known.1, text)
            } else {
                blocks(text)
            };
            *known = (text.len(), blocks.into());
        }
        known.1.clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Row {
    Start,
    /// Of when what follows is.
    Then,
    Asked(usize),
    /// A piece of what was said after a question, of which only the text is left.
    Said(usize, usize, usize),
    Cut,
    Continue,
    Offer,
    LeftOut,
    Item(u64),
    /// A piece of what the assistant wrote.
    Words(u64, usize),
    /// One quiet line: a step, or a question that was answered.
    Step(u64),
    /// The same of what was kept.
    Did(usize, usize),
    /// Below an answer, of which this is the last text.
    Copy(Text),
    Working,
    Ending,
}

struct Placed {
    row: Row,
    /// Who says it and since when, where that changes.
    who: Option<(SharedString, u64)>,
}

impl Row {
    fn line(item: &Item) -> Self {
        match item.body {
            Body::Sent { .. } | Body::Found(_) => Self::Step(item.key),
            _ => Self::Item(item.key),
        }
    }
}

impl Placed {
    fn is_line(&self) -> bool {
        matches!(self.row, Row::Step(_) | Row::Did(..))
    }
}

pub(super) struct Page {
    pub list: ListState,
    rows: Vec<Placed>,
    cuts: Cuts,
    talks: bool,
    flow: Flow,
    _flows: Option<Task<()>>,
}

impl Page {
    pub fn new() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            rows: vec![],
            cuts: Cuts::default(),
            talks: false,
            flow: Flow::default(),
            _flows: None,
        }
    }

    pub fn place(&self, row: &Row) -> Option<usize> {
        self.rows.iter().position(|r| r.row == *row)
    }

    /// Of `text` the part `n`, as it was cut before.
    pub fn block(&self, of: Text, n: usize, text: &str) -> Option<(Kind, String)> {
        let block = self.cuts.0.get(&of)?.1.get(n)?;
        Some((block.kind, text.get(block.range.clone())?.to_owned()))
    }

    /// Whether more of this part can still be written.
    pub fn grows(&self, key: u64, n: usize) -> bool {
        let cut = self.cuts.0.get(&Text::Words(key));
        self.flow.grows(key) && cut.is_some_and(|cut| n + 1 == cut.1.len())
    }

    /// There is something newer than what is in sight, and the page does not go there by itself.
    pub fn is_behind(&self) -> bool {
        let more = self.list.max_offset_for_scrollbar().y > px(0.) && self.list.is_scrolled_to_end() != Some(true);
        self.talks && !self.list.is_following_tail() && more
    }

    pub fn to_newest(&self) {
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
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

pub(super) fn column(cx: &App) -> Div {
    div()
        .w_full()
        .max_w(rem_px(COLUMN))
        .mx_auto()
        .px(theme(cx).page_padding)
}

impl Help {
    /// Lets what is written at the moment flow in, and draws again only while some of it waits.
    fn flow(&mut self, cx: &mut Context<Self>) {
        let at_once = cx.reduce_motion() || resting(cx);
        let now = cx.background_executor().now();
        let Some(talking) = &self.assistant.read(cx).talking else {
            return;
        };
        let last = talking.assist.items().rev().find_map(|item| match &item.body {
            Body::Words(words) => Some((item.key, words.text.len())),
            _ => None,
        });
        let flow = &mut self.page.flow;
        flow.step(talking.of, last, talking.working(), at_once, now);
        if !flow.waits() || self.page._flows.is_some() {
            return;
        }
        self.page._flows = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(EVERY).await;
                let waits = this.update(cx, |this, cx| {
                    let waits = this.page.flow.waits() && !resting(cx);
                    if !waits {
                        this.page._flows = None;
                    }
                    cx.notify();
                    waits
                });
                if !waits.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    /// Brings the rows of the page in line with what there is to show.
    pub(super) fn arrange(&mut self, cx: &mut Context<Self>) {
        self.flow(cx);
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
            let mut answer = None;
            for (n, line) in lines.enumerate() {
                let by_assistant = matches!(line.by, By::Assistant | By::Other);
                let who =
                    (by_assistant && last != Some(By::Assistant)).then(|| (earlier::who(ask, line.by), line.at_us));
                if line.by == By::User || by_assistant {
                    last = Some(if by_assistant { By::Assistant } else { By::User });
                }
                if earlier::is_did(line) {
                    row(Row::Did(i, n), who);
                    continue;
                }
                let of = Text::Said(i, n);
                if !by_assistant {
                    if let Some(text) = answer.take() {
                        row(Row::Copy(text), None);
                    }
                    row(Row::Said(i, n, 0), None);
                    continue;
                }
                let mut who = who;
                for piece in 0..self.page.cuts.of(of, &line.text).len() {
                    row(Row::Said(i, n, piece), who.take());
                    answer = Some(of);
                }
            }
            if let Some(text) = answer {
                row(Row::Copy(text), None);
            }
            if cut == Some(i + 1) {
                row(Row::Cut, None);
            }
        }
        if let Some(talking) = talking {
            if talking.assist.left_out() {
                row(Row::LeftOut, None);
            }
            let name: SharedString = talking.assist.name.clone().into();
            let (mut spoke, mut waits, mut answer) = (false, false, None);
            for item in talking.assist.items() {
                let is_question = talking.asks(item);
                let neither = matches!(item.body, Body::Sent { .. } | Body::Found(_) | Body::Notice(_));
                let mut who = (!spoke && !neither).then(|| (name.clone(), talking.at_us(item.key)));
                match &item.body {
                    // one after the other, so that a new one never takes the place of the one that is read
                    Body::Card(card) if card.state == CardState::Open && std::mem::replace(&mut waits, true) => {
                        continue;
                    }
                    Body::Words(words) => {
                        let of = Text::Words(item.key);
                        let text = self.page.flow.of(item.key, &words.text);
                        let all = self.page.cuts.of(of, text).len();
                        for n in 0..all {
                            row(Row::Words(item.key, n), who.take());
                        }
                        if all == 0 {
                            continue;
                        }
                        answer = Some(of);
                    }
                    Body::Step(_) => row(Row::Step(item.key), who),
                    Body::Card(card) if card.state != CardState::Open => row(Row::Step(item.key), who),
                    _ => {
                        if is_question {
                            if let Some(text) = answer.take() {
                                row(Row::Copy(text), None);
                            }
                        }
                        row(
                            if is_question {
                                Row::Item(item.key)
                            } else {
                                Row::line(item)
                            },
                            who,
                        );
                    }
                }
                spoke = !is_question && (spoke || !neither);
            }
            if !talking.working() {
                if let Some(text) = answer {
                    row(Row::Copy(text), None);
                }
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

    fn above(&self, text: Text, n: usize) -> f32 {
        match self.page.cuts.0.get(&text).and_then(|all| all.1.get(n)) {
            Some(block) if block.kind == Kind::Heading => prose::ABOVE_HEADING,
            Some(block) if block.goes_on => 0.,
            _ => prose::GAP,
        }
    }

    /// Whether the quiet line is joined with the one before and with the one after it.
    fn joined(&self, i: usize) -> (bool, bool) {
        let goes_on = |i: usize| {
            let row = self.page.rows.get(i);
            row.is_some_and(|row| row.is_line() && row.who.is_none())
        };
        let before = i.checked_sub(1).is_some_and(|i| self.page.rows[i].is_line());
        (before && goes_on(i), goes_on(i + 1))
    }

    /// The texts of the answer that ends before the row `i`, as they were written.
    fn answer_before(&self, i: usize, cx: &App) -> String {
        let assistant = self.assistant.read(cx);
        let mut all: Vec<&str> = vec![];
        for placed in self.page.rows[..i].iter().rev() {
            let text = match placed.row {
                Row::Words(key, 0) => assistant.talking.as_ref().and_then(|t| match &t.item(key)?.body {
                    Body::Words(words) => Some(&*words.text),
                    _ => None,
                }),
                Row::Said(i, n, 0) => assistant.talk.text(i).and_then(|ask| Some(&*ask.talk.get(n)?.text)),
                _ => None,
            };
            all.extend(text);
            if placed.who.is_some() {
                break;
            }
        }
        all.reverse();
        all.iter().map(|text| text.trim()).collect::<Vec<_>>().join("\n\n")
    }

    fn copy_answer(&self, i: usize, cx: &Context<Self>) -> Div {
        let copy = named(Button::new("help-copy-answer"), "Copy the answer")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Copy).text_color(theme(cx).text_secondary))
            .debug_selector(|| "help-copy-answer".into())
            .on_click(cx.listener(move |this, _, _, cx| {
                let text = this.answer_before(i, cx);
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }));
        // the icon itself stands below the edge of the text
        div().flex().ml(rem_px(-4.)).child(copy)
    }

    pub(super) fn row(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(placed) = self.page.rows.get(i) else {
            return div().into_any_element();
        };
        let (row, who, is_line) = (placed.row.clone(), placed.who.clone(), placed.is_line());
        let before = i.checked_sub(1).map(|i| &self.page.rows[i]);
        let joined = self.joined(i);
        let gap = match &row {
            Row::Start | Row::Asked(_) => 0.,
            _ if who.is_some() => TURN,
            Row::Words(key, n) if *n > 0 => self.above(Text::Words(*key), *n),
            Row::Said(i, line, n) if *n > 0 => self.above(Text::Said(*i, *line), *n),
            Row::Copy(_) => 6.,
            _ if is_line && joined.0 => 0.,
            _ if self.is_question(&row, cx) => TURN,
            _ if before.is_some_and(|b| self.is_question(&b.row, cx)) => 12.,
            _ => 14.,
        };
        let last = i + 1 == self.page.rows.len();
        let inner = match &row {
            Row::Start => return div().child(self.start(window, cx)).into_any_element(),
            Row::Asked(i) => return self.entry(*i, window, cx),
            Row::Then => self.then(cx),
            Row::Said(i, line, n) => self.said_then(*i, *line, *n, cx),
            Row::Did(i, line) => self.did_then(*i, *line, cx),
            Row::Cut => self.cut(cx),
            Row::Continue => self.continue_with(cx),
            Row::Offer => self.offered(window, cx),
            Row::LeftOut => caption_said("What came first was left out to save memory.", cx).into_any_element(),
            Row::Words(key, n) => self.words(*key, *n, cx),
            Row::Item(key) | Row::Step(key) => self.item(*key, window, cx),
            Row::Copy(_) => self.copy_answer(i, cx).into_any_element(),
            Row::Working => self.working(cx),
            Row::Ending => self.ended(cx),
        };
        let inner = match is_line {
            true => line_card(joined, cx).child(inner).into_any_element(),
            false => inner,
        };
        let who = who.map(|(name, at_us)| {
            let mark = mark(&name, MARK, cx);
            speaker(mark, name, at_us, cx)
        });
        let said = column(cx)
            .pt(rem_px(gap))
            .when(last, |d| d.pb(rem_px(20.)))
            .children(who)
            .child(inner);
        div().id(("help-row", i)).child(said).into_any_element()
    }

    fn is_question(&self, row: &Row, cx: &App) -> bool {
        let assistant = self.assistant.read(cx);
        match *row {
            Row::Item(key) => {
                let talking = assistant.talking.as_ref();
                talking.is_some_and(|t| t.item(key).is_some_and(|item| t.asks(item)))
            }
            Row::Said(i, n, _) => {
                let line = assistant.talk.text(i).and_then(|ask| ask.talk.get(n));
                line.is_some_and(|line| line.by == By::User)
            }
            _ => false,
        }
    }
}

/// What quiet lines stand in; those that follow each other share one.
fn line_card((above, below): (bool, bool), cx: &App) -> Div {
    let t = theme(cx);
    let mut card = hairline(div(), t.hairline_width)
        .border_color(t.hairline)
        .bg(t.card)
        .when(!above, |d| d.rounded_t(t.sub_radius))
        .when(!below, |d| d.rounded_b(t.sub_radius));
    if above {
        card.style().border_widths.top = Some(px(0.).into());
    }
    card
}

/// Above what somebody says.
pub(super) fn speaker(mark: impl IntoElement, name: SharedString, at_us: u64, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(8.))
        .pb(rem_px(8.))
        .child(mark)
        .child(body_said(name, cx).font_weight(t.weight_semibold))
        .child(
            caption_said(question::when(at_us, now_us()), cx)
                .text_color(t.text_tertiary)
                .font_features(t.numbers.clone()),
        )
}

/// What the user says, apart from what answers it.
pub(super) fn bubble(text: String, at_us: u64, files: Option<Div>, cx: &App) -> Div {
    let t = theme(cx);
    let text = (!text.is_empty()).then(|| {
        div()
            .id("help-said")
            .max_w_full()
            .max_h(rem_px(SAID))
            .overflow_y_scroll()
            .px(rem_px(14.))
            .py(rem_px(9.))
            .rounded(t.panel_radius)
            .bg(t.blue.opacity(0.16))
            .child(prose::words("help-own", text))
    });
    let when = question::when(at_us, now_us());
    let time = div()
        .id("help-when")
        .role(Role::Label)
        .aria_label(format!("You, {when}"))
        .text_size(t.caption)
        .text_color(t.text_tertiary)
        .font_features(t.numbers.clone())
        .child(when);
    div().flex().justify_end().child(
        div()
            .flex()
            .flex_col()
            .items_end()
            .gap(rem_px(4.))
            .max_w(gpui::relative(0.82))
            .min_w_0()
            .children(text)
            .children(files)
            .child(time),
    )
}
