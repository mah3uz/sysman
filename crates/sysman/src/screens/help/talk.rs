use gpui::{
    AnyElement, App, AppContext, Context, Div, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;

use super::cards::{self, Part, detail, more_after};
use super::page::{Text, bubble};
use super::written::looked_again;
use super::{Help, Open};
use crate::charts::format;
use crate::data::agent::State as Went;
use crate::data::assist::{Body, CardState, Item, Matter, Notice, State, StepItem};
use crate::ui::assistants::mark;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::{button, labelled};
use crate::ui::widgets::inspector::{action, facts_card};
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, dot};
use crate::ui::widgets::permission::{note, notice};
use crate::ui::widgets::prose::{self, Kind};
use crate::ui::widgets::ring::{field_ring, ring, tab_leaves};
use crate::ui::widgets::state::{spinner, to_copy};
use crate::ui::widgets::text::{body_said, body_to_select, caption_said, footnote_to_select, is_selecting};

const FIELD_RADIUS: gpui::Rems = rem_px(8.);
const MOST_ROWS: usize = 8;
pub(super) const YOU_ENDED: &str = "You ended the talk";

pub(super) const SENT_FIRST: &str = "Sent the first message to ";

pub(super) fn first_sent(name: &str) -> String {
    format!("{SENT_FIRST}{name}")
}

fn one_line(text: &str, cx: &App) -> Div {
    // a longer one is whole, and to be selected, once the line is opened
    match text.len() > 120 || text.contains('\n') {
        true => body_said(text.to_owned(), cx).min_w_0().truncate(),
        false => body_to_select(text.to_owned(), cx).min_w_0(),
    }
}

struct Sent {
    first: bool,
    own: String,
    added: String,
    files: Option<Div>,
    at_us: u64,
}

pub(super) fn drawn(block: Option<(Kind, String)>) -> AnyElement {
    let block = block.map(|(kind, text)| prose::block("prose", kind, text));
    div().children(block).into_any_element()
}

impl Help {
    pub(super) fn words(&self, key: u64, n: usize, cx: &Context<Self>) -> AnyElement {
        let talking = self.assistant.read(cx).talking.as_ref();
        let text = talking.and_then(|t| match &t.item(key)?.body {
            Body::Words(words) => Some(&*words.text),
            _ => None,
        });
        let block = text.and_then(|text| self.page.block(Text::Words(key), n, text));
        match block {
            Some((kind, text)) if self.page.grows(key, n) => prose::open_block("prose", kind, text).into_any_element(),
            block => drawn(block),
        }
    }

    pub(super) fn item(&mut self, key: u64, window: &mut Window, cx: &Context<Self>) -> AnyElement {
        let assistant = self.assistant.read(cx);
        let Some((talking, item)) = assistant.talking.as_ref().and_then(|t| Some((t, t.item(key)?))) else {
            return div().into_any_element();
        };
        let name = talking.assist.name.clone();
        match &item.body {
            Body::Card(card) => {
                let card = card.clone();
                match card.state {
                    CardState::Open => self.asking(&card, &name, window, cx),
                    _ => self.answered(key, &card, window, cx),
                }
            }
            Body::Step(step) => {
                let step = step.clone();
                self.step(key, &step, cx)
            }
            Body::Notice(notice) => {
                let notice = notice.clone();
                self.told(key, &notice, cx)
            }
            Body::Found(answer) => {
                let text = looked_again(answer);
                let label = body_to_select(text.clone(), cx).min_w_0();
                self.quiet(Open::Item(key), Some(IconName::Search), label, text, false, cx)
            }
            Body::Sent { .. } => {
                let (own, added) = talking.parts(item);
                let sent = Sent {
                    first: talking.is_first(item),
                    own: own.trim().to_owned(),
                    added: added.trim().to_owned(),
                    files: match &item.body {
                        Body::Sent { attached, .. } => self.sent_files(key, attached, window, cx),
                        _ => None,
                    },
                    at_us: talking.at_us(key),
                };
                self.sent(key, &name, sent, cx)
            }
            Body::Words(_) => div().into_any_element(),
        }
    }

    /// What the user wrote, and in a quiet line what went with it.
    fn sent(&self, key: u64, name: &str, sent: Sent, cx: &Context<Self>) -> AnyElement {
        let Sent {
            first,
            own,
            added,
            files,
            at_us,
        } = sent;
        let (label, all) = match (first, own.is_empty()) {
            (true, _) => (first_sent(name), own.clone()),
            (_, true) => (format!("Told {name} how it went"), added),
            _ => (format!("With it, {name} was told how it went"), added),
        };
        let bubble = (!first && !(own.is_empty() && files.is_none())).then(|| bubble(own, at_us, files, cx));
        let row = (!all.is_empty()).then(|| {
            let (open, text) = (Open::Item(key), one_line(&label, cx));
            let row = self.quiet(open, Some(IconName::Share), text, label, true, cx);
            self.opened(row, open, || vec![Part::text(format!("As {name} got it"), &all)], cx)
        });
        match bubble {
            Some(bubble) => div().flex().flex_col().gap(rem_px(6.)).child(bubble).children(row),
            None => div().children(row),
        }
        .into_any_element()
    }

    /// A quiet line with what it holds below it.
    pub(super) fn opened(
        &self,
        line: AnyElement,
        open: Open,
        parts: impl FnOnce() -> Vec<Part>,
        cx: &Context<Self>,
    ) -> AnyElement {
        if !self.is_opened(open) {
            return line;
        }
        let parts = parts().into_iter().enumerate();
        let parts: Vec<_> = parts.map(|(n, part)| div().id(n).child(detail(part, cx))).collect();
        let below = div()
            .flex()
            .flex_col()
            .gap(rem_px(8.))
            .px(rem_px(8.))
            .pb(rem_px(8.))
            .children(parts);
        div().child(line).child(below).into_any_element()
    }

    /// One quiet line of the talk, which opens where there is more to it.
    pub(super) fn quiet(
        &self,
        key: Open,
        icon: Option<IconName>,
        label: Div,
        spoken: String,
        opens: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = theme(cx);
        let open = self.is_opened(key);
        let line = div()
            .w_full()
            .min_h(rem_px(32.))
            .px(rem_px(10.))
            .py(rem_px(5.))
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(9.))
            .text_color(t.text_secondary)
            .child(match icon {
                Some(icon) => Icon::new(icon)
                    .small()
                    .flex_shrink_0()
                    .text_color(if icon == IconName::X {
                        t.red_text
                    } else {
                        t.text_tertiary
                    })
                    .into_any_element(),
                None => spinner(cx),
            })
            .child(label.flex_1());
        if !opens {
            return line.into_any_element();
        }
        let chevron = if open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let line = line
            .child(Icon::new(chevron).xsmall().flex_shrink_0().text_color(t.text_tertiary))
            .id(SharedString::from(format!("help-line-{key:?}")))
            .role(Role::Button)
            .aria_label(spoken)
            .aria_expanded(open)
            .rounded(t.sub_radius)
            .cursor_pointer()
            .hover(|d| d.text_color(t.text).bg(t.wash.opacity(0.04)))
            .on_click(cx.listener(move |this, _, window, cx| {
                if !is_selecting(window, cx) {
                    this.turn(key, cx);
                }
            }));
        ring(line, t.blue).test_support().into_any_element()
    }

    fn step(&self, key: u64, step: &StepItem, cx: &Context<Self>) -> AnyElement {
        let icon = match step.state {
            Went::Waiting | Went::Running => None,
            Went::Done => Some(IconName::Check),
            Went::Failed => Some(IconName::X),
        };
        let icon = icon.or(self.ending_known(cx).then_some(IconName::X));
        let more = step.command.is_some()
            || step.input.is_some()
            || !step.files.is_empty()
            || !step.changes.is_empty()
            || !step.output.trim().is_empty();
        let open = Open::Item(key);
        let line = self.quiet(open, icon, one_line(&step.text, cx), step.text.clone(), more, cx);
        if !more {
            return line;
        }
        let parts = || {
            let command = step.command.as_deref().map(|text| Part::text("The command", text));
            let input = step.input.as_deref().filter(|_| command.is_none());
            let input = input.map(|text| Part::text("With", text));
            let files = (!step.files.is_empty()).then(|| Part::text("Files", &step.files.join("\n")));
            let changes = step.changes.iter().map(|c| Part::change(c, "What it changed in"));
            let output = (!step.output.trim().is_empty()).then(|| Part::text("What came of it", &step.output));
            let all = command.into_iter().chain(input).chain(files);
            all.chain(changes).chain(output).collect()
        };
        self.opened(line, open, parts, cx)
    }

    fn ending_known(&self, cx: &App) -> bool {
        self.assistant
            .read(cx)
            .talking
            .as_ref()
            .is_some_and(|t| t.ending().is_some())
    }

    pub(super) fn working(&self, cx: &Context<Self>) -> AnyElement {
        let Some(talking) = &self.assistant.read(cx).talking else {
            return div().into_any_element();
        };
        let name = &talking.assist.name;
        let text = match talking.assist.state() {
            State::Starting => format!("{name} is starting…"),
            _ => format!("{name} is working…"),
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(8.))
            .child(spinner(cx))
            .child(mark(name, 16., cx))
            .child(body_said(text, cx).text_color(theme(cx).text_secondary))
            .into_any_element()
    }

    fn told(&self, key: u64, told: &Notice, cx: &Context<Self>) -> AnyElement {
        let talking = self.assistant.read(cx).talking.as_ref();
        let last = talking
            .and_then(|t| t.assist.items().next_back())
            .is_some_and(|item| item.key == key);
        let idle = talking.is_some_and(|t| *t.assist.state() == State::Idle);
        let icon = match told.matter {
            Matter::Limit => IconName::Hourglass,
            Matter::Network => IconName::Unplug,
            Matter::SignIn => IconName::KeyRound,
            Matter::Other => IconName::TriangleAlert,
        };
        let mut buttons = vec![];
        if told.matter == Matter::Limit && last && idle {
            let end = button("help-limit-end", "End the talk", cx)
                .on_click(cx.listener(|this, _, _, cx| this.end(cx)))
                .into_any_element();
            let go_on = labelled(Button::new("help-go-on").small().primary(), "Go on", cx)
                .debug_selector(|| "help-go-on".into())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.assistant.update(cx, |a, cx| a.go_on(cx));
                }))
                .into_any_element();
            buttons = vec![end, go_on];
        }
        let name = talking.map_or_else(String::new, |t| t.assist.name.clone());
        let more = self.last_words(told, &name, Open::Item(key), cx);
        let tint = Tone::Warning.colour(theme(cx));
        notice(icon, tint, told.title.clone(), told.text.clone(), more, buttons, cx).into_any_element()
    }

    fn last_words(&self, told: &Notice, name: &str, open: Open, cx: &Context<Self>) -> Option<AnyElement> {
        let said = told.details.clone()?;
        let line = self.opener(open, format!("What {name} said"), cx);
        let text = div()
            .font_family(theme(cx).mono.clone())
            .child(footnote_to_select(said, cx));
        let text = self.is_opened(open).then(|| facts_card(cx).child(text));
        let all = div().flex().flex_col().gap(rem_px(8.)).child(line).children(text);
        Some(all.into_any_element())
    }

    pub(super) fn ended(&self, cx: &Context<Self>) -> AnyElement {
        let assistant = self.assistant.read(cx);
        let Some((talking, ending)) = assistant.talking.as_ref().and_then(|t| Some((t, t.ending()?))) else {
            return div().into_any_element();
        };
        let t = theme(cx);
        let name = talking.assist.name.clone();
        let matter = ending.notice.as_ref().map(|n| n.matter);
        let (icon, tint) = match matter {
            None => (IconName::CircleStop, t.text_tertiary),
            Some(Matter::SignIn) => (IconName::KeyRound, t.orange),
            Some(Matter::Network) => (IconName::Unplug, t.orange),
            Some(_) => (IconName::CircleX, t.red),
        };
        let (title, text) = match &ending.notice {
            Some(n) => (n.title.clone(), n.text.clone()),
            None => (
                YOU_ENDED.to_owned(),
                format!("{name} has ended. What was found stays here until you ask something new."),
            ),
        };
        let mut more = vec![];
        let command = ending.notice.as_ref().and_then(|n| n.command);
        more.extend(command.map(|command| to_copy(command, cx).into_any_element()));
        if !ending.gone {
            let text = "Something that it started may still be running. Processes shows what runs now.";
            more.push(note(IconName::TriangleAlert, Some(t.orange), text, cx).into_any_element());
        }
        if talking.left_waiting {
            let text = "A card was still waiting for you. It was closed, so that was not done.";
            more.push(note(IconName::Hand, None, text, cx).into_any_element());
        }
        let unsent = Some(assistant.talk.words.to_string()).filter(|text| !text.trim().is_empty());
        if let Some(unsent) = unsent {
            let text = format!("Not sent, and in the field again after a new start: {unsent}");
            more.push(note(IconName::Pencil, None, text, cx).into_any_element());
        }
        more.extend(
            ending
                .notice
                .as_ref()
                .and_then(|n| self.last_words(n, &name, Open::Said, cx)),
        );
        let mut buttons = vec![];
        if assistant.offer.is_none() {
            let main = matter.is_some();
            let again = match matter {
                Some(Matter::SignIn | Matter::Network) => "Try again",
                _ => "Start again",
            };
            let start = if main {
                labelled(Button::new("help-restart").small().primary(), again, cx)
            } else {
                button("help-restart", again, cx)
            };
            let start = start
                .debug_selector(|| "help-restart".into())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.assistant.update(cx, |a, cx| a.again(cx));
                }));
            let copy = || {
                button("help-report", "Copy report", cx)
                    .icon(Icon::new(IconName::Copy))
                    .on_click(cx.listener(|this, _, _, cx| this.copy_report(cx)))
            };
            let new = button("help-new-after", "New question", cx)
                .on_click(cx.listener(|this, _, _, cx| this.start_over(cx)));
            let forget = button("help-forget", "Not now", cx).on_click(cx.listener(|this, _, _, cx| {
                this.assistant.update(cx, |a, cx| a.make_room(cx));
            }));
            buttons = match matter {
                None => vec![start.into_any_element(), new.into_any_element()],
                Some(Matter::SignIn) => vec![forget.into_any_element(), start.into_any_element()],
                Some(Matter::Network) => vec![start.into_any_element()],
                Some(_) => vec![copy().into_any_element(), start.into_any_element()],
            };
        }
        notice(icon, tint, title, text, more, buttons, cx).into_any_element()
    }

    pub(super) fn end(&mut self, cx: &mut Context<Self>) {
        self.assistant.update(cx, |a, cx| a.change(|assist| assist.close(), cx));
    }

    /// Who runs, what that takes, and the way to end it.
    pub(super) fn running(&self, cx: &Context<Self>) -> Option<Div> {
        let assistant = self.assistant.read(cx);
        let talking = assistant.talking_anywhere().filter(|t| t.ending().is_none())?;
        let elsewhere = assistant.talking.is_none();
        let t = theme(cx);
        let name = &talking.assist.name;
        let used = talking.used.map(|used| {
            let share = used.share * 100.;
            let share = if share > 0. && share < 1. {
                "under 1".into()
            } else {
                format!("{share:.0}")
            };
            format!(
                "{} of memory, {share}% of the processor",
                format::bytes(used.memory as f64)
            )
        });
        let card = mark(name, 16., cx);
        let end = action("help-end", IconName::CircleStop, "End the talk")
            .debug_selector(|| "help-end".into())
            .on_click(cx.listener(|this, _, _, cx| this.end(cx)));
        let there = action("help-elsewhere", IconName::ArrowRight, "Show it")
            .debug_selector(|| "help-elsewhere".into())
            .on_click(cx.listener(|this, _, _, cx| {
                this.wants_keys = true;
                this.assistant.update(cx, |a, cx| {
                    if let Some(id) = a.at_work().map(|(id, _)| id.to_owned()) {
                        a.show(&id, cx);
                    }
                });
            }));
        let what = match elsewhere {
            true if talking.has_open_card() => format!("{name} waits for your answer in another conversation"),
            true => format!("{name} is running in another conversation"),
            false => format!("{name} is running"),
        };
        Some(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(rem_px(6.))
                .child(dot(t.green, 6.))
                .child(card)
                .child(footnote_to_select(what, cx).text_color(t.text))
                .children(
                    used.filter(|_| !elsewhere)
                        .map(|used| caption_said(used, cx).font_features(t.numbers.clone())),
                )
                .child(div().flex_1())
                .child(if elsewhere { there } else { end }),
        )
    }

    pub(super) fn ensure_writing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let assistant = self.assistant.read(cx);
        let Some(talking) = &assistant.talking else {
            self.writing = None;
            self.agreed.words = SharedString::default();
            return;
        };
        let (name, words) = (talking.assist.name.clone(), assistant.talk.words.clone());
        let writing = self.writing.get_or_insert_with(|| {
            let field = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(1, MOST_ROWS)
                    .submit_on_enter(true)
            });
            cx.subscribe(&field, |this: &mut Self, field, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => this.say(cx),
                InputEvent::Change => {
                    let text = field.read(cx).value();
                    if text != this.agreed.words {
                        this.agreed.words = text.clone();
                        this.assistant.update(cx, |a, cx| {
                            a.talk.words = text;
                            cx.notify();
                        });
                    }
                }
                _ => {}
            })
            .detach();
            field
        });
        writing.update(cx, |s, cx| s.set_placeholder(format!("Write to {name}"), window, cx));
        if words != self.agreed.words {
            self.agreed.words = words.clone();
            writing.update(cx, |s, cx| {
                let end = words.len();
                s.set_value(words, window, cx);
                s.set_selected_range(end..end, cx);
            });
            if window.is_window_active() {
                self.focus_field(window, cx);
            }
        }
    }

    fn say(&mut self, cx: &mut Context<Self>) {
        if self.assistant.update(cx, |a, cx| a.say(cx)) {
            self.page.to_newest();
            cx.notify();
        }
    }

    pub(super) fn write_foot(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let field = self.writing.as_ref()?;
        let assistant = self.assistant.read(cx);
        let talking = assistant.talking.as_ref().filter(|t| t.ending().is_none())?;
        let t = theme(cx);
        let name = &talking.assist.name;
        let files = assistant.tray.to_send(assistant.sees());
        let empty = field.read(cx).value().trim().is_empty();
        let ready = files.is_some_and(|files| files.is_ok_and(|files| !empty || !files.is_empty()));
        let stop = talking.working().then(|| {
            button("help-stop", "Stop", cx)
                .icon(Icon::new(IconName::CircleStop))
                .debug_selector(|| "help-stop".into())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.assistant.update(cx, |a, cx| a.change(|assist| assist.stop(), cx));
                }))
        });
        let not_sent = talking.not_sent.as_ref().map(|n| {
            let text = format!("{}: {}", n.title, n.text);
            note(IconName::Info, Some(t.orange), text, cx).pb(rem_px(8.))
        });
        let send = labelled(Button::new("help-say").small().primary(), "Send", cx)
            .debug_selector(|| "help-say".into())
            .disabled(!ready)
            .on_click(cx.listener(|this, _, _, cx| this.say(cx)));
        let text = tab_leaves(div())
            .flex_1()
            .min_w_0()
            .debug_selector(|| "help-write".into())
            .child(
                Textarea::new(field)
                    .appearance(false)
                    .small()
                    .aria_label(format!("Write to {name}")),
            );
        let bar = div()
            .relative()
            .min_h(rem_px(40.))
            .flex()
            .rounded(FIELD_RADIUS)
            .bg(if t.mode.is_dark() { t.card } else { t.panel })
            .border_1()
            .border_color(t.control_border);
        let bar = match self.tray(window, cx) {
            Some(tray) => bar
                .flex_col()
                .gap(rem_px(6.))
                .p(rem_px(7.))
                .child(tray)
                .child(text.ml(rem_px(-5.)))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(rem_px(4.))
                        .children(self.adding(true, cx))
                        .child(div().flex_1())
                        .children(stop)
                        .child(send),
                ),
            None => bar
                .flex_row()
                .items_center()
                .gap(rem_px(6.))
                .pl(rem_px(9.))
                .pr(rem_px(6.))
                .child(
                    Icon::new(IconName::Pencil)
                        .small()
                        .flex_shrink_0()
                        .text_color(t.text_secondary),
                )
                .child(text)
                .children(self.adding(false, cx))
                .children(stop)
                .child(send),
        };
        let bar = bar.child(field_ring(field, FIELD_RADIUS));
        Some(div().children(not_sent).child(bar))
    }

    /// What a screen reader is told about the talk: what waits for the user first of all.
    pub(super) fn spoken_talk(&self, cx: &App) -> Option<String> {
        let assistant = self.assistant.read(cx);
        let talking = assistant.talking.as_ref()?;
        let name = &talking.assist.name;
        if let Some(card) = assistant.open_card() {
            // the same title twice would not be read again without how many are left
            let more = more_after(assistant.open_cards());
            let told = cards::told(card, name).trim_end_matches('.').to_owned();
            let said = [told].into_iter().chain(more);
            return Some(said.collect::<Vec<_>>().join(". "));
        }
        Some(match talking.assist.state() {
            State::Starting => format!("{name} is starting…"),
            State::Working => format!("{name} is working…"),
            State::Idle => match talking.assist.items().next_back() {
                Some(Item {
                    body: Body::Notice(n), ..
                }) => n.title.clone(),
                _ => format!("{name} has answered"),
            },
            State::Ended(ending) => match &ending.notice {
                Some(n) => format!("{}. {}", n.title, n.text),
                None => YOU_ENDED.into(),
            },
        })
    }
}
