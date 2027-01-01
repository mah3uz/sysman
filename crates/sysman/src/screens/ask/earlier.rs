use gpui::{AnyElement, App, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, div};
use gpui_component::Icon;
use gpui_kit_assets::IconName;

use super::answer::{AROUND, ELSE_OUTSIDE, FROM_LOG, LOOKED_AT, TRIES, TRY_OUTSIDE, next};
use super::cards;
use super::page::{Text, bubble};
use super::question::{self, full_day, split};
use super::talk::{SENT_FIRST, drawn};
use super::written::{MORE, PROMPT};
use super::{AskScreen, CHECK_AGAIN, Open};
use crate::data::asks::{About, Ask, By, Line, Part};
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
use crate::ui::widgets::state::to_copy;
use crate::ui::widgets::text::{body_to_select, footnote_to_select, reading_to_select, to_select};

impl AskScreen {
    /// An answer of which only the text is left. Nothing in it does anything but copy.
    pub(super) fn earlier(&self, i: usize, cx: &Context<Self>) -> Div {
        let Some(ask) = self.assistant.read(cx).talk.text(i) else {
            return div();
        };
        let title = ask.title.as_deref().unwrap_or("It was not answered");
        let again = button(("ask-again", i), "Ask again", cx)
            .debug_selector(|| "ask-again".into())
            .icon(Icon::new(IconName::RefreshCw))
            .on_click(cx.listener(move |this, _, _, cx| this.ask_again(i, cx)));
        let again = next("Is it still so?", "sysman looks again and answers below.", again, cx);
        let parts = ask.parts.iter().enumerate();
        let answer = frame(cx)
            .child(head(ask, title, cx))
            .children(parts.map(|(n, part)| of_part(part, cx).id(("ask-part", n))));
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

    pub(super) fn said_then(&self, i: usize, line: usize, n: usize, cx: &App) -> AnyElement {
        let ask = self.assistant.read(cx).talk.text(i);
        let Some(said) = ask.and_then(|ask| ask.talk.get(line)) else {
            return div().into_any_element();
        };
        match said.by {
            By::User => bubble(said.text.trim().to_owned(), said.at_us, None, cx).into_any_element(),
            _ => drawn(self.page.block(Text::Said(i, line), n, &said.text)),
        }
    }

    /// A step, an answered question or a note of a kept conversation: its first words, and all of it on a click.
    pub(super) fn did_then(&self, i: usize, line: usize, cx: &Context<Self>) -> AnyElement {
        let ask = self.assistant.read(cx).talk.text(i);
        let Some(said) = ask.and_then(|ask| ask.talk.get(line)) else {
            return div().into_any_element();
        };
        let (first, rest) = said.text.split_once('\n').unwrap_or((&said.text, ""));
        // how a question to the user ended says more than that there was one
        let ended = rest
            .lines()
            .next_back()
            .filter(|l| said.by == By::Sysman && !is_command(l));
        let (label, rest) = match ended {
            Some(ended) => (ended, rest.strip_suffix(ended).unwrap_or(rest).trim_end()),
            None => (first, rest),
        };
        let icon = match said.by {
            By::User => IconName::Share,
            By::Sysman if rest.is_empty() => IconName::Info,
            _ if said.text.contains("(failed)") => IconName::X,
            _ => IconName::Check,
        };
        let open = Open::Kept(i, line);
        let text = body_to_select(label.to_owned(), cx).min_w_0();
        let text = if rest.is_empty() { text } else { text.truncate() };
        let line = self.quiet(open, Some(icon), text, label.to_owned(), !rest.is_empty(), cx);
        let parts = || {
            let bare = |l: &str| l.strip_prefix(PROMPT).or(l.strip_prefix(MORE)).unwrap_or(l).to_owned();
            let (commands, others): (Vec<&str>, Vec<&str>) = rest.lines().partition(|l| is_command(l));
            let text = |title: &'static str, all: Vec<&str>| {
                let all: Vec<String> = all.into_iter().map(bare).collect();
                (!all.is_empty()).then(|| cards::Part::text(title, &all.join("\n")))
            };
            let what = if said.by == By::User {
                "What was sent"
            } else {
                "What it was about"
            };
            [text(what, others), text("The command", commands)]
                .into_iter()
                .flatten()
                .collect()
        };
        self.opened(line, open, parts, cx)
    }

    pub(super) fn then(&self, cx: &App) -> AnyElement {
        let asked = self.assistant.read(cx).talk.asked.first();
        let day = asked.map_or_else(String::new, |a| full_day(a.at_us));
        let text = "Answers describe the computer as it was then.";
        div()
            .flex()
            .flex_col()
            .gap(rem_px(2.))
            .child(body_to_select(day, cx).font_weight(theme(cx).weight_semibold))
            .child(footnote_to_select(text, cx))
            .into_any_element()
    }

    pub(super) fn cut(&self, cx: &App) -> AnyElement {
        let text = "This conversation is longer than sysman keeps. What came after this is not kept, nor is what you add \
                    to it.";
        note(IconName::Info, None, text, cx).into_any_element()
    }
}

fn is_command(line: &str) -> bool {
    line.starts_with(PROMPT) || line.starts_with(MORE)
}

/// Whether a kept line is no text to be read, but what was done. Older ones don't say that it was a step.
pub(super) fn is_did(line: &Line) -> bool {
    match line.by {
        By::Sysman => true,
        By::User => line.text.starts_with(SENT_FIRST),
        By::Assistant | By::Other => line.step || line.text.lines().nth(1).is_some_and(|l| l.starts_with(PROMPT)),
    }
}

/// Who says `by` in a kept conversation.
pub(super) fn who(ask: Option<&Ask>, by: By) -> SharedString {
    match by {
        By::User => "You".into(),
        By::Sysman => "sysman".into(),
        By::Assistant | By::Other => ask
            .and_then(|ask| ask.assistant.clone())
            .unwrap_or_else(|| "Assistant".into())
            .into(),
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
                let command = command.map(|text| to_copy(text, cx).py(rem_px(6.)));
                div().id(("ask-try", n)).child(row).children(command)
            }))
        }
        FROM_LOG | AROUND => part.gap(rem_px(4.)).children(lines.map(|(n, line)| {
            let t = theme(cx);
            let line = div()
                .font_family(t.mono.clone())
                .text_size(t.caption)
                .child(to_select(line.clone()));
            div().id(("ask-log", n)).child(line)
        })),
        "" | LOOKED_AT => {
            part.children(lines.map(|(n, line)| div().id(("ask-line", n)).child(reading_to_select(line.clone(), cx))))
        }
        _ => part.children(lines.map(|(n, line)| bullet(line.clone(), cx).id(("bullet", n)))),
    }
}
