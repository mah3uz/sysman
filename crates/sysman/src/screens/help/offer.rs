use gpui::{
    AnyElement, AppContext, ClipboardItem, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;

use super::assistant::Offer;
use super::{Agreed, Asked, Help, Open, Pending, Reply, so_far};
use crate::data::agent::local::NAME as LOCAL;
use crate::data::assist::{Choice, none_found, report};
use crate::data::logs::names::Names;
use crate::ui::assistants::local::{called, lacks};
use crate::ui::assistants::{mark, one_of};
use crate::ui::settings;
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::answer::{headline, headline_of, part, step};
use crate::ui::widgets::app_icon::TITLE;
use crate::ui::widgets::button::{button, labelled};
use crate::ui::widgets::callout::callout;
use crate::ui::widgets::hairline_top;
use crate::ui::widgets::inspector::{actions, facts_card};
use crate::ui::widgets::layout::stacked_in;
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::panel::frame;
use crate::ui::widgets::permission::{answers, note};
use crate::ui::widgets::ring::{field_ring, tab_leaves};
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::text::{body_said, footnote_said};

const LABEL: f32 = 11.25 * BODY;
/// More names than this have no room beside each other in a narrow window.
const BESIDE: usize = 3;

/// The two parts of the first message, to be changed.
pub struct Boxes {
    pub message: Entity<TextareaState>,
    pub also: Entity<TextareaState>,
}

impl Help {
    /// The fields of the offer are there as long as the offer is.
    pub(super) fn ensure_boxes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let assistant = self.assistant.read(cx);
        let Some(offer) = &assistant.offer else {
            self.boxes = None;
            return;
        };
        let texts: [SharedString; 2] = [offer.message.clone().into(), offer.also.clone().into()];
        if let Some(boxes) = &self.boxes {
            let agreed = [&mut self.agreed.message, &mut self.agreed.also];
            for ((field, agreed), text) in [&boxes.message, &boxes.also].into_iter().zip(agreed).zip(texts) {
                if *agreed != text {
                    agreed.clone_from(&text);
                    field.update(cx, |s, cx| s.set_value(text, window, cx));
                }
            }
            return;
        }
        type Part = for<'a> fn(&'a mut Offer, &'a mut Agreed) -> (&'a mut String, &'a mut SharedString);
        let mut field = |text: SharedString, rows: (usize, usize), part: Part, cx: &mut Context<Self>| {
            let field = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(rows.0, rows.1)
                    .default_value(text)
            });
            cx.subscribe(&field, move |this: &mut Self, field, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = field.read(cx).value();
                    let agreed = &mut this.agreed;
                    this.assistant.update(cx, |a, cx| {
                        if let Some(offer) = &mut a.offer {
                            let (sent, agreed) = part(offer, agreed);
                            (*sent, *agreed) = (text.to_string(), text);
                        }
                        cx.notify();
                    });
                }
            })
            .detach();
            field
        };
        let [message, also] = texts;
        (self.agreed.message, self.agreed.also) = (message.clone(), also.clone());
        self.boxes = Some(Boxes {
            message: field(message, (2, 10), |o, a| (&mut o.message, &mut a.message), cx),
            also: field(also, (6, 14), |o, a| (&mut o.also, &mut a.also), cx),
        });
    }

    /// With which model it is, where that is the user's own.
    pub(super) fn in_full(&self, choice: &Choice, cx: &gpui::App) -> String {
        let model = self.assistants.read(cx).local().filter(|_| choice.name == LOCAL);
        match model.and_then(called) {
            Some(model) => format!("{LOCAL} ({model})"),
            None => choice.name.to_owned(),
        }
    }

    /// The way to an assistant, where the field below does not show it already.
    fn set_one_up(&self, cx: &Context<Self>) -> Option<Div> {
        let shown = !self.lacks_reader(cx);
        shown
            .then(|| self.way_to_one("help-answer-assistant", true, None, cx))
            .flatten()
    }

    pub(super) fn continue_with(&self, cx: &Context<Self>) -> AnyElement {
        let assistant = self.assistant.read(cx);
        let t = theme(cx);
        let inset = div().px(t.panel_padding);
        match (assistant.usable(), assistant.choices()) {
            (_, None) => div().into_any_element(),
            (_, Some([])) => self.no_assistant(cx),
            (Some(choice), _) => {
                let button = button(
                    "help-continue",
                    format!("Continue with {}", self.in_full(choice, cx)),
                    cx,
                )
                .debug_selector(|| "help-continue".into())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.assistant.update(cx, |a, cx| {
                        if let Some(asked) = a.talk.asked.last().cloned() {
                            a.offer(&asked, cx);
                        }
                    });
                }));
                let says = "Your assistant can look further. You see what is sent first.";
                inset
                    .child(step(true, "Was this not enough?", says, cx).flex_wrap().child(button))
                    .into_any_element()
            }
            (None, Some(_)) if self.can_connect(cx) => {
                let copy = button("help-report", "Copy report", cx)
                    .debug_selector(|| "help-report".into())
                    .icon(Icon::new(IconName::Copy))
                    .on_click(cx.listener(|this, _, _, cx| this.copy_report(cx)));
                let ask = "A report with what sysman found, for a friend or a forum.";
                inset
                    .children(self.set_one_up(cx).map(|line| line.py(rem_px(8.))))
                    .child(step(false, "Or ask a person", ask, cx).flex_wrap().child(copy))
                    .into_any_element()
            }
            (None, Some(all)) => {
                let problem = all.iter().find_map(Choice::problem);
                let said = problem.map(|p| {
                    let copy = button("help-report", "Copy report", cx)
                        .debug_selector(|| "help-report".into())
                        .icon(Icon::new(IconName::Copy))
                        .on_click(cx.listener(|this, _, _, cx| this.copy_report(cx)));
                    step(true, p.title.clone(), p.text.clone(), cx).flex_wrap().child(copy)
                });
                inset.children(said).into_any_element()
            }
        }
    }

    fn can_connect(&self, cx: &Context<Self>) -> bool {
        let all = self.assistants.read(cx);
        all.none_connected() && all.to_connect().is_some()
    }

    fn no_assistant(&self, cx: &Context<Self>) -> AnyElement {
        let report = "A report with what sysman found, for a friend, a forum or the maker. It leaves out your name and \
                      addresses.";
        let copy = labelled(Button::new("help-report").small().primary(), "Copy report", cx)
            .icon(Icon::new(IconName::Copy))
            .on_click(cx.listener(|this, _, _, cx| this.copy_report(cx)));
        let which = self.opener(Open::Which, "Which assistants work with sysman", cx);
        let which = div().child(which).when(self.is_opened(Open::Which), |d| {
            d.child(footnote_said(none_found().text, cx))
        });
        let steps = div()
            .child(step(true, "Ask a person", report, cx).child(copy))
            .children(
                self.set_one_up(cx)
                    .map(|line| hairline_top(line.py(rem_px(8.)), theme(cx))),
            );
        frame(cx)
            .child(headline(
                IconName::LifeBuoy,
                theme(cx).blue,
                "This is as far as sysman gets by itself.",
                cx,
            ))
            .child(part("What you can do now", cx).gap(px(2.)).child(steps))
            .child(which)
            .into_any_element()
    }

    /// Without the names of people and computers, and with what the assistant wrote.
    pub(super) fn copy_report(&self, cx: &Context<Self>) {
        let asked = self.assistant.read(cx).talk.asked.last();
        let kept = asked.filter(|a| a.is_text()).and_then(|_| {
            let talk = &self.assistant.read(cx).talk;
            talk.text(talk.asked.len() - 1).map(so_far::told)
        });
        let mut text = kept.or_else(|| asked.and_then(reported)).unwrap_or_default();
        if let Some(talking) = &self.assistant.read(cx).talking {
            text.push_str(&talking.written());
        }
        let made = cx.background_spawn(async move {
            let mut names = Names::of_this_computer();
            names.learn(&text);
            names.hide(&text)
        });
        cx.spawn(async move |_, cx| {
            let text = made.await;
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
        })
        .detach();
    }

    pub(super) fn offered(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let assistant = self.assistant.read(cx);
        let (Some(offer), Some(boxes)) = (&assistant.offer, &self.boxes) else {
            return div().into_any_element();
        };
        let t = theme(cx);
        let name = offer.choice.name;
        let all = assistant.choices().unwrap_or_default();
        let names: Vec<(&'static str, &'static str)> = all.iter().map(|c| (c.name, c.name)).collect();
        let this = cx.entity().downgrade();
        let choose = move |name: &'static str, cx: &mut gpui::App| {
            this.update(cx, |this, cx| {
                this.assistant.update(cx, |a, cx| a.choose(name, cx));
            })
            .ok();
        };
        let narrow = stacked_in(self.across, window);
        let pick = (names.len() > 1).then(|| {
            if narrow && names.len() > BESIDE {
                return one_of(
                    "help-who",
                    "Assistant",
                    name,
                    all.iter().map(|c| c.name).collect(),
                    choose,
                )
                .into_any_element();
            }
            segmented("help-who", names, &name, move |name, _, cx| choose(name, cx), cx)
                .flex_shrink_0()
                .into_any_element()
        });
        let problem = offer.problem.as_ref().or(offer.choice.problem());
        let problem = problem.map(|p| {
            callout(
                IconName::TriangleAlert,
                Tone::Warning.colour(t),
                p.title.clone(),
                lacks(&p.text),
                cx,
            )
            .when(name == LOCAL, |d| {
                let other = button("help-model", "Open Settings", cx)
                    .debug_selector(|| "help-model".into())
                    .on_click(|_, _, cx| settings::open_assistants(cx));
                d.flex_wrap().child(other.my_auto())
            })
        });
        let row = |title: &'static str, value: AnyElement| {
            div()
                .flex()
                .map(|d| if narrow { d.flex_col() } else { d.gap(rem_px(8.)) })
                .child(
                    body_said(title, cx)
                        .w(rem_px(LABEL))
                        .flex_shrink_0()
                        .text_color(t.text_secondary),
                )
                .child(div().min_w_0().when(!narrow, |d| d.flex_1()).child(value))
        };
        let shared = offer.choice.shared().into_iter();
        let shared = shared.map(|s| {
            let (text, caution) = apart(&s.text);
            let caution = caution.map(|text| note(IconName::TriangleAlert, Some(t.orange), text.to_owned(), cx));
            let text = body_said(text.to_owned(), cx);
            let all = div().flex().flex_col().gap(rem_px(5.)).child(text).children(caution);
            row(s.title, all.into_any_element())
        });
        let shared: Vec<Div> = shared.collect();
        let facts = facts_card(cx).children(shared);
        let also = self.is_opened(Open::Also);
        let log = match offer.log_lines {
            0 => String::new(),
            1 => "1 line of the log, ".into(),
            n => format!("{n} lines of the log, "),
        };
        let label = if offer.also.trim().is_empty() {
            "Nothing else is sent".to_owned()
        } else {
            let so_far = if offer.so_far { "the conversation so far, " } else { "" };
            let found = if offer.found { "what sysman found, " } else { "" };
            format!("Also sent: {so_far}{found}{log}and sysman's rules for {name}")
        };
        // the label of a button takes one line
        let (label, below) = match label.split_once(": ").filter(|_| narrow) {
            Some((label, below)) => (label.to_owned(), Some(footnote_said(below.to_owned(), cx))),
            None => (label, None),
        };
        let field = |state: &Entity<TextareaState>, id: &'static str, name: &'static str| {
            tab_leaves(div())
                .relative()
                .py(rem_px(4.))
                .px(rem_px(4.))
                .rounded(t.card_radius)
                .debug_selector(move || id.into())
                .child(Textarea::new(state).appearance(false).small().aria_label(name))
                .child(field_ring(state, rem_px(8.)))
        };
        let first = facts_card(cx)
            .p(rem_px(6.))
            .child(field(&boxes.message, "offer-message", "First message"))
            .child(
                div()
                    .px(rem_px(8.))
                    .child(
                        self.opener(Open::Also, label, cx)
                            .debug_selector(|| "offer-also".into()),
                    )
                    .children(below),
            )
            .when(also, |d| {
                let field = field(&boxes.also, "offer-rest", "What is sent with it");
                d.child(field.font_family(t.mono.clone()))
            })
            .children(self.tray(window, cx).map(|tray| tray.px(rem_px(4.)).pt(rem_px(4.))))
            .child(actions().ml_0().children(self.adding(true, cx)));
        let title = format!("What you share with {}", self.in_full(&offer.choice, cx));
        let title = headline_of(mark(name, TITLE, cx), title, cx);
        frame(cx)
            .id("help-offer")
            .child(title.when(narrow, |d| d.flex_wrap()).children(pick))
            .children(problem)
            .child(facts)
            .child(part("First message", cx).child(first).child(footnote_said(
                "You can change it or take anything out. sysman took out the passwords it could recognise.",
                cx,
            )))
            .into_any_element()
    }

    pub(super) fn offer_foot(&self, cx: &Context<Self>) -> Div {
        let assistant = self.assistant.read(cx);
        let Some(offer) = &assistant.offer else { return div() };
        let files = assistant.tray.to_send(assistant.sees());
        let ready = !offer.whole().is_empty()
            && offer.choice.problem().is_none()
            && !assistant.waits_for_model(cx)
            && files.is_some_and(|files| files.is_ok());
        let send: SharedString = format!("Send to {}", offer.choice.name).into();
        let not_now = button("help-not-now", "Not now", cx)
            .debug_selector(|| "help-not-now".into())
            .on_click(cx.listener(|this, _, _, cx| {
                this.assistant.update(cx, |a, cx| a.not_now(cx));
            }));
        let send = labelled(Button::new("help-send-first").small().primary(), send, cx)
            .debug_selector(|| "help-send-first".into())
            .disabled(!ready)
            .on_click(cx.listener(|this, _, _, cx| {
                this.leave_talk(Pending::Send, cx);
            }));
        let copy = labelled(
            Button::new("help-copy-first").small().primary(),
            "Copy first message",
            cx,
        )
        .debug_selector(|| "help-copy-first".into())
        .icon(Icon::new(IconName::Copy))
        .disabled(offer.whole().is_empty())
        .on_click(cx.listener(|this, _, _, cx| {
            if let Some(offer) = &this.assistant.read(cx).offer {
                let whole = offer.whole();
                cx.write_to_clipboard(ClipboardItem::new_string(whole));
            }
        }));
        let go = if offer.choice.problem().is_some() { copy } else { send };
        let sent = if assistant.talking.is_some() {
            "Nothing more has been sent yet."
        } else {
            "Nothing has been sent yet."
        };
        answers(
            Some(footnote_said(sent, cx)),
            [not_now.into_any_element(), go.into_any_element()],
        )
    }
}

/// What is known against an assistant stands after the promise that it asks.
pub(super) fn apart(text: &str) -> (&str, Option<&str>) {
    const ASKS: &str = " asks you.";
    let end = text.find(ASKS).map_or(text.len(), |at| at + ASKS.len());
    let (text, caution) = text.split_at(end);
    (text, Some(caution.trim()).filter(|caution| !caution.is_empty()))
}

fn reported(asked: &Asked) -> Option<String> {
    match asked.reply.as_deref()? {
        Reply::Cause(answer) => Some(report(&asked.said, answer)),
        Reply::Changes(_) | Reply::Kept => None,
    }
}
