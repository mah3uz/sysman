mod answer;
mod assistant;
mod cards;
mod changed;
mod files;
mod guard;
mod offer;
mod page;
#[cfg(debug_assertions)]
pub mod picture;
mod question;
mod start;
mod talk;
#[cfg(test)]
mod tests;
mod tray;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, ExternalPaths, Focusable, InteractiveElement, IntoElement,
    ParentElement, Pixels, Render, Role, SharedString, StatefulInteractiveElement, Styled, Task, Window,
    accesskit::Live as Politeness, div, list,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, InputState, Paste, TextareaState};
use gpui_component::scroll::ScrollableElement;
use gpui_component::{Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use crate::data::cause::{self, Cause, SinceYesterday, Start, Thing, only_changes};
use crate::data::insights::Insight;
use crate::data::live::Live;
use crate::data::logs::now_us;
use crate::data::now::{Watch, follow};
use crate::data::units::{ActError, Id, Verb};
use crate::ui::context::Link;
use crate::ui::places::{self, Keep};
use crate::ui::shell::Tab;
use crate::ui::theme::{rem_px, theme};
use crate::ui::views;
use crate::ui::widgets::button::{button, labelled, named};
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::hairline_top;
use crate::ui::widgets::layout::stacked;
use crate::ui::widgets::text::body;
use crate::ui::widgets::toolbar::{field, toolbar};

use assistant::{Assistant, assistant};
use page::{Page, Row, column, spoken_by};

const COLUMN: f32 = 860.;
/// A question can be a whole log, and its answer has to be in sight.
const SAID: f32 = 168.;
const POLL: Duration = Duration::from_millis(100);
const KEPT_QUESTIONS: usize = 20;
const FILLED: usize = 300;
const CHANGES: &str = "What changed since yesterday?";

#[derive(Debug, Clone, PartialEq)]
enum Question {
    Cause(Start),
    Changes,
}

#[derive(Debug, Clone, PartialEq)]
enum Reply {
    Cause(cause::Answer),
    Changes(SinceYesterday),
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
    Card(u64),
    /// The rest of the first message.
    Also,
    Limits,
    Which,
    /// The assistant's last words.
    Said,
    /// The files that it wrote for itself.
    Own,
}

struct Next {
    said: SharedString,
    question: Question,
    before: Option<Rc<Before>>,
    about: Option<(String, Start)>,
}

/// What waits until the user agrees to end the talk.
enum Pending {
    Ask(Box<Next>),
    StartOver,
}

#[derive(Debug, Clone, PartialEq)]
struct Tried {
    thing: Thing,
    verb: Verb,
    id: Id,
    result: Option<Result<(), ActError>>,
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
    open: BTreeSet<Fold>,
}

impl Asked {
    fn causes(&self) -> &[Cause] {
        match self.reply.as_deref() {
            Some(Reply::Cause(answer)) => &answer.causes,
            _ => &[],
        }
    }
}

struct Search {
    cancel: Arc<AtomicBool>,
    _listen: Task<()>,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone, Default)]
pub struct Talk {
    asked: Vec<Asked>,
    typed: String,
    /// The question asked about something, which stands in the field with what it is about.
    about: Option<(String, Start)>,
}

pub struct Help {
    talk: Talk,
    live: Entity<Live>,
    watch: Entity<Watch>,
    findings: Vec<Insight>,
    reading_findings: bool,
    more_noticed: bool,
    search: Option<Search>,
    input: Option<Entity<InputState>>,
    page: Page,
    /// What to bring to the top of the page with the next drawing.
    bring: Option<Row>,
    clear: bool,
    assistant: Entity<Assistant>,
    open: HashSet<Open>,
    boxes: Option<offer::Boxes>,
    writing: Option<Entity<TextareaState>>,
    /// What stood in the field was sent.
    said: bool,
    /// Something was added where only words help.
    only_text: bool,
    ready: Option<cards::Ready>,
    guard: Rc<RefCell<guard::Guard>>,
    pending: Option<Pending>,
    guards_closing: bool,
    /// The height of the page, as it was drawn last.
    room: Pixels,
}

impl Keep for Help {
    type State = Talk;

    fn keep(&self, cx: &App) -> Talk {
        let typed = self.input.as_ref().map(|i| places::text(&i.read(cx).value()));
        Talk {
            typed: typed.unwrap_or_default(),
            ..self.talk.clone()
        }
    }
}

impl Help {
    pub fn new(live: Entity<Live>, kept: Option<Talk>, link: &Link, cx: &mut Context<Self>) -> Self {
        let watch = follow(cx);
        cx.observe(&watch, |this: &mut Self, _, cx| this.read_findings(cx))
            .detach();
        let assistant = assistant(cx);
        cx.observe(&assistant, |_: &mut Self, _, cx| cx.notify()).detach();
        let mut talk = kept.unwrap_or_default();
        // a talk goes on whatever was shown here before
        if let Some(talking) = &assistant.read(cx).talking {
            talk.asked.clone_from(&talking.asked);
        }
        for asked in &mut talk.asked {
            // the screen was left before the answer came, so nothing here says how it went
            asked.tried.take_if(|t| t.result.is_none());
        }
        let mut this = Self {
            bring: talk.asked.len().checked_sub(1).map(Row::Asked),
            talk,
            live,
            watch,
            findings: Vec::new(),
            reading_findings: false,
            more_noticed: false,
            search: None,
            input: None,
            page: Page::new(),
            clear: false,
            assistant,
            open: HashSet::new(),
            boxes: None,
            writing: None,
            said: false,
            only_text: false,
            ready: None,
            guard: Rc::default(),
            pending: None,
            guards_closing: false,
            room: Pixels::ZERO,
        };
        this.read_findings(cx);
        #[cfg(debug_assertions)]
        let dev = std::env::var("SYSMAN_DEV_ASK")
            .ok()
            .filter(|_| this.talk.asked.is_empty());
        #[cfg(debug_assertions)]
        if let Some(text) = dev {
            // `at:<microseconds>` asks about a moment
            match text.strip_prefix("at:").and_then(|t| t.parse().ok()) {
                Some(us) => drop(this.ask_link(&Link::at(us), cx)),
                None => this.ask_words(&text, cx),
            };
        }
        if !this.ask_link(link, cx) && this.talk.asked.last().is_some_and(|a| !a.done) {
            this.search(cx);
        }
        this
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

    fn ask_link(&mut self, link: &Link, cx: &mut Context<Self>) -> bool {
        let Some((said, start)) = question::of_link(link, now_us()) else {
            return false;
        };
        // the field takes one line
        let about = (!said.contains('\n') && said.chars().count() <= FILLED).then(|| (said.clone(), start.clone()));
        self.ask(said, Question::Cause(start), None, about, cx);
        true
    }

    fn ask_words(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if let Some((said, start)) = self.talk.about.take() {
            if said.trim() == text {
                let about = Some((said.clone(), start.clone()));
                self.ask(said, Question::Cause(start), None, about, cx);
                return;
            }
            // edited, it is still about the same moment
            let moment = match start {
                Start::Thing { at_us, .. } => at_us,
                Start::Line(line) => line.at_us,
                Start::Moment(us) | Start::WordsAt(_, us) => Some(us),
                Start::Words(_) => None,
            };
            if let Some(us) = moment.filter(|_| !only_changes(text)) {
                let start = Start::WordsAt(text.to_owned(), us);
                self.ask(text.to_owned(), Question::Cause(start), None, None, cx);
                return;
            }
        }
        let question = if only_changes(text) {
            Question::Changes
        } else {
            Question::Cause(Start::Words(text.to_owned()))
        };
        self.ask(text.to_owned(), question, None, None, cx);
    }

    fn ask(
        &mut self,
        said: impl Into<SharedString>,
        question: Question,
        before: Option<Rc<Before>>,
        about: Option<(String, Start)>,
        cx: &mut Context<Self>,
    ) {
        let next = Next {
            said: said.into(),
            question,
            before,
            about,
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
        self.assistant.update(cx, |a, cx| a.clear(cx));
        self.open.clear();
        match pending {
            Pending::Ask(next) => self.ask_now(*next, cx),
            Pending::StartOver => {
                self.only_text = false;
                self.search = None;
                self.talk = Talk::default();
                self.clear = true;
                cx.notify();
            }
        }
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

    fn ask_now(&mut self, next: Next, cx: &mut Context<Self>) {
        if self.talk.asked.last().is_some_and(|a| !a.done) {
            self.talk.asked.pop();
        }
        if self.talk.asked.len() == KEPT_QUESTIONS {
            self.talk.asked.remove(0);
        }
        self.talk.asked.push(Asked {
            said: next.said,
            at_us: now_us(),
            question: next.question,
            reply: None,
            done: false,
            before: next.before,
            tried: None,
            open: BTreeSet::new(),
        });
        self.talk.about = next.about;
        self.only_text = false;
        self.bring = Some(Row::Asked(self.talk.asked.len() - 1));
        self.clear = true;
        self.search(cx);
        cx.notify();
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let Some(question) = self.talk.asked.last().map(|a| a.question.clone()) else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let (theirs, (tell, told)) = (cancel.clone(), mpsc::channel());
        cx.background_executor()
            .spawn(async move {
                let last = match question {
                    Question::Changes => Reply::Changes(cause::since_yesterday(&theirs)),
                    Question::Cause(start) => Reply::Cause(cause::find(&start, &theirs, &mut |answer| {
                        // nobody listens any more once another question was asked
                        let _ = tell.send((Reply::Cause(answer.clone()), false));
                    })),
                };
                let _ = tell.send((last, true));
            })
            .detach();
        let listen = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let Some((reply, done)) = told.try_iter().last() else {
                    continue;
                };
                let shown = this.update(cx, |this, cx| {
                    let last = this.talk.asked.len().saturating_sub(1);
                    if let Some(asked) = this.talk.asked.last_mut() {
                        if asked.reply.is_none() {
                            // the page was too short to bring the question to the top before
                            this.bring = Some(Row::Asked(last));
                        }
                        asked.reply = Some(Rc::new(reply));
                        asked.done = done;
                    }
                    if done {
                        this.answered_now(cx);
                    }
                    cx.notify();
                });
                if done || shown.is_err() {
                    return;
                }
            }
        });
        self.search = Some(Search {
            cancel,
            _listen: listen,
        });
    }

    /// Only looks which assistants there are; none is started.
    fn answered_now(&mut self, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        if let (Some(scene), Some(asked)) = (picture::scene(), self.talk.asked.last()) {
            self.assistant.update(cx, |a, cx| a.made_up(scene, asked, cx));
            return;
        }
        self.assistant.update(cx, |a, cx| a.look(cx));
    }

    /// The field for a question, and why nothing but words goes into it when something else was tried.
    fn question_field(&self, cx: &Context<Self>) -> Div {
        div().child(self.field(cx)).children(self.only_text(cx))
    }

    fn check_again(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(asked) = self.talk.asked.get(i) else { return };
        let before = Before {
            causes: asked.causes().to_vec(),
            at_us: asked.at_us,
        };
        let question = asked.question.clone();
        self.ask("Check again", question, Some(Rc::new(before)), None, cx);
    }

    fn act(&mut self, i: usize, tried: Tried, cx: &mut Context<Self>) {
        let Some(asked) = self.talk.asked.get_mut(i) else {
            return;
        };
        let (verb, id) = (tried.verb, tried.id.clone());
        asked.tried = Some(tried.clone());
        cx.notify();
        let task = cx.background_executor().spawn(async move { cause::act(verb, &id) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let running = (this.talk.asked.iter_mut()).filter_map(|a| a.tried.as_mut());
                if let Some(t) = running.rev().find(|t| **t == tried) {
                    t.result = Some(result);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn toggle(&mut self, i: usize, fold: Fold, cx: &mut Context<Self>) {
        if let Some(asked) = self.talk.asked.get_mut(i) {
            if !asked.open.remove(&fold) {
                asked.open.insert(fold);
            }
            cx.notify();
        }
    }

    fn start_over(&mut self, cx: &mut Context<Self>) {
        self.leave_talk(Pending::StartOver, cx);
    }

    fn turn(&mut self, open: Open, cx: &mut Context<Self>) {
        if !self.open.remove(&open) {
            self.open.insert(open);
        }
        cx.notify();
    }

    fn is_opened(&self, open: Open) -> bool {
        #[cfg(debug_assertions)]
        if std::env::var_os("SYSMAN_DEV_HELP_OPEN").is_some() {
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
        let typed = std::mem::take(&mut self.talk.typed);
        let input = self.input.get_or_insert_with(|| {
            let input = cx.new(|cx| InputState::new(window, cx).default_value(typed));
            cx.subscribe(&input, |this: &mut Self, input, event: &InputEvent, cx| {
                match event {
                    InputEvent::PressEnter { .. } => {
                        let text = input.read(cx).value();
                        this.ask_words(&text, cx);
                    }
                    // an emptied field starts afresh
                    InputEvent::Change => {
                        if input.read(cx).value().is_empty() {
                            this.talk.about = None;
                        }
                        cx.notify();
                    }
                    _ => {}
                }
            })
            .detach();
            input.focus_handle(cx).focus(window, cx);
            input
        });
        let clear = std::mem::take(&mut self.clear);
        let filled = self.talk.about.as_ref().map_or_else(String::new, |a| a.0.clone());
        let placeholder = if self.talk.asked.is_empty() {
            "In your own words, such as “no sound” or “it is slow”"
        } else {
            "Ask something else"
        };
        input.update(cx, |s, cx| {
            if clear {
                s.set_value(filled, window, cx);
            }
            s.set_placeholder(placeholder, window, cx);
        });
        self.ensure_boxes(window, cx);
        self.ensure_writing(window, cx);
        if !std::mem::replace(&mut self.guards_closing, true) {
            window.defer(cx, ask_before_closing);
            // what had the keys is gone, such as the button of a card that was answered
            cx.on_focus_lost(window, |this, window, cx| {
                let assistant = this.assistant.read(cx);
                if assistant.talking.is_some() || assistant.offer.is_some() {
                    this.focus_field(window, cx);
                }
            })
            .detach();
        }
        self.agree(window, cx);
    }

    fn field(&self, cx: &Context<Self>) -> Div {
        // the input's own button to empty it has no name
        let filled = self.input.as_ref().is_some_and(|i| !i.read(cx).value().is_empty());
        let clear = filled.then(|| {
            named(Button::new("help-clear"), "Clear the question")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::X))
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(input) = &this.input {
                        input.update(cx, |s, cx| s.set_value("", window, cx));
                    }
                    this.talk.about = None;
                    cx.notify();
                }))
                .into_any_element()
        });
        field(IconName::Search, self.input.as_ref(), Vec::new(), clear, cx)
            .h(rem_px(40.))
            .max_w_full()
            .pr(rem_px(6.))
            .child(
                labelled(Button::new("help-ask").small().primary(), "Ask", cx).on_click(cx.listener(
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
        self.search.as_ref()?;
        let asked = self.talk.asked.last()?;
        let Some(reply) = asked.reply.as_deref().filter(|_| asked.done) else {
            return Some("Looking at this computer…".into());
        };
        Some(match reply {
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
        })
    }

    /// A node of its own, since all inside a live region is read out piece by piece.
    fn announcer(id: &'static str, spoken: String) -> impl IntoElement {
        div()
            .id(id)
            .role(Role::Status)
            .aria_label(spoken)
            .a11y_synthetic_children(|node| node.parent_node().set_live(Politeness::Polite))
            .absolute()
            .size_0()
            .test_support()
    }

    fn entry(&self, i: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let asked = &self.talk.asked[i];
        let assistant = self.assistant.read(cx);
        // with an assistant at work, what sysman said shrinks to one line
        let last = i + 1 == self.talk.asked.len() && assistant.talking.is_none() && assistant.offer.is_none();
        let stacked = stacked(window);
        let said = body(asked.said.clone(), cx)
            .id(("help-said", i))
            .role(Role::Label)
            .aria_value(format!("You asked: {}", asked.said))
            .w_full()
            .max_h(rem_px(SAID))
            .overflow_y_scroll()
            .font_weight(theme(cx).weight_semibold);
        let you = spoken_by(Some(("You".into(), asked.at_us)), said, stacked, true, cx).pt(rem_px(20.));
        let reply = self.reply(i, last, window, cx);
        let sysman = spoken_by(Some(("sysman".into(), asked.at_us)), reply, stacked, true, cx)
            .pt(rem_px(20.))
            .when(last, |d| d.pb(rem_px(8.)));
        div().id(("help-entry", i)).child(you).child(sysman).into_any_element()
    }
}

fn ending(why: &'static str) -> Confirm {
    Confirm {
        title: "End the talk?".into(),
        explain: why.into(),
        action: "End the talk",
        danger: false,
    }
}

/// Closing the window ends the assistant, which can lose a command that runs.
fn ask_before_closing(window: &mut Window, cx: &mut App) {
    window.on_window_should_close(cx, |window, cx| {
        let assistant = assistant(cx);
        let Some(why) = assistant.read(cx).unfinished() else {
            return true;
        };
        if !window.has_active_dialog(cx) {
            ending(why).ask(
                move |window, cx| {
                    assistant.update(cx, |a, cx| a.clear(cx));
                    window.remove_window();
                },
                window,
                cx,
            );
        }
        false
    });
}

impl Render for Help {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_widgets(window, cx);
        self.prepare(cx);
        self.arrange(cx);
        self.room = self.page.list.viewport_bounds().size.height;
        if let Some(row) = self.bring.take() {
            self.page.show(&row);
        }
        let started = !self.talk.asked.is_empty();
        let narrow = stacked(window);
        let mut running = self.running(cx);
        let bar = toolbar(cx)
            .children(views::switch(Tab::Help, cx))
            .child(div().flex_1())
            .children(running.take_if(|_| !narrow))
            .when(started, |d| {
                d.child(
                    button("help-new", "New question", cx)
                        .debug_selector(|| "help-new".into())
                        .icon(Icon::new(IconName::Plus))
                        .on_click(cx.listener(|this, _, _, cx| this.start_over(cx))),
                )
            });
        let assistant = self.assistant.read(cx);
        let foot = if assistant.offer.is_some() {
            Some(self.offer_foot(cx))
        } else if assistant.talking.is_some() {
            // after the end only a new question can follow, or a new start
            self.write_foot(window, cx).or_else(|| Some(self.question_field(cx)))
        } else {
            started.then(|| self.question_field(cx))
        };
        let foot = foot
            .map(|foot| hairline_top(div().flex_shrink_0().py(rem_px(12.)), theme(cx)).child(column(cx).child(foot)));
        let rows = cx.processor(|this, i, window, cx| this.row(i, window, cx));
        div()
            .id("help")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .capture_action(cx.listener(|this, _: &Paste, _, cx| {
                if this.paste(cx) {
                    cx.stop_propagation();
                }
            }))
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, window, cx| {
                let files = dropped.paths().iter().cloned();
                this.take_in(files.map(tray::Source::File).collect(), cx);
                this.focus_field(window, cx);
            }))
            .child(bar)
            .children(running.map(|running| toolbar(cx).child(running.w_full())))
            .children(self.spoken(cx).map(|said| Self::announcer("help-announce", said)))
            .children(
                self.spoken_files(cx)
                    .map(|said| Self::announcer("help-announce-files", said)),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(list(self.page.list.clone(), rows).size_full())
                    .vertical_scrollbar(&self.page.list),
            )
            .children(foot)
            .child(self.drop_area(cx))
    }
}
