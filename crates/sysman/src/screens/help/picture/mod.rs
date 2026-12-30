mod answer;
pub mod cases;
mod invented;
mod start;
mod talk;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Duration;

use gpui::{
    App, AppContext, Context, Div, Entity, Focusable, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    Point, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use gpui_component::scroll::ScrollableElement;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::charts::trend::ChartState;
use crate::ui::places::Keep;
use crate::ui::shell::Tab;
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::{self, View};
use crate::ui::widgets::button::button;
use crate::ui::widgets::mark::{Tone, status};
use crate::ui::widgets::toolbar::{field, toolbar};
use crate::ui::widgets::{hairline_top, text::caption};
use invented::{Card, Scene, Topic};

const COLUMN: f32 = 860.;
const TAKES: Duration = Duration::from_millis(1400);

/// `SYSMAN_DEV_HELP=<scene>` shows how Help is to look with an assistant and cases, with made-up data.
fn scene() -> Option<Scene> {
    static SCENE: OnceLock<Option<Scene>> = OnceLock::new();
    *SCENE.get_or_init(|| {
        let name = std::env::var("SYSMAN_DEV_HELP").ok()?;
        let scene = Scene::named(&name);
        if scene.is_none() {
            let known = Scene::ALL.map(|(_, name)| name).join(", ");
            eprintln!("SYSMAN_DEV_HELP: no scene {name:?}; known are {known}");
        }
        scene
    })
}

pub fn on() -> bool {
    scene().is_some()
}

pub fn place() -> Option<(Tab, View)> {
    let view = if scene()? == Scene::Cases {
        View::Cases
    } else {
        View::Main
    };
    Some((Tab::Help, view))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    You,
    Sysman,
    Assistant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Running,
    Done,
    Undone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reply {
    Waiting,
    InTerminal,
    Allowed,
    Refused,
    /// The assistant was closed first.
    Closed,
}

#[derive(Debug, Clone, PartialEq)]
enum Body {
    Text(SharedString),
    Answer {
        topic: Topic,
        tried: Option<(usize, Stage)>,
        /// Shown as one line once the talk has moved on.
        short: bool,
    },
    NotFound(SharedString),
    NoAssistant,
    FirstUse,
    Looked(&'static [(&'static str, &'static str)]),
    Chart,
    Lines,
    Card(Card, Reply),
    Solved {
        card: Card,
        kept: bool,
        watched: bool,
        undone: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    who: Who,
    minute: u8,
    body: Body,
    /// Its details are unfolded.
    open: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Assistant {
    Missing,
    /// Found, but nothing has been sent to it.
    Found,
    Running,
}

/// What happens by itself after [`TAKES`]. Kept with the talk, so leaving the screen midway does not lose it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Tried,
    Looked,
    Replied,
    Changed(Card),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Talk {
    entries: Vec<Entry>,
    minute: u8,
    noticed: bool,
    assistant: Assistant,
    chosen: &'static str,
    next: Option<Next>,
}

impl Talk {
    fn new(scene: Scene) -> Self {
        let mut talk = Self {
            entries: vec![],
            minute: 0,
            noticed: scene == Scene::Noticed,
            assistant: match scene {
                Scene::NoAgent => Assistant::Missing,
                _ => Assistant::Found,
            },
            chosen: invented::ASSISTANTS[0].0,
            next: None,
        };
        match scene {
            Scene::Well | Scene::Noticed | Scene::Cases => {}
            Scene::Sound => talk.ask("No sound"),
            Scene::Slow => talk.ask("It is slow"),
            Scene::Outside => talk.ask("The internet is slow"),
            Scene::NoAgent | Scene::FirstUse => {
                talk.ask("No sound");
                talk.try_out(0);
                talk.advance();
                talk.go_on();
            }
            Scene::Agent => talk.with_sound(),
            Scene::CardRoot => {
                talk.with_sound();
                talk.answer(Card::PutAside, true);
                talk.next = None;
                talk.say(Who::You, Body::Text("Still no sound".into()));
                talk.say(Who::Assistant, Body::Text(invented::THEN_VERSION.into()));
                talk.say(Who::Assistant, Body::Card(Card::OlderVersion, Reply::Waiting));
            }
            Scene::CardForever => {
                talk.ask("The disk is full");
                talk.shorten();
                talk.found();
            }
            Scene::Fixed => {
                talk.with_sound();
                talk.answer(Card::PutAside, true);
                talk.advance();
            }
        }
        talk
    }

    fn with_sound(&mut self) {
        self.ask("No sound");
        self.try_out(0);
        self.advance();
        self.shorten();
        self.found();
        self.answer(Card::TestSound, true);
        self.advance();
        self.say(Who::You, Body::Text("I heard nothing".into()));
        self.say(Who::Assistant, Body::Text(invented::THEN.into()));
        self.say(Who::Assistant, Body::Card(Card::PutAside, Reply::Waiting));
    }

    fn say(&mut self, who: Who, body: Body) {
        if who == Who::You {
            self.minute += 1;
        }
        self.entries.push(Entry {
            who,
            minute: self.minute,
            body,
            open: false,
        });
    }

    fn ask(&mut self, text: &str) {
        let topic = invented::topic_of(text);
        self.ask_about(text, topic);
    }

    fn ask_about(&mut self, text: &str, topic: Option<Topic>) {
        self.shorten();
        self.say(Who::You, Body::Text(text.to_owned().into()));
        if self.assistant == Assistant::Running {
            self.next = Some(Next::Replied);
            return;
        }
        let body = match topic {
            Some(topic) => Body::Answer {
                topic,
                tried: None,
                short: false,
            },
            None => Body::NotFound(text.to_owned().into()),
        };
        self.say(Who::Sysman, body);
    }

    fn shorten(&mut self) {
        for entry in &mut self.entries {
            if let Body::Answer { short, .. } = &mut entry.body {
                *short = true;
            }
        }
    }

    fn topic(&self) -> Option<Topic> {
        self.entries.iter().rev().find_map(|e| match e.body {
            Body::Answer { topic, .. } => Some(topic),
            _ => None,
        })
    }

    fn tried(&mut self) -> Option<&mut Option<(usize, Stage)>> {
        self.entries.iter_mut().rev().find_map(|e| match &mut e.body {
            Body::Answer { tried, .. } => Some(tried),
            _ => None,
        })
    }

    fn tried_out(&self) -> Option<(usize, Stage)> {
        self.entries.iter().rev().find_map(|e| match &e.body {
            Body::Answer { tried, .. } => *tried,
            _ => None,
        })
    }

    fn try_out(&mut self, i: usize) {
        if let Some(tried) = self.tried() {
            *tried = Some((i, Stage::Running));
            self.next = Some(Next::Tried);
        }
    }

    /// From sysman's own answer to an assistant, or to how to get one.
    fn go_on(&mut self) {
        self.shorten();
        let body = match self.assistant {
            Assistant::Missing => Body::NoAssistant,
            Assistant::Found | Assistant::Running => Body::FirstUse,
        };
        self.say(Who::Sysman, body);
    }

    /// What sysman knows of the problem, to send or to copy.
    fn report(&self) -> String {
        let asked = self.entries.iter().find_map(|e| match &e.body {
            Body::Text(text) if e.who == Who::You => Some(text.clone()),
            _ => None,
        });
        let found = match self.topic() {
            Some(topic) => {
                let a = invented::answer(topic);
                format!("sysman found: {}\n{}", a.problem, a.why.join("\n"))
            }
            None => "sysman found nothing about it.".to_owned(),
        };
        let tried = match (self.topic(), self.tried_out()) {
            (Some(topic), Some((n, Stage::Done))) => {
                format!("\nAlready tried: {}.", invented::answer(topic).tries[n].title)
            }
            _ => String::new(),
        };
        format!(
            "{}\n{found}{tried}\nPlease find the cause, and ask me before you change anything.",
            asked.unwrap_or_default()
        )
    }

    fn found(&mut self) {
        self.assistant = Assistant::Running;
        let who = Who::Assistant;
        match self.topic() {
            Some(Topic::Sound | Topic::Moment) => {
                self.say(who, Body::Looked(&invented::LOOKED));
                self.say(who, Body::Text(invented::FOUND.into()));
                self.say(who, Body::Chart);
                self.say(who, Body::Lines);
                self.say(who, Body::Card(Card::TestSound, Reply::Waiting));
            }
            Some(Topic::Disk) => {
                self.say(who, Body::Looked(&invented::LOOKED_AT_TRASH));
                self.say(who, Body::Text(invented::FOUND_TRASH.into()));
                self.say(who, Body::Card(Card::EmptyTrash, Reply::Waiting));
            }
            _ => self.say(who, Body::Text(invented::NO_REPLY.into())),
        }
    }

    fn answer(&mut self, card: Card, yes: bool) {
        let Some(Body::Card(_, reply)) = (self.entries.iter_mut().rev())
            .map(|e| &mut e.body)
            .find(|b| matches!(b, Body::Card(c, Reply::Waiting | Reply::InTerminal) if *c == card))
        else {
            return;
        };
        if !yes {
            *reply = Reply::Refused;
            let (text, other) = card.after_no();
            self.say(Who::Assistant, Body::Text(text.into()));
            if let Some(other) = other {
                self.say(Who::Assistant, Body::Card(other, Reply::Waiting));
            }
        } else if card.root() && *reply == Reply::Waiting {
            *reply = Reply::InTerminal;
        } else {
            *reply = Reply::Allowed;
            self.next = Some(Next::Changed(card));
        }
    }

    fn close(&mut self) {
        self.next = None;
        self.assistant = Assistant::Found;
        for entry in &mut self.entries {
            if let Body::Card(_, reply @ (Reply::Waiting | Reply::InTerminal)) = &mut entry.body {
                *reply = Reply::Closed;
            }
        }
        let text = format!("{} is closed. You can still ask sysman.", self.chosen);
        self.say(Who::Sysman, Body::Text(text.into()));
    }

    fn advance(&mut self) {
        match self.next.take() {
            None => {}
            Some(Next::Tried) => {
                if let Some(Some((_, stage))) = self.tried() {
                    *stage = Stage::Done;
                }
            }
            Some(Next::Looked) => self.found(),
            Some(Next::Replied) => self.say(Who::Assistant, Body::Text(invented::NO_REPLY.into())),
            Some(Next::Changed(card)) if card.solved().is_some() => self.say(
                Who::Sysman,
                Body::Solved {
                    card,
                    kept: false,
                    watched: false,
                    undone: false,
                },
            ),
            Some(Next::Changed(_)) => {
                self.say(
                    Who::Assistant,
                    Body::Text("The sound was played without a fault. Did you hear it?".into()),
                );
            }
        }
    }
}

impl Body {
    fn read_from_its_top(&self) -> bool {
        matches!(self, Self::Answer { .. } | Self::FirstUse)
    }
}

enum Go {
    Top,
    End,
    To(usize),
}

pub struct Help {
    talk: Talk,
    input: Option<Entity<InputState>>,
    message: Option<Entity<TextareaState>>,
    chart: Rc<RefCell<ChartState>>,
    curves: (invented::Curve, invented::Curve),
    scroll: ScrollHandle,
    go: Option<Go>,
    /// The newest entry stays in view until the reader scrolls or presses something.
    follow: bool,
    /// The entry whose first message is in the field.
    drafted: Option<usize>,
    clear: bool,
    copied: bool,
}

impl Keep for Help {
    type State = Talk;

    fn keep(&self, _: &App) -> Talk {
        self.talk.clone()
    }
}

impl Help {
    pub fn new(kept: Option<Talk>, cx: &mut Context<Self>) -> Self {
        let scene = scene().unwrap_or(Scene::Well);
        Self::with(kept.unwrap_or_else(|| Talk::new(scene)), cx)
    }

    fn with(talk: Talk, cx: &mut Context<Self>) -> Self {
        let go = if matches!(talk.entries.last(), Some(e) if !e.body.read_from_its_top()) {
            Go::End
        } else {
            Go::Top
        };
        let this = Self {
            talk,
            input: None,
            message: None,
            chart: ChartState::new(),
            curves: (invented::sound_curve(), invented::slow_curve()),
            scroll: ScrollHandle::new(),
            go: Some(go),
            follow: false,
            drafted: None,
            clear: false,
            copied: false,
        };
        this.wait(cx);
        this
    }

    fn wait(&self, cx: &mut Context<Self>) {
        let Some(next) = self.talk.next else { return };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TAKES).await;
            this.update(cx, |this, cx| {
                if this.talk.next == Some(next) {
                    this.change(cx, Talk::advance);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Every step of the talk goes through here: what was added is brought into view, and what follows is started.
    fn change(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Talk)) {
        let before = self.talk.entries.len();
        let waiting = self.talk.next;
        f(&mut self.talk);
        let added = self.talk.entries.len().saturating_sub(before);
        if added > 0 {
            let long = matches!(self.talk.entries.last(), Some(e) if e.body.read_from_its_top());
            self.follow = false;
            self.go = Some(if long { Go::To(before) } else { Go::End });
        }
        if self.talk.next != waiting {
            self.wait(cx);
        }
        cx.notify();
    }

    fn ask(&mut self, text: &str, topic: Option<Topic>, cx: &mut Context<Self>) {
        let text = text.trim().to_owned();
        if !text.is_empty() {
            self.clear = true;
            self.change(cx, |talk| talk.ask_about(&text, topic));
        }
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let text = self
            .input
            .as_ref()
            .map(|i| i.read(cx).value().to_string())
            .unwrap_or_default();
        let topic = invented::topic_of(&text);
        self.ask(&text, topic, cx);
    }

    fn start_over(&mut self, cx: &mut Context<Self>) {
        let noticed = self.talk.noticed;
        let assistant = match self.talk.assistant {
            Assistant::Running => Assistant::Found,
            other => other,
        };
        self.talk = Talk {
            noticed,
            assistant,
            ..Talk::new(Scene::Well)
        };
        self.go = Some(Go::Top);
        self.clear = true;
        cx.notify();
    }

    fn ensure_widgets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = match self.talk.assistant {
            _ if self.talk.entries.is_empty() => "In your own words, such as “no sound” or “it is slow”".to_owned(),
            Assistant::Running => format!("Write to {}", self.talk.chosen),
            _ => "Ask something else".to_owned(),
        };
        let input = self.input.get_or_insert_with(|| {
            let input = cx.new(|cx| InputState::new(window, cx));
            cx.subscribe(&input, |this: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.send(cx);
                }
            })
            .detach();
            input.focus_handle(cx).focus(window, cx);
            input
        });
        let clear = std::mem::take(&mut self.clear);
        input.update(cx, |s, cx| {
            if clear {
                s.set_value("", window, cx);
            }
            s.set_placeholder(placeholder, window, cx);
        });
        if self.message.is_none() {
            self.message = Some(cx.new(|cx| {
                let mut s = TextareaState::new(window, cx).auto_grow(3, 8);
                s.set_placeholder("What should it know?", window, cx);
                s
            }));
        }
        let asks = (self.talk.entries.last())
            .filter(|e| e.body == Body::FirstUse)
            .map(|_| self.talk.entries.len());
        if asks.is_some() && asks != self.drafted {
            self.drafted = asks;
            let text = self.talk.report();
            if let Some(message) = &self.message {
                message.update(cx, |s, cx| s.set_value(text, window, cx));
            }
        }
        match self.go.take() {
            Some(Go::Top) => self.scroll.set_offset(Point::default()),
            Some(Go::End) => self.follow = true,
            Some(Go::To(i)) => self.scroll.scroll_to_top_of_item(i),
            None => {}
        }
        if self.follow {
            self.scroll.scroll_to_bottom();
        }
    }

    fn field(&self, label: &'static str, cx: &Context<Self>) -> Div {
        let icon = if self.talk.assistant == Assistant::Running {
            IconName::PencilLine
        } else {
            IconName::Search
        };
        field(icon, self.input.as_ref(), Vec::new(), None, cx)
            .h(rem_px(40.))
            .max_w_full()
            .pr(rem_px(6.))
            .child(
                Button::new("help-ask")
                    .small()
                    .primary()
                    .label(label)
                    .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
            )
    }

    fn bar(&self, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let running = self.talk.assistant == Assistant::Running;
        toolbar(cx)
            .children(views::switch(Tab::Help, cx))
            .child(div().flex_1())
            .when(running, |d| {
                d.child(
                    status(Tone::Good.colour(t), format!("{} is running", self.talk.chosen))
                        .text_size(t.caption)
                        .flex_shrink_0(),
                )
                .child(
                    caption("212 MB of memory, 1% of the processor", cx)
                        .font_features(t.numbers.clone())
                        .min_w_0()
                        .truncate(),
                )
                .child(
                    Button::new("help-stop")
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::CircleStop))
                        .label("Stop")
                        .tooltip("Ends the talk and closes the assistant")
                        .on_click(cx.listener(|this, _, _, cx| this.change(cx, Talk::close))),
                )
            })
            .when(!self.talk.entries.is_empty(), |d| {
                d.child(
                    button("help-new", "New question", cx)
                        .icon(Icon::new(IconName::Plus))
                        .on_click(cx.listener(|this, _, _, cx| this.start_over(cx))),
                )
            })
    }
}

fn column(cx: &App) -> Div {
    div()
        .w_full()
        .max_w(rem_px(COLUMN))
        .mx_auto()
        .px(theme(cx).page_padding)
}

impl Render for Help {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_widgets(window, cx);
        let started = !self.talk.entries.is_empty();
        let bar = self.bar(cx);
        let body = if started {
            self.entries(cx)
        } else {
            vec![self.start(cx).into_any_element()]
        };
        let composer = started.then(|| {
            hairline_top(div().flex_shrink_0().py(rem_px(12.)), theme(cx)).child(column(cx).child(self.field(
                if self.talk.assistant == Assistant::Running {
                    "Send"
                } else {
                    "Ask"
                },
                cx,
            )))
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                // a talk with an assistant is not thrown away by one key
                if e.keystroke.key == "escape"
                    && !this.talk.entries.is_empty()
                    && this.talk.assistant != Assistant::Running
                {
                    this.start_over(cx);
                    cx.stop_propagation();
                }
            }))
            .child(bar)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("help-page")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .on_scroll_wheel(cx.listener(|this, _, _, _| this.follow = false))
                            .on_any_mouse_down(cx.listener(|this, _, _, _| this.follow = false))
                            .children(body),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
            .children(composer)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext, px};

    use super::*;
    use crate::ui::theme::{Appearance, TextSize, install};

    fn open(scene: Scene, cx: &mut TestAppContext) -> (Entity<Help>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install(Appearance::Dark, TextSize::default(), cx);
        });
        let help = cx.new(|cx| Help::with(Talk::new(scene), cx));
        let root = help.clone();
        let (_, cx) = cx.add_window_view(|window, cx| gpui_component::Root::new(root, window, cx));
        cx.run_until_parked();
        (help, cx)
    }

    fn settle(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(TAKES * 2);
        cx.run_until_parked();
    }

    fn changed(talk: &Talk) -> bool {
        talk.next.is_some() || (talk.entries.iter()).any(|e| matches!(e.body, Body::Solved { .. }))
    }

    #[test]
    fn made_up_data_shows_only_for_a_named_scene() {
        for (scene, name) in Scene::ALL {
            assert_eq!(Scene::named(name), Some(scene));
        }
        for name in ["", "1", "Sound", "real"] {
            assert_eq!(Scene::named(name), None, "{name:?}");
        }
        assert_eq!(
            View::of(Tab::Help),
            [View::Main, View::Findings],
            "nobody asked for a scene here"
        );
    }

    #[gpui::test]
    fn every_scene_draws(cx: &mut TestAppContext) {
        for (scene, _) in Scene::ALL {
            let (help, cx) = open(scene, cx);
            help.update(cx, |help, cx| {
                help.talk.entries.iter_mut().for_each(|e| e.open = true);
                cx.notify();
            });
            settle(cx);
        }
    }

    #[test]
    fn no_changes_nothing_and_an_answered_card_is_not_answered_again() {
        for card in Card::ALL {
            let mut talk = Talk::new(Scene::Well);
            talk.say(Who::Assistant, Body::Card(card, Reply::Waiting));
            talk.answer(card, false);
            assert!(!changed(&talk), "{card:?} went on after a no");
            let refused = talk.clone();
            talk.answer(card, true);
            assert_eq!(talk, refused, "{card:?} took a yes after the no");
        }
    }

    #[test]
    fn a_step_for_an_administrator_is_never_run_from_here() {
        let mut talk = Talk::new(Scene::CardRoot);
        talk.answer(Card::OlderVersion, true);
        assert!(!changed(&talk), "opening the terminal is not having run it");
        talk.answer(Card::OlderVersion, true);
        assert_eq!(talk.next, Some(Next::Changed(Card::OlderVersion)));
        for card in Card::ALL {
            let needs_root = matches!(&card.permission().change,
                crate::ui::widgets::permission::Change::Command(c) if c.contains("sudo"));
            assert_eq!(card.root(), needs_root, "{card:?}");
        }
    }

    #[test]
    fn closing_the_assistant_drops_what_it_asked_for() {
        let mut talk = Talk::new(Scene::Agent);
        talk.close();
        talk.answer(Card::PutAside, true);
        assert!(!changed(&talk));
    }

    #[gpui::test]
    fn enter_sends_a_message_and_never_answers_a_card(cx: &mut TestAppContext) {
        let (help, cx) = open(Scene::Agent, cx);
        cx.simulate_keystrokes("enter");
        settle(cx);
        cx.simulate_input("yes");
        cx.simulate_keystrokes("enter");
        settle(cx);
        help.read_with(cx, |help, _| {
            assert!(!changed(&help.talk));
            assert!(
                (help.talk.entries.iter()).any(|e| e.body == Body::Card(Card::PutAside, Reply::Waiting)),
                "only its own buttons answer it"
            );
            assert!(help.talk.entries.iter().any(|e| e.body == Body::Text("yes".into())));
        });
    }

    #[gpui::test]
    fn scrolling_back_to_read_is_not_pulled_down_again(cx: &mut TestAppContext) {
        let (help, cx) = open(Scene::Agent, cx);
        cx.simulate_resize(gpui::size(px(860.), px(520.)));
        cx.run_until_parked();
        let offset = |cx: &mut VisualTestContext| help.read_with(cx, |help, _| help.scroll.offset().y);
        let newest = offset(cx);
        assert!(newest < px(-200.), "opens at the newest entry");
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: gpui::point(px(400.), px(300.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(150.))),
            ..Default::default()
        });
        help.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(offset(cx), newest + px(150.));
    }

    #[gpui::test]
    fn escape_leaves_an_answer_but_keeps_a_talk(cx: &mut TestAppContext) {
        let (help, cx) = open(Scene::Sound, cx);
        cx.simulate_keystrokes("escape");
        help.read_with(cx, |help, _| assert!(help.talk.entries.is_empty()));
        let (help, cx) = open(Scene::Agent, cx);
        cx.simulate_keystrokes("escape");
        help.read_with(cx, |help, _| assert!(!help.talk.entries.is_empty()));
    }

    #[test]
    fn everyday_words_find_their_answer() {
        for (text, topic) in [
            ("There is NO SOUND from firefox", Some(Topic::Sound)),
            ("wifi slow", Some(Topic::Internet)),
            ("why is my laptop so hot", Some(Topic::Slow)),
            ("no space left", Some(Topic::Disk)),
            ("printer", None),
        ] {
            assert_eq!(invented::topic_of(text), topic, "{text}");
        }
    }
}
