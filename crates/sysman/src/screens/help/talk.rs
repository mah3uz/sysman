use std::ops::Range;

use gpui::{
    AnyElement, AppContext, Context, Div, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;

use super::cards::{Part, detail, more_after, title};
use super::written::looked_again;
use super::{Help, Open};
use crate::charts::format;
use crate::data::agent::State as Went;
use crate::data::assist::{Body, How, Item, Matter, Notice, OwnFiles, State, StepItem, Written};
use crate::data::desktop::{Program, Who};
use crate::screens::processes::Icons;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::app_icon::known_icon;
use crate::ui::widgets::button::{button, labelled};
use crate::ui::widgets::inspector::{action, facts_card};
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, dot};
use crate::ui::widgets::permission::{note, notice};
use crate::ui::widgets::ring::{field_ring, ring, tab_leaves};
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::text::{body, body_said, caption_said, footnote_said};

const FIELD_RADIUS: gpui::Rems = rem_px(8.);
const MOST_ROWS: usize = 8;
pub(super) const YOU_ENDED: &str = "You ended the talk";

pub(super) fn first_sent(name: &str) -> String {
    format!("Sent the first message to {name}")
}

impl Help {
    pub(super) fn words(&self, key: u64, piece: &Range<usize>, cx: &Context<Self>) -> AnyElement {
        let talking = self.assistant.read(cx).talking.as_ref();
        let text = talking.and_then(|t| match &t.item(key)?.body {
            Body::Words(words) => words.text.get(piece.clone()),
            _ => None,
        });
        // plain text: a link in it is not to be followed, nor a picture loaded
        body_said(text.unwrap_or_default().trim_matches('\n').to_owned(), cx).into_any_element()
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
                self.card(&card, &name, window, cx)
            }
            Body::Step(step) => {
                let step = step.clone();
                self.step(key, &step, cx)
            }
            Body::Notice(notice) => {
                let notice = notice.clone();
                self.told(key, &notice, cx)
            }
            Body::Found(answer) => note(IconName::Search, None, looked_again(answer), cx).into_any_element(),
            Body::Sent { .. } => {
                let (own, added) = talking.parts(item);
                let first = talking.is_first(item);
                let (own, added) = (own.to_owned(), added.trim().to_owned());
                let files = match &item.body {
                    Body::Sent { attached, .. } => self.sent_files(key, attached, window, cx),
                    _ => None,
                };
                let sent = self.sent(key, first, own, added, &name, cx);
                div().child(sent).children(files).into_any_element()
            }
            Body::Words(_) => div().into_any_element(),
        }
    }

    fn sent(&self, key: u64, first: bool, own: String, added: String, name: &str, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let (label, all) = match (first, own.is_empty()) {
            (true, _) => (first_sent(name), own.clone()),
            (_, true) => (format!("Told {name} how it went"), added),
            _ => (format!("With it, {name} was told how it went"), added),
        };
        let open = self.is_opened(Open::Item(key));
        let said =
            (!first && !own.is_empty()).then(|| body_said(own, cx).font_weight(t.weight_semibold).into_any_element());
        let row = (!all.is_empty()).then(|| {
            let row = self.quiet(key, Some(IconName::Share), label, true, cx);
            div().flex().flex_col().gap(rem_px(6.)).child(row).when(open, |d| {
                d.child(detail(Part::text(format!("As {name} got it"), &all), cx))
            })
        });
        div()
            .flex()
            .flex_col()
            .gap(rem_px(4.))
            .children(said)
            .children(row)
            .into_any_element()
    }

    /// One quiet line of the talk, which opens where there is more to it.
    fn quiet(&self, key: u64, icon: Option<IconName>, text: String, opens: bool, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let open = self.is_opened(Open::Item(key));
        let line = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(8.))
            .text_color(t.text_secondary)
            .child(match icon {
                Some(icon) => Icon::new(icon).small().flex_shrink_0().into_any_element(),
                None => spinner(cx),
            })
            .child(body(text.clone(), cx).min_w_0().truncate());
        if !opens {
            return line.into_any_element();
        }
        let chevron = if open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let line = line
            .child(Icon::new(chevron).xsmall().flex_shrink_0())
            .id(("help-line", key))
            .role(Role::Button)
            .aria_label(text)
            .aria_expanded(open)
            .rounded(t.sub_radius)
            .cursor_pointer()
            .hover(|d| d.text_color(t.text))
            .on_click(cx.listener(move |this, _, _, cx| this.turn(Open::Item(key), cx)));
        div()
            .flex()
            .child(ring(line, t.blue).min_w_0().test_support())
            .into_any_element()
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
        let line = self.quiet(key, icon, step.text.clone(), more, cx);
        if !more || !self.is_opened(Open::Item(key)) {
            return line;
        }
        let part = |title: &'static str, text: &str| Part::text(title, text);
        let command = step.command.as_deref().map(|text| part("What it ran by itself", text));
        let input = step
            .input
            .as_deref()
            .filter(|_| command.is_none())
            .map(|text| part("With", text));
        let files = (!step.files.is_empty()).then(|| part("Files", &step.files.join("\n")));
        let changes = step.changes.iter().map(|c| Part::change(c, "What it changed in"));
        let output = (!step.output.trim().is_empty()).then(|| part("What came of it", &step.output));
        let all = command
            .into_iter()
            .chain(input)
            .chain(files)
            .chain(changes)
            .chain(output);
        let all: Vec<Div> = all.map(|p| detail(p, cx)).collect();
        div()
            .flex()
            .flex_col()
            .gap(rem_px(6.))
            .pb(rem_px(6.))
            .child(line)
            .children(all)
            .into_any_element()
    }

    fn ending_known(&self, cx: &gpui::App) -> bool {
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
        let text = div().font_family(theme(cx).mono.clone()).child(footnote_said(said, cx));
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
        if !ending.gone {
            let text = "Something that it started may still be running. Processes shows what runs now.";
            more.push(note(IconName::TriangleAlert, Some(t.orange), text, cx).into_any_element());
        }
        if talking.left_waiting {
            let text = "A card was still waiting for you. It was closed, so that was not done.";
            more.push(note(IconName::Hand, None, text, cx).into_any_element());
        }
        let unsent = Some(assistant.talk.words.to_string()).filter(|text| !text.trim().is_empty());
        let files = assistant.tray.entries.iter().map(|e| e.name.clone());
        let unsent: Vec<_> = unsent.into_iter().chain(files).collect();
        if !unsent.is_empty() {
            let unsent = unsent.join(", ");
            let text = format!("Not sent, and in the field again after a new start: {unsent}");
            more.push(note(IconName::Pencil, None, text, cx).into_any_element());
        }
        more.extend(
            ending
                .notice
                .as_ref()
                .and_then(|n| self.last_words(n, &name, Open::Said, cx)),
        );
        more.extend(self.own_files(&ending.own, &name, cx));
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
                this.assistant.update(cx, |a, cx| a.clear(cx));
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

    fn own_files(&self, own: &OwnFiles, name: &str, cx: &Context<Self>) -> Option<AnyElement> {
        let n = own.written.len();
        if n == 0 && !own.more {
            return None;
        }
        let label = match (n, own.more) {
            (0, _) => format!("{name} may have written files in its own folders. There are too many to compare."),
            (1, false) => format!("1 file that {name} wrote in its own folders"),
            (_, false) => format!("{n} files that {name} wrote in its own folders"),
            (_, true) => format!("{n} files and more that {name} wrote in its own folders"),
        };
        if n == 0 {
            return Some(note(IconName::Info, None, label, cx).into_any_element());
        }
        let runs = own.written.iter().filter(|w| w.runs).count();
        let line = self.opener(Open::Own, label, cx);
        let list = self.is_opened(Open::Own).then(|| {
            let of = |w: &Written| {
                let how = match w.how {
                    How::New => "new",
                    How::Changed => "changed",
                    How::Deleted => "deleted",
                };
                let runs = if w.runs { ", a program" } else { "" };
                format!("{} ({how}{runs})", w.path.display())
            };
            let all = own.written.iter().map(of).collect::<Vec<_>>().join("\n");
            detail(Part::text("As they are now, against before the talk", &all), cx)
        });
        let warns = (runs > 0).then(|| {
            let text = format!("Some of them are programs. They can run later, when you use {name} yourself.");
            note(IconName::TriangleAlert, Some(theme(cx).orange), text, cx)
        });
        let all = div().flex().flex_col().gap(rem_px(8.));
        Some(all.child(line).children(list).children(warns).into_any_element())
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
        let command = name.to_lowercase();
        let card = known_icon(Who::Program(Program::new(&command, "")), &Icons::index(cx), 16.);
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
                .children(card)
                .child(footnote_said(what, cx).text_color(t.text))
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
            self.page.list.scroll_to_end();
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
    pub(super) fn spoken_talk(&self, cx: &gpui::App) -> Option<String> {
        let assistant = self.assistant.read(cx);
        let talking = assistant.talking.as_ref()?;
        let name = &talking.assist.name;
        if let Some(card) = assistant.open_card() {
            let said = [title(card, name).1].into_iter().chain(card.warnings.iter().cloned());
            // the same title twice would not be read again without how many are left
            let said = said.chain(more_after(assistant.open_cards()));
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
