use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{self, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use gpui::{App, AppContext, Context, Entity, FocusHandle, Global, PathPromptOptions, SharedString, Task};

use super::asking::Asking;
use super::tray::{self, Source, Tray};
use super::{Asked, AtWork, POLL, Question, Reply};
use crate::data::agent::{Message, Use};
use crate::data::assist::{
    self, Assist, Attachment, Attachments, Body, Card, CardState, Choice, Ending, Item, MOST_FILES, Matter, Notice,
    Portal, State, also_sent, first_message, take_screenshot,
};
use crate::data::cause::Start;
use crate::data::logs::now_us;
use crate::ui::widgets::picture::Picture;

const METER: Duration = Duration::from_secs(2);

pub type Starter = Box<dyn Fn(&Choice, &str, Attachments, Start) -> Result<Assist, Notice>>;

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
    pub first: String,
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
            // after an end, the first message is there again with a new start
            if self.ending().is_none() || draft.text != self.first {
                self.back.push(draft.text);
            }
            self.files_back.extend(draft.attached.iter().cloned());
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
    pub talk: Asking,
    /// `None` until it was looked for.
    choices: Option<Vec<Choice>>,
    looking: bool,
    pub find: fn() -> Vec<Choice>,
    pub start: Starter,
    pub offer: Option<Offer>,
    pub talking: Option<Talking>,
    pub tray: Tray,
    /// Which of them said that they look at pictures.
    sees: HashMap<&'static str, bool>,
    /// The small pictures of all files that are shown, by where their bytes are.
    small: HashMap<usize, Entity<Picture>>,
    pub portal: Arc<dyn Portal + Send + Sync>,
    /// `None` until the desktop was asked whether it takes screenshots.
    pub camera: Option<bool>,
    shot: Option<Task<()>>,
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
        talk: Asking::default(),
        choices: None,
        looking: false,
        // a test must never find or start a real one
        find: if cfg!(test) { Vec::new } else { assist::choices },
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
    });
    cx.set_global(Shared(new.clone()));
    new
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
        let Some(offer) = &mut self.offer else { return };
        let whole = offer.whole();
        if whole.is_empty() || offer.choice.problem().is_some() {
            return;
        }
        let sees = self.sees.get(offer.choice.name).copied();
        let Some(Ok(files)) = self.tray.to_send(sees) else {
            return;
        };
        match (self.start)(&offer.choice, &whole, files.clone(), offer.about.clone()) {
            Err(notice) => offer.problem = Some(notice),
            Ok(assist) => {
                let (choice, about) = (offer.choice.clone(), offer.about.clone());
                self.offer = None;
                self.tray.sent(sees);
                self.begin(assist, (whole, files), choice, about, cx);
            }
        }
        cx.notify();
    }

    fn begin(
        &mut self,
        assist: Assist,
        (first, first_files): (String, Attachments),
        choice: Choice,
        about: Start,
        cx: &mut Context<Self>,
    ) {
        let mut talking = Talking {
            assist,
            first,
            first_files,
            at_us: HashMap::new(),
            own: HashMap::new(),
            back: vec![],
            files_back: vec![],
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
        self.show_files(cx);
        self.listen(cx);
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

    fn listen(&mut self, cx: &mut Context<Self>) {
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let goes_on = this.update(cx, |this, cx| {
                    let Some(talking) = &mut this.talking else { return false };
                    let fresh = talking.tick();
                    let goes_on = !talking.assist.over();
                    if let Some(sees) = talking.assist.takes_pictures() {
                        this.sees.insert(talking.choice.name, sees);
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
            let talking = self.talking.as_ref().filter(|t| t.ending().is_none())?;
            Some(&talking.choice)
        })
    }

    pub fn takes_files(&self) -> bool {
        self.whom().is_some()
    }

    /// The name of who gets the next message, and who gets it with them.
    pub fn receiver(&self) -> Option<(String, String)> {
        let choice = self.whom()?;
        let talking = self.talking.as_ref().filter(|_| self.offer.is_none());
        let name = talking.map_or_else(|| choice.name.to_owned(), |t| t.assist.name.clone());
        Some((name, choice.reader()))
    }

    /// Whether who gets the next message looks at pictures. `None` when that is not known before it runs.
    pub fn sees(&self) -> Option<bool> {
        let name = self.whom()?.name;
        let talking = self.talking.as_ref().filter(|_| self.offer.is_none());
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
                let wanted = this.update(cx, |this, _| this.tray.has(key));
                if !wanted.unwrap_or(false) {
                    continue;
                }
                let read = cx.background_executor().spawn(async move { source.read() }).await;
                let told = this.update(cx, |this, cx| {
                    this.tray.done(key, read.map(|file| (file, None)));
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
                Ok(Ok(Some(paths))) if this.takes_files() => {
                    this.add(paths.into_iter().map(Source::File).collect(), cx);
                }
                Ok(Err(why)) => {
                    this.tray.refused = vec![Notice {
                        matter: Matter::Other,
                        title: "The desktop has no window to pick files".into(),
                        text: "You can still drag a file in here.".into(),
                        details: Some(why.to_string()),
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
                    if this.takes_files()
                        && let Some(taken) = taken.transpose()
                    {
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

    fn take_back(&mut self, cx: &mut Context<Self>) {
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
            talking.take_back();
            self.take_back(cx);
            cx.notify();
        }
    }

    /// Puts the files of a card back. That works after the end too, when nobody listens any more.
    pub fn put_back(&mut self, id: u64, cx: &mut Context<Self>) {
        self.change(|assist| assist.put_back(id), cx);
        self.listen(cx);
    }

    /// Back to what is sent first, to be read again: nothing starts by itself.
    pub fn again(&mut self, cx: &mut Context<Self>) {
        let Some(talking) = &self.talking else { return };
        let (first, choice) = (talking.first.clone(), talking.choice.clone());
        let files = talking
            .first_files
            .iter()
            .filter(|file| !self.tray.files().any(|f| f == *file));
        let files = files.cloned().collect();
        self.offer = Some(Offer::of(first, choice, talking.about.clone()));
        self.tray.put_back(files, || cx.focus_handle());
        self.show_files(cx);
        cx.notify();
    }

    /// Ends whatever runs, and forgets it.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        (self.offer, self.talking, self._poll, self._meter) = (None, None, None, None);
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

    /// Who gets what is sent.
    pub fn reader(&self) -> &'static str {
        let choice = self.talking.as_ref().map(|t| &t.choice);
        choice.map_or("it", |c| c.maker.unwrap_or(c.name))
    }

    pub fn unfinished(&self) -> Option<&'static str> {
        self.talking.as_ref()?.unfinished()
    }

    /// What closing a window would end or leave behind, also while the assistant only works.
    pub fn at_work(&self) -> Option<AtWork> {
        let talking = self.talking.as_ref()?;
        let name = &talking.assist.name;
        let (why, now) = match talking.unfinished() {
            Some(why) if self.open_card().is_some() => (why.into(), "A question still waits for your answer".into()),
            Some(why) => (why.into(), "A command that you allowed is still running".into()),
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

    #[cfg(any(test, debug_assertions))]
    pub fn made_up(&mut self, scene: &'static str, asked: &Asked, cx: &mut Context<Self>) {
        use crate::data::assist::made_up;
        self.choices = Some(if scene == "none" { vec![] } else { made_up::choices() });
        self.find = if scene == "none" { Vec::new } else { made_up::choices };
        let of = if scene.contains("before") { "talk" } else { scene };
        self.start = Box::new(move |_, first, files, _| Ok(made_up::talk(of, first, &files)));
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
