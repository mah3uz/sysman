use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{App, AppContext, Context, Entity, Global, Task};

use super::{Asked, POLL, Question, Reply};
use crate::data::agent::{Message, Use};
use crate::data::assist::{
    self, Assist, Body, Card, CardState, Choice, Ending, Item, Notice, State, also_sent, first_message,
};
use crate::data::cause::Start;
use crate::data::logs::now_us;

const METER: Duration = Duration::from_secs(2);

pub type Starter = Box<dyn Fn(&Choice, &str, Start) -> Result<Assist, Notice>>;

/// What is about to be sent, to be read and changed. Nothing runs yet.
pub struct Offer {
    pub choice: Choice,
    pub message: String,
    pub also: String,
    pub log_lines: usize,
    about: Start,
    pub problem: Option<Notice>,
}

impl Offer {
    fn of(mut first: String, choice: Choice, about: Start) -> Self {
        let also = first.split_off(also_sent(&first));
        let log = also.rsplit_once("the log of this computer").map_or("", |(_, log)| log);
        Self {
            choice,
            message: first.trim_end().to_owned(),
            log_lines: log.lines().filter(|l| l.starts_with("| ")).count(),
            also,
            about,
            problem: None,
        }
    }

    pub fn whole(&self) -> String {
        let parts = [self.message.trim(), self.also.trim()];
        parts
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Used {
    pub memory: u64,
    /// Of all processors.
    pub share: f64,
}

pub struct Talking {
    pub assist: Assist,
    /// The questions as they were when it began, for a screen that is opened anew.
    pub asked: Vec<Asked>,
    pub first: String,
    /// When each item was first seen here.
    at_us: HashMap<u64, u64>,
    /// How much of what was sent the user wrote; sysman adds how things went.
    own: HashMap<u64, usize>,
    /// Texts that were not sent, for the field.
    pub back: Vec<String>,
    pub not_sent: Option<Notice>,
    pub used: Option<Used>,
    /// It ended while a card waited for an answer.
    pub left_waiting: bool,
    choice: Choice,
    about: Start,
    second: u64,
}

impl Talking {
    pub fn at_us(&self, key: u64) -> u64 {
        self.at_us.get(&key).copied().unwrap_or_default()
    }

    pub fn ending(&self) -> Option<&Ending> {
        match self.assist.state() {
            State::Ended(ending) => Some(ending),
            _ => None,
        }
    }

    pub fn working(&self) -> bool {
        matches!(self.assist.state(), State::Starting | State::Working)
    }

    pub fn item(&self, key: u64) -> Option<&Item> {
        self.assist.items().find(|item| item.key == key)
    }

    pub fn is_first(&self, item: &Item) -> bool {
        item.key == 0
    }

    /// The user's part of an own message, and what sysman added to it.
    pub fn parts<'a>(&self, item: &'a Item) -> (&'a str, &'a str) {
        match &item.body {
            Body::Sent {
                text, by_user: true, ..
            } => {
                let own = self.own.get(&item.key).copied().unwrap_or(text.len());
                text.split_at(own)
            }
            Body::Sent { text, .. } => ("", text),
            _ => ("", ""),
        }
    }

    /// What would be lost by an end now, for the question before it.
    pub fn unfinished(&self) -> Option<&'static str> {
        let runs = |card: &Card| matches!(card.state, CardState::Taking | CardState::Running(_));
        if self.cards().any(runs) {
            Some("A command that you allowed is still running. It is ended too, and a part of it may have been done.")
        } else if self.open_cards().next().is_some() {
            Some("A question is still waiting for your answer. It is closed, and nothing of it is done.")
        } else {
            None
        }
    }

    /// All that the assistant wrote, for a report.
    pub fn written(&self) -> String {
        let words = self.assist.items().filter_map(|item| match &item.body {
            Body::Words(words) => Some(words.text.as_str()),
            _ => None,
        });
        let words = words.collect::<Vec<_>>().join("\n\n");
        if words.is_empty() {
            return words;
        }
        format!("\n\n{} wrote:\n{words}", self.assist.name)
    }

    fn cards(&self) -> impl Iterator<Item = &Card> {
        self.assist.items().filter_map(|item| match &item.body {
            Body::Card(card) => Some(card),
            _ => None,
        })
    }

    fn open_cards(&self) -> impl Iterator<Item = &Card> {
        self.cards().filter(|card| card.state == CardState::Open)
    }

    fn stamp(&mut self) {
        let now = now_us();
        for item in self.assist.items().rev() {
            if self.at_us.contains_key(&item.key) {
                break;
            }
            self.at_us.insert(item.key, now);
        }
    }

    fn take_back(&mut self) {
        while let Some(draft) = self.assist.take_back() {
            self.back.push(draft.text);
        }
    }

    /// True when there is something new to draw.
    fn tick(&mut self) -> bool {
        let (waited, alive) = (self.open_cards().next().is_some(), self.ending().is_none());
        let mut fresh = self.assist.poll();
        if fresh {
            self.stamp();
            self.take_back();
            if alive && self.ending().is_some() {
                (self.left_waiting, self.used) = (waited, None);
            }
        }
        let running = self.cards().find_map(|card| match card.state {
            CardState::Running(since) => Some(since.elapsed().as_secs()),
            _ => None,
        });
        if let Some(second) = running {
            fresh |= second != std::mem::replace(&mut self.second, second);
        }
        fresh
    }
}

/// The one assistant of the app. It outlives the screen that shows it.
pub struct Assistant {
    /// `None` until it was looked for.
    choices: Option<Vec<Choice>>,
    looking: bool,
    pub find: fn() -> Vec<Choice>,
    pub start: Starter,
    pub offer: Option<Offer>,
    pub talking: Option<Talking>,
    /// Another one after each change of the talk.
    pub revision: u64,
    _poll: Option<Task<()>>,
    _meter: Option<Task<()>>,
}

struct Shared(Entity<Assistant>);

impl Global for Shared {}

pub fn assistant(cx: &mut App) -> Entity<Assistant> {
    if let Some(shared) = cx.try_global::<Shared>() {
        return shared.0.clone();
    }
    let new = cx.new(|_| Assistant {
        choices: None,
        looking: false,
        // a test must never find or start a real one
        find: if cfg!(test) { Vec::new } else { assist::choices },
        start: Box::new(if cfg!(test) {
            |_, _, _| unreachable!("a test starts only its own")
        } else {
            Assist::start
        }),
        offer: None,
        talking: None,
        revision: 0,
        _poll: None,
        _meter: None,
    });
    cx.set_global(Shared(new.clone()));
    new
}

impl Assistant {
    pub fn choices(&self) -> Option<&[Choice]> {
        self.choices.as_deref()
    }

    pub fn usable(&self) -> Option<&Choice> {
        self.choices()?.iter().find(|c| c.problem().is_none())
    }

    /// Again after each answer, so that one that was installed meanwhile is there.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.looking, true) {
            return;
        }
        let find = self.find;
        let task = cx.background_executor().spawn(async move { find() });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                this.looking = false;
                if this.offer.is_none() && this.choices.as_ref() != Some(&found) {
                    this.choices = Some(found);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn offer(&mut self, asked: &Asked, cx: &mut Context<Self>) {
        let (Some(Reply::Cause(answer)), Question::Cause(about)) = (asked.reply.as_deref(), &asked.question) else {
            return;
        };
        let Some(choice) = self.usable() else { return };
        let first = first_message(&asked.said, answer);
        self.offer = Some(Offer::of(first, choice.clone(), about.clone()));
        cx.notify();
    }

    pub fn choose(&mut self, name: &str, cx: &mut Context<Self>) {
        let choice = self
            .choices()
            .and_then(|all| all.iter().find(|c| c.name == name))
            .cloned();
        if let (Some(offer), Some(choice)) = (&mut self.offer, choice) {
            (offer.choice, offer.problem) = (choice, None);
            cx.notify();
        }
    }

    pub fn not_now(&mut self, cx: &mut Context<Self>) {
        self.offer = None;
        cx.notify();
    }

    /// The only place where an assistant is started: the user read the offer and pressed “Send to …”.
    pub fn send(&mut self, asked: Vec<Asked>, cx: &mut Context<Self>) {
        let Some(offer) = &mut self.offer else { return };
        let whole = offer.whole();
        if whole.is_empty() || offer.choice.problem().is_some() {
            return;
        }
        match (self.start)(&offer.choice, &whole, offer.about.clone()) {
            Err(notice) => offer.problem = Some(notice),
            Ok(assist) => {
                let (choice, about) = (offer.choice.clone(), offer.about.clone());
                self.offer = None;
                self.begin(assist, asked, whole, choice, about, cx);
            }
        }
        cx.notify();
    }

    fn begin(
        &mut self,
        assist: Assist,
        asked: Vec<Asked>,
        first: String,
        choice: Choice,
        about: Start,
        cx: &mut Context<Self>,
    ) {
        let mut talking = Talking {
            assist,
            asked,
            first,
            at_us: HashMap::new(),
            own: HashMap::new(),
            back: vec![],
            not_sent: None,
            used: None,
            left_waiting: false,
            choice,
            about,
            second: 0,
        };
        talking.stamp();
        self.talking = Some(talking);
        self.revision += 1;
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let goes_on = this.update(cx, |this, cx| {
                    let Some(talking) = &mut this.talking else { return false };
                    if talking.tick() {
                        this.revision += 1;
                        cx.notify();
                    }
                    !talking.assist.over()
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        }));
        self._meter = Some(cx.spawn(async move |this, cx| {
            let mut before: Option<(Use, Instant)> = None;
            loop {
                cx.background_executor().timer(METER).await;
                let meter = this.update(cx, |this, _| {
                    let talking = this.talking.as_ref().filter(|t| t.ending().is_none());
                    talking.map(|t| t.assist.meter())
                });
                let Ok(Some(meter)) = meter else { return };
                let read = cx.background_executor().spawn(async move { meter.read() });
                let now = read.await.map(|used| (used, Instant::now()));
                let used = now.zip(before).map(|((now, at), (was, then))| Used {
                    memory: now.memory_bytes,
                    share: share(was.processor, now.processor, at - then),
                });
                before = now;
                let told = this.update(cx, |this, cx| {
                    let talking = this.talking.as_mut().filter(|t| t.ending().is_none());
                    if let Some(talking) = talking.filter(|t| used.is_some() && t.used != used) {
                        talking.used = used;
                        cx.notify();
                    }
                });
                if told.is_err() {
                    return;
                }
            }
        }));
    }

    pub fn say(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let Some(talking) = &mut self.talking else {
            return false;
        };
        if text.trim().is_empty() {
            return false;
        }
        let sent = talking.assist.say_with(text, assist::Attachments::default());
        talking.not_sent = sent.err().map(|(_, notice)| notice);
        if talking.not_sent.is_none() {
            let own = Message::new(text);
            if let Some(Item {
                key,
                body: Body::Sent { text, .. },
            }) = talking.assist.items().next_back()
                && text.starts_with(own.as_str())
            {
                talking.own.insert(*key, own.as_str().len());
            }
            talking.stamp();
        }
        cx.notify();
        talking.not_sent.is_none()
    }

    pub fn change(&mut self, change: impl FnOnce(&mut Assist), cx: &mut Context<Self>) {
        if let Some(talking) = &mut self.talking {
            change(&mut talking.assist);
            talking.take_back();
            cx.notify();
        }
    }

    /// Back to what is sent first, to be read again: nothing starts by itself.
    pub fn again(&mut self, cx: &mut Context<Self>) {
        let Some(talking) = &self.talking else { return };
        let (first, choice) = (talking.first.clone(), talking.choice.clone());
        self.offer = Some(Offer::of(first, choice, talking.about.clone()));
        cx.notify();
    }

    /// Ends whatever runs, and forgets it.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        (self.offer, self.talking, self._poll, self._meter) = (None, None, None, None);
        cx.notify();
    }

    /// The one that is asked now; others wait until it is answered.
    pub fn open_card(&self) -> Option<&Card> {
        self.talking.as_ref()?.open_cards().next()
    }

    pub fn open_cards(&self) -> usize {
        self.talking.as_ref().map_or(0, |t| t.open_cards().count())
    }

    /// Who gets what is sent.
    pub fn reader(&self) -> &'static str {
        let choice = self.talking.as_ref().map(|t| &t.choice);
        choice.map_or("it", |c| c.maker.unwrap_or(c.name))
    }

    pub fn unfinished(&self) -> Option<&'static str> {
        self.talking.as_ref()?.unfinished()
    }

    #[cfg(any(test, debug_assertions))]
    pub fn made_up(&mut self, scene: &'static str, asked: &Asked, cx: &mut Context<Self>) {
        use crate::data::assist::made_up;
        self.choices = Some(if scene == "none" { vec![] } else { made_up::choices() });
        self.find = if scene == "none" { Vec::new } else { made_up::choices };
        let of = if scene == "before" { "talk" } else { scene };
        self.start = Box::new(move |_, first, _| Ok(made_up::talk(of, first)));
        if made_up::SCENES.contains(&scene) {
            self.offer(asked, cx);
        }
        if scene != "before" {
            self.send(vec![asked.clone()], cx);
            if let Some(talking) = &mut self.talking {
                talking.left_waiting = scene == "crash";
            }
            if let Some(talking) = self.talking.as_mut().filter(|t| t.ending().is_none()) {
                talking.used = Some(Used {
                    memory: 212 << 20,
                    share: 0.01,
                });
            }
        }
        cx.notify();
    }
}

fn share(was: Duration, now: Duration, took: Duration) -> f64 {
    let processors = std::thread::available_parallelism().map_or(1, usize::from);
    now.saturating_sub(was).as_secs_f64() / took.as_secs_f64().max(0.1) / processors as f64
}
