use std::ops::Range;

use gpui::{AnyElement, App, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, div};
use gpui_component::Icon;
use gpui_kit_assets::IconName;

use super::answer::{AROUND, ELSE_OUTSIDE, FROM_LOG, LOOKED_AT, TRIES, TRY_OUTSIDE, next};
use super::question::{self, full_day, split};
use super::written::{MORE, PROMPT};
use super::{CHECK_AGAIN, Help};
use crate::data::asks::{About, Ask, By, Part};
use crate::data::cause::Sure;
use crate::screens::processes::Icons;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::answer::{bullet, headline_of, part, step};
use crate::ui::widgets::app_icon::{self, known_icon};
use crate::ui::widgets::button::button;
use crate::ui::widgets::callout::tile;
use crate::ui::widgets::mark::{Tone, ToneColour as _, badge};
use crate::ui::widgets::panel::frame;
use crate::ui::widgets::permission::note;
use crate::ui::widgets::state::command;
use crate::ui::widgets::text::{body_said, footnote_said, mono};

impl Help {
    /// An answer of which only the text is left. Nothing in it does anything but copy.
    pub(super) fn earlier(&self, i: usize, cx: &Context<Self>) -> Div {
        let Some(ask) = self.assistant.read(cx).talk.text(i) else {
            return div();
        };
        let title = ask.title.as_deref().unwrap_or("It was not answered");
        let again = button(("help-ask-again", i), "Ask again", cx)
            .debug_selector(|| "help-ask-again".into())
            .icon(Icon::new(IconName::RefreshCw))
            .on_click(cx.listener(move |this, _, _, cx| this.ask_again(i, cx)));
        let again = next("Is it still so?", "sysman looks again and answers below.", again, cx);
        let parts = ask.parts.iter().enumerate();
        let answer = frame(cx)
            .child(head(ask, title, cx))
            .children(parts.map(|(n, part)| of_part(part, cx).id(("help-part", n))));
        div().flex().flex_col().gap(rem_px(12.)).child(answer).child(again)
    }

    fn ask_again(&mut self, i: usize, cx: &mut Context<Self>) {
        let asked = &self.assistant.read(cx).talk.asked;
        let Some(question) = asked.get(i).map(|a| a.question.clone()) else {
            return;
        };
        let said = asked[..=i].iter().rev().find(|a| a.said != CHECK_AGAIN);
        let said = said.unwrap_or(&asked[i]).said.clone();
        self.ask(said, question, None, cx);
    }

    pub(super) fn said_then(&self, i: usize, line: usize, piece: &Range<usize>, cx: &App) -> AnyElement {
        let ask = self.assistant.read(cx).talk.text(i);
        let Some(line) = ask.and_then(|ask| ask.talk.get(line)) else {
            return div().into_any_element();
        };
        let text = line.text.get(piece.clone()).unwrap_or_default().trim_matches('\n');
        match line.by {
            By::Sysman => recorded(text, cx).into_any_element(),
            By::User => body_said(text.to_owned(), cx)
                .font_weight(theme(cx).weight_semibold)
                .into_any_element(),
            By::Assistant | By::Other => body_said(text.to_owned(), cx).into_any_element(),
        }
    }

    pub(super) fn then(&self, cx: &App) -> AnyElement {
        let asked = self.assistant.read(cx).talk.asked.first();
        let day = asked.map_or_else(String::new, |a| full_day(a.at_us));
        let text = "Answers describe the computer as it was then.";
        div()
            .flex()
            .flex_col()
            .gap(rem_px(2.))
            .child(body_said(day, cx).font_weight(theme(cx).weight_semibold))
            .child(footnote_said(text, cx))
            .into_any_element()
    }

    pub(super) fn cut(&self, cx: &App) -> AnyElement {
        let text = "This conversation is longer than sysman keeps. What came after this is not kept, nor is what you add \
                    to it.";
        note(IconName::Info, None, text, cx).into_any_element()
    }
}

/// Who says `by` in a kept conversation.
pub(super) fn who(ask: &Ask, by: By) -> SharedString {
    match by {
        By::User => "You".into(),
        By::Sysman => "sysman".into(),
        By::Assistant | By::Other => ask.assistant.clone().unwrap_or_else(|| "Assistant".into()).into(),
    }
}

fn head(ask: &Ask, title: &str, cx: &App) -> Div {
    let t = theme(cx);
    let all = [Sure::Likely, Sure::Possible, Sure::Weak].into_iter();
    let mut sure = all.filter_map(|sure| Some((title.strip_suffix(&format!(" {}.", sure.words()))?, sure)));
    let (title, sure) = sure
        .next_back()
        .map_or((title, None), |(title, sure)| (title, Some(sure)));
    let (icon, card) = match &ask.about {
        Some(About::Changes) => (IconName::Calendar, None),
        Some(About::Thing { thing, .. }) => (question::icon(thing), question::who(thing)),
        _ => (IconName::Search, None),
    };
    let card = card.and_then(|who| known_icon(who, &Icons::index(cx), app_icon::TITLE));
    let front = card.unwrap_or_else(|| tile(icon, Tone::Quiet.colour(t)).into_any_element());
    headline_of(front, title.to_owned(), cx)
        .children(sure.map(|sure| badge(sure.words(), t.text_secondary, cx).flex_shrink_0()))
}

/// A text and the command that belongs to it, where it is followed by one.
fn with_commands(lines: &[String]) -> Vec<(String, Option<String>)> {
    let mut all: Vec<(String, Option<String>)> = vec![];
    for line in lines.iter().flat_map(|line| line.split('\n')) {
        let last = all.last_mut();
        if let Some(begins) = line.strip_prefix(PROMPT) {
            match last {
                Some((_, command @ None)) => *command = Some(begins.to_owned()),
                _ => all.push((String::new(), Some(begins.to_owned()))),
            }
        } else if let (Some(rest), Some((_, Some(command)))) = (line.strip_prefix(MORE), last) {
            command.push('\n');
            command.push_str(rest);
        } else {
            all.push((line.to_owned(), None));
        }
    }
    all
}

fn to_copy(text: &str, cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(4.))
        .py(rem_px(6.))
        .children(command(text.to_owned(), cx))
}

fn of_part(kept: &Part, cx: &App) -> Div {
    let lines = kept.lines.iter().enumerate();
    let part = match &*kept.title {
        "" => div().flex().flex_col().gap(rem_px(8.)),
        title => part(title, cx),
    };
    match &*kept.title {
        TRIES | TRY_OUTSIDE | ELSE_OUTSIDE => {
            let rows = with_commands(&kept.lines).into_iter().enumerate();
            part.gap(gpui::px(2.)).children(rows.map(|(n, (says, command))| {
                let (title, detail) = split(&says);
                let row = step(n == 0, title.to_owned(), detail.to_owned(), cx);
                let command = command.map(|text| to_copy(&text, cx));
                div().id(("help-try", n)).child(row).children(command)
            }))
        }
        FROM_LOG | AROUND => part.gap(rem_px(4.)).children(lines.map(|(n, line)| {
            let line = mono(line.clone(), cx).text_size(theme(cx).caption);
            div().id(("help-log", n)).child(line)
        })),
        "" | LOOKED_AT => {
            part.children(lines.map(|(n, line)| div().id(("help-line", n)).child(body_said(line.clone(), cx))))
        }
        _ => part.children(lines.map(|(n, line)| bullet(line.clone(), cx).id(("bullet", n)))),
    }
}

/// What sysman wrote down of what was asked for and how it went.
fn recorded(text: &str, cx: &App) -> Div {
    let rows = with_commands(&[text.to_owned()]).into_iter().enumerate();
    div().flex().flex_col().children(rows.map(|(n, (says, command))| {
        div()
            .id(("help-recorded", n))
            .children((!says.is_empty()).then(|| footnote_said(says, cx)))
            .children(command.map(|text| to_copy(&text, cx)))
    }))
}
