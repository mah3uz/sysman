mod act;
mod address;
mod attach;
mod back;
mod card;
mod desk;
mod edit;
mod first;
mod later;
#[cfg(any(test, debug_assertions, feature = "test-support"))]
pub mod made_up;
mod own;
mod portal;
mod programs;
mod rights;
mod run;
mod shell;
mod sight;
mod source;
#[cfg(any(test, feature = "test-support"))]
pub mod tests;
mod text;
mod words;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Instant;

use super::agent::message::masked;
use super::agent::{self, Answer as Reply, Held, Launch, Message, Missing, Quote, Talk, Use, tree};
use super::cause::{self, Answer, Start};
use super::router::{self, Way as NetworkWay};
pub use attach::{Attachment, Attachments, MOST_FILES};
#[cfg(any(test, feature = "test-support"))]
pub use back::KEPT_INSTEAD;
use back::Kept;
pub use back::{forget_texts, kept_texts};
use card::Mask;
pub use card::{About, Card, CardState, Fact, FileChange, Way, What};
pub use desk::StepItem;
use desk::{Begin, News, Stops, Unasked};
pub use first::{Shared, also_sent, first_message, report};
pub use own::{How, OwnFiles, Written};
pub use portal::{DesktopPortal, Portal, local, take_screenshot};
use run::Running;
pub use run::{End, Outcome};
pub use words::{Limit, Matter, Notice, answered, limits, outcome};

const NEWS_AHEAD: usize = 256;
const NEWS_AT_ONCE: usize = 512;
const KEPT_BYTES: usize = 8 << 20;
const KEPT_ITEMS: usize = 2000;
const WORDS_BYTES: usize = 256 * 1024;
/// Of all messages that wait or came back, and once more of those that were sent: two of the largest.
const ATTACHED_BYTES: usize = 32 << 20;

/// An assistant that is on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub name: &'static str,
    /// Who gets what is sent. `None` when the user chose that in the assistant.
    pub maker: Option<&'static str>,
    launch: Result<Launch, Notice>,
}

impl Choice {
    pub fn of(found: agent::Agent) -> Self {
        let name = found.name;
        let maker = match name {
            "Claude" => Some("Anthropic"),
            "Codex" => Some("OpenAI"),
            "Gemini" => Some("Google"),
            _ => None,
        };
        let launch = found.hosting.map_err(|missing| match missing {
            Missing::Adapter(program) => Notice::new(
                format!("{name} needs one more program"),
                format!(
                    "Install {program}, which lets {name} work inside other programs. sysman then finds it by itself."
                ),
            ),
            Missing::Newer(_) => Notice::new(
                format!("This {name} is too old"),
                format!(
                    "sysman works with version {} and newer. Update {name}, then come back.",
                    agent::oldest(name)
                ),
            ),
            Missing::Hold => Notice::new(
                format!("{name} can't be used on this version of Linux"),
                format!(
                    "{name} only asks first where Linux can hold it back, and this version can't. A newer one can."
                ),
            ),
            Missing::NotTried => Notice::new(
                format!("{name} does not work inside sysman yet"),
                format!("You can copy what sysman found and give it to {name} in a terminal."),
            ),
            Missing::Unasked => Notice::new(
                format!("{name} was not asked for its version yet"),
                format!("Only some versions of {name} work with sysman. Ask finds out once you use it."),
            ),
        });
        Self { name, maker, launch }
    }

    /// Why it can't be used here, if so.
    pub fn problem(&self) -> Option<&Notice> {
        self.launch.as_ref().err()
    }

    /// Who gets what is sent, in the middle of a sentence.
    pub fn reader(&self) -> String {
        first::reader(self.name, self.maker)
    }

    /// What leaves this computer and who gets it. To be shown before the first message is sent.
    pub fn shared(&self) -> Vec<Shared> {
        first::shared(self.name, self.maker, &agent::held())
    }
}

/// Blocks, for seconds on a slow computer. Empty when there is none.
pub fn choices() -> Vec<Choice> {
    agent::find().into_iter().map(Choice::of).collect()
}

pub fn none_found() -> Notice {
    Notice::new(
        "There is no assistant on this computer",
        "sysman works without one. Once Claude, Codex, Gemini, OpenCode or goose is installed, sysman finds it by itself.",
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// All that was sent to the assistant, by the user or by sysman itself.
    Sent {
        text: String,
        by_user: bool,
        attached: Vec<Attached>,
    },
    Words(Words),
    Step(StepItem),
    Card(Card),
    /// What sysman found when it looked again.
    Found(Box<Answer>),
    Notice(Notice),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attached {
    pub name: String,
    pub size: String,
    pub is_picture: bool,
    /// To be looked at again. Of old ones only the name is left.
    pub kept: Option<Attachment>,
}

/// A message as the user wrote it, to be changed and sent again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub text: String,
    pub attached: Attachments,
    untold: Vec<(String, Vec<Quote>)>,
}

/// A message that the assistant has not finished with.
struct Waiting {
    number: u64,
    /// Of its item.
    key: u64,
    by_user: bool,
    draft: Draft,
}

/// What the assistant writes. Only text: a picture or a link in it is not to be loaded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Words {
    pub text: String,
    sure: usize,
    paragraph: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Stays the same while others come and go.
    pub key: u64,
    pub body: Body,
}

impl Item {
    fn bytes(&self) -> usize {
        match &self.body {
            Body::Sent { text, .. } => text.len(),
            Body::Words(words) => words.text.len(),
            Body::Step(step) => step.bytes(),
            Body::Card(card) => card.bytes(),
            Body::Found(_) | Body::Notice(_) => size_of::<Answer>(),
        }
    }

    fn may_go(&self) -> bool {
        !matches!(&self.body, Body::Card(card) if is_active(&card.state) || card.mask != Mask::Done)
    }
}

fn is_active(state: &CardState) -> bool {
    matches!(state, CardState::Open) || is_under_way(state)
}

fn is_under_way(state: &CardState) -> bool {
    matches!(state, CardState::Taking | CardState::Running(_) | CardState::TakingBack)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Starting,
    Working,
    /// It waits for the user to write something.
    Idle,
    Ended(Ending),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ending {
    /// `None` when the user ended it.
    pub notice: Option<Notice>,
    /// When false, something that it started may still be running.
    pub gone: bool,
    pub own: OwnFiles,
}

/// To be read off the screen's thread. Two readings give the share of a processor.
#[derive(Debug, Clone)]
pub struct Meter(Vec<i32>);

impl Meter {
    pub fn read(&self) -> Option<Use> {
        self.0
            .iter()
            .filter_map(|&keeper| tree::usage(keeper))
            .reduce(|a, b| Use {
                programs: a.programs + b.programs,
                memory_bytes: a.memory_bytes + b.memory_bytes,
                processor: a.processor + b.processor,
            })
    }
}

type Look = fn(&Start, &AtomicBool) -> Answer;

/// Nothing here waits: call [`Assist::poll`] about ten times a second until [`Assist::over`]. Dropping it ends all of it.
pub struct Assist {
    pub name: String,
    state: State,
    held: Option<Held>,
    items: VecDeque<Item>,
    left_out: bool,
    next_key: u64,
    talk: Option<Talk>,
    closed: bool,
    news: Receiver<News>,
    teller: SyncSender<News>,
    /// To be sent as soon as the assistant runs.
    first: Option<(Message, Waiting)>,
    /// What is attached stays here until it has finished with the message.
    ahead: VecDeque<Waiting>,
    returned: Vec<Draft>,
    /// The user stopped it, so sysman does not set it going again by itself.
    stopped: bool,
    /// For its next message.
    untold: Vec<(String, Vec<Quote>)>,
    runs: HashMap<u64, Running>,
    /// The way back from changes to files, by the number of the card.
    kept: HashMap<u64, Kept>,
    /// Two changes at once could meet at one file.
    one: Arc<Mutex<()>>,
    stops: Stops,
    /// Steps that were asked about in a card.
    carded: HashSet<String>,
    about: Start,
    look: Look,
    looking: Option<Arc<AtomicBool>>,
}

impl Assist {
    /// To be called only after the user chose this assistant, saw [`Choice::shared`] and read `first`.
    pub fn start(choice: &Choice, first: &str, about: Start) -> Result<Self, Notice> {
        let launch = choice.launch.clone()?;
        let begin = Begin {
            name: choice.name.to_owned(),
            reader: first::reader(choice.name, choice.maker),
            // The others may use a model on this computer.
            needs_network: choice.maker.is_some(),
            online: || router::route().way != NetworkWay::Nowhere,
            own: launch.own.clone(),
            open: Box::new(move || Talk::start(&launch)),
            longest: run::LONGEST,
            kept: back::folder(),
        };
        let look: Look = |about, cancel| cause::find(about, cancel, &mut |_| {});
        Ok(Self::begin(begin, first, about, look))
    }

    /// As [`Assist::start`]. Whether it takes pictures is not known yet: if not, the message comes back.
    pub fn start_with(choice: &Choice, first: &str, attached: Attachments, about: Start) -> Result<Self, Notice> {
        let mut assist = Self::start(choice, first, about)?;
        assist.attach_to_first(first, attached);
        Ok(assist)
    }

    fn attach_to_first(&mut self, text: &str, attached: Attachments) {
        if attached.is_empty() {
            return;
        }
        if let Some(Body::Sent { attached: shown, .. }) = self.items.front_mut().map(|item| &mut item.body) {
            *shown = names(&attached);
        }
        self.first = self.first.take().map(|(message, mut waiting)| {
            waiting.draft.text = text.to_owned();
            waiting.draft.attached = attached;
            (message.with_parts(waiting.draft.attached.parts()), waiting)
        });
        self.keep_the_last_files();
    }

    fn begin(begin: Begin, first: &str, about: Start, look: Look) -> Self {
        let (teller, news) = mpsc::sync_channel(NEWS_AHEAD);
        let draft = Draft {
            text: first.to_owned(),
            attached: Attachments::default(),
            untold: vec![],
        };
        let first = Message::new(first);
        let mut assist = Self {
            name: begin.name.clone(),
            state: State::Starting,
            held: None,
            items: VecDeque::new(),
            left_out: false,
            next_key: 0,
            talk: None,
            closed: false,
            news,
            teller: teller.clone(),
            first: None,
            ahead: VecDeque::new(),
            returned: vec![],
            stopped: false,
            untold: vec![],
            runs: HashMap::new(),
            kept: HashMap::new(),
            one: Arc::default(),
            stops: Stops::default(),
            carded: HashSet::new(),
            about,
            look,
            looking: None,
        };
        assist.hand_over(first, true, draft);
        let (stops, one) = (assist.stops.clone(), assist.one.clone());
        thread::spawn(move || desk::serve(begin, stops, one, &teller));
        assist
    }

    /// Takes in what happened since. True when there is something new to draw.
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        for _ in 0..NEWS_AT_ONCE {
            let Ok(news) = self.news.try_recv() else {
                break;
            };
            self.hear(news);
            any = true;
        }
        if any {
            self.go_on();
            self.forget();
        }
        any
    }

    pub fn items(&self) -> impl DoubleEndedIterator<Item = &Item> + ExactSizeIterator {
        self.items.iter()
    }

    /// The oldest items were left out to save memory.
    pub fn left_out(&self) -> bool {
        self.left_out
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// Everything has ended and nothing more will come.
    pub fn over(&self) -> bool {
        matches!(self.state, State::Ended(_)) && self.looking.is_none() && !self.items.iter().any(|item| !item.may_go())
    }

    /// Known once it runs; before that see [`agent::held`].
    pub fn held(&self) -> Option<&Held> {
        self.held.as_ref()
    }

    pub fn meter(&self) -> Meter {
        let talk = self.talk.iter().map(Talk::keeper);
        Meter(talk.chain(self.runs.values().map(|run| run.keeper)).collect())
    }

    pub fn say(&mut self, text: &str) {
        if text.trim().is_empty() || !self.takes_messages() {
            return;
        }
        self.stopped = false;
        self.send(Some(text), Attachments::default());
    }

    /// Not while the first one waits for the assistant to start. After a stop, another can take its place.
    fn takes_messages(&self) -> bool {
        self.talk.is_some() || self.state == State::Starting && self.first.is_none() && !self.closed
    }

    /// `None` until the assistant has said it.
    pub fn takes_pictures(&self) -> Option<bool> {
        self.talk.as_ref().and_then(Talk::takes_pictures)
    }

    /// Sends all of it or nothing: what is not sent is given back with the reason.
    pub fn say_with(&mut self, text: &str, attached: Attachments) -> Result<(), (Attachments, Notice)> {
        let not_sent = |text: &str| Notice::new("Your message was not sent", text);
        let notice = if !self.takes_messages() {
            not_sent(&format!("{} is not running.", self.name))
        } else if attached.has_pictures() && self.takes_pictures() == Some(false) {
            no_pictures(&self.name)
        } else if self.attached_bytes() + attached.bytes() > ATTACHED_BYTES {
            not_sent("The files of the messages before it are still waiting. Try again when they have been answered.")
        } else {
            if attached.is_empty() {
                self.say(text);
            } else {
                self.stopped = false;
                self.send(Some(text), attached);
            }
            return Ok(());
        };
        Err((attached, notice))
    }

    /// What was not sent or failed, the oldest first. To be asked after each [`Assist::poll`] and [`Assist::stop`].
    pub fn take_back(&mut self) -> Option<Draft> {
        if self.returned.is_empty() {
            return None;
        }
        let mut draft = self.returned.remove(0);
        // Told with the next message of the user, which may be this one.
        self.untold.splice(..0, std::mem::take(&mut draft.untold));
        Some(draft)
    }

    fn attached_bytes(&self) -> usize {
        let first = self.first.iter().map(|(_, waiting)| waiting);
        let waiting = first.chain(&self.ahead).map(|waiting| &waiting.draft);
        waiting.chain(&self.returned).map(|draft| draft.attached.bytes()).sum()
    }

    /// Only for a card that is open. A second yes to it does nothing.
    pub fn allow(&mut self, id: u64) {
        let Some(talk) = &self.talk else {
            return;
        };
        let Some(card) = open_card(&mut self.items, id) else {
            return;
        };
        match card.way {
            Way::Sysman => {
                talk.take(id);
                card.state = CardState::Taking;
            }
            Way::Agent => {
                talk.answer(id, Reply::AllowOnce);
                card.state = CardState::Allowed;
            }
            Way::You { .. } | Way::Nobody(_) => return,
        }
        mask(card, &self.teller);
    }

    /// The user did it in a terminal. sysman then looks again and tells the assistant what it found.
    pub fn did(&mut self, id: u64) {
        let (Some(talk), Some(card)) = (&self.talk, open_card(&mut self.items, id)) else {
            return;
        };
        if matches!(card.way, Way::You { .. }) {
            talk.take(id);
            card.state = CardState::Taking;
            mask(card, &self.teller);
        }
    }

    pub fn refuse(&mut self, id: u64) {
        let (Some(talk), Some(card)) = (&self.talk, open_card(&mut self.items, id)) else {
            return;
        };
        talk.answer(id, Reply::No);
        card.state = CardState::Refused;
        card.can_take_back = false;
        mask(card, &self.teller);
        if let Way::Nobody(why) = card.way {
            let text = format!("sysman can't do what you asked for: {why} Ask for it in another way, or explain it.");
            let quotes = vec![asked_for(card)];
            self.untold.push((text, quotes));
        }
    }

    /// Ends the command of this card. Right after the yes too, when it may not have started yet.
    pub fn stop_command(&mut self, id: u64) {
        let state = card_of(&mut self.items, id).map(|card| &card.state);
        if matches!(state, Some(CardState::Taking | CardState::Running(_))) {
            self.stops.add(id);
        }
        if let Some(run) = self.runs.get(&id) {
            run.stop();
        }
    }

    /// Puts the files of this card back as they were before. Also after the end: then poll again until [`Assist::over`].
    pub fn put_back(&mut self, id: u64) {
        let (Some(card), Some(kept)) = (card_of(&mut self.items, id), self.kept.remove(&id)) else {
            return;
        };
        card.can_take_back = false;
        card.state = CardState::TakingBack;
        let (one, teller) = (self.one.clone(), self.teller.clone());
        thread::spawn(move || {
            let _one = one.lock().unwrap_or_else(PoisonError::into_inner);
            teller.send(News::TakenBack(id, kept.take_back())).ok();
        });
    }

    /// Also before it runs. What waits comes back; a command that was allowed goes on, see [`Assist::stop_command`].
    pub fn stop(&mut self) {
        self.stopped = true;
        if let Some(talk) = &self.talk {
            talk.stop();
        } else if let Some((_, waiting)) = self.first.take() {
            self.not_sent(waiting);
        }
    }

    fn not_sent(&mut self, mut waiting: Waiting) {
        self.items.retain(|item| item.key != waiting.key);
        self.untold.splice(..0, std::mem::take(&mut waiting.draft.untold));
        if waiting.by_user {
            self.returned.push(waiting.draft);
        }
    }

    /// sysman answers the question once more, as things are now.
    pub fn look_again(&mut self) {
        if self.looking.is_some() || self.closed {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.looking = Some(cancel.clone());
        let (about, look, teller) = (self.about.clone(), self.look, self.teller.clone());
        thread::spawn(move || _ = teller.send(News::Looked(Box::new(look(&about, &cancel)))));
    }

    /// Ends the assistant and all that runs for it, and starts nothing more. How that went comes with [`State::Ended`].
    pub fn close(&mut self) {
        self.closed = true;
        self.stops.all();
        self.talk = None;
        self.first = None;
        self.runs.clear();
        self.untold.clear();
        self.ahead.clear();
        self.returned.clear();
        if let Some(looking) = self.looking.take() {
            looking.store(true, Ordering::Relaxed);
        }
    }

    fn push(&mut self, body: Body) {
        let key = self.next_key;
        self.next_key += 1;
        self.items.push_back(Item { key, body });
    }

    fn send(&mut self, by_user: Option<&str>, attached: Attachments) {
        let untold = std::mem::take(&mut self.untold);
        let draft = Draft {
            text: by_user.unwrap_or_default().to_owned(),
            attached,
            untold: untold.clone(),
        };
        let (texts, quotes): (Vec<_>, Vec<_>) = untold.into_iter().unzip();
        let text = by_user.map(str::to_owned).into_iter().chain(texts).collect::<Vec<_>>();
        let message = Message::with_quotes(&text.join("\n\n"), &quotes.concat());
        self.hand_over(message, by_user.is_some(), draft);
    }

    fn hand_over(&mut self, message: Message, by_user: bool, draft: Draft) {
        let waiting = Waiting {
            number: 0,
            key: self.next_key,
            by_user,
            draft,
        };
        self.push(Body::Sent {
            text: message.as_str().to_owned(),
            by_user,
            attached: names(&waiting.draft.attached),
        });
        self.keep_the_last_files();
        let message = message.with_parts(waiting.draft.attached.parts());
        self.first = Some((message, waiting));
        self.pass_on();
        if self.state == State::Idle {
            self.state = State::Working;
        }
    }

    fn pass_on(&mut self) {
        let Some(talk) = &self.talk else {
            return;
        };
        if let Some((message, mut waiting)) = self.first.take() {
            waiting.number = talk.say(message);
            self.ahead.push_back(waiting);
        }
    }

    /// Tells the assistant how it went, once nothing is on its way any more.
    fn go_on(&mut self) {
        let waits = self.looking.is_some()
            || self
                .items
                .iter()
                .any(|item| matches!(&item.body, Body::Card(card) if is_under_way(&card.state)));
        if self.state == State::Idle && !self.stopped && !waits && !self.untold.is_empty() {
            self.send(None, Attachments::default());
        }
    }

    fn turn_over(&mut self) -> Option<Draft> {
        let done = self.ahead.pop_front();
        self.state = self.awake();
        done.map(|done| done.draft).filter(|draft| !draft.attached.is_empty())
    }

    fn awake(&self) -> State {
        if self.ahead.is_empty() {
            State::Idle
        } else {
            State::Working
        }
    }

    fn hear(&mut self, news: News) {
        match news {
            News::Started(talk) => {
                if !self.closed {
                    self.talk = Some(talk);
                    self.pass_on();
                }
            }
            News::Ready(held) => {
                self.held = Some(held);
                self.state = self.awake();
            }
            News::Text { paragraph, sure, rest } => self.words(paragraph, &sure, &rest),
            News::Step(step) => self.step(step),
            News::Card(card, step) => {
                self.carded.insert(step);
                self.push(Body::Card(*card));
            }
            News::Unasked(id, why) => {
                if let Some(talk) = &self.talk {
                    talk.answer(id, Reply::No);
                }
                let text = match why {
                    Unasked::Twice => {
                        "You asked for the same thing twice. The second question was refused without being shown, and the \
                         answer to the first counts for both."
                    }
                    Unasked::TooMany => {
                        "You asked too much at once: only five questions can be open. The others were refused without being \
                         shown. Ask again for what is still needed, one after the other."
                    }
                    Unasked::TooLarge => {
                        "One of your questions was too large to be shown and was refused. Ask for less at once."
                    }
                };
                if !self.untold.iter().any(|(told, _)| told == text) {
                    self.untold.push((text.to_owned(), vec![]));
                }
            }
            News::Repeats(id, yes) => {
                if let Some(card) = open_card(&mut self.items, id) {
                    card.repeats(yes);
                }
            }
            News::Masked(id, note, what) => {
                if let Some(card) = card_of(&mut self.items, id) {
                    (card.note, card.what, card.mask) = (note, Arc::new(*what), Mask::Done);
                }
            }
            News::Closed(id) => self.close_card(id),
            News::Taken(id) => {
                let Some(card) = card_of(&mut self.items, id) else {
                    return;
                };
                if card.way == Way::Sysman {
                    card.state = CardState::Running(Instant::now());
                } else {
                    self.user_did(id);
                }
            }
            News::Running(id, running) => {
                let runs = card_of(&mut self.items, id).is_some_and(|card| matches!(card.state, CardState::Running(_)));
                if runs && !self.closed {
                    if self.stops.has(id) {
                        running.stop();
                    }
                    self.runs.insert(id, running);
                }
            }
            News::Done(id, outcome) => {
                self.runs.remove(&id);
                let text = words::told_outcome(&outcome);
                let output = Quote {
                    from: "what the command printed".to_owned(),
                    text: outcome.output.clone(),
                };
                self.finish(id, CardState::Done(outcome), text, Some(output));
            }
            News::Changed(id, files, why, kept) => {
                let text = match why {
                    None => {
                        "The user allowed it, and sysman did it once: what you asked for is in the file now. You were \
                             told no only so that it is not done twice: do not do it again."
                            .to_owned()
                    }
                    Some(why) if files.is_empty() => {
                        format!("The user allowed it, but sysman could not do it: {why} Read it again.")
                    }
                    Some(why) => format!("The user allowed it, but sysman did only a part of it: {why}"),
                };
                let changed = Quote {
                    from: "the list of files that were changed".to_owned(),
                    text: files.join("\n"),
                };
                self.finish(id, CardState::Changed(files, why), text, Some(changed));
                self.keep(id, kept);
            }
            News::TakenBack(id, back) => {
                if self.talk.is_some() && !back.files.is_empty() {
                    let text = "The user took back a change that sysman had made for you. These files are as they were \
                                before it. Do not make the change again unless the user asks for it.";
                    let files = Quote {
                        from: "the list of files that were put back".to_owned(),
                        text: back.files.join("\n"),
                    };
                    self.untold.push((text.to_owned(), vec![files]));
                }
                if let Some(card) = card_of(&mut self.items, id) {
                    card.state = CardState::TakenBack(back.files, back.why);
                }
                self.keep(id, back.rest);
            }
            News::Refused(notice) => self.push(Body::Notice(notice)),
            News::TurnOver(stop) => {
                self.turn_over();
                let notice = match stop {
                    agent::Stop::Limit => Notice::new(
                        format!("{} reached a limit of its own", self.name),
                        "Write “go on” if you want it to continue.",
                    )
                    .about(Matter::Limit),
                    agent::Stop::Refused => Notice::new(
                        format!("{} does not want to answer this", self.name),
                        "It may help to ask in other words.",
                    ),
                    agent::Stop::Finished | agent::Stop::Stopped => return,
                };
                self.push(Body::Notice(notice));
            }
            News::NotSent(number) => {
                if let Some(at) = self.ahead.iter().position(|waiting| waiting.number == number) {
                    if let Some(waiting) = self.ahead.remove(at) {
                        self.not_sent(waiting);
                    }
                    if self.state == State::Working {
                        self.state = self.awake();
                    }
                }
            }
            News::TurnFailed(notice) => {
                let draft = self.turn_over();
                let blind = self.takes_pictures() == Some(false);
                match draft {
                    None => self.push(Body::Notice(notice)),
                    Some(draft) => {
                        if blind && draft.attached.has_pictures() {
                            self.push(Body::Notice(no_pictures(&self.name)));
                        } else {
                            self.push(Body::Notice(notice));
                            self.push(Body::Notice(came_back(&self.name, draft.attached.has_pictures())));
                        }
                        self.returned.push(draft);
                        self.stopped = true;
                    }
                }
            }
            News::Looked(answer) => {
                if self.looking.take().is_none() {
                    return;
                }
                self.untold.push(first::found(&answer, "again just now"));
                self.push(Body::Found(answer));
            }
            News::Ended(notice, gone, own) => {
                self.talk = None;
                let ids = self.items.iter().filter_map(|item| match &item.body {
                    Body::Card(card) => Some(card.id),
                    _ => None,
                });
                let ids: Vec<_> = ids.collect();
                ids.into_iter().for_each(|id| self.close_card(id));
                self.untold.clear();
                let first = self.first.take().map(|(_, waiting)| waiting);
                let waiting = self.ahead.drain(..).chain(first).map(|waiting| waiting.draft);
                if notice.is_some() {
                    self.returned.extend(waiting.filter(|draft| !draft.attached.is_empty()));
                }
                self.state = State::Ended(Ending { notice, gone, own });
            }
        }
    }

    fn keep(&mut self, id: u64, kept: Option<Kept>) {
        if let Some(card) = card_of(&mut self.items, id) {
            card.can_take_back = kept.is_some();
            self.kept.extend(kept.map(|kept| (id, kept)));
        }
    }

    /// The question is gone. What was not begun by now is not done any more.
    fn close_card(&mut self, id: u64) {
        let Some(card) = card_of(&mut self.items, id) else {
            return;
        };
        card.state = match (&card.state, &card.way, &*card.what) {
            (CardState::Open, ..) => CardState::Closed,
            (CardState::Taking, Way::Sysman, What::Files(_)) => {
                CardState::Changed(vec![], Some("The question was closed before that."))
            }
            (CardState::Taking, Way::Sysman, _) => {
                CardState::Done(Outcome::not_started("the question was closed before that"))
            }
            (CardState::Taking, ..) => return self.user_did(id),
            _ => return,
        };
        card.can_take_back = false;
        mask(card, &self.teller);
    }

    fn user_did(&mut self, id: u64) {
        let Some(card) = card_of(&mut self.items, id) else {
            return;
        };
        card.state = CardState::YouDid;
        let text = "This needed more than sysman can do. The user says that they did it themselves in a terminal. sysman did \
                    not see what it printed.";
        let quotes = vec![asked_for(card)];
        self.untold.push((text.to_owned(), quotes));
        self.look_again();
    }

    fn finish(&mut self, id: u64, state: CardState, text: String, quote: Option<Quote>) {
        if let Some(card) = card_of(&mut self.items, id) {
            card.state = state;
            let quotes = [asked_for(card)].into_iter().chain(quote);
            let quotes = quotes.filter(|q| !q.text.is_empty()).collect();
            self.untold.push((text, quotes));
        }
    }

    fn words(&mut self, paragraph: u64, sure: &str, rest: &str) {
        let last = self.items.iter_mut().rev().find_map(|item| match &mut item.body {
            Body::Words(words) => Some(words),
            _ => None,
        });
        match last.filter(|words| words.paragraph == paragraph) {
            Some(words) => {
                if words.text.len() < WORDS_BYTES {
                    words.text.truncate(words.sure);
                    words.text.push_str(sure);
                    words.sure = words.text.len();
                    words.text.push_str(rest);
                }
            }
            None => self.push(Body::Words(Words {
                text: format!("{sure}{rest}"),
                sure: sure.len(),
                paragraph,
            })),
        }
    }

    fn step(&mut self, step: StepItem) {
        use agent::State::{Done, Failed, Waiting};
        let known = self.items.iter_mut().rev().find_map(|item| match &mut item.body {
            Body::Step(known) if known.id == step.id => Some(known),
            _ => None,
        });
        let finished = |step: &StepItem| matches!(step.state, Done | Failed);
        match known {
            Some(known) if !finished(known) || finished(&step) => *known = step,
            // The card tells how it went. That the agent did it in spite of a no is another matter.
            _ if self.carded.contains(&step.id) && matches!(step.state, Failed | Waiting) => {}
            _ => self.push(Body::Step(step)),
        }
    }

    fn keep_the_last_files(&mut self) {
        let mut bytes = 0;
        for item in self.items.iter_mut().rev() {
            let Body::Sent { attached, .. } = &mut item.body else {
                continue;
            };
            for file in attached.iter_mut().rev() {
                bytes += file.kept.as_ref().map_or(0, Attachment::bytes);
                file.kept.take_if(|_| bytes > ATTACHED_BYTES);
            }
        }
    }

    fn forget(&mut self) {
        let mut bytes: usize = self.items.iter().map(Item::bytes).sum();
        while bytes > KEPT_BYTES || self.items.len() > KEPT_ITEMS {
            let last = self.items.len().saturating_sub(1);
            let Some(at) = self.items.iter().position(Item::may_go).filter(|&at| at < last) else {
                return;
            };
            bytes -= self.items.remove(at).map_or(0, |item| item.bytes());
            self.left_out = true;
        }
    }
}

/// Not on the thread of the screen, since a large card takes a while.
fn mask(card: &mut Card, teller: &SyncSender<News>) {
    if let Way::You { copy, .. } = &mut card.way {
        *copy = None;
    }
    if card.mask != Mask::No {
        return;
    }
    card.mask = Mask::OnItsWay;
    let (id, note, what, teller) = (card.id, card.note.clone(), card.what.clone(), teller.clone());
    thread::spawn(move || {
        let note = note.as_deref().map(masked);
        teller.send(News::Masked(id, note, Box::new(what.answered()))).ok();
    });
}

fn names(attached: &Attachments) -> Vec<Attached> {
    let name = |a: &Attachment| Attached {
        name: a.name().to_owned(),
        size: a.size().to_owned(),
        is_picture: a.is_picture(),
        kept: Some(a.clone()),
    };
    attached.iter().map(name).collect()
}

fn no_pictures(name: &str) -> Notice {
    Notice::new(
        format!("{name} can't look at pictures"),
        "Your message was not sent. Send it without the picture and write what is on it instead.",
    )
}

fn came_back(name: &str, pictures: bool) -> Notice {
    let text = if pictures {
        "You can send it again. If it fails again, leave out the pictures: not every model can look at them."
    } else {
        "You can send it again, or leave out a file."
    };
    Notice::new(format!("{name} did not answer your message with the files"), text)
}

impl Drop for Assist {
    fn drop(&mut self) {
        self.close();
    }
}

fn card_of(items: &mut VecDeque<Item>, id: u64) -> Option<&mut Card> {
    items.iter_mut().rev().find_map(|item| match &mut item.body {
        Body::Card(card) if card.id == id => Some(card),
        _ => None,
    })
}

fn open_card(items: &mut VecDeque<Item>, id: u64) -> Option<&mut Card> {
    card_of(items, id).filter(|card| card.state == CardState::Open)
}

fn asked_for(card: &Card) -> Quote {
    let text = match &*card.what {
        What::Command { text, .. } => text.clone(),
        What::Files(changes) => changes.iter().map(|c| c.file.as_str()).collect::<Vec<_>>().join("\n"),
        What::Told { title, .. } => title.clone(),
    };
    Quote {
        from: "what you asked for".to_owned(),
        text,
    }
}
