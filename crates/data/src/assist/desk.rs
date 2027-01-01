use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread;

use super::card::{Card, FileChange, What, card};
use super::text::{Masker, masked_end, short};
use super::words::{self, Notice};
use crate::agent::message::{masked, masked_settings};
use crate::agent::step::OUTPUT_BYTES;
use crate::agent::{Answers, Event, State, Step, Stop, Talk, Trouble};
use crate::cause;

const TEXT_AT_ONCE: usize = 64 * 1024;
const DETAIL_BYTES: usize = 64 * 1024;
const STEP_BYTES: usize = 128 * 1024;

/// Something that the assistant does by itself, as it tells it. Without passwords.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepItem {
    pub(super) id: String,
    /// One plain line.
    pub text: String,
    pub state: State,
    pub title: String,
    pub command: Option<String>,
    pub files: Vec<String>,
    pub changes: Vec<FileChange>,
    pub input: Option<String>,
    pub output: String,
}

impl StepItem {
    fn of(step: &Step) -> Self {
        let mut left = STEP_BYTES;
        let mut take = |text: &str, hide: fn(&str) -> String| {
            let text = short(text, left.min(DETAIL_BYTES));
            left -= text.len().min(left);
            hide(&text)
        };
        Self {
            id: step.id.clone(),
            text: take(&words::step(step), masked),
            state: step.state,
            title: take(&step.title, masked),
            command: step.command.as_deref().map(|text| take(text, masked)),
            files: step.files.iter().map(|file| take(file, masked)).collect(),
            input: step.input.as_deref().map(|text| take(text, masked_settings)),
            output: masked_end(&step.output, step.output.len() + 4 > OUTPUT_BYTES),
            changes: step
                .changes
                .iter()
                .map(|change| FileChange::from(change).answered(&mut left))
                .collect(),
        }
    }

    pub(super) fn bytes(&self) -> usize {
        let change = |c: &FileChange| c.file.len() + c.before.as_ref().map_or(0, String::len) + c.after.len();
        let maybe = [&self.command, &self.input].map(|text| text.as_ref().map_or(0, String::len));
        size_of::<Self>()
            + [&self.id, &self.text, &self.title, &self.output]
                .map(|text| text.len())
                .iter()
                .sum::<usize>()
            + maybe.iter().sum::<usize>()
            + self.files.iter().map(String::len).sum::<usize>()
            + self.changes.iter().map(change).sum::<usize>()
    }
}

pub(super) enum News {
    Started(Talk),
    Ready,
    /// What is masked for good is added, and `rest` stands after it until the next one.
    Text {
        paragraph: u64,
        sure: String,
        rest: String,
    },
    Step(StepItem),
    Card(Box<Card>),
    Closed(u64),
    /// The note and the rest of an answered card, without passwords.
    Masked(u64, Option<String>, Box<What>),
    TurnOver(Stop),
    TurnFailed(Notice),
    NotSent(u64),
    Looked(Box<cause::Answer>),
    /// False when something that it started may still run.
    Ended(Option<Notice>, bool),
}

type Open = Box<dyn FnOnce() -> Result<(Talk, Receiver<Event>), Trouble> + Send>;

pub(super) struct Begin {
    pub name: String,
    pub needs_network: bool,
    pub online: fn() -> bool,
    pub home: PathBuf,
    pub open: Open,
}

/// Answers what only reads by itself, and makes cards of the other questions.
pub(super) fn serve(begin: Begin, closed: Arc<AtomicBool>, news: &SyncSender<News>) {
    if begin.needs_network && !(begin.online)() {
        news.send(News::Ended(Some(words::no_network(&begin.name)), true)).ok();
        return;
    }
    let (talk, events) = match (begin.open)() {
        Ok(started) => started,
        Err(trouble) => {
            news.send(News::Ended(Some(words::notice(&trouble, &begin.name)), true))
                .ok();
            return;
        }
    };
    let answers = talk.answers();
    if news.send(News::Started(talk)).is_err() {
        return;
    }
    let (inbox, coming) = mpsc::channel();
    let tx = inbox.clone();
    thread::spawn(move || events.into_iter().all(|event| tx.send(In::Event(event)).is_ok()));
    let mut desk = Desk {
        name: begin.name,
        home: begin.home,
        answers,
        closed,
        inbox,
        judging: HashSet::new(),
        paragraph: 0,
        masker: Masker::default(),
    };
    let mut line = Line::default();
    while let Some(next) = line.next(&coming) {
        let last = matches!(next, In::Event(Event::Ended { .. }));
        if desk.take(next).is_some_and(|told| news.send(told).is_err()) || last {
            return;
        }
    }
}

#[allow(clippy::large_enum_variant)]
pub(super) enum In {
    Event(Event),
    /// Without a card the question is only about reading.
    Judged(u64, Option<Box<Card>>),
}

/// What came in and is not looked at yet.
#[derive(Default)]
pub(super) struct Line {
    first: VecDeque<In>,
    rest: VecDeque<In>,
}

impl Line {
    fn add(&mut self, new: In) {
        if let In::Event(Event::Closed(id)) = &new {
            // Nobody is to answer it any more.
            self.rest
                .retain(|old| !matches!(old, In::Event(Event::Ask(ask)) if ask.id == *id));
            return self.first.push_back(new);
        }
        let new = match (self.rest.back_mut(), new) {
            (Some(In::Event(Event::Text(paragraph, text))), In::Event(Event::Text(same, more)))
                if *paragraph == same && text.len() < TEXT_AT_ONCE =>
            {
                return text.push_str(&more);
            }
            // It is told whole each time. After its end, another one can come under its id.
            (Some(In::Event(Event::Step(step))), In::Event(Event::Step(newer)))
                if step.id == newer.id && (!finished(step) || finished(&newer)) =>
            {
                *step = newer;
                return;
            }
            (_, new) => new,
        };
        self.rest.push_back(new);
    }

    pub fn next(&mut self, coming: &Receiver<In>) -> Option<In> {
        if self.first.is_empty() && self.rest.is_empty() {
            self.add(coming.recv().ok()?);
        }
        while let Ok(new) = coming.try_recv() {
            self.add(new);
        }
        self.first.pop_front().or_else(|| self.rest.pop_front())
    }
}

fn finished(step: &Step) -> bool {
    matches!(step.state, State::Done | State::Failed)
}

struct Desk {
    name: String,
    home: PathBuf,
    answers: Answers,
    /// Nobody reads any more what is told.
    closed: Arc<AtomicBool>,
    inbox: Sender<In>,
    judging: HashSet<u64>,
    paragraph: u64,
    masker: Masker,
}

impl Desk {
    fn text(&mut self, paragraph: u64, text: &str) -> News {
        if paragraph != self.paragraph {
            self.paragraph = paragraph;
            self.masker = Masker::default();
        }
        News::Text {
            paragraph,
            sure: self.masker.push(text),
            rest: self.masker.rest(),
        }
    }

    fn take(&mut self, new: In) -> Option<News> {
        let event = match new {
            In::Event(event) => event,
            In::Judged(id, card) => {
                // It can be closed by now.
                if !self.judging.remove(&id) {
                    return None;
                }
                if card.is_none() {
                    self.answers.allow_once(id);
                }
                return card.map(News::Card);
            }
        };
        Some(match event {
            Event::Text(..) | Event::Step(_) | Event::Ask(_) if self.closed.load(Ordering::Relaxed) => return None,
            Event::Ready => News::Ready,
            Event::Text(paragraph, text) => self.text(paragraph, &text),
            Event::Step(step) => News::Step(StepItem::of(&step)),
            Event::Ask(ask) => {
                self.judging.insert(ask.id);
                let (inbox, home) = (self.inbox.clone(), self.home.clone());
                thread::spawn(move || {
                    let id = ask.id;
                    inbox.send(In::Judged(id, card(ask, home).map(Box::new))).ok();
                });
                return None;
            }
            Event::Closed(id) => {
                self.judging.remove(&id);
                News::Closed(id)
            }
            Event::TurnOver(stop) => News::TurnOver(stop),
            Event::TurnFailed(trouble) => News::TurnFailed(words::notice(&trouble, &self.name)),
            Event::NotSent(number) => News::NotSent(number),
            Event::Ended { trouble, gone } => {
                News::Ended(trouble.map(|trouble| words::notice(&trouble, &self.name)), gone)
            }
        })
    }
}
