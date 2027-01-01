use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::mpsc::{self, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use gpui::{App, AppContext, Context, Entity, FocusHandle, Global, PathPromptOptions, SharedString, Task};

use super::asking::Asking;
use super::kept::{Aside, Desk, EVERY};
use super::tray::{self, Source, Tray};
use super::{Asked, AtWork, POLL, Question, Reply, so_far, written};
use crate::data::agent::local::NAME as LOCAL;
use crate::data::agent::{Message, State as Went, Use};
use crate::data::asks::{self, Ask, FILE_MAX, Line};
use crate::data::assist::{
    self, Assist, Attachment, Attachments, Body, Card, CardState, Choice, Ending, Item, MOST_FILES, Matter, Notice,
    Portal, State, also_sent, first_message, take_screenshot,
};
use crate::data::cause::Start;
use crate::data::logs::now_us;
use crate::ui::assistants::{Assistants, Changed, assistants};
use crate::ui::widgets::picture::Picture;

const METER: Duration = Duration::from_secs(2);

pub type Starter = Box<dyn Fn(&Choice, &str, Attachments, Start) -> Result<Assist, Notice>>;

/// What is about to be sent, to be read and changed. Nothing runs yet.
#[derive(Clone)]
pub struct Offer {
    pub choice: Choice,
    pub message: String,
    pub also: String,
    pub log_lines: usize,
    /// Something was said in this conversation before what is asked now.
    pub so_far: bool,
    /// What sysman found just now is in it.
    pub found: bool,
    about: Start,
    /// When it was asked.
    of: u64,
    pub problem: Option<Notice>,
}

impl Offer {
    fn of(mut first: String, choice: Choice, about: Start, of: u64) -> Self {
        let also = first.split_off(also_sent(&first));
        let log = also.rsplit_once("the log of this computer").map_or("", |(_, log)| log);
        Self {
            choice,
            message: first.trim_end().to_owned(),
            log_lines: log.lines().filter(|l| l.starts_with("| ")).count(),
            also,
            so_far: false,
            found: true,
            about,
            of,
            problem: None,
        }
    }

    /// Between the rules and what sysman found now, so that the newest is read last.
    fn with_so_far(self, said: String) -> Self {
        let rules = so_far::rules().len();
        let (rules, found) = self.also.split_at(rules.min(self.also.len()));
        Self {
            also: format!("{rules}{said}{found}"),
            so_far: true,
            ..self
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
    /// The question that it began with.
    pub of: u64,
    /// What was read before it was sent.
    offer: Offer,
    first: String,
    first_files: Attachments,
    /// When each item was first seen here.
    at_us: HashMap<u64, u64>,
    /// How much of what was sent the user wrote; sysman adds how things went.
    own: HashMap<u64, usize>,
    /// Texts that were not sent, for the field.
    back: Vec<String>,
    files_back: Vec<Attachment>,
    pub not_sent: Option<Notice>,
    pub used: Option<Used>,
    /// It ended while a card waited for an answer.
    pub left_waiting: bool,
    /// It ended before it had answered.
    cut_off: bool,
    /// What is kept of each item, also of those that were let go.
    lines: BTreeMap<u64, Line>,
    /// Where these stand among all that was said after the question.
    from: usize,
    count: usize,
    unsaved: bool,
    saved_at: Instant,
    /// Nothing of it goes on: what still waits or runs was ended.
    pub is_over: bool,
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

    /// Whether it is something that the user wrote after the first message.
    pub fn asks(&self, item: &Item) -> bool {
        let Body::Sent { attached, .. } = &item.body else {
            return false;
        };
        !self.is_first(item) && (!self.parts(item).0.trim().is_empty() || !attached.is_empty())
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
        if self.working() && self.runs_command() {
            Some("A command is still running. It is ended too, and a part of it may have been done.")
        } else if self.has_open_card() {
            Some("A question is still waiting for your answer. It is closed, and nothing of it is done.")
        } else {
            None
        }
    }

    fn is_unfinished(&self) -> bool {
        self.working() || self.has_open_card()
    }

    fn runs_command(&self) -> bool {
        self.assist.items().any(|item| match &item.body {
            Body::Step(step) => step.state == Went::Running && step.command.is_some(),
            _ => false,
        })
    }

    pub fn has_open_card(&self) -> bool {
        self.open_cards().next().is_some()
    }

    /// Where what it said begins among all that was said after the question.
    pub fn first_line(&self) -> usize {
        self.from
    }

    fn line(&self, item: &Item) -> Option<Line> {
        // without a record of how much of it the user wrote, none of it is taken for that
        let own = match self.is_first(item) {
            true => &written::said(&self.offer.message, &self.offer.about),
            false => self.own.get(&item.key).map_or("", |_| self.parts(item).0),
        };
        let (by, text) = written::line(item, own, &self.assist.name, self.is_over)?;
        Some(Line {
            by,
            text,
            at_us: self.at_us(item.key),
            step: matches!(item.body, Body::Step(_)),
        })
    }

    /// False when there is more than one file holds.
    pub fn write_down(&mut self, ask: &mut Ask) -> bool {
        let is_said = |item: &Item| matches!(item.body, Body::Words(_) | Body::Step(_) | Body::Card(_));
        if self.lines.is_empty() && !self.assist.items().any(is_said) {
            return true;
        }
        let fits = self.lines.values().map(|line| line.text.len()).sum::<usize>() < FILE_MAX;
        if fits {
            let lines = self
                .assist
                .items()
                .filter_map(|item| Some((item.key, self.line(item)?)));
            let lines: Vec<_> = lines.collect();
            self.lines.extend(lines);
            if let Some(text) = self.ending().map(written::ending)
                && !self.lines.contains_key(&u64::MAX)
            {
                let (by, at_us) = (asks::By::Sysman, now_us());
                let step = false;
                self.lines.insert(u64::MAX, Line { by, text, at_us, step });
            }
        }
        let end = ask.talk.len().min(self.from + self.count);
        ask.talk.splice(self.from.min(end)..end, self.lines.values().cloned());
        self.count = self.lines.len();
        ask.assistant = Some(self.assist.name.clone());
        let unfinished = self.ending().map_or(self.is_unfinished(), |_| self.cut_off);
        ask.unfinished = Some(unfinished);
        fits
    }

    /// Since when `EVERY` counts begins with each save.
    fn is_to_be_saved(&mut self, fresh: bool, stopped: bool, now: Instant) -> bool {
        self.unsaved |= fresh;
        let due = self.unsaved && (stopped || now.saturating_duration_since(self.saved_at) >= EVERY);
        if due {
            (self.unsaved, self.saved_at) = (false, now);
        }
        due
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
            // after an end, the first message is there again with a new start
            if self.ending().is_none() || draft.text != self.first {
                self.back.push(draft.text);
            }
            self.files_back.extend(draft.attached.iter().cloned());
        }
    }

    /// True when there is something new to draw.
    fn tick(&mut self) -> bool {
        let (waited, alive) = (self.has_open_card(), self.ending().is_none());
        let unfinished = self.is_unfinished();
        let fresh = self.assist.poll();
        if fresh {
            self.stamp();
            self.take_back();
            if alive && self.ending().is_some() {
                (self.left_waiting, self.cut_off, self.used) = (waited, unfinished, None);
            }
        }
        fresh
    }
}

/// The one assistant of the app. It outlives the screen that shows it.
pub struct Assistant {
    pub talk: Asking,
    known: Entity<Assistants>,
    /// Without the local model, as it was last looked for.
    found: Option<Vec<Choice>>,
    /// `None` until it was looked for.
    choices: Option<Vec<Choice>>,
    looking: bool,
    /// One was set up or removed while it was looked for.
    again: bool,
    /// The name of the one to use first, where more than one is ready.
    first: Option<String>,
    pub find: fn() -> Vec<Choice>,
    pub start: Starter,
    pub offer: Option<Offer>,
    pub talking: Option<Talking>,
    pub tray: Tray,
    /// Which of them said that they look at pictures.
    sees: HashMap<&'static str, bool>,
    /// The small pictures of all files that are shown, by where their bytes are.
    pub(super) small: HashMap<usize, Entity<Picture>>,
    pub portal: Arc<dyn Portal + Send + Sync>,
    /// `None` until the desktop was asked whether it takes screenshots.
    pub camera: Option<bool>,
    pub(super) shot: Option<Task<()>>,
    /// Another one after each change of the talk.
    pub revision: u64,
    pub(super) _poll: Option<Task<()>>,
    pub(super) _meter: Option<Task<()>>,
    /// Conversations of this session that are not on the page. In all of them only one assistant runs.
    pub(super) aside: Vec<Aside>,
    /// Another one with each other conversation on the page.
    pub turn: u64,
    pub(super) desk: Desk,
    pub(super) opening: Option<String>,
    pub(super) changes: u64,
    /// What could not be kept, opened or removed.
    pub trouble: Option<String>,
    /// Whether a history is wanted.
    pub keeps: fn() -> bool,
}

struct Shared(Entity<Assistant>);

impl Global for Shared {}

pub fn assistant(cx: &mut App) -> Entity<Assistant> {
    if let Some(shared) = cx.try_global::<Shared>() {
        return shared.0.clone();
    }
    let new = cx.new(|cx: &mut Context<Assistant>| {
        cx.on_app_quit(Assistant::quit).detach();
        let known = assistants(cx);
        cx.subscribe(&known, |this: &mut Assistant, _, _: &Changed, cx| this.look(cx))
            .detach();
        cx.observe(&known, Assistant::prefer).detach();
        let first = known.read(cx).first();
        Assistant {
            talk: Asking::default(),
            known,
            found: None,
            choices: None,
            looking: false,
            again: false,
            first,
            find: finder(),
            start: Box::new(if cfg!(test) {
                |_, _, _, _| unreachable!("a test starts only its own")
            } else {
                Assist::start_with
            }),
            offer: None,
            talking: None,
            tray: Tray::default(),
            sees: HashMap::new(),
            small: HashMap::new(),
            portal: desktop(),
            camera: None,
            shot: None,
            revision: 0,
            _poll: None,
            _meter: None,
            aside: vec![],
            turn: 0,
            desk: Desk::new(cx),
            opening: None,
            changes: 0,
            trouble: None,
            keeps: asks::on,
        }
    });
    cx.set_global(Shared(new.clone()));
    new
}

/// A test must never find a real one, nor a picture.
fn finder() -> fn() -> Vec<Choice> {
    #[cfg(debug_assertions)]
    if crate::ui::assistants::scene::ways().is_some() {
        return crate::ui::assistants::scene::choices;
    }
    if cfg!(test) { Vec::new } else { assist::choices }
}

#[cfg(not(test))]
fn desktop() -> Arc<dyn Portal + Send + Sync> {
    Arc::new(assist::DesktopPortal)
}

/// A test must never ask the real desktop.
#[cfg(test)]
fn desktop() -> Arc<dyn Portal + Send + Sync> {
    Arc::new(NoDesktop(false))
}

/// Says whether it takes screenshots, and never takes one.
#[cfg(any(test, debug_assertions))]
struct NoDesktop(bool);

#[cfg(any(test, debug_assertions))]
impl Portal for NoDesktop {
    fn is_there(&self) -> bool {
        self.0
    }

    fn screenshot(&self) -> Result<Option<String>, String> {
        Ok(None)
    }
}

impl Assistant {
    pub fn choices(&self) -> Option<&[Choice]> {
        self.choices.as_deref()
    }

    pub fn usable(&self) -> Option<&Choice> {
        let mut all = self.choices()?.iter();
        let first = all.clone().find(|c| Some(c.name) == self.first.as_deref());
        // another one in its place would send elsewhere what was to stay on this computer
        let stays = |c: &&Choice| c.problem().is_none() || c.name == LOCAL;
        first.filter(stays).or_else(|| all.find(|c| c.problem().is_none()))
    }

    fn prefer(&mut self, known: Entity<Assistants>, cx: &mut Context<Self>) {
        let first = known.read(cx).first();
        if self.first != first {
            self.first = first;
            cx.notify();
        }
        self.gather(cx);
    }

    /// Nothing until both are known, so that nobody is told that there is none. An open offer keeps the others.
    fn gather(&mut self, cx: &mut Context<Self>) {
        let all = self.known.read(cx);
        let Some(agent) = all.local().map(|local| &local.agent).filter(|_| !all.choosing()) else {
            return;
        };
        let offered = self.offers_local().then(|| Choice::of(agent.clone()));
        let local = all.local_choice().or(offered);
        let others = match (&self.found, &self.choices) {
            (Some(found), _) if self.offer.is_none() => found.clone(),
            (_, Some(choices)) => choices.iter().filter(|c| c.name != LOCAL).cloned().collect(),
            _ => return,
        };
        let now: Vec<_> = others.into_iter().chain(local.clone()).collect();
        if self.choices.as_ref() == Some(&now) {
            return;
        }
        // another model may not look at pictures
        self.sees.remove(LOCAL);
        if self.offers_local()
            && let (Some(offer), Some(local)) = (&mut self.offer, local)
        {
            (offer.choice, offer.problem) = (local, None);
        }
        self.choices = Some(now);
        cx.notify();
    }

    fn offers_local(&self) -> bool {
        self.offer.as_ref().is_some_and(|offer| offer.choice.name == LOCAL)
    }

    /// The offer is still for the model that was chosen before.
    pub fn waits_for_model(&self, cx: &App) -> bool {
        self.offers_local() && self.known.read(cx).choosing()
    }

    /// Nobody here can look at a file. False while that is not known.
    pub fn nobody(&self) -> bool {
        self.choices.is_some() && self.whom().is_none()
    }

    /// Before the first question: who could go on with it, and whether the desktop takes screenshots.
    pub fn look_ahead(&mut self, cx: &mut Context<Self>) {
        if self.choices.is_none() {
            self.look(cx);
        }
        self.ask_for_camera(cx);
    }

    /// Again after each answer, so that one that was installed meanwhile is there.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.looking, true) {
            self.again = true;
            return;
        }
        assistants(cx).update(cx, |all, cx| all.look(cx));
        let find = self.find;
        let task = cx.background_executor().spawn(async move { find() });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                this.looking = false;
                this.found = Some(found);
                this.gather(cx);
                if std::mem::take(&mut this.again) {
                    this.look(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn offer(&mut self, asked: &Asked, cx: &mut Context<Self>) {
        let Question::Cause(about) = &asked.question else {
            return;
        };
        let (first, found) = match asked.reply.as_deref() {
            Some(Reply::Cause(answer)) => (first_message(&asked.said, answer), true),
            Some(Reply::Kept) => (so_far::without_answer(&asked.said), false),
            _ => return,
        };
        let Some(choice) = self.usable() else { return };
        let mut offer = Offer::of(first, choice.clone(), about.clone(), asked.at_us);
        offer.found = found;
        self.talk.write_down(None);
        let asks = self.talk.kept.as_ref().map_or(&[][..], |kept| &kept.asks);
        self.offer = Some(match so_far::quoted(asks, found) {
            Some(said) => offer.with_so_far(said),
            None => offer,
        });
        self.ask_for_camera(cx);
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
    pub fn send(&mut self, cx: &mut Context<Self>) {
        let changes = self.waits_for_model(cx);
        let Some(offer) = &mut self.offer else { return };
        let whole = offer.whole();
        if whole.is_empty() || offer.choice.problem().is_some() || changes {
            return;
        }
        let sees = self.sees.get(offer.choice.name).copied();
        let Some(Ok(files)) = self.tray.to_send(sees) else {
            return;
        };
        match (self.start)(&offer.choice, &whole, files.clone(), offer.about.clone()) {
            Err(notice) => offer.problem = Some(notice),
            Ok(assist) => {
                let offer = offer.clone();
                self.tray.sent(sees);
                self.begin(assist, (whole, files), offer, cx);
            }
        }
        cx.notify();
    }

    fn begin(
        &mut self,
        assist: Assist,
        (first, first_files): (String, Attachments),
        offer: Offer,
        cx: &mut Context<Self>,
    ) {
        self.end_talking();
        self.offer = None;
        self.talk.write_down(None);
        let ask = self
            .talk
            .kept
            .as_ref()
            .and_then(|kept| kept.asks.iter().find(|a| a.at_us == offer.of));
        let mut talking = Talking {
            assist,
            of: offer.of,
            offer,
            first,
            first_files,
            at_us: HashMap::new(),
            own: HashMap::new(),
            back: vec![],
            files_back: vec![],
            not_sent: None,
            used: None,
            left_waiting: false,
            cut_off: false,
            lines: BTreeMap::new(),
            from: ask.map_or(0, |ask| ask.talk.len()),
            count: 0,
            unsaved: true,
            saved_at: cx.background_executor().now(),
            is_over: false,
        };
        talking.stamp();
        self.talking = Some(talking);
        self.revision += 1;
        self.show_files(cx);
        self.listen(cx);
        self._meter = Some(cx.spawn(async move |this, cx| {
            let mut before: Option<(Use, Instant)> = None;
            loop {
                cx.background_executor().timer(METER).await;
                let meter = this.update(cx, |this, _| {
                    let talking = this.any_talking().filter(|t| t.ending().is_none());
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
                    let talking = this.any_talking().filter(|t| t.ending().is_none());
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

    /// Also one whose conversation is not on the page.
    fn any_talking(&mut self) -> Option<&mut Talking> {
        let aside = self.aside.iter_mut().find_map(|a| a.talking.as_mut());
        self.talking.as_mut().or(aside)
    }

    fn listen(&mut self, cx: &mut Context<Self>) {
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let goes_on = this.update(cx, |this, cx| {
                    let Some(talking) = this.any_talking() else {
                        return false;
                    };
                    let worked = talking.working();
                    let fresh = talking.tick();
                    let goes_on = !talking.assist.over();
                    let stopped = !goes_on || worked && !talking.working();
                    let (of, name) = (talking.of, talking.offer.choice.name);
                    let to_save = talking.is_to_be_saved(fresh, stopped, cx.background_executor().now());
                    if let Some(sees) = talking.assist.takes_pictures() {
                        this.sees.insert(name, sees);
                    }
                    if to_save {
                        this.save_with(of);
                    }
                    if fresh {
                        this.revision += 1;
                        this.take_back(cx);
                        cx.notify();
                    }
                    goes_on
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    /// With the files in the tray, once all of them were read.
    pub fn say(&mut self, cx: &mut Context<Self>) -> bool {
        let sees = self.sees();
        let Some(Ok(files)) = self.tray.to_send(sees) else {
            return false;
        };
        let sent = self.send_on(&self.talk.words.clone(), files, cx);
        if sent {
            self.talk.words = SharedString::default();
            self.tray.sent(sees);
        }
        sent
    }

    /// Only these words: what waits in the tray belongs to a message of the user's own.
    pub fn go_on(&mut self, cx: &mut Context<Self>) {
        self.send_on("go on", Attachments::default(), cx);
    }

    fn send_on(&mut self, text: &str, files: Attachments, cx: &mut Context<Self>) -> bool {
        let Some(talking) = &mut self.talking else {
            return false;
        };
        if text.trim().is_empty() && files.is_empty() {
            return false;
        }
        let sent = talking.assist.say_with(text, files);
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
            talking.unsaved = true;
        }
        let sent = talking.not_sent.is_none();
        self.show_files(cx);
        cx.notify();
        sent
    }

    /// Where the next message goes.
    fn whom(&self) -> Option<&Choice> {
        let offered = self.offer.as_ref().map(|o| &o.choice);
        offered.or_else(|| {
            let talking = self.talking.as_ref().filter(|t| t.ending().is_none());
            talking.map_or_else(|| self.usable(), |t| Some(&t.offer.choice))
        })
    }

    /// What is added waits at a question for sysman, and goes to an assistant only once the user continues with one.
    pub fn only_waits(&self) -> bool {
        self.offer.is_none() && self.talking.as_ref().is_none_or(|t| t.ending().is_some())
    }

    pub fn takes_files(&self) -> bool {
        self.whom().is_some()
    }

    /// The name of who gets the next message, and who gets it with them.
    pub fn receiver(&self) -> Option<(String, String)> {
        let choice = self.whom()?;
        let talking = self
            .talking
            .as_ref()
            .filter(|_| !self.only_waits() && self.offer.is_none());
        let name = talking.map_or_else(|| choice.name.to_owned(), |t| t.assist.name.clone());
        Some((name, choice.reader()))
    }

    /// Whether who gets the next message looks at pictures. `None` when that is not known before it runs.
    pub fn sees(&self) -> Option<bool> {
        let name = self.whom()?.name;
        let talking = self
            .talking
            .as_ref()
            .filter(|_| !self.only_waits() && self.offer.is_none());
        let now = talking.and_then(|t| t.assist.takes_pictures());
        now.or_else(|| self.sees.get(name).copied())
    }

    /// Reads them one after the other. Nothing is sent by that.
    pub fn add(&mut self, sources: Vec<Source>, cx: &mut Context<Self>) {
        self.tray.quiet();
        let over = sources.len().saturating_sub(self.tray.room());
        if over > 0 {
            self.tray.refused.push(Notice {
                matter: Matter::Other,
                title: if over == 1 {
                    "One file was not added".into()
                } else {
                    format!("{over} files were not added")
                },
                text: format!("A message can have {MOST_FILES} pictures and text files together."),
                details: None,
                command: None,
            });
        }
        let mut queue = vec![];
        for mut source in sources.into_iter().take(self.tray.room()) {
            if let Source::Pasted(name, _) = &mut source {
                *name = self.tray.free(std::mem::take(name));
            }
            queue.push((self.tray.put(source.name(), cx.focus_handle()), source));
        }
        cx.spawn(async move |this, cx| {
            for (key, source) in queue {
                let wanted = this.update(cx, |this, _| this.tray_with(key).is_some());
                if !wanted.unwrap_or(false) {
                    continue;
                }
                let read = cx.background_executor().spawn(async move { source.read() }).await;
                let told = this.update(cx, |this, cx| {
                    if let Some(tray) = this.tray_with(key) {
                        tray.done(key, read.map(|file| (file, None)));
                    }
                    this.show_files(cx);
                    cx.notify();
                });
                if told.is_err() {
                    return;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// Another conversation may have come on the page while the file was read.
    fn tray_with(&mut self, key: u64) -> Option<&mut Tray> {
        let aside = self.aside.iter_mut().map(|a| &mut a.tray);
        std::iter::once(&mut self.tray).chain(aside).find(|tray| tray.has(key))
    }

    /// Offers the file itself when all that was pasted is where it is.
    pub fn pasted_text(&mut self, text: String, cx: &mut Context<Self>) {
        if !self.takes_files() {
            return;
        }
        let look = cx.background_executor().spawn(async move { tray::named(&text) });
        cx.spawn(async move |this, cx| {
            let named = look.await;
            this.update(cx, |this, cx| {
                if this.tray.named != named {
                    this.tray.named = named;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn quiet(&mut self, cx: &mut Context<Self>) {
        self.tray.quiet();
        cx.notify();
    }

    /// The desktop's own window for files.
    pub fn pick(&mut self, cx: &mut Context<Self>) {
        let asked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let picked = asked.await;
            this.update(cx, |this, cx| match picked {
                Ok(Ok(Some(paths))) => {
                    this.add(paths.into_iter().map(Source::File).collect(), cx);
                }
                Ok(Err(why)) => {
                    this.tray.refused = vec![Notice {
                        matter: Matter::Other,
                        title: "The desktop has no window to pick files".into(),
                        text: "You can still drag a file in here.".into(),
                        details: Some(why.to_string()),
                        command: None,
                    }];
                    cx.notify();
                }
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    fn ask_for_camera(&mut self, cx: &mut Context<Self>) {
        if self.camera.is_some() {
            return;
        }
        let portal = self.portal.clone();
        let asked = cx.background_executor().spawn(async move { portal.is_there() });
        cx.spawn(async move |this, cx| {
            let there = asked.await;
            this.update(cx, |this, cx| {
                this.camera = Some(there);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn shooting(&self) -> bool {
        self.shot.is_some()
    }

    /// The desktop shows its own window, in which the user chooses what is on it, or that there is none.
    pub fn shoot(&mut self, cx: &mut Context<Self>) {
        if self.shot.is_some() {
            return;
        }
        self.tray.quiet();
        let (tell, told) = mpsc::channel();
        let portal = self.portal.clone();
        // the choice can take minutes, for which no thread that others need is held
        thread::spawn(move || tell.send(take_screenshot(&*portal)).ok());
        self.shot = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let taken = match told.try_recv() {
                    Ok(taken) => taken,
                    Err(TryRecvError::Empty) => continue,
                    Err(TryRecvError::Disconnected) => Ok(None),
                };
                this.update(cx, |this, cx| {
                    this.shot = None;
                    if let Some(taken) = taken.transpose() {
                        let key = this.tray.put(String::new(), cx.focus_handle());
                        let taken = taken.map(|shot| (shot.attachment, Some(shot.left_at)));
                        this.tray.done(key, taken);
                        this.show_files(cx);
                    }
                    cx.notify();
                })
                .ok();
                return;
            }
        }));
        cx.notify();
    }

    pub fn take_out(&mut self, key: u64, cx: &mut Context<Self>) -> Option<FocusHandle> {
        let next = self.tray.remove(key);
        self.show_files(cx);
        cx.notify();
        next
    }

    pub(super) fn take_back(&mut self, cx: &mut Context<Self>) {
        if let Some(talking) = &mut self.talking {
            self.talk.give_back(std::mem::take(&mut talking.back));
            let files = std::mem::take(&mut talking.files_back);
            self.tray.put_back(files, || cx.focus_handle());
        }
        self.show_files(cx);
    }

    pub fn small(&self, file: &Attachment) -> Option<&Entity<Picture>> {
        self.small.get(&place(file)?)
    }

    /// Keeps a small picture for each one that can be seen, and lets go of the others.
    fn show_files(&mut self, cx: &mut Context<Self>) {
        let sent = self.talking.iter().flat_map(|t| t.assist.items());
        let sent = sent.filter_map(|item| match &item.body {
            Body::Sent { attached, .. } => Some(attached),
            _ => None,
        });
        let sent = sent.flatten().filter_map(|file| file.kept.as_ref());
        let mut before = std::mem::take(&mut self.small);
        for file in self.tray.files().chain(sent) {
            let (Some(place), Some(bytes)) = (place(file), file.thumbnail()) else {
                continue;
            };
            self.small.entry(place).or_insert_with(|| {
                let known = before.remove(&place);
                known.unwrap_or_else(|| cx.new(|cx| Picture::new("image/png", bytes.clone(), true, cx)))
            });
        }
    }

    pub fn change(&mut self, change: impl FnOnce(&mut Assist), cx: &mut Context<Self>) {
        if let Some(talking) = &mut self.talking {
            change(&mut talking.assist);
            talking.unsaved = true;
            talking.take_back();
            self.take_back(cx);
            cx.notify();
        }
    }

    /// Back to what is sent first, to be read again: nothing starts by itself.
    pub fn again(&mut self, cx: &mut Context<Self>) {
        let Some(talking) = &self.talking else { return };
        let offer = Offer {
            problem: None,
            ..talking.offer.clone()
        };
        let files = talking
            .first_files
            .iter()
            .filter(|file| !self.tray.files().any(|f| f == *file));
        let files = files.cloned().collect();
        self.offer = Some(offer);
        self.tray.put_back(files, || cx.focus_handle());
        self.show_files(cx);
        cx.notify();
    }

    /// For a new question. Files that wait at its field go along; those of a message to who still runs do not.
    pub fn make_room(&mut self, cx: &mut Context<Self>) {
        let kept = self
            .only_waits()
            .then(|| (std::mem::take(&mut self.tray), self.shot.take()));
        self.clear(cx);
        if let Some((tray, shot)) = kept {
            (self.tray, self.shot) = (tray, shot);
            self.tray.quiet();
            self.show_files(cx);
        }
    }

    /// Ends whatever runs, and forgets it.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.end_talking();
        self.offer = None;
        self.talk.words = SharedString::default();
        self.tray.clear();
        self.shot = None;
        self.small.clear();
        cx.notify();
    }

    /// The one that is asked now; others wait until it is answered.
    pub fn open_card(&self) -> Option<&Card> {
        self.talking.as_ref()?.open_cards().next()
    }

    pub fn open_cards(&self) -> usize {
        self.talking.as_ref().map_or(0, |t| t.open_cards().count())
    }

    pub fn unfinished(&self) -> Option<&'static str> {
        self.talking_anywhere()?.unfinished()
    }

    pub fn talking_anywhere(&self) -> Option<&Talking> {
        let aside = self.aside.iter().find_map(|a| a.talking.as_ref());
        self.talking.as_ref().or(aside)
    }

    /// What closing a window would end or leave behind, also while the assistant only works.
    pub fn would_lose(&self) -> Option<AtWork> {
        let talking = self.talking_anywhere()?;
        let name = &talking.assist.name;
        let (why, now) = match talking.unfinished() {
            Some(why) if talking.has_open_card() => (why.into(), "A question still waits for your answer".into()),
            Some(why) => (why.into(), "A command is still running".into()),
            None if talking.working() => (
                format!("{name} is still working. It is ended too, and what it has not said yet is lost.").into(),
                format!("{name} is still working"),
            ),
            None => return None,
        };
        Some(AtWork {
            why,
            goes_on: format!("{now}. The talk goes on in the main window of sysman, under Ask.").into(),
        })
    }

    #[cfg(debug_assertions)]
    pub fn wait_with(&mut self, files: Vec<Attachment>, cx: &mut Context<Self>) {
        self.camera = Some(true);
        self.tray.put_back(files, || cx.focus_handle());
        self.show_files(cx);
    }

    #[cfg(any(test, debug_assertions))]
    pub fn made_up(&mut self, scene: &'static str, asked: &Asked, cx: &mut Context<Self>) {
        use crate::data::assist::made_up;
        self.find = match scene {
            _ if crate::ui::assistants::scene::scene().is_some() => crate::ui::assistants::scene::choices,
            "none" => Vec::new,
            _ => made_up::choices,
        };
        self.found = Some((self.find)());
        self.choices = self.found.clone();
        self.gather(cx);
        let of = if scene.contains("before") { "talk" } else { scene };
        self.start = Box::new(move |choice, first, files, _| {
            let mut talk = made_up::talk(of, first, &files);
            talk.name = choice.name.to_owned();
            Ok(talk)
        });
        self.portal = Arc::new(NoDesktop(true));
        self.camera = Some(true);
        if made_up::SCENES.contains(&scene) {
            self.offer(asked, cx);
        }
        if !scene.contains("before") {
            self.send(cx);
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
        self.made_up_files(scene, cx);
        cx.notify();
    }

    #[cfg(any(test, debug_assertions))]
    fn made_up_files(&mut self, scene: &str, cx: &mut Context<Self>) {
        use crate::data::assist::made_up;
        let mut text = None;
        match scene {
            "files" | "files-refused" => {
                self.sees.insert("Marlo", true);
                text = Some("This is what the settings show, and what the headset's program wrote");
            }
            "no-pictures" => {
                if let Some(talking) = &mut self.talking {
                    talking.assist.name = "Fennel".into();
                }
                self.sees.insert("Marlo", false);
                text = Some("The settings say “No output device”");
            }
            "files-before" => _ = self.sees.remove("Marlo"),
            "files-many" => _ = self.sees.insert("Marlo", true),
            "files-reading" => {
                self.tray
                    .put("moss-headset-setup-and-volume-helper.log".into(), cx.focus_handle());
            }
            _ => return,
        }
        let files = made_up::files().into_iter().cycle();
        let files = files.take(match scene {
            "files-many" => 7,
            "files-reading" => 1,
            _ => 2,
        });
        self.tray.put_back(files.collect(), || cx.focus_handle());
        if scene == "files-refused" {
            let gone = |name: &str| Source::File(format!("/nowhere/{name}").into());
            self.tray.refused = [Source::File("/etc".into()), gone("volume-before-the-update.txt")]
                .into_iter()
                .filter_map(|source| source.read().err())
                .collect();
        }
        if let Some(text) = text.filter(|_| self.talking.is_some()) {
            self.talk.words = text.into();
        }
        self.show_files(cx);
    }
}

fn place(file: &Attachment) -> Option<usize> {
    file.thumbnail().map(|bytes| bytes.as_ptr() as usize)
}

fn share(was: Duration, now: Duration, took: Duration) -> f64 {
    let processors = std::thread::available_parallelism().map_or(1, usize::from);
    now.saturating_sub(was).as_secs_f64() / took.as_secs_f64().max(0.1) / processors as f64
}
