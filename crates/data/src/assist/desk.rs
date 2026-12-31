use std::collections::{HashMap, HashSet, VecDeque};
use std::env;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::back::{self, Back, Kept};
use super::card::{Act, Card, FileChange, Ground, What, card, still_as_shown};
use super::own::{self, OwnFiles};
use super::run::{self, Around, Outcome, Running};
use super::text::{Masker, masked_end, short};
use super::words::{self, Notice};
use crate::agent::message::{masked, masked_settings};
use crate::agent::step::OUTPUT_BYTES;
use crate::agent::{Ask, Change, Event, Held, State, Step, Stop, Talk, Trouble, limit, setup};
use crate::cause;

const TEXT_AT_ONCE: usize = 64 * 1024;
const DETAIL_BYTES: usize = 64 * 1024;
const STEP_BYTES: usize = 128 * 1024;
const OPEN_CARDS: usize = 5;
const TICK: Duration = Duration::from_millis(20);
const CHECK_TAKES: Duration = Duration::from_secs(20);
const OPEN_BYTES: usize = 8 << 20;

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
                .map(|change| shown(change).answered(&mut left))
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

fn shown(change: &Change) -> FileChange {
    FileChange {
        file: change.file.clone(),
        before: change.before.clone(),
        after: change.after.clone(),
    }
}

/// Why a question was refused before the user saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Unasked {
    Twice,
    TooMany,
    TooLarge,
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
    Unasked(u64, Unasked),
    Closed(u64),
    Taken(u64),
    /// Whether sysman did the same before. That can change while the question is open.
    Repeats(u64, bool),
    /// The note and the rest of an answered card, without passwords.
    Masked(u64, Option<String>, Box<What>),
    Running(u64, Running),
    Done(u64, Outcome),
    Changed(u64, Vec<String>, Option<&'static str>, Option<Kept>),
    TakenBack(u64, Back),
    Refused(Notice),
    TurnOver(Stop),
    TurnFailed(Notice),
    NotSent(u64),
    Looked(Box<cause::Answer>),
    Ended(Option<Notice>, bool, OwnFiles),
}

/// What must not start any more, or not go on.
#[derive(Clone, Default)]
pub(super) struct Stops(Arc<Mutex<Stopped>>);

#[derive(Default)]
struct Stopped {
    all: bool,
    ids: HashSet<u64>,
}

impl Stops {
    pub fn add(&self, id: u64) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).ids.insert(id);
    }

    pub fn all(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).all = true;
    }

    pub fn has(&self, id: u64) -> bool {
        let stopped = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        stopped.all || stopped.ids.contains(&id)
    }

    pub fn has_all(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).all
    }
}

type Open = Box<dyn FnOnce() -> Result<(Talk, Receiver<Event>), Trouble> + Send>;

pub(super) struct Begin {
    pub name: String,
    /// Who gets what is sent.
    pub reader: String,
    pub needs_network: bool,
    pub online: fn() -> bool,
    /// The assistant's own folders and files.
    pub own: Vec<PathBuf>,
    pub open: Open,
    pub longest: Duration,
    /// Where the text of a file is kept before it is changed.
    pub kept: PathBuf,
}

/// Holds what a yes would do, so that the screen has nothing to run but the number of a card.
pub(super) fn serve(begin: Begin, stops: Stops, one: Arc<Mutex<()>>, news: &SyncSender<News>) {
    let gone = |notice| News::Ended(Some(notice), true, OwnFiles::default());
    if begin.needs_network && !(begin.online)() {
        news.send(gone(words::no_network(&begin.name))).ok();
        return;
    }
    let home = env::home_dir().unwrap_or_default();
    let own = || limit::narrow(begin.own.iter().cloned(), &home, &setup::root());
    let before = own::list(&own());
    let (talk, events) = match (begin.open)() {
        Ok(started) => started,
        Err(trouble) => {
            news.send(gone(words::notice(&trouble, &begin.name))).ok();
            return;
        }
    };
    let writable = own();
    let ground = Arc::new(Ground {
        name: begin.name.clone(),
        reader: begin.reader.clone(),
        longest: begin.longest,
        talk: talk.folder().to_owned(),
        around: Around::here(&writable),
        writable,
        home: home.clone(),
        kept: begin.kept,
    });
    if news.send(News::Started(talk)).is_err() {
        return;
    }
    let (inbox, coming) = mpsc::channel();
    let (asks, asked) = mpsc::channel();
    let withdrawn = Stops::default();
    let tx = inbox.clone();
    thread::spawn(move || {
        for event in events {
            if tx.send(In::Event(event)).is_err() {
                return;
            }
        }
        tx.send(In::Last).ok();
    });
    let (tx, all, gone) = (inbox.clone(), ground.clone(), withdrawn.clone());
    thread::spawn(move || make_cards(&asked, &tx, &all, &gone));
    let mut desk = Desk {
        ground,
        news: news.clone(),
        stops,
        inbox,
        asks,
        withdrawn,
        making: HashSet::new(),
        open: HashMap::new(),
        done: vec![],
        runs: 0,
        one,
        over: false,
        paragraph: 0,
        masker: Masker::default(),
    };
    let mut line = Line::default();
    while !(desk.over && desk.runs == 0) {
        let Some(next) = line.next(&coming) else {
            return;
        };
        let news = match next {
            In::Event(Event::Ended { trouble, gone }) => {
                desk.making.clear();
                let mut places = own();
                places.push(desk.ground.talk.clone());
                let own = own::compare(&before, &own::list(&places));
                let notice = trouble.map(|trouble| words::notice(&trouble, &desk.ground.name));
                Some(News::Ended(notice, gone, own))
            }
            other => desk.take(other),
        };
        if news.is_some_and(|told| desk.news.send(told).is_err()) {
            return;
        }
    }
}

/// On a thread of its own: to look at a file can take long, and for ever where its disk is gone.
pub(super) fn make_cards(asked: &Receiver<Ask>, made: &Sender<In>, ground: &Ground, withdrawn: &Stops) {
    for ask in asked {
        if withdrawn.has(ask.id) {
            continue;
        }
        let (card, act) = card(&ask, ground);
        if made.send(In::Made(Box::new(card), act, ask.step.id)).is_err() {
            return;
        }
    }
}

pub(super) enum In {
    Event(Event),
    Made(Box<Card>, Option<Act>, String),
    /// A command that was allowed has ended or did not start.
    Over(u64, Outcome),
    /// The files that were changed, and why no more were.
    Changed(u64, Vec<String>, Option<&'static str>, Option<Kept>),
    /// No more events come.
    Last,
}

/// What came in and is not looked at yet. The end of a question goes first: a yes does not wait for what is told.
#[derive(Default)]
pub(super) struct Line {
    first: VecDeque<In>,
    rest: VecDeque<In>,
}

impl Line {
    fn add(&mut self, new: In) {
        let first = matches!(new, In::Event(Event::Taken(_) | Event::Closed(_)));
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
        if first {
            self.first.push_back(new);
        } else {
            self.rest.push_back(new);
        }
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

/// A question that the user can answer.
struct Opened {
    /// What a yes would do.
    act: Option<Act>,
    mark: Option<u64>,
    what: Arc<What>,
    bytes: usize,
    repeats: bool,
}

struct Desk {
    ground: Arc<Ground>,
    news: SyncSender<News>,
    stops: Stops,
    inbox: Sender<In>,
    asks: Sender<Ask>,
    /// Questions that are closed already and so need no card.
    withdrawn: Stops,
    making: HashSet<u64>,
    /// Taken out before it is done, so none is done twice.
    open: HashMap<u64, Opened>,
    /// By the number of the card and the mark of what was done.
    done: Vec<(u64, u64)>,
    runs: usize,
    /// Two changes at once could meet at one file.
    one: Arc<Mutex<()>>,
    over: bool,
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
            In::Made(card, act, step) => return self.made(card, act, step),
            In::Over(id, outcome) => {
                self.runs -= 1;
                if matches!(outcome.end, run::End::NotStarted(_)) {
                    self.done.retain(|(card, _)| *card != id);
                    self.compare();
                }
                return Some(News::Done(id, outcome));
            }
            In::Changed(id, changed, why, kept) => {
                self.runs -= 1;
                if why.is_some() {
                    self.done.retain(|(card, _)| *card != id);
                    self.compare();
                }
                return Some(News::Changed(id, changed, why, kept));
            }
            In::Last => {
                self.over = true;
                return None;
            }
        };
        Some(match event {
            // Nobody reads it any more, and the end is not to wait for it.
            Event::Text(..) | Event::Step(_) | Event::Ask(_) if self.stops.has_all() => return None,
            Event::Ready(held) => News::Ready(held),
            Event::Text(paragraph, text) => self.text(paragraph, &text),
            Event::Step(step) => News::Step(StepItem::of(&step)),
            Event::Ask(ask) => {
                if self.withdrawn.has(ask.id) {
                    return None;
                }
                if self.open.len() + self.making.len() >= OPEN_CARDS {
                    return Some(News::Unasked(ask.id, Unasked::TooMany));
                }
                self.making.insert(ask.id);
                self.asks.send(ask).ok()?;
                return None;
            }
            Event::Closed(id) => {
                if self.open.remove(&id).is_none() {
                    self.making.remove(&id);
                    self.withdrawn.add(id);
                    return None;
                }
                News::Closed(id)
            }
            Event::Taken(id) => {
                let opened = self.open.remove(&id);
                self.news.send(News::Taken(id)).ok()?;
                self.carry_out(id, opened?.act?);
                return None;
            }
            Event::RefusedForGood(step) => News::Refused(Notice {
                details: Some(masked(&short(
                    step.command.as_deref().unwrap_or(&step.title),
                    DETAIL_BYTES,
                ))),
                ..Notice::new(
                    format!("{} asked for more than one yes can give", self.ground.name),
                    "It wanted a permission that lasts or that sysman can't limit to this once. It was refused.",
                )
            }),
            Event::TurnOver(stop) => News::TurnOver(stop),
            Event::TurnFailed(trouble) => News::TurnFailed(words::notice(&trouble, &self.ground.name)),
            Event::NotSent(number) => News::NotSent(number),
            Event::Ended { .. } => return None,
        })
    }

    fn made(&mut self, mut card: Box<Card>, act: Option<Act>, step: String) -> Option<News> {
        if !self.making.remove(&card.id) {
            return None;
        }
        let same = |open: &Opened| match (&open.act, &act) {
            (Some(one), Some(other)) => one.is_same(other),
            (None, None) => open.what == card.what,
            _ => false,
        };
        if self.open.values().any(same) {
            return Some(News::Unasked(card.id, Unasked::Twice));
        }
        let bytes = card.bytes() + act.as_ref().map_or(0, Act::bytes);
        if self.open.values().map(|open| open.bytes).sum::<usize>() + bytes > OPEN_BYTES {
            return Some(News::Unasked(card.id, Unasked::TooLarge));
        }
        let mark = act.as_ref().map(Act::mark);
        let repeats = self.did(mark);
        card.repeats(repeats);
        let opened = Opened {
            act,
            mark,
            what: card.what.clone(),
            bytes,
            repeats,
        };
        self.open.insert(card.id, opened);
        Some(News::Card(card, step))
    }

    fn did(&self, mark: Option<u64>) -> bool {
        mark.is_some_and(|mark| self.done.iter().any(|(_, done)| *done == mark))
    }

    /// After something was done, or turned out not to have been.
    fn compare(&mut self) {
        let mut changed = vec![];
        for (id, open) in &self.open {
            let now = self.did(open.mark);
            if now != open.repeats {
                changed.push((*id, now));
            }
        }
        for (id, now) in changed {
            if let Some(open) = self.open.get_mut(&id) {
                open.repeats = now;
            }
            self.news.send(News::Repeats(id, now)).ok();
        }
    }

    /// On a thread of its own, as a look at a file can take for ever where its disk is gone.
    fn carry_out(&mut self, id: u64, act: Act) {
        self.done.push((id, act.mark()));
        self.compare();
        self.runs += 1;
        let (stops, inbox, ground) = (self.stops.clone(), self.inbox.clone(), self.ground.clone());
        match act {
            Act::Command {
                command,
                reach,
                blind,
                starts,
            } => {
                let news = self.news.clone();
                thread::spawn(move || {
                    let over = move |outcome| _ = inbox.send(In::Over(id, Outcome { blind, ..outcome }));
                    let (checked, around) = (command.clone(), ground.clone());
                    let same = in_time(&stops, id, move || still_as_shown(&checked, &starts, &around));
                    let why = match same {
                        _ if stops.has(id) => "it was stopped before that",
                        Some(true) => {
                            let running = run::start(&command, reach, &ground.around, ground.longest, over);
                            if let Some(running) = running {
                                if stops.has(id) {
                                    running.stop();
                                }
                                news.send(News::Running(id, running)).ok();
                            }
                            return;
                        }
                        Some(false) => "the files that it uses are not the same any more",
                        None => "the files that it uses could not be read",
                    };
                    over(Outcome::not_started(why));
                });
            }
            Act::Files { edits, keep } => {
                let one = self.one.clone();
                thread::spawn(move || {
                    let _one = one.lock().unwrap_or_else(PoisonError::into_inner);
                    let edits = Arc::new(edits);
                    let all = edits.clone();
                    let checked = in_time(&stops, id, move || all.iter().find_map(|edit| edit.check().err()));
                    let mut why = checked.unwrap_or(Some("It could not be read."));
                    let mut changed = vec![];
                    let mut kept = None;
                    if keep && why.is_none() {
                        match back::keep(&ground.kept, &edits) {
                            Ok(new) => kept = Some(new),
                            Err(_) => why = Some(back::NOT_KEPT),
                        }
                    }
                    for edit in edits.iter() {
                        if stops.has(id) {
                            why = Some("It was stopped before that.");
                        }
                        if why.is_some() {
                            break;
                        }
                        match edit.apply() {
                            Ok(wrote) => {
                                changed.push(edit.path.to_string_lossy().into_owned());
                                if let Some(kept) = &mut kept {
                                    kept.wrote(wrote);
                                }
                            }
                            Err(e) => why = Some(e),
                        }
                    }
                    let kept = kept.and_then(Kept::used);
                    inbox.send(In::Changed(id, changed, why, kept)).ok();
                });
            }
        }
    }
}

/// `None` when it was stopped or takes too long. What `work` finds out after that is worth nothing.
pub(super) fn in_time<T: Send + 'static>(
    stops: &Stops,
    id: u64,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (tx, done) = mpsc::channel();
    thread::spawn(move || tx.send(work()));
    let start = Instant::now();
    loop {
        match done.recv_timeout(TICK) {
            Ok(found) => return Some(found),
            Err(RecvTimeoutError::Timeout) if start.elapsed() < CHECK_TAKES && !stops.has(id) => {}
            Err(_) => return None,
        }
    }
}
