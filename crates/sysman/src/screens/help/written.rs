use super::answer::{
    AROUND, ELSE_OUTSIDE, FROM_LOG, LOOKED_AT, SEES, TRIES, UNREAD, WHY, looked, seen_before, since, tips,
};
use super::changed::{self, SHOWN};
use super::question::{self, dated};
use super::{Asked, Question, Reply, Tried, cards, talk};
use crate::data::asks::{About, Ask, By, Part, hide_settings};
use crate::data::assist::{Attached, Body, Card, CardState, End, Ending, Item, Outcome, StepItem, What, answered};
use crate::data::cause::{Answer, Cause, SinceYesterday, Source, Start, Told, Try, asked_line, only_changes, told};
use crate::data::changes::Change;
use crate::screens::services::came_of;
use crate::ui::widgets::inspector::Outcome as Went;

/// A line that begins with these is a command, and with the second one the rest of it.
pub const PROMPT: &str = "$ ";
pub const MORE: &str = "> ";
pub const TRIED: &str = "What you tried";
pub const BEFORE: &str = "Seen before";
const REST: &str = "\n(the rest was the output of a command)";

/// The question and its answer in the words of the page, with what was said after it before.
pub fn ask(asked: &Asked, before: Ask) -> Ask {
    let (title, parts) = match asked.reply.as_deref().filter(|_| asked.done) {
        Some(Reply::Cause(answer)) => (Some(headline(answer)), of_answer(asked, answer)),
        Some(Reply::Changes(changes)) => (Some(changed::title(changes)), of_changes(changes)),
        Some(Reply::Kept) | None => (None, vec![]),
    };
    Ask {
        said: match &asked.question {
            Question::Cause(start) => said(&asked.said, start),
            Question::Changes => asked.said.to_string(),
        },
        at_us: asked.at_us,
        about: about(&asked.question),
        title,
        parts,
        talk: before.talk,
        assistant: before.assistant,
    }
}

/// Of what a command printed only the first line, and of a line of the log no value that a settings file would hide.
pub fn said(text: &str, start: &Start) -> String {
    match start {
        Start::Output(_) => match text.trim().split_once('\n') {
            Some((first, _)) => hide_settings(first) + REST,
            None => hide_settings(text),
        },
        start => match asked_line(start).filter(|line| !line.text.is_empty()) {
            Some(line) => text.replace(&line.text, &hide_settings(&line.text)),
            None => text.to_owned(),
        },
    }
}

fn about(question: &Question) -> Option<About> {
    match question {
        Question::Changes => Some(About::Changes),
        Question::Cause(Start::Words(_) | Start::Output(_)) => Some(About::Words),
        Question::Cause(Start::Moment(us)) => Some(About::Moment(*us)),
        Question::Cause(Start::Thing { thing, at_us }) => Some(About::Thing {
            thing: thing.clone(),
            at_us: *at_us,
        }),
        Question::Cause(Start::Line(_)) => None,
    }
}

pub fn question(ask: &Ask) -> Question {
    match &ask.about {
        Some(About::Changes) => Question::Changes,
        Some(About::Moment(us)) => Question::Cause(Start::Moment(*us)),
        Some(About::Thing { thing, at_us }) => Question::Cause(Start::Thing {
            thing: thing.clone(),
            at_us: *at_us,
        }),
        Some(About::Words) | None if only_changes(&ask.said) => Question::Changes,
        Some(About::Words) | None => {
            let said = ask.said.strip_suffix(REST).unwrap_or(&ask.said);
            Question::Cause(Start::Words(said.to_owned()))
        }
    }
}

pub fn sentence(cause: &Cause) -> String {
    format!("{} {}.", cause.sentence, cause.sure.words())
}

pub fn headline(answer: &Answer) -> String {
    let cause = answer.causes.first();
    cause.map_or_else(|| question::said(answer).title, sentence)
}

fn part(title: impl Into<String>, lines: Vec<String>) -> Option<Part> {
    let title = title.into();
    (!lines.is_empty()).then_some(Part { title, lines })
}

fn of_answer(asked: &Asked, answer: &Answer) -> Vec<Part> {
    let mut all = vec![];
    all.extend(seen_before(asked).map(|said| part(BEFORE, vec![said.to_owned()])));
    let since = asked.before.iter().flat_map(|before| since(before, answer));
    all.extend(since.map(|s| part(s.title, vec![s.detail])));
    for (n, cause) in answer.causes.iter().enumerate() {
        let log = cause.evidence.iter().filter(|e| e.source == Source::Log);
        let is_logged = |line: &String| log.clone().any(|e| e.text.trim_end_matches('.') == line);
        let hide = |line| if is_logged(&line) { hide_settings(&line) } else { line };
        let why = question::why(cause).into_iter().map(hide).collect();
        if n == 0 {
            all.push(part(WHY, why));
        } else {
            all.push(part(sentence(cause), why));
        }
        let log = log.map(|e| {
            let at = e.at_us.map_or_else(String::new, dated);
            format!("{at} {}: {}", cause.label, hide_settings(&e.text))
        });
        all.push(part(FROM_LOG, log.collect()));
        all.push(part(TRIES, cause.tries.iter().flat_map(to_try).collect()));
        let tried = asked.tried.iter().filter(|t| t.thing == cause.thing);
        all.push(part(TRIED, tried.map(went).collect()));
    }
    all.push(part(SEES, answer.about.clone()));
    let beside = answer.beside.iter();
    let beside = beside.map(|l| format!("{} {}: {}", dated(l.at_us), l.by, hide_settings(&l.text)));
    all.push(part(AROUND, beside.collect()));
    if answer.causes.is_empty() {
        let detail = Some(question::said(answer).detail).filter(|detail| !detail.is_empty());
        all.insert(0, part("", detail.into_iter().collect()));
        all.push(part(LOOKED_AT, looked(answer).into_iter().collect()));
        all.push(part(UNREAD, question::unread(&answer.unread)));
        all.extend(tips(answer).map(|(title, tips)| part(title, tips)));
    } else {
        all.push(part(ELSE_OUTSIDE, answer.outside.clone()));
        let unread = answer.unread.iter().filter(|u| question::matters(answer, u));
        all.push(part(UNREAD, question::unread(&unread.cloned().collect::<Vec<_>>())));
    }
    all.into_iter().flatten().collect()
}

fn to_try(to_try: &Try) -> Vec<String> {
    match to_try {
        Try::Act { says, .. } | Try::Say(says) => vec![says.clone()],
        Try::Copy { says, command } => vec![says.clone(), prompted(&journal::redact::command(command))],
        Try::Look { .. } => vec![],
    }
}

fn went(tried: &Tried) -> String {
    match came_of(&tried.id, tried.verb, tried.result.as_ref()) {
        Went::Running(said) | Went::Done(said) => said,
        Went::Failed { title, error } => format!("{title}: {error}"),
        Went::NoAgent { title, .. } => title,
    }
}

fn of_changes(c: &SinceYesterday) -> Vec<Part> {
    let Told { first, rest, settings } = told(c.changes.changes.iter());
    let lines = |all: &[&Change]| {
        let line = |c: &&Change| format!("{} ({}{})", changed::says(c), changed::by(c), dated(c.when.to_us));
        let more = all.len().saturating_sub(SHOWN);
        let mut lines: Vec<String> = all.iter().take(SHOWN).map(line).collect();
        lines.extend((more > 0).then(|| format!("And {more} more, in Logs.")));
        lines
    };
    let settings = changed::settings_said(settings);
    let all = [
        part(changed::FIRST, lines(&first)),
        part(changed::rest_title(first.is_empty()), lines(&rest)),
        part("", settings.into_iter().collect()),
        part(UNREAD, changed::unread(c)),
    ];
    all.into_iter().flatten().collect()
}

pub fn prompted(command: &str) -> String {
    let lines = command.lines().enumerate();
    let lines = lines.map(|(n, line)| format!("{}{line}", if n == 0 { PROMPT } else { MORE }));
    lines.collect::<Vec<_>>().join("\n")
}

/// Never what a command printed or what is in a file. With `is_over`, what still waits or runs was ended.
pub fn line(item: &Item, own: &str, name: &str, is_over: bool) -> Option<(By, String)> {
    let first = item.key == 0;
    Some(match &item.body {
        Body::Sent {
            by_user: true,
            attached,
            ..
        } => {
            let sent = first.then(|| talk::first_sent(name));
            let own = Some(own.trim().to_owned()).filter(|own| !own.is_empty());
            let all: Vec<String> = sent.into_iter().chain(own).chain(files(attached)).collect();
            (By::User, Some(all.join("\n")).filter(|text| !text.is_empty())?)
        }
        Body::Sent { .. } => return None,
        Body::Words(words) => (By::Assistant, words.text.trim().to_owned()),
        Body::Step(step) => (By::Assistant, of_step(step)),
        Body::Card(card) => (By::Sysman, of_card(card, name, is_over)),
        Body::Found(answer) => (By::Sysman, looked_again(answer)),
        Body::Notice(notice) => (By::Sysman, format!("{}. {}", notice.title, notice.text)),
    })
}

fn files(attached: &[Attached]) -> Option<String> {
    let names: Vec<&str> = attached.iter().map(|file| file.name.as_str()).collect();
    (!names.is_empty()).then(|| format!("With it: {}", names.join(", ")))
}

pub fn looked_again(answer: &Answer) -> String {
    format!("sysman looked again. {}", headline(answer))
}

pub fn ending(ending: &Ending) -> String {
    let notice = ending.notice.as_ref();
    notice.map_or_else(|| talk::YOU_ENDED.to_owned(), |n| format!("{}. {}", n.title, n.text))
}

fn of_step(step: &StepItem) -> String {
    let failed = step.state == crate::data::agent::State::Failed;
    let text = if failed {
        format!("{} (failed)", step.text)
    } else {
        step.text.clone()
    };
    let text = hide_settings(&text);
    let changes = step.changes.iter().map(|change| change.file.clone());
    let command = step.command.as_deref().map(|command| prompted(&hide_settings(command)));
    let all = std::iter::once(text).chain(changes).chain(command);
    all.collect::<Vec<_>>().join("\n")
}

fn of_card(card: &Card, name: &str, is_over: bool) -> String {
    let what = match &*card.what {
        What::Command { text, .. } => prompted(&hide_settings(text)),
        What::Files(all) => all.iter().map(|file| file.file.as_str()).collect::<Vec<_>>().join("\n"),
        What::Told {
            title, files, changes, ..
        } => {
            let changes = changes.iter().map(|change| change.file.clone());
            let all = std::iter::once(hide_settings(title))
                .chain(files.clone())
                .chain(changes);
            all.collect::<Vec<_>>().join("\n")
        }
    };
    let state = match &card.state {
        CardState::Open if is_over => CardState::Closed,
        CardState::Taking | CardState::Running(_) if is_over => CardState::Done(Outcome {
            end: End::Stopped,
            output: String::new(),
            cut: false,
            gone: true,
            blind: false,
        }),
        state => state.clone(),
    };
    let mut card = card.clone();
    card.state = state;
    let ended = answered(&card);
    let all = [cards::title(&card, name).1, what].into_iter().chain(ended);
    all.collect::<Vec<_>>().join("\n")
}
