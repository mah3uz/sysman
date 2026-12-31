use std::collections::{HashMap, HashSet};
use std::env;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use super::card::{Act, Card, FileChange, Ground, card, still_as_shown};
use super::own::{self, OwnFiles};
use super::run::{self, Around, Outcome, Running};
use super::text::{Masker, masked_end};
use super::words::{self, Notice};
use crate::data::agent::message::masked;
use crate::data::agent::step::OUTPUT_BYTES;
use crate::data::agent::{Change, Event, Held, State, Step, Stop, Talk, Trouble, limit};
use crate::data::cause;

const TEXT_AT_ONCE: usize = 64 * 1024;
const DETAIL_BYTES: usize = 64 * 1024;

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
        let short = |text: &str| {
            let mut text = masked(text);
            if text.len() > DETAIL_BYTES {
                text.truncate(text.floor_char_boundary(DETAIL_BYTES));
                text.push('…');
            }
            text
        };
        let change = |c: &Change| FileChange {
            file: short(&c.file),
            before: c.before.as_deref().map(short),
            after: short(&c.after),
        };
        Self {
            id: step.id.clone(),
            text: short(&words::step(step)),
            state: step.state,
            title: short(&step.title),
            command: step.command.as_deref().map(short),
            files: step.files.iter().map(|file| short(file)).collect(),
            changes: step.changes.iter().map(change).collect(),
            input: step.input.as_deref().map(short),
            output: masked_end(&step.output, step.output.len() + 4 > OUTPUT_BYTES),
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
    Ready(Held),
    /// What is masked for good is added, and `rest` stands after it until the next one.
    Text {
        paragraph: u64,
        sure: String,
        rest: String,
    },
    Step(StepItem),
    Card(Box<Card>, String),
    Closed(u64),
    Taken(u64),
    Running(u64, Running),
    Done(u64, Outcome),
    Changed(u64, Vec<String>, Option<&'static str>),
    Refused(Notice),
    TurnOver(Stop),
    TurnFailed(Notice),
    Looked(Box<cause::Answer>),
    Ended(Option<Notice>, bool, OwnFiles),
}

/// Cards whose command the user stopped, which may be before it runs.
#[derive(Clone, Default)]
pub(super) struct Stops(Arc<Mutex<HashSet<u64>>>);

impl Stops {
    pub fn add(&self, id: u64) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(id);
    }

    pub fn has(&self, id: u64) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).contains(&id)
    }
}

type Open = Box<dyn FnOnce() -> Result<(Talk, Receiver<Event>), Trouble> + Send>;

pub(super) struct Begin {
    pub name: String,
    pub needs_network: bool,
    pub online: fn() -> bool,
    /// The assistant's own folders and files.
    pub own: Vec<PathBuf>,
    pub open: Open,
    pub longest: Duration,
}

/// Holds what a yes would do, so that the screen has nothing to run but the number of a card.
pub(super) fn serve(begin: Begin, stops: Stops, news: &SyncSender<News>) {
    let gone = |notice| News::Ended(Some(notice), true, OwnFiles::default());
    if begin.needs_network && !(begin.online)() {
        news.send(gone(words::no_network(&begin.name))).ok();
        return;
    }
    let home = env::home_dir().unwrap_or_default();
    let own = || limit::narrow(begin.own.iter().cloned(), &home);
    let before = own::list(&own());
    let (talk, events) = match (begin.open)() {
        Ok(started) => started,
        Err(trouble) => {
            news.send(gone(words::notice(&trouble, &begin.name))).ok();
            return;
        }
    };
    let writable = own();
    let mut desk = Desk {
        ground: Ground {
            talk: talk.folder().to_owned(),
            around: Around::here(&writable),
            writable,
            home: home.clone(),
        },
        name: begin.name.clone(),
        longest: begin.longest,
        news: news.clone(),
        stops,
        acts: HashMap::new(),
        done: vec![],
        paragraph: 0,
        masker: Masker::default(),
    };
    if news.send(News::Started(talk)).is_err() {
        return;
    }
    let mut next = None;
    while let Some(event) = next.take().or_else(|| events.recv().ok()) {
        let event = match event {
            Event::Text(paragraph, mut text) => {
                while text.len() < TEXT_AT_ONCE {
                    match events.try_recv() {
                        Ok(Event::Text(same, more)) if same == paragraph => text.push_str(&more),
                        Ok(other) => {
                            next = Some(other);
                            break;
                        }
                        Err(_) => break,
                    }
                }
                desk.text(paragraph, &text)
            }
            Event::Ended { trouble, gone } => {
                let mut places = own();
                places.push(desk.ground.talk.clone());
                let own = own::compare(&before, &own::list(&places));
                let notice = trouble.map(|trouble| words::notice(&trouble, &desk.name));
                News::Ended(notice, gone, own)
            }
            other => match desk.take(other) {
                Some(news) => news,
                None => continue,
            },
        };
        if news.send(event).is_err() {
            return;
        }
    }
}

struct Desk {
    ground: Ground,
    name: String,
    longest: Duration,
    news: SyncSender<News>,
    stops: Stops,
    /// What a yes to each open card would do. Taken out before it is done, so none is done twice.
    acts: HashMap<u64, Act>,
    done: Vec<Act>,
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

    fn take(&mut self, event: Event) -> Option<News> {
        Some(match event {
            Event::Ready(held) => News::Ready(held),
            Event::Step(step) => News::Step(StepItem::of(&step)),
            Event::Ask(ask) => {
                let (card, act) = card(&ask, &self.ground, &self.done);
                if let Some(act) = act {
                    self.acts.insert(ask.id, act);
                }
                News::Card(Box::new(card), ask.step.id)
            }
            Event::Closed(id) => {
                self.acts.remove(&id);
                News::Closed(id)
            }
            Event::Taken(id) => {
                let act = self.acts.remove(&id);
                self.news.send(News::Taken(id)).ok()?;
                self.carry_out(id, act?)?
            }
            Event::RefusedForGood(step) => News::Refused(Notice {
                details: Some(masked(step.command.as_deref().unwrap_or(&step.title))),
                ..Notice::new(
                    format!("{} asked for more than one yes can give", self.name),
                    "It wanted a permission that lasts or that sysman can't limit to this once. It was refused.",
                )
            }),
            Event::TurnOver(stop) => News::TurnOver(stop),
            Event::TurnFailed(trouble) => News::TurnFailed(words::notice(&trouble, &self.name)),
            Event::Text(..) | Event::Ended { .. } => return None,
        })
    }

    fn carry_out(&mut self, id: u64, act: Act) -> Option<News> {
        if let Act::Command { command, .. } = &act {
            let why = if self.stops.has(id) {
                Some("you stopped it before that")
            } else if !still_as_shown(command, &self.ground) {
                Some("the files that it uses are not the same any more")
            } else {
                None
            };
            if let Some(why) = why {
                return Some(News::Done(id, Outcome::not_started(why)));
            }
        }
        self.done.push(act.clone());
        match act {
            Act::Command { command, reach } => {
                let news = self.news.clone();
                let done = move |outcome| _ = news.send(News::Done(id, outcome));
                let running = run::start(&command, reach, &self.ground.around, self.longest, done)?;
                if self.stops.has(id) {
                    running.stop();
                }
                Some(News::Running(id, running))
            }
            Act::Files(edits) => {
                let mut changed = vec![];
                let mut why = edits.iter().find_map(|edit| edit.check().err());
                for edit in edits.iter().take_while(|_| why.is_none()) {
                    match edit.apply() {
                        Ok(()) => changed.push(edit.path.to_string_lossy().into_owned()),
                        Err(e) => {
                            why = Some(e);
                            break;
                        }
                    }
                }
                Some(News::Changed(id, changed, why))
            }
        }
    }
}
