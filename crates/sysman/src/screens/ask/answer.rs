use gpui::{
    AnyElement, App, Context, Div, ElementId, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use gpui_component::button::Button;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::question::{self, Said, Sign, compare, screen, split, when};
use super::{AskScreen, Asked, Before, Fold, Keeping, Reply, Tried};
use crate::data::cause::{Action, Answer, Beside, Cause, Outcome, Source, Thing, Try};
use crate::data::logs::now_us;
use crate::data::units::Verb;
use crate::screens::processes::Icons;
use crate::screens::processes::unit_logs_query;
use crate::screens::services::{came_of, verb_label};
use crate::ui::context::{Link, Subject};
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::answer::headline_of;
use crate::ui::widgets::answer::{bullet, headline, log_line, log_lines, part, step};
use crate::ui::widgets::app_icon::{self, known_icon};
use crate::ui::widgets::button::button;
use crate::ui::widgets::callout::callout;
use crate::ui::widgets::callout::tile;
use crate::ui::widgets::chain::{Part, chain};
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::fold::fold;
use crate::ui::widgets::inspector::{action, actions, fact_to_select, facts_card, outcome};
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, badge};
use crate::ui::widgets::panel::frame;
use crate::ui::widgets::state::{command, spinner};
use crate::ui::widgets::text::{body_to_select, caption_said, footnote_to_select, is_selecting, reading_to_select};

const FACT_LABEL: f32 = 11.75 * BODY;
pub(super) const WHY: &str = "Why sysman thinks so";
pub(super) const FROM_LOG: &str = "From the log";
pub(super) const AROUND: &str = "Around that time in the log";
pub(super) const TRIES: &str = "What to try";
pub(super) const TRY_OUTSIDE: &str = "What to try outside the computer";
pub(super) const ELSE_OUTSIDE: &str = "If it is not that: outside the computer";
pub(super) const SEES: &str = "What sysman sees";
pub(super) const LOOKED_AT: &str = "What was looked at";
pub(super) const UNREAD: &str = "What could not be read";

fn stack() -> Div {
    div().flex().flex_col().gap(rem_px(12.))
}

fn bullets(label: &str, lines: &[String], cx: &App) -> Option<Div> {
    let lines_of = || lines.iter().enumerate();
    // an id of its own keeps two lines with the same words apart
    (!lines.is_empty())
        .then(|| part(label, cx).children(lines_of().map(|(n, line)| bullet(line.clone(), cx).id(("bullet", n)))))
}

fn waiting(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(8.))
        .child(spinner(cx))
        .child(footnote_to_select(text, cx).min_w_0())
}

pub(super) fn command_row(first: bool, says: &str, text: &str, cx: &App) -> Div {
    let (title, detail) = split(says);
    div()
        .child(step(first, title.to_owned(), detail.to_owned(), cx).pb_0())
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(4.))
                .py(rem_px(6.))
                .children(command(journal::redact::command(text), cx)),
        )
}

/// The log around the moment, of the service alone where it is one.
fn logs(thing: &Thing, at_us: Option<u64>) -> Link {
    let subject = match thing {
        Thing::Unit { name, .. } => Some(Subject::LogQuery(unit_logs_query(name))),
        _ => None,
    };
    Link {
        at_us,
        subject,
        ..Link::default()
    }
}

fn opens(id: &'static str, icon: IconName, (tab, link): (Tab, Link)) -> gpui_component::button::Button {
    action(id, icon, format!("Open in {}", tab.label()))
        .on_click(move |_, _, cx| navigate(tab, View::Main, link.clone(), cx))
}

fn further(cause: &Cause) -> impl Iterator<Item = (&str, &str)> {
    cause.tries.iter().filter_map(|t| match t {
        Try::Look { command, says } => Some((command.as_str(), says.as_str())),
        _ => None,
    })
}

impl AskScreen {
    pub(super) fn fold(
        &self,
        i: usize,
        label: impl Into<SharedString>,
        fold_: Fold,
        cx: &mut Context<Self>,
    ) -> (bool, Div) {
        let this = cx.entity().downgrade();
        let open = self.is_open(i, &fold_, cx);
        let id = format!("ask-fold-{fold_:?}");
        let line = fold(SharedString::from(id), label, open, move |_, cx| {
            this.update(cx, |this, cx| {
                this.assistant.update(cx, |a, cx| a.toggle(i, fold_.clone(), cx));
            })
            .ok();
        });
        (open, line)
    }

    fn is_open(&self, i: usize, fold: &Fold, cx: &App) -> bool {
        #[cfg(debug_assertions)]
        if std::env::var_os("SYSMAN_DEV_ASK_OPEN").is_some() {
            return true;
        }
        self.assistant.read(cx).talk.asked[i].open.contains(fold)
    }

    pub(super) fn reply(&self, i: usize, last: bool, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let asked = &self.assistant.read(cx).talk.asked[i].clone();
        let Some(reply) = asked.reply.clone() else {
            return waiting("Looking at this computer…", cx).into_any_element();
        };
        if asked.is_text() {
            return self.earlier(i, cx).into_any_element();
        }
        if !last && !self.is_open(i, &Fold::Whole, cx) {
            return self.short(i, &reply, cx).into_any_element();
        }
        let known = match &*reply {
            Reply::Cause(answer) => !matches!(answer.outcome, Outcome::NotKnown(_)),
            Reply::Changes(_) | Reply::Kept => false,
        };
        let helped = (asked.tried.as_ref()).is_some_and(|t| t.result == Some(Ok(())));
        let page = match &*reply {
            Reply::Changes(changes) => stack().child(self.changes(i, changes, cx)),
            Reply::Cause(answer) => self.causes(i, asked, answer, window, cx),
            Reply::Kept => stack(),
        };
        page.when(!last, |d| d.child(self.fold(i, "Show less", Fold::Whole, cx).1))
            .when(last && asked.done && known && !helped, |d| {
                d.child(self.again(i, asked, cx))
            })
            .when(asked.done && known, |d| d.child(self.keep(i, asked, cx)))
            .into_any_element()
    }

    fn short(&self, i: usize, reply: &Reply, cx: &mut Context<Self>) -> Div {
        let (icon, tone, text, sure) = match reply {
            Reply::Changes(c) => (IconName::Calendar, Tone::Quiet, super::changed::title(c), None),
            Reply::Kept => return div(),
            Reply::Cause(answer) => match answer.causes.first() {
                Some(c) => (
                    question::icon(&c.thing),
                    question::tone(c.sure),
                    c.sentence.clone(),
                    Some(c.sure.words()),
                ),
                None => {
                    let said = question::said(answer);
                    (said.icon, said.tone, said.title, None)
                }
            },
        };
        let t = theme(cx);
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(rem_px(8.))
            .child(
                Icon::new(icon)
                    .small()
                    .mt(rem_px(3.))
                    .text_color(t.ink(tone.colour(t)))
                    .flex_shrink_0(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_x(rem_px(8.))
                    .child(reading_to_select(text, cx).min_w_0())
                    .children(sure.map(|sure| caption_said(sure, cx).flex_shrink_0()))
                    .child(self.fold(i, "Show", Fold::Whole, cx).1.flex_shrink_0().ml_0()),
            )
    }

    fn causes(&self, i: usize, asked: &Asked, answer: &Answer, window: &Window, cx: &mut Context<Self>) -> Div {
        let so_far = !answer.reading.is_empty();
        let compared = asked.before.as_ref().filter(|_| asked.done);
        let compared: Vec<Div> = compared.map_or_else(Vec::new, |b| after(b, answer, cx));
        let cards = answer.causes.iter().enumerate();
        let cards: Vec<AnyElement> = cards.map(|(n, c)| self.cause(i, n, c, so_far, cx)).collect();
        let rest = if answer.causes.is_empty() {
            Some(self.no_cause(i, answer, window, cx))
        } else {
            beside(answer, cx)
        };
        let reading = so_far.then(|| {
            let text = format!(
                "Still reading: {}. That may change the answer.",
                question::list(&answer.reading)
            );
            waiting(text, cx)
        });
        stack()
            .children(before(asked, cx))
            .children(compared)
            .children(cards)
            .children(rest)
            .children(reading)
    }

    fn cause(&self, i: usize, n: usize, c: &Cause, so_far: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let tone = question::tone(c.sure);
        let mut sure = c.sure.words().to_owned();
        if so_far {
            sure += ", so far";
        }
        let card = question::who(&c.thing).and_then(|who| known_icon(who, &Icons::index(cx), app_icon::TITLE));
        let front = card.unwrap_or_else(|| tile(question::icon(&c.thing), tone.colour(t)).into_any_element());
        let head = headline_of(front, c.sentence.clone(), cx).child(
            badge(sure.clone(), t.text_secondary, cx)
                .id(("sure", n))
                .role(Role::Label)
                .aria_value(format!("How sure: {sure}"))
                .flex_shrink_0(),
        );
        let card = frame(cx).child(head);
        let card = if n > 0 {
            let (open, line) = self.fold(i, "Why, and what to try", Fold::Cause(c.thing.clone()), cx);
            let card = card.child(line);
            if !open {
                return card.into_any_element();
            }
            card
        } else {
            card
        };
        let why = question::why(c);
        let (open, line) = self.fold(i, "Details", Fold::Details(c.thing.clone()), cx);
        let details = stack().child(line).when(open, |d| d.child(details(c, cx)));
        let card = card
            .children(bullets(WHY, &why, cx))
            .children(from_log(c, cx).filter(|_| !c.why.is_empty()))
            .child(self.tries(i, c, cx))
            .child(details);
        div().id(("ask-cause", n)).child(card).into_any_element()
    }

    fn tries(&self, i: usize, c: &Cause, cx: &mut Context<Self>) -> Div {
        let tries: Vec<&Try> = c.tries.iter().filter(|t| !matches!(t, Try::Look { .. })).collect();
        let none = tries.is_empty().then(|| {
            footnote_to_select(
                "sysman knows nothing safe to try here. Details has more to look at.",
                cx,
            )
        });
        let rows = tries.into_iter().enumerate().map(|(n, t)| match t {
            Try::Act { action, says } => self.attempt(i, n, c, action, says, cx),
            Try::Copy { command, says } | Try::Look { command, says } => command_row(n == 0, says, command, cx),
            Try::Say(says) => {
                let (title, detail) = split(says);
                step(n == 0, title.to_owned(), detail.to_owned(), cx)
            }
        });
        let rows: Vec<Div> = rows.collect();
        part(TRIES, cx).gap(gpui::px(2.)).children(rows).children(none)
    }

    fn attempt(&self, i: usize, n: usize, c: &Cause, act: &Action, says: &str, cx: &mut Context<Self>) -> Div {
        let (title, detail) = split(says);
        let row = step(n == 0, title.to_owned(), detail.to_owned(), cx);
        let (verb, id) = match act {
            Action::Restart(id) => (Verb::Restart, id.clone()),
            Action::Start(id) => (Verb::Start, id.clone()),
            // ending a program can lose work, so that stays where the program is seen
            Action::End { pid, start_time } => {
                let thing = Thing::Process {
                    pid: *pid,
                    start_time: *start_time,
                };
                let (tab, link) = screen(&thing, &c.label);
                return row.child(
                    button(("ask-end", n), "Show in Processes", cx)
                        .on_click(move |_, _, cx| navigate(tab, View::Main, link.clone(), cx)),
                );
            }
        };
        let tried = self.assistant.read(cx).talk.asked[i]
            .tried
            .as_ref()
            .filter(|t| t.id == id);
        let running = tried.is_some_and(|t| t.result.is_none());
        let result = tried.map(|t| {
            let line = outcome(came_of(&t.id, t.verb, t.result.as_ref()), cx);
            line.when(t.result == Some(Ok(())), |d| {
                d.child(
                    action("ask-tried-again", IconName::RefreshCw, "Check again")
                        .on_click(cx.listener(move |this, _, _, cx| this.check_again(i, cx))),
                )
            })
        });
        let confirm = format!("{} {}?", verb_label(verb), id.name);
        let explain = SharedString::from(says.to_owned());
        let this = cx.entity().downgrade();
        let thing = c.thing.clone();
        let go = button(("ask-try", n), verb_label(verb), cx)
            .debug_selector(move || format!("ask-try-{n}"))
            .on_click(move |_, window, cx| {
                if running {
                    return;
                }
                let this = this.clone();
                let tried = Tried {
                    thing: thing.clone(),
                    verb,
                    id: id.clone(),
                    result: None,
                };
                Confirm {
                    title: confirm.clone().into(),
                    explain: explain.clone(),
                    action: verb_label(verb),
                    danger: false,
                }
                .ask(
                    move |_, cx| {
                        this.update(cx, |this, cx| {
                            this.assistant.update(cx, |a, cx| a.act(i, tried.clone(), cx));
                        })
                        .ok();
                    },
                    window,
                    cx,
                )
            });
        div().child(row.child(go)).children(result.map(|r| r.mb(rem_px(8.))))
    }

    fn no_cause(&self, i: usize, answer: &Answer, window: &Window, cx: &mut Context<Self>) -> Div {
        let Said {
            icon,
            tone,
            title,
            detail,
        } = question::said(answer);
        let done = answer.reading.is_empty();
        let looked = looked(answer).map(|text| part(LOOKED_AT, cx).child(reading_to_select(text, cx)));
        let unknown = matches!(answer.outcome, Outcome::NotKnown(_));
        let tries = match &answer.outcome {
            _ if !done => None,
            Outcome::NotKnown(_) => Some(part("Or is it one of these?", cx).child(self.often(window, cx))),
            _ => tips(answer).map(|(label, tips)| outside(label, &tips, cx)),
        };
        let (open, line) = self.fold(i, "Details", Fold::LookedAt, cx);
        let details = (done && !unknown && !answer.looked_at.is_empty()).then(|| {
            stack().child(line).when(open, |d| {
                d.child(
                    facts_card(cx).children(answer.looked_at.iter().enumerate().map(|(n, l)| {
                        let (tab, link) = screen(&l.thing, &l.label);
                        fact_to_select(l.label.clone(), l.state.clone(), FACT_LABEL * 2., cx)
                            .id(("ask-looked", n))
                            .role(Role::Button)
                            .aria_label(format!("{}: {}", l.label, l.state))
                            .cursor_pointer()
                            .hover(|d| d.bg(theme(cx).card_hover))
                            .on_click(move |_, _, cx| navigate(tab, View::Main, link.clone(), cx))
                    })),
                )
            })
        });
        frame(cx)
            .child(headline(icon, tone.colour(theme(cx)), title, cx))
            .when(!detail.is_empty(), |d| d.child(reading_to_select(detail, cx)))
            .children(bullets(SEES, &answer.about, cx))
            .children(around(&answer.beside, cx))
            .children(looked.filter(|_| done && !unknown))
            .children(bullets(UNREAD, &question::unread(&answer.unread), cx).filter(|_| done))
            .children(tries)
            .children(details)
    }

    fn again(&self, i: usize, asked: &Asked, cx: &mut Context<Self>) -> Div {
        let found = !asked.causes().is_empty();
        let (title, note) = if found {
            (
                "Did something help?",
                "sysman looks again and says whether the sign is gone.",
            )
        } else {
            ("Is it still wrong?", "Some faults leave a sign only while they last.")
        };
        let again = button("ask-check-again", "Check again", cx)
            .debug_selector(|| "ask-check-again".into())
            .icon(Icon::new(IconName::RefreshCw))
            .on_click(cx.listener(move |this, _, _, cx| this.check_again(i, cx)));
        next(title, note, again, cx)
    }

    fn keep(&self, i: usize, asked: &Asked, cx: &mut Context<Self>) -> Div {
        if let Some(id) = asked.case() {
            let show = show_case("ask-kept", &id, cx);
            return next(
                format!("Kept as case {id}"),
                "Note there what you try and what helped.",
                show,
                cx,
            );
        }
        let (title, note) = match &asked.keeping {
            Some(Keeping::Failed(why)) => ("It was not kept", why.as_str()),
            _ => (
                "Keep this for next time?",
                "If it comes back, sysman shows what helped.",
            ),
        };
        let keep = button("ask-keep", "Keep as a case", cx)
            .debug_selector(|| "ask-keep".into())
            .icon(Icon::new(IconName::Archive))
            .loading(asked.keeping == Some(Keeping::Saving))
            .on_click(cx.listener(move |this, _, _, cx| this.assistant.update(cx, |a, cx| a.keep(i, cx))));
        next(title, note.to_owned(), keep, cx)
    }
}

/// What can be done with an answer, in one line under it.
pub(super) fn next(
    title: impl Into<SharedString>,
    note: impl Into<SharedString>,
    button: impl IntoElement,
    cx: &App,
) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(12.))
        .px(t.panel_padding)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(body_to_select(title, cx).font_weight(t.weight_medium))
                .child(footnote_to_select(note, cx)),
        )
        .child(button)
}

fn show_case(id: impl Into<ElementId>, case: &str, cx: &App) -> Button {
    let link = Link::from(Subject::Case(case.to_owned()));
    button(id, "Show case", cx).on_click(move |_, _, cx| navigate(Tab::Ask, View::Cases, link.clone(), cx))
}

pub(super) fn seen_before(asked: &Asked) -> Option<&str> {
    asked.like.first().map(|m| m.said.as_str())
}

/// The older case that is most like this one.
fn before(asked: &Asked, cx: &App) -> Option<Div> {
    let first = asked.like.first()?;
    let tint = Tone::Notice.colour(theme(cx));
    let show = show_case("ask-like", &first.id, cx).debug_selector(|| "ask-like".into());
    Some(
        callout(IconName::Archive, tint, "Seen before", first.said.clone(), cx)
            .items_center()
            .child(show),
    )
}

pub(super) fn looked(answer: &Answer) -> Option<String> {
    let text = question::list(&answer.read);
    (!answer.read.is_empty()).then(|| text[..1].to_uppercase() + &text[1..] + ".")
}

/// What to try when there is no cause.
pub(super) fn tips(answer: &Answer) -> Option<(&'static str, Vec<String>)> {
    let search = "Search the web for the exact message. Add the name of the program that wrote it.";
    let later = [
        "Ask again while it happens. Many faults leave a sign only while they last.",
        "Ask by name. The name of the program, service or device tells sysman where to look closer.",
    ];
    let all = |tips: &[&str]| tips.iter().map(|&tip| tip.to_owned()).collect();
    match &answer.outcome {
        Outcome::NotKnown(_) => None,
        Outcome::NotPresent(_) if answer.outside.is_empty() => None,
        Outcome::NotExplained => Some((TRIES, all(&[search]))),
        _ if answer.outside.is_empty() => Some((TRIES, all(&later))),
        _ => Some((TRY_OUTSIDE, answer.outside.clone())),
    }
}

fn outside(label: &str, tips: &[String], cx: &App) -> Div {
    part(label, cx)
        .gap(gpui::px(2.))
        .children(tips.iter().enumerate().map(|(n, tip)| {
            let (title, detail) = split(tip);
            step(n == 0, title.to_owned(), detail.to_owned(), cx)
        }))
}

/// What belongs to the whole answer and not to one of its causes.
fn beside(answer: &Answer, cx: &App) -> Option<Div> {
    let about = bullets(SEES, &answer.about, cx);
    let elsewhere =
        (!answer.outside.is_empty() && answer.reading.is_empty()).then(|| outside(ELSE_OUTSIDE, &answer.outside, cx));
    let unread = answer.unread.iter().filter(|u| question::matters(answer, u));
    let unread = question::unread(&unread.cloned().collect::<Vec<_>>());
    let unread = bullets(UNREAD, &unread, cx).filter(|_| answer.reading.is_empty());
    let around = around(&answer.beside, cx);
    let parts: Vec<Div> = [about, around, elsewhere, unread].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| frame(cx).children(parts))
}

fn around(lines: &[Beside], cx: &App) -> Option<Div> {
    let now = now_us();
    let rows = lines.iter().enumerate().map(|(n, l)| {
        let at = when(l.at_us, now);
        let link = logs(&Thing::Computer, Some(l.at_us));
        let name = format!("{at} {}: {}", l.by, l.text);
        opens_log(
            ("ask-around", n),
            name,
            log_line(Tone::Quiet, at, l.by.clone(), l.text.clone(), cx),
            link,
            cx,
        )
    });
    (!lines.is_empty()).then(|| part(AROUND, cx).child(log_lines(rows)))
}

fn opens_log(id: (&'static str, usize), name: String, line: Div, link: Link, cx: &App) -> Div {
    div().child(
        line.id(id)
            .role(Role::Button)
            .aria_label(name)
            .cursor_pointer()
            .hover(|d| d.bg(theme(cx).card_hover))
            .on_click(move |_, window, cx| {
                if !is_selecting(window, cx) {
                    navigate(Tab::Logs, View::Main, link.clone(), cx);
                }
            }),
    )
}

fn from_log(c: &Cause, cx: &App) -> Option<Div> {
    let now = now_us();
    let mut lines = c
        .evidence
        .iter()
        .filter(|e| e.source == Source::Log)
        .enumerate()
        .peekable();
    lines.peek()?;
    let rows = lines.map(|(n, e)| {
        let at = e.at_us.map_or_else(String::new, |us| when(us, now));
        let name = format!("{at} {}: {}", c.label, e.text);
        let line = log_line(Tone::Quiet, at, c.label.clone(), e.text.clone(), cx);
        opens_log(("ask-log", n), name, line, logs(&c.thing, e.at_us), cx)
    });
    Some(part(FROM_LOG, cx).child(log_lines(rows)))
}

fn details(c: &Cause, cx: &App) -> Div {
    let now = now_us();
    let last = c.chain.len().saturating_sub(1);
    let parts: Vec<Part> = c
        .chain
        .iter()
        .enumerate()
        .map(|(n, l)| Part {
            icon: question::icon(&l.thing),
            name: l.label.clone().into(),
            tone: if n == last { question::tone(c.sure) } else { Tone::Quiet },
            word: l.state.clone().into(),
            to: Some(screen(&l.thing, &l.label)),
        })
        .collect();
    let (log, other): (Vec<_>, Vec<_>) = c.evidence.iter().partition(|e| e.source == Source::Log);
    let latest = c.evidence.iter().filter_map(|e| e.at_us).max();
    let has_log = matches!(c.thing, Thing::Unit { .. }) || !log.is_empty();
    let look: Vec<_> = further(c).collect();
    div()
        .flex()
        .flex_col()
        .gap(rem_px(16.))
        .when(parts.len() > 1, |d| {
            d.child(part("How they are connected", cx).child(chain(&parts, cx)))
        })
        .children(bullets("What else fails because of it", &c.results, cx))
        .children(from_log(c, cx).filter(|_| c.why.is_empty()))
        .when(!other.is_empty(), |d| {
            d.child(
                part("What was read", cx).child(facts_card(cx).children(other.iter().enumerate().map(|(n, e)| {
                    let at = e.at_us.map_or_else(String::new, |us| format!(" ({})", when(us, now)));
                    let value = format!("{}{at}", e.text);
                    let name = format!("{}: {value}", e.source.title());
                    fact_to_select(e.source.title(), value, FACT_LABEL, cx)
                        .id(("ask-read", n))
                        .role(Role::Label)
                        .aria_value(name)
                }))),
            )
        })
        .when(!look.is_empty(), |d| {
            d.child(
                part("Commands that only look", cx).gap(gpui::px(2.)).children(
                    look.into_iter()
                        .enumerate()
                        .map(|(n, (text, says))| command_row(n == 0, says, text, cx)),
                ),
            )
        })
        .child(
            actions()
                .child(opens(
                    "ask-open-thing",
                    question::icon(&c.thing),
                    screen(&c.thing, &c.label),
                ))
                .when(has_log, |d| {
                    d.child(opens(
                        "ask-open-log",
                        IconName::FileText,
                        (Tab::Logs, logs(&c.thing, latest)),
                    ))
                }),
        )
}

/// What became of what was wrong before.
pub(super) struct Since {
    icon: IconName,
    tone: Tone,
    pub title: &'static str,
    pub detail: String,
}

pub(super) fn since(before: &Before, answer: &Answer) -> Vec<Since> {
    let mut signs: Vec<(Sign, &Cause)> = (before.causes.iter())
        .map(|c| (compare(c, before.at_us, answer), c))
        .collect();
    signs.sort_by_key(|(sign, _)| *sign);
    let kinds = [Sign::Gone, Sign::Still, Sign::Older, Sign::Unread];
    kinds
        .into_iter()
        .filter_map(|kind| {
            let of: Vec<&str> = (signs.iter().filter(|(s, _)| *s == kind))
                .map(|(_, c)| c.sentence.as_str())
                .collect();
            let (icon, tone, title, note) = match kind {
                Sign::Gone => (
                    IconName::CircleCheck,
                    Tone::Good,
                    "The sign is gone",
                    "This was seen before and is not any more:",
                ),
                Sign::Still => (
                    IconName::RotateCw,
                    Tone::Warning,
                    "The sign is still there",
                    "As before:",
                ),
                Sign::Older => (
                    IconName::Clock,
                    Tone::Notice,
                    "Nothing new since you asked",
                    "Only the old sign is there. Do again what went wrong, then check once more:",
                ),
                Sign::Unread => (
                    IconName::CircleSlash,
                    Tone::Quiet,
                    "It could not be checked this time",
                    "What it was seen in could not be read:",
                ),
            };
            (!of.is_empty()).then(|| Since {
                icon,
                tone,
                title,
                detail: format!("{note} {}", of.join(" ")),
            })
        })
        .collect()
}

fn after(before: &Before, answer: &Answer, cx: &App) -> Vec<Div> {
    let all = since(before, answer).into_iter();
    all.map(|s| callout(s.icon, s.tone.colour(theme(cx)), s.title, s.detail, cx))
        .collect()
}
