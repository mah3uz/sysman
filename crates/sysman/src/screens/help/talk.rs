use gpui::{
    AnyElement, App, Context, Div, IntoElement, ParentElement, SharedString, Styled, div, prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::Textarea;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::answer::{lines, open_in_logs, part, short, step};
use super::invented::{ASSISTANTS, Card, OFTEN, SOUND_LINES, answer, topic_of};
use super::{Assistant, Body, Entry, Help, Next, Reply, Who, column};
use crate::ui::context::Link;
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::button::button;
use crate::ui::widgets::callout::{callout, tile};
use crate::ui::widgets::fold::fold;
use crate::ui::widgets::inspector::{action, fact, facts_card};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::panel::frame;
use crate::ui::widgets::permission::{change, permission};
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::text::{body, caption, footnote, mono};

const WHO: f32 = 64.;

impl Help {
    pub(super) fn toggle(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(entry) = self.talk.entries.get_mut(i) {
            entry.open = !entry.open;
            self.follow = false;
            cx.notify();
        }
    }

    pub(super) fn entries(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let entries = &self.talk.entries;
        let last = entries.len() - 1;
        let mut drawn: Vec<AnyElement> = entries
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                let named = i == 0 || entries[i - 1].who != entry.who;
                let content = self.entry(i, entry, cx);
                let asks = i == last && matches!(entry.body, Body::Answer { .. } | Body::NotFound(_));
                let more = asks.then(|| self.not_solved(cx));
                self.line(
                    entry.who,
                    entry.minute,
                    named,
                    i == last && self.talk.next.is_none(),
                    cx,
                )
                .child(div().flex_1().min_w_0().child(content).children(more))
                .into_any_element()
            })
            .collect();
        let doing = match self.talk.next {
            Some(Next::Looked) => Some("Looking further…".to_owned()),
            Some(Next::Replied) => Some("Reading what you wrote…".to_owned()),
            Some(Next::Changed(_)) => Some("Doing it, then looking again…".to_owned()),
            Some(Next::Tried) | None => None,
        };
        drawn.extend(doing.map(|doing| {
            let named = entries[last].who != Who::Assistant;
            self.line(Who::Assistant, self.talk.minute, named, true, cx)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem_px(8.))
                        .child(spinner(cx))
                        .child(body(doing, cx).text_color(theme(cx).text_secondary)),
                )
                .into_any_element()
        }));
        drawn
    }

    /// Who and when at the left, as a log row has it, and what at the right.
    fn line(&self, who: Who, minute: u8, named: bool, last: bool, cx: &App) -> Div {
        let t = theme(cx);
        let name: SharedString = match who {
            Who::You => "You".into(),
            Who::Sysman => "sysman".into(),
            Who::Assistant => self.talk.chosen.into(),
        };
        column(cx)
            .flex()
            .flex_row()
            .items_start()
            .gap(rem_px(12.))
            .pt(rem_px(if named { 20. } else { 12. }))
            .when(last, |d| d.pb(rem_px(20.)))
            .child(div().w(rem_px(WHO)).flex_shrink_0().when(named, |d| {
                d.child(
                    body(name, cx)
                        .font_weight(t.weight_semibold)
                        .text_color(t.text_secondary),
                )
                .child(
                    caption(format!("20:{minute:02}"), cx)
                        .text_color(t.text_tertiary)
                        .font_features(t.numbers.clone()),
                )
            }))
    }

    fn entry(&self, i: usize, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let toggle = {
            let this = cx.entity().downgrade();
            move |_: &mut gpui::Window, cx: &mut App| {
                this.update(cx, |this, cx| this.toggle(i, cx)).ok();
            }
        };
        match &entry.body {
            Body::Text(text) => body(text.clone(), cx)
                .when(entry.who == Who::You, |d| d.font_weight(t.weight_semibold))
                .into_any_element(),
            Body::Answer { topic, short: true, .. } if !entry.open => short(answer(*topic), cx)
                .child(fold(("help-short", i), "Show", false, toggle).flex_shrink_0())
                .into_any_element(),
            Body::Answer { topic, tried, short } => self
                .answer(i, *topic, *tried, entry.open && !short, cx)
                .into_any_element(),
            Body::NotFound(asked) => self.not_found(asked, cx).into_any_element(),
            Body::NoAssistant => self.no_assistant(i, entry.open, cx).into_any_element(),
            Body::FirstUse => self.first_use(i, entry.open, cx).into_any_element(),
            Body::Looked(steps) => div()
                .flex()
                .flex_col()
                .gap(rem_px(5.))
                .children(steps.iter().map(|&(what, command)| {
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(rem_px(8.))
                        .child(
                            Icon::new(IconName::Check)
                                .small()
                                .text_color(t.text_tertiary)
                                .flex_shrink_0()
                                .mt(rem_px(3.)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .child(body(what, cx).text_color(t.text_secondary))
                                .when(entry.open, |d| {
                                    d.child(mono(command, cx).text_color(t.text_secondary).pb(rem_px(4.)))
                                }),
                        )
                }))
                .child(fold(("help-looked", i), "Details", entry.open, toggle))
                .into_any_element(),
            Body::Chart => frame(cx)
                .gap(rem_px(10.))
                .child(
                    part("How busy the sound program was", cx)
                        .gap(rem_px(3.))
                        .child(footnote(
                            "Each dot is a stop and a new start. The first came two minutes after the update.",
                            cx,
                        )),
                )
                .child(self.chart(&self.curves.0, t.green, "Sound program", cx))
                .child(
                    crate::ui::widgets::inspector::actions().child(
                        action("help-explorer", IconName::Activity, "Open in Explorer")
                            .on_click(|_, _, cx| navigate(Tab::Explorer, View::Main, Link::default(), cx)),
                    ),
                )
                .into_any_element(),
            Body::Lines => frame(cx)
                .gap(rem_px(10.))
                .child(
                    part("From the log", cx)
                        .gap(rem_px(3.))
                        .child(footnote("The same two lines come back at every stop.", cx)),
                )
                .child(lines(SOUND_LINES, cx))
                .child(open_in_logs("help-lines-log"))
                .into_any_element(),
            Body::Card(card, reply) => self.card(i, *card, *reply, entry.open, cx),
            Body::Solved {
                card,
                kept,
                watched,
                undone,
            } => self.solved(i, *card, (*kept, *watched, *undone), cx).into_any_element(),
        }
    }

    fn card(&self, i: usize, card: Card, reply: Reply, open: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let p = card.permission();
        let reply_with = |yes: bool| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                this.change(cx, |talk| talk.answer(card, yes))
            })
        };
        let no = button(("help-no", i), "No", cx).on_click(reply_with(false));
        let yes = Button::new(("help-yes", i)).small().on_click(reply_with(true));
        match reply {
            Reply::Waiting => {
                let yes = match (card.root(), p.take_back) {
                    (true, _) => yes
                        .primary()
                        .icon(Icon::new(IconName::SquareTerminal))
                        .label("Open in terminal"),
                    (false, Ok(_)) => yes.primary().label("Allow once"),
                    (false, Err(_)) => yes.danger().label("Allow once"),
                };
                let who = if card.root() {
                    format!("{} suggests this, and you run it yourself", self.talk.chosen)
                } else {
                    format!("{} asks before it does this", self.talk.chosen)
                };
                permission(p, who, [no.into_any_element(), yes.into_any_element()], cx).into_any_element()
            }
            Reply::InTerminal => permission(
                p,
                "Waiting for you to finish in the terminal",
                [
                    no.label("I did not run it").into_any_element(),
                    yes.primary().label("I ran it, look again").into_any_element(),
                ],
                cx,
            )
            .into_any_element(),
            Reply::Allowed | Reply::Refused | Reply::Closed => {
                let this = cx.entity().downgrade();
                let (icon, tone, word) = match reply {
                    Reply::Allowed => (IconName::Check, Tone::Good, "You allowed this once"),
                    Reply::Refused => (IconName::X, Tone::Quiet, "You said no, so it was not done"),
                    _ => (
                        IconName::X,
                        Tone::Quiet,
                        "It was closed before you answered, so it was not done",
                    ),
                };
                frame(cx)
                    .gap(rem_px(10.))
                    .py(rem_px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(rem_px(10.))
                            .child(Icon::new(icon).small().text_color(tone.colour(t)).flex_shrink_0())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(body(p.what, cx))
                                    .child(footnote(word, cx)),
                            )
                            .child(
                                fold(("help-card", i), "Details", open, move |_, cx| {
                                    this.update(cx, |this, cx| this.toggle(i, cx)).ok();
                                })
                                .flex_shrink_0(),
                            ),
                    )
                    .when(open, |d| d.child(change(p, cx)))
                    .into_any_element()
            }
        }
    }

    fn solved(&self, i: usize, card: Card, (kept, watched, undone): (bool, bool, bool), cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let (title, detail) = card.solved().unwrap_or_default();
        let set = |f: fn(&mut Body)| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                this.change(cx, |talk| f(&mut talk.entries[i].body))
            })
        };
        let head = if undone {
            callout(
                IconName::Undo2,
                Tone::Notice.colour(t),
                "Taken back",
                card.taken_back(),
                cx,
            )
        } else {
            callout(IconName::CircleCheck, Tone::Good.colour(t), title, detail, cx)
        };
        let changed = {
            let undo = match card.permission().take_back {
                _ if undone => "Taken back",
                Ok(_) => "A copy of what was there before is kept.",
                Err(text) => text,
            };
            step(true, card.result(), undo, cx).when(card.permission().take_back.is_ok() && !undone, |d| {
                d.child(
                    button("help-undo", "Take back", cx)
                        .icon(Icon::new(IconName::Undo2))
                        .on_click(set(|b| {
                            if let Body::Solved { undone, .. } = b {
                                *undone = true;
                            }
                        })),
                )
            })
        };
        let keep = if kept {
            step(
                true,
                "Kept as a case",
                "If it comes back, sysman shows what helped this time.",
                cx,
            )
            .child(
                button("help-cases", "Show cases", cx)
                    .on_click(|_, _, cx| navigate(Tab::Insights, View::Cases, Link::default(), cx)),
            )
        } else {
            step(
                true,
                "Keep this as a case",
                "If it comes back, sysman shows what helped this time.",
                cx,
            )
            .child(button("help-keep", "Keep", cx).on_click(set(|b| {
                if let Body::Solved { kept, .. } = b {
                    *kept = true;
                }
            })))
        };
        let watch = step(
            false,
            if watched {
                "Watching until January 6"
            } else {
                "Watch it for a week"
            },
            "sysman tells you if it happens again.",
            cx,
        )
        .child(
            button("help-watch", if watched { "Stop watching" } else { "Watch" }, cx).on_click(set(|b| {
                if let Body::Solved { watched, .. } = b {
                    *watched = !*watched;
                }
            })),
        );
        div().flex().flex_col().gap(rem_px(12.)).child(head).child(
            frame(cx)
                .gap(rem_px(14.))
                .child(part("What was changed", cx).gap(px(2.)).child(changed))
                .when(!undone, |d| {
                    d.child(part("Before you go", cx).gap(px(2.)).child(keep).child(watch))
                }),
        )
    }

    fn not_found(&self, asked: &SharedString, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        frame(cx)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(12.))
                    .child(tile(IconName::Search, t.text_tertiary))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(t.card_value)
                            .font_weight(t.weight_semibold)
                            .child(format!("sysman found nothing about “{asked}”.")),
                    ),
            )
            .child(body(
                "It looked for these words among your programs, devices and services, and for anything unusual in the \
                 last hour. Other words may help, such as the name of the program.",
                cx,
            ))
            .child(
                part("Or is it one of these?", cx).child(div().flex().flex_row().flex_wrap().gap(rem_px(8.)).children(
                    OFTEN.into_iter().map(|(icon, text)| {
                        button(text, text, cx)
                            .icon(Icon::new(icon))
                            .on_click(cx.listener(move |this, _, _, cx| this.ask(text, topic_of(text), cx)))
                    }),
                )),
            )
    }

    fn no_assistant(&self, i: usize, open: bool, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let this = cx.entity().downgrade();
        frame(cx)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(12.))
                    .child(tile(IconName::LifeBuoy, Tone::Notice.colour(t)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(t.card_value)
                            .font_weight(t.weight_semibold)
                            .child("This is as far as sysman gets by itself."),
                    ),
            )
            .child(
                part("What you can do now", cx)
                    .gap(px(2.))
                    .child(
                        step(
                            true,
                            "Ask a person",
                            "A report with what sysman found, for a friend, a forum or the maker. It leaves out your \
                             name and addresses.",
                            cx,
                        )
                        .child(
                            button("help-report", if self.copied { "Copied" } else { "Copy report" }, cx)
                                .icon(Icon::new(IconName::Copy))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(this.talk.report()));
                                    this.copied = true;
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(step(
                        false,
                        "Add an assistant",
                        "It looks further and tries things with you, one step at a time. None is installed on this \
                         computer, and sysman works without one.",
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rem_px(12.))
                    .child(fold("help-assistants", "Which assistants work with sysman", open, move |_, cx| {
                        this.update(cx, |this, cx| this.toggle(i, cx)).ok();
                    }))
                    .when(open, |d| {
                        d.child(
                            facts_card(cx)
                                .child(fact("Works with", "Claude, Codex, Gemini CLI, OpenCode, Goose and others", 110., cx))
                                .child(fact(
                                    "What it costs",
                                    "Most need an account with their maker, and some cost money. sysman has no part in that.",
                                    110.,
                                    cx,
                                ))
                                .child(fact(
                                    "Afterwards",
                                    "Once one is installed, sysman finds it by itself.",
                                    110.,
                                    cx,
                                )),
                        )
                    }),
            )
    }

    fn first_use(&self, i: usize, open: bool, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let last = i + 1 == self.talk.entries.len() && self.talk.next.is_none();
        let (name, maker) = ASSISTANTS
            .into_iter()
            .find(|(name, _)| *name == self.talk.chosen)
            .unwrap_or(ASSISTANTS[0]);
        let this = cx.entity().downgrade();
        let choose = this.clone();
        let row = |label: &'static str, text: String| fact(label, text, 130., cx).text_size(t.panel_title);
        frame(cx)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(12.))
                    .child(tile(IconName::Share, Tone::Notice.colour(t)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(t.card_value)
                            .font_weight(t.weight_semibold)
                            .child(format!("What you share when you continue with {name}")),
                    )
                    .when(last, |d| {
                        d.child(
                            segmented(
                                "help-assistant",
                                ASSISTANTS.map(|(name, _)| (name, name)),
                                &self.talk.chosen,
                                move |chosen, _, cx| {
                                    choose
                                        .update(cx, |this, cx| {
                                            this.talk.chosen = chosen;
                                            cx.notify();
                                        })
                                        .ok();
                                },
                                cx,
                            )
                            .flex_shrink_0(),
                        )
                    }),
            )
            .child(
                facts_card(cx)
                    .gap(rem_px(8.))
                    .child(row(
                        "Who gets it",
                        format!("{maker}, the company behind {name}, through your own account there."),
                    ))
                    .child(row(
                        "What is sent",
                        format!(
                            "The message below, and what {name} reads on this computer while it looks, such as log \
                             lines and settings. These can contain private things: names, addresses, or a password \
                             that is written in a file."
                        ),
                    ))
                    .child(row(
                        "Your password",
                        "Never asked for here. If a step needs it, you type it in a terminal.".into(),
                    ))
                    .child(row(
                        "What it can change",
                        "Each change is shown to you first, and waits for your yes.".into(),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rem_px(12.))
                    .child(fold(("help-first", i), "How sure is that?", open, move |_, cx| {
                        this.update(cx, |this, cx| this.toggle(i, cx)).ok();
                    }))
                    .when(open, |d| {
                        d.child(
                            facts_card(cx)
                                .gap(rem_px(8.))
                                .child(row(
                                    "Held by sysman",
                                    format!("{name} cannot write to your files while it looks."),
                                ))
                                .child(row(
                                    "Promised by it",
                                    format!(
                                        "{name} is set to ask before it acts. It could still send a request to a \
                                         program that is running, and sysman cannot stop that."
                                    ),
                                ))
                                .child(row(
                                    "Not held",
                                    format!("{name} can read every file that you can read."),
                                )),
                        )
                    }),
            )
            .child(
                part("First message", cx)
                    .children(self.message.as_ref().map(|m| {
                        facts_card(cx).p(rem_px(4.)).child(
                            Textarea::new(m)
                                .small()
                                .appearance(false)
                                .text_size(t.panel_title)
                                .disabled(!last),
                        )
                    }))
                    .child(footnote("You can change it or take anything out.", cx)),
            )
            .when(last, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap(rem_px(8.))
                        .child(
                            button("help-not-now", "Not now", cx).on_click(cx.listener(|this, _, _, cx| {
                                this.change(cx, |talk| {
                                    talk.entries.pop();
                                    if let Some(Entry {
                                        body: Body::Answer { short, .. },
                                        ..
                                    }) = talk.entries.last_mut()
                                    {
                                        *short = false;
                                    }
                                })
                            })),
                        )
                        .child(
                            Button::new("help-start")
                                .small()
                                .primary()
                                .label(format!("Send to {name}"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.change(cx, |talk| {
                                        talk.assistant = Assistant::Running;
                                        talk.next = Some(Next::Looked);
                                    });
                                    this.go = Some(super::Go::End);
                                })),
                        ),
                )
            })
    }
}
