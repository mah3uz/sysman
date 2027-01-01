mod answer;
mod asking;
mod assistant;
mod cards;
pub mod cases;
mod changed;
mod connect;
mod earlier;
mod files;
mod flow;
mod history;
mod kept;
mod offer;
mod page;
#[cfg(debug_assertions)]
pub mod picture;
mod question;
mod shown;
mod so_far;
mod start;
mod talk;
#[cfg(test)]
mod tests;
mod tray;
mod written;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashSet};
use std::rc::Rc;
use std::time::Duration;

use async_channel::Receiver;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, ExternalPaths, Focusable, InteractiveElement, IntoElement,
    ParentElement, Pixels, Render, SharedString, Styled, Window, div, list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, InputState, Paste, TextareaState};
use gpui_component::scroll::ScrollableElement;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::data::cases::Match;
use crate::data::cause::{self, Cause, SinceYesterday, Start, Thing, only_changes};
use crate::data::insights::Insight;
use crate::data::live::Live;
use crate::data::logs::now_us;
use crate::data::units::{ActError, Id, Verb};
use crate::screens::processes::Icons;
use crate::ui::assistants::{Assistants, Connecting, assistants};
use crate::ui::context::Link;
use crate::ui::now::{Returned, Watch, cases_changed, follow, follow_cases};
use crate::ui::shell::Tab;
use crate::ui::theme::{rem_px, theme};
use crate::ui::views;
use crate::ui::widgets::app_icon::Own;
use crate::ui::widgets::button::{button, labelled, named};
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::hairline_top;
use crate::ui::widgets::layout::{place, stacked};
use crate::ui::widgets::permission::note;
use crate::ui::widgets::sidebar::{self, Sidebar, sidebar};
use crate::ui::widgets::text::announced;
use crate::ui::widgets::toolbar::{field, sidebar_button, toolbar};
use crate::ui::windows;

use assistant::{Assistant, assistant};
use history::{Chosen, History};
pub use kept::{tidy_every_day, write_the_rest};
use page::{MARK, Page, Row, TURN, bubble, column, speaker};

const COLUMN: f32 = 800.;
/// A question can be a whole log, and its answer has to be in sight.
const SAID: f32 = 168.;
const POLL: Duration = Duration::from_millis(100);
const CHANGES: &str = "What changed since yesterday?";
const CHECK_AGAIN: &str = "Check again";

#[derive(Debug, Clone, PartialEq)]
enum Question {
    Cause(Start),
    Changes,
}

#[derive(Debug, Clone, PartialEq)]
enum Reply {
    Cause(cause::Answer),
    Changes(SinceYesterday),
    /// Of an earlier day or long ago: only its text is left, in the conversation.
    Kept,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Fold {
    /// An earlier answer, shown as one line until asked for.
    Whole,
    /// A cause after the first.
    Cause(Thing),
    Details(Thing),
    LookedAt,
    MoreChanges,
}

/// What is opened of the assistant's part of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Open {
    Item(u64),
    /// Of what was kept.
    Kept(usize, usize),
    /// The rest of the first message.
    Also,
    Which,
    /// The assistant's last words.
    Said,
}

struct Next {
    said: SharedString,
    question: Question,
    before: Option<Rc<Before>>,
    /// In a conversation of its own.
    anew: bool,
}

/// What waits until the user agrees to end the talk.
enum Pending {
    Ask(Box<Next>),
    /// What is offered in another conversation.
    Send,
}

#[derive(Debug, Clone, PartialEq)]
struct Tried {
    thing: Thing,
    verb: Verb,
    id: Id,
    result: Option<Result<(), ActError>>,
}

/// An answer on its way to be a case.
#[derive(Debug, Clone, PartialEq)]
enum Keeping {
    Saving,
    /// Its id.
    As(String),
    Failed(String),
}

/// What was wrong when the same was asked before.
#[derive(Debug, Clone, PartialEq)]
struct Before {
    causes: Vec<Cause>,
    at_us: u64,
}

#[derive(Debug, Clone, PartialEq)]
struct Asked {
    said: SharedString,
    at_us: u64,
    question: Question,
    reply: Option<Rc<Reply>>,
    done: bool,
    before: Option<Rc<Before>>,
    tried: Option<Tried>,
    /// Older cases with the same signs, the best first.
    like: Vec<Match>,
    keeping: Option<Keeping>,
    open: BTreeSet<Fold>,
}

impl Asked {
    fn causes(&self) -> &[Cause] {
        match self.reply.as_deref() {
            Some(Reply::Cause(answer)) => &answer.causes,
            _ => &[],
        }
    }

    fn case(&self) -> Option<String> {
        match &self.keeping {
            Some(Keeping::As(id)) => Some(id.clone()),
            _ => None,
        }
    }
}

pub struct AskScreen {
    live: Entity<Live>,
    watch: Entity<Watch>,
    returned: Entity<Returned>,
    findings: Vec<Insight>,
    reading_findings: bool,
    more_noticed: bool,
    show_dismissed: bool,
    input: Option<Entity<InputState>>,
    page: Page,
    /// What to bring to the top of the page with the next drawing.
    bring: Option<Row>,
    /// The next drawing begins at the end of the page.
    at_end: bool,
    seen: Seen,
    /// The last answer came while this was open, so it is worth telling.
    news: bool,
    assistant: Entity<Assistant>,
    history: Entity<History>,
    open: HashSet<Open>,
    boxes: Option<offer::Boxes>,
    writing: Option<Entity<TextareaState>>,
    agreed: Agreed,
    assistants: Entity<Assistants>,
    /// It is said that only an assistant looks at files, before one is picked for nobody.
    explains: bool,
    connecting: Connecting,
    ready: Option<cards::Ready>,
    pending: Option<Pending>,
    watches_focus: bool,
    /// The field takes the keys with the next drawing, when it is there.
    wants_keys: bool,
    alone: bool,
    /// The width beside the history.
    across: Pixels,
    /// The height of the page, as it was drawn last.
    room: Pixels,
}

/// What the page was last brought in line with.
#[derive(Clone, Copy, PartialEq)]
struct Seen {
    turn: u64,
    round: u64,
    replied: bool,
    offered: bool,
}

/// What a field and the talk last had in common: where the talk differs, another window wrote or it was sent.
#[derive(Default)]
struct Agreed {
    question: SharedString,
    words: SharedString,
    message: SharedString,
    also: SharedString,
}

impl AskScreen {
    pub fn new(live: Entity<Live>, link: &Link, cx: &mut Context<Self>) -> Self {
        Self::of(live, link, false, cx)
    }

    fn of(live: Entity<Live>, link: &Link, alone: bool, cx: &mut Context<Self>) -> Self {
        Icons::want(cx);
        let watch = follow(cx);
        cx.observe(&watch, |this: &mut Self, _, cx| this.read_findings(cx))
            .detach();
        let returned = follow_cases(cx, |_, cx| cx.notify());
        cases_changed(cx);
        let assistants = assistants(cx);
        cx.observe(&assistants, |this: &mut Self, all, cx| {
            this.connecting.follow(all.read(cx));
            cx.notify();
        })
        .detach();
        let assistant = assistant(cx);
        assistant.update(cx, |a, cx| a.look_ahead(cx));
        cx.observe(&assistant, |this: &mut Self, _, cx| {
            this.catch_up(cx);
            cx.notify();
        })
        .detach();
        cx.on_release(|this, cx| this.assistant.update(cx, |a, _| a.save_shown()))
            .detach();
        let turn = assistant.read(cx).turn;
        let history = cx.new(|cx| History::new(alone, cx));
        let sidebar = history.read(cx).sidebar.clone();
        cx.observe(&sidebar, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&history, |this: &mut Self, _, _: &Chosen, cx| {
            this.wants_keys = true;
            cx.notify();
        })
        .detach();
        let talk = &assistant.read(cx).talk;
        let asked = talk.asked.len().checked_sub(1).map(Row::Asked);
        let mut this = Self {
            bring: asked,
            at_end: false,
            seen: Seen {
                turn,
                round: talk.round,
                replied: false,
                offered: false,
            },
            news: false,
            live,
            watch,
            returned,
            findings: Vec::new(),
            reading_findings: false,
            more_noticed: false,
            show_dismissed: false,
            input: None,
            page: Page::new(),
            assistant,
            history,
            open: HashSet::new(),
            boxes: None,
            writing: None,
            agreed: Agreed::default(),
            connecting: Connecting::at_first(),
            assistants,
            explains: false,
            ready: None,
            pending: None,
            watches_focus: false,
            wants_keys: false,
            alone,
            across: Pixels::ZERO,
            room: Pixels::ZERO,
        };
        this.read_findings(cx);
        #[cfg(debug_assertions)]
        let dev = std::env::var("SYSMAN_DEV_ASK").ok().filter(|_| this.seen.round == 0);
        #[cfg(debug_assertions)]
        if let Some(text) = dev {
            // `at:<microseconds>` asks about a moment
            match text.strip_prefix("at:").and_then(|t| t.parse().ok()) {
                Some(us) => drop(this.ask_link(&Link::at(us), cx)),
                None => this.ask_words(&text, cx),
            };
        }
        #[cfg(debug_assertions)]
        picture::show_earlier(&this.assistant, cx);
        this.ask_link(link, cx);
        this.catch_up(cx);
        #[cfg(debug_assertions)]
        picture::show_files(&mut this, cx);
        this
    }

    pub fn in_own_window(live: Entity<Live>, link: &Link, cx: &mut Context<Self>) -> Self {
        Self::of(live, link, true, cx)
    }

    pub fn sidebar(&self, cx: &App) -> Entity<Sidebar> {
        self.history.read(cx).sidebar.clone()
    }

    /// Takes the history away where it lies over the talk; false when it does not.
    pub fn lower_history(&self, cx: &mut App) -> bool {
        self.history.update(cx, |history, cx| history.lower(cx))
    }

    pub fn started(&self, cx: &App) -> bool {
        !self.assistant.read(cx).talk.asked.is_empty()
    }

    /// Takes away what is being written; false when that is nothing.
    pub fn clear_typed(&mut self, cx: &mut Context<Self>) -> bool {
        self.assistant.update(cx, |a, cx| {
            if a.offer.is_some() {
                a.not_now(cx);
                return true;
            }
            let talks = a.talking.as_ref().is_some_and(|t| t.ending().is_none());
            let typed = if talks { &mut a.talk.words } else { &mut a.talk.question };
            let had = !std::mem::take(typed).is_empty();
            cx.notify();
            had
        })
    }

    /// Brings to the top what was asked, answered or offered since, in whichever window.
    fn catch_up(&mut self, cx: &App) {
        let assistant = self.assistant.read(cx);
        let last = assistant.talk.asked.last();
        let now = Seen {
            turn: assistant.turn,
            round: assistant.talk.round,
            replied: last.is_some_and(|a| a.reply.is_some()),
            offered: assistant.offer.is_some(),
        };
        let looks = last.is_some_and(|a| !a.done);
        self.news |= looks;
        let before = std::mem::replace(&mut self.seen, now);
        if now.turn != before.turn {
            self.page = Page::new();
            (self.at_end, self.news) = (!looks, looks);
            (self.pending, self.bring) = (None, None);
            self.open.clear();
            self.explains = false;
            self.connecting = Connecting::at_first();
            if !looks {
                return;
            }
        }
        if now.round != before.round {
            self.open.clear();
            self.explains = false;
            self.connecting = Connecting::at_first();
        }
        if now.offered && !before.offered {
            self.bring = Some(Row::Offer);
        } else if (now.round, now.replied) != (before.round, before.replied) {
            self.bring = assistant.talk.asked.len().checked_sub(1).map(Row::Asked);
        }
    }

    /// What Findings would show now, but for the processors of graphics cards, which are only watched there.
    fn read_findings(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) || std::mem::replace(&mut self.reading_findings, true) {
            return;
        }
        let live = self.live.read(cx).latest.clone();
        let ram = live.and_then(|s| Some(s.memory.as_ref()?.total_bytes as f64));
        let task = cx.background_executor().spawn(async move { start::findings(ram) });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                this.reading_findings = false;
                this.findings = found;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn ask_link(&mut self, link: &Link, cx: &mut Context<Self>) -> bool {
        let Some((said, start)) = question::of_link(link, now_us()) else {
            return false;
        };
        let next = Next {
            said: said.into(),
            question: Question::Cause(start),
            before: None,
            anew: true,
        };
        self.leave_talk(Pending::Ask(Box::new(next)), cx);
        true
    }

    fn ask_words(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let question = if only_changes(text) {
            Question::Changes
        } else {
            Question::Cause(Start::Words(text.to_owned()))
        };
        self.ask(text.to_owned(), question, None, cx);
    }

    fn ask(
        &mut self,
        said: impl Into<SharedString>,
        question: Question,
        before: Option<Rc<Before>>,
        cx: &mut Context<Self>,
    ) {
        let next = Next {
            said: said.into(),
            question,
            before,
            anew: false,
        };
        self.leave_talk(Pending::Ask(Box::new(next)), cx);
    }

    /// Ends the talk for something new; where that would lose something, only after the user agreed.
    fn leave_talk(&mut self, pending: Pending, cx: &mut Context<Self>) {
        if self.assistant.read(cx).unfinished().is_some() {
            self.pending = Some(pending);
            cx.notify();
        } else {
            self.go_on(pending, cx);
        }
    }

    fn go_on(&mut self, pending: Pending, cx: &mut Context<Self>) {
        self.assistant.update(cx, |a, cx| match pending {
            Pending::Ask(next) => {
                a.make_room(cx);
                a.ask_now(*next, cx);
            }
            Pending::Send => a.send(cx),
        });
    }

    fn agree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(why) = self.assistant.read(cx).unfinished() else {
            if let Some(pending) = self.pending.take() {
                self.go_on(pending, cx);
            }
            return;
        };
        let Some(pending) = self.pending.take() else { return };
        let (this, pending) = (cx.entity().downgrade(), RefCell::new(Some(pending)));
        window.defer(cx, move |window, cx| {
            ending(why).ask(
                move |_, cx| {
                    if let Some(pending) = pending.take() {
                        this.update(cx, |this, cx| this.go_on(pending, cx)).ok();
                    }
                },
                window,
                cx,
            );
        });
    }

    /// The field for a question, with the files that wait at it and the way to somebody who can look at them.
    fn question_field(&self, window: &Window, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(rem_px(8.))
            .children(self.tray(window, cx))
            .child(self.field(cx))
            .children(self.way_to_assistant(cx))
    }

    fn check_again(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(asked) = self.assistant.read(cx).talk.asked.get(i) else {
            return;
        };
        let before = Before {
            causes: asked.causes().to_vec(),
            at_us: asked.at_us,
        };
        let question = asked.question.clone();
        self.ask(CHECK_AGAIN, question, Some(Rc::new(before)), cx);
    }

    pub fn start_over(&mut self, cx: &mut Context<Self>) {
        self.wants_keys = true;
        self.assistant.update(cx, |a, cx| a.show_new(cx));
    }

    fn turn(&mut self, open: Open, cx: &mut Context<Self>) {
        if !self.open.remove(&open) {
            self.open.insert(open);
        }
        cx.notify();
    }

    fn is_opened(&self, open: Open) -> bool {
        #[cfg(debug_assertions)]
        if std::env::var_os("SYSMAN_DEV_ASK_OPEN").is_some() {
            return true;
        }
        self.open.contains(&open)
    }

    /// Before the first drawing there is no field yet; it takes the keys when it is made.
    pub fn focus_field(&self, window: &mut Window, cx: &mut App) {
        let assistant = self.assistant.read(cx);
        let talks = assistant.talking.as_ref().is_some_and(|t| t.ending().is_none());
        let handle = if assistant.offer.is_some() {
            self.boxes.as_ref().map(|b| b.message.focus_handle(cx))
        } else if talks {
            self.writing.as_ref().map(|w| w.focus_handle(cx))
        } else {
            self.input.as_ref().map(|i| i.focus_handle(cx))
        };
        if let Some(handle) = handle {
            handle.focus(window, cx);
        }
    }

    fn ensure_widgets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let new = self.input.is_none();
        let input = self.input.get_or_insert_with(|| {
            let input = cx.new(|cx| InputState::new(window, cx));
            cx.subscribe(&input, |this: &mut Self, input, event: &InputEvent, cx| {
                let text = input.read(cx).value();
                match event {
                    InputEvent::PressEnter { .. } => this.ask_words(&text, cx),
                    InputEvent::Change if text != this.agreed.question => {
                        this.agreed.question = text.clone();
                        this.assistant.update(cx, |a, cx| a.type_question(text, cx));
                    }
                    _ => {}
                }
            })
            .detach();
            input
        });
        let talk = &self.assistant.read(cx).talk;
        let placeholder = if talk.asked.is_empty() && self.alone {
            "Such as “no sound” or “it is slow”"
        } else if talk.asked.is_empty() {
            "In your own words, such as “no sound” or “it is slow”"
        } else {
            "Ask something else"
        };
        let text = talk.question.clone();
        input.update(cx, |s, cx| {
            if text != self.agreed.question {
                self.agreed.question = text.clone();
                s.set_value(text, window, cx);
            }
            s.set_placeholder(placeholder, window, cx);
        });
        self.ensure_boxes(window, cx);
        self.ensure_writing(window, cx);
        if new || self.wants_keys {
            self.focus_field(window, cx);
        }
        // the field of a conversation that is still being read comes with it
        self.wants_keys &= self.assistant.read(cx).opening.is_some();
        if !std::mem::replace(&mut self.watches_focus, true) {
            // what had the keys is gone, such as the button of a card that was answered
            cx.on_focus_lost(window, |this, window, cx| {
                let assistant = this.assistant.read(cx);
                if assistant.talking.is_some() || assistant.offer.is_some() {
                    this.focus_field(window, cx);
                }
            })
            .detach();
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() && this.connecting.any() {
                    this.assistants.update(cx, |all, cx| all.look(cx));
                }
            })
            .detach();
        }
        self.agree(window, cx);
    }

    fn trouble(&self, cx: &App) -> Option<Div> {
        let why = self.assistant.read(cx).trouble.clone()?;
        Some(note(IconName::Info, Some(theme(cx).orange), why, cx).pb(rem_px(8.)))
    }

    fn field(&self, cx: &Context<Self>) -> Div {
        // the input's own button to empty it has no name
        let filled = self.input.as_ref().is_some_and(|i| !i.read(cx).value().is_empty());
        let clear = filled.then(|| {
            named(Button::new("ask-clear"), "Clear the question")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::X))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.assistant
                        .update(cx, |a, cx| a.type_question(SharedString::default(), cx));
                }))
                .into_any_element()
        });
        field(IconName::Search, self.input.as_ref(), Vec::new(), clear, cx)
            .h(rem_px(40.))
            .max_w_full()
            .pr(rem_px(6.))
            .children(self.adding(false, cx))
            .child(
                labelled(Button::new("ask-submit").small().primary(), "Ask", cx).on_click(cx.listener(
                    |this, _, _, cx| {
                        let text = this.input.as_ref().map(|i| i.read(cx).value());
                        this.ask_words(&text.unwrap_or_default(), cx);
                    },
                )),
            )
    }

    /// What a screen reader is told: that the search runs, then once what it found.
    fn spoken(&self, cx: &App) -> Option<String> {
        if let Some(spoken) = self.spoken_talk(cx) {
            return Some(spoken);
        }
        // an answer kept from an earlier visit is not news
        let asked = self.assistant.read(cx).talk.asked.last().filter(|_| self.news)?;
        let Some(reply) = asked.reply.as_deref().filter(|_| asked.done) else {
            return Some("Looking at this computer…".into());
        };
        let before = answer::seen_before(asked).map(|said| format!("Seen before: {said} "));
        let before = before.unwrap_or_default();
        let said = match reply {
            Reply::Kept => return None,
            Reply::Changes(changes) => changed::title(changes),
            Reply::Cause(answer) => match answer.causes.split_first() {
                Some((first, rest)) => {
                    let more = match rest.len() {
                        0 => String::new(),
                        1 => " One more possible cause.".into(),
                        n => format!(" {n} more possible causes."),
                    };
                    format!("{} {}.{more}", first.sentence, first.sure.words())
                }
                None => question::said(answer).title,
            },
        };
        Some(before + &said)
    }

    fn entry(&self, i: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let assistant = self.assistant.read(cx);
        let asked = &assistant.talk.asked[i];
        // with an assistant at work, what sysman said shrinks to one line
        let last = i + 1 == assistant.talk.asked.len() && assistant.talking.is_none() && assistant.offer.is_none();
        let (said, at_us) = (asked.said.to_string(), asked.at_us);
        let you = column(cx).pt(rem_px(TURN)).child(bubble(said, at_us, None, cx));
        let reply = self.reply(i, last, window, cx);
        let sysman = column(cx)
            .pt(rem_px(TURN))
            .when(last, |d| d.pb(rem_px(8.)))
            .child(speaker(Own::Sysman(MARK as u8), "sysman".into(), at_us, cx))
            .child(reply);
        div().id(("ask-entry", i)).child(you).child(sysman).into_any_element()
    }
}

/// The time that is asked about, where it is not now.
fn moment(start: &Start) -> Option<u64> {
    match start {
        Start::Thing { at_us, .. } => *at_us,
        Start::Line(line) => line.at_us,
        Start::Moment(us) => Some(*us),
        Start::Words(_) | Start::Output(_) => None,
    }
}

pub fn ending(why: impl Into<SharedString>) -> Confirm {
    Confirm {
        title: "End the talk?".into(),
        explain: why.into(),
        action: "End the talk",
        danger: false,
    }
}

pub struct AtWork {
    pub why: SharedString,
    pub goes_on: SharedString,
}

pub fn at_work(cx: &mut App) -> Option<AtWork> {
    assistant(cx).read(cx).would_lose()
}

/// Deletes all conversations, and tells how that went.
pub fn remove_conversations(cx: &mut App) -> Receiver<Result<usize, String>> {
    assistant(cx).update(cx, |a, cx| a.remove_all(cx))
}

pub fn end_talk(cx: &mut App) {
    assistant(cx).update(cx, |a, cx| a.clear(cx));
}

fn pop_out(cx: &App) -> Button {
    labelled(Button::new("ask-pop-out").ghost().small(), "Pop out", cx)
        .debug_selector(|| "ask-pop-out".into())
        .icon(Icon::new(IconName::PictureInPicture2))
        .on_click(|_, _, cx| windows::pop_out(cx))
}

impl AskScreen {
    fn newest(&self, cx: &Context<Self>) -> Div {
        let go = button("ask-newest", "Newest", cx)
            .accessibility_label("Go to the newest")
            .debug_selector(|| "ask-newest".into())
            .icon(Icon::new(IconName::ArrowDown))
            .on_click(cx.listener(|this, _, _, cx| {
                this.page.to_newest();
                cx.notify();
            }));
        let t = theme(cx);
        let ground = div().rounded(t.sub_radius).bg(t.window).shadow_md().child(go);
        div()
            .absolute()
            .bottom(rem_px(10.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(ground)
    }
}

impl Render for AskScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_widgets(window, cx);
        self.prepare(cx);
        self.arrange(cx);
        self.room = self.page.list.viewport_bounds().size.height;
        if let Some(row) = self.bring.take() {
            self.page.show(&row);
        }
        let started = self.started(cx);
        let left = self.sidebar(cx);
        self.across = place(Some(&left), None, window, cx);
        let narrow = stacked(window);
        let mut running = self.running(cx);
        let bar = toolbar(cx)
            .children(views::switch(Tab::Ask, cx))
            .child(sidebar_button(&left, cx))
            .child(div().flex_1())
            .children(running.take_if(|_| !narrow && !self.alone))
            .child(pop_out(cx))
            .when(started && !left.read(cx).open(), |d| {
                d.child(
                    button("ask-new-question", "New question", cx)
                        .debug_selector(|| "ask-new-question".into())
                        .icon(Icon::new(IconName::Plus))
                        .on_click(cx.listener(|this, _, _, cx| this.start_over(cx))),
                )
            });
        let assistant = self.assistant.read(cx);
        let foot = if assistant.offer.is_some() {
            self.offer_foot(cx)
        } else if assistant.talking.is_some() {
            // after the end only a new question can follow, or a new start
            self.write_foot(window, cx)
                .unwrap_or_else(|| self.question_field(window, cx))
        } else if started {
            self.question_field(window, cx)
        } else {
            self.first_question(window, cx)
        };
        let foot = hairline_top(div().flex_shrink_0().py(rem_px(12.)), theme(cx))
            .child(column(cx).children(self.trouble(cx)).child(foot));
        let rows = cx.processor(|this, i, window, cx| this.row(i, window, cx));
        let talk = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .capture_action(cx.listener(|this, _: &Paste, _, cx| {
                if this.paste(cx) {
                    cx.stop_propagation();
                }
            }))
            .children(running.map(|running| {
                let row = toolbar(cx).child(running.w_full());
                // the title bar above has no line of its own
                if self.alone { hairline_top(row, theme(cx)) } else { row }
            }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(list(self.page.list.clone(), rows).size_full())
                    .vertical_scrollbar(&self.page.list)
                    .children(self.page.is_behind().then(|| self.newest(cx))),
            )
            .child(foot);
        let history = sidebar::showing(&left, cx).then(|| self.history.clone().into_any_element());
        div()
            .id("ask")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, window, cx| {
                let files = dropped.paths().iter().cloned();
                this.take_in(files.map(tray::Source::File).collect(), cx);
                this.focus_field(window, cx);
            }))
            .when(!self.alone, |d| d.child(bar))
            .children(self.spoken(cx).map(|said| announced("ask-announce", said)))
            .children(
                self.connecting
                    .came()
                    .map(|name| announced("ask-announce-assistant", format!("{name} is connected."))),
            )
            .children(self.spoken_files(cx).map(|said| announced("ask-announce-files", said)))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(sidebar(&left, history, window, cx))
                    .child(talk),
            )
            .child(self.drop_area(cx))
    }
}
