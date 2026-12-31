use gpui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder,
};
use gpui_component::Icon;
use gpui_kit_assets::IconName;
use jiff::tz::TimeZone;

use super::fields::{Form, WATCH};
use super::{Cases, Row, ended, quoted};
use crate::charts::format::sentence_case;
use crate::data::cases::{Broken, Case, Line, Note, State, Tried, date, writer};
use crate::data::logs::now_us;
use crate::screens::help::question::{icon, subject, when};
use crate::ui::ask;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::callout::callout;
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::fold::fold;
use crate::ui::widgets::inspector::{
    action, actions, copyable, facts_card, inspector, section, sections, state_line, title_whole,
};
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, status_said};
use crate::ui::widgets::permission::words;
use crate::ui::widgets::state::command;
use crate::ui::widgets::text::{body_said, caption_said, footnote_said, mono_said};

/// Of the evidence, before the rest is asked for.
const FIRST: usize = 3;
/// The source of what sysman said itself, beside what it read.
const SYSMAN: &str = "sysman";

impl Cases {
    pub(super) fn details(&self, _: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let parts = match &self.rows()[self.at()?] {
            Row::Case(case) => self.case(case, cx),
            Row::Broken(broken) => self.broken(broken, cx),
        };
        let notice = self.notice.as_ref().map(|n| {
            let tint = Tone::Warning.colour(theme(cx));
            callout(IconName::TriangleAlert, tint, n.title.clone(), n.detail.clone(), cx)
        });
        let [head, foot] = parts;
        Some(
            inspector("case-inspector", cx)
                .track_scroll(&self.details)
                .child(head.children(notice).child(foot))
                .into_any_element(),
        )
    }

    fn case(&self, case: &Case, cx: &mut Context<Self>) -> [Div; 2] {
        let t = theme(cx);
        let tz = TimeZone::system();
        let by = |by: Option<&str>| by.map_or_else(String::new, |_| format!(" by {}", writer(by)));
        let closed_by = case.closed_by.as_deref();
        let (tone, word) = ended(case.state);
        let since = match case.closed_us {
            Some(us) => format!("closed on {}{}", date(us, &tz), by(closed_by)),
            None => "not closed yet".into(),
        };
        let text = |icon, title, text: &str, by: Option<&str>, cx: &App| {
            section(icon, title, cx).child(match by {
                None => body_said(text.to_owned(), cx),
                by => {
                    let said = words(sentence_case(&writer(by)), text.to_owned(), cx);
                    said.debug_selector(|| "case-by-another".into())
                }
            })
        };
        let cause = case.cause.as_deref();
        let cause = cause.map(|c| text(IconName::Search, "What was wrong", c, closed_by, cx));
        let helped = case.helped();
        let fix = case.fix.as_deref().filter(|f| helped != Some((f, closed_by)));
        let fix = fix.map(|f| text(IconName::PencilLine, "What was done", f, closed_by, cx));
        let helped = helped.map(|(h, by)| text(IconName::CircleCheck, "What helped", h, by, cx));
        let head = sections()
            .child(title_whole(
                Icon::new(case.things.first().map_or(IconName::LifeBuoy, icon)).text_color(t.text_secondary),
                quoted(&case.title, case.by.as_deref()),
                format!("Opened on {}{}", date(case.opened_us, &tz), by(case.by.as_deref())),
                self.closes(cx),
                cx,
            ))
            .child(state_line(tone.colour(t), word, since, "", cx))
            .children(watched(case, &tz, cx).map(|d| d.debug_selector(|| "case-watched".into())))
            .children(cause)
            .children(fix)
            .children(helped)
            .child(self.seen(case, cx))
            .when(!case.tried.is_empty(), |d| {
                let all = case.tried.iter().enumerate().map(|(i, t)| tried(i, t, cx));
                d.child(
                    section(IconName::ListChecks, "What was tried", cx)
                        .gap(rem_px(12.))
                        .children(all),
                )
            })
            .when(!case.notes.is_empty(), |d| {
                let all = case.notes.iter().enumerate().map(|(i, n)| note(i, n, cx));
                d.child(section(IconName::Pencil, "Notes", cx).gap(rem_px(12.)).children(all))
            });
        let foot = match self.form(case, cx) {
            Some(form) => div().child(form),
            None => self.what_to_do(case, cx),
        };
        [head, foot]
    }

    fn closes(&self, cx: &Context<Self>) -> impl Fn(&mut Window, &mut App) + 'static {
        let this = cx.entity().downgrade();
        move |_, cx| {
            this.update(cx, |this, cx| this.select(None, cx)).ok();
        }
    }

    fn seen(&self, case: &Case, cx: &mut Context<Self>) -> Div {
        let (own, read): (Vec<&Line>, Vec<&Line>) = case.evidence.iter().partition(|l| l.source == SYSMAN);
        let shown = if self.all_evidence { read.len() } else { FIRST };
        let lines = read.iter().take(shown).enumerate();
        let lines = lines.map(|(i, l)| line(l, cx).id(("case-evidence", i)));
        let card = (!read.is_empty()).then(|| facts_card(cx).children(lines));
        let label = match self.all_evidence {
            true => "Show less".to_owned(),
            false => format!("{} more", read.len().saturating_sub(FIRST)),
        };
        let this = cx.entity().downgrade();
        let rest = fold("case-all-evidence", label, self.all_evidence, move |_, cx| {
            this.update(cx, |this, cx| {
                this.all_evidence = !this.all_evidence;
                cx.notify();
            })
            .ok();
        });
        section(IconName::Eye, "What sysman saw", cx)
            .child(caption_said(format!("About {}", when(case.from_us, now_us())), cx))
            .children(
                own.iter()
                    .enumerate()
                    .map(|(i, l)| div().id(("case-said", i)).child(body_said(l.text.clone(), cx))),
            )
            .when(case.signs.is_empty(), |d| {
                d.child(footnote_said(
                    "sysman found no sign of trouble that it can compare by.",
                    cx,
                ))
            })
            .children(card)
            .when(read.len() > FIRST, |d| d.child(rest))
    }

    fn what_to_do(&self, case: &Case, cx: &mut Context<Self>) -> Div {
        let write = |id: &'static str, icon, label: &'static str, form, cx: &mut Context<Self>| {
            let case = case.clone();
            action(id, icon, label).on_click(cx.listener(move |this, _, _, cx| this.write(form, &case, cx)))
        };
        let close = match case.state {
            State::Open => "Close case",
            _ => "Change how it ended",
        };
        let id = case.id.clone();
        let on = case.watched().is_none();
        let watch = (!on || case.can_be_watched()).then(|| {
            let (icon, label) = if on {
                (IconName::Eye, WATCH)
            } else {
                (IconName::X, "Stop watching")
            };
            action("case-watch", icon, label)
                .on_click(cx.listener(move |this, _, _, cx| this.watch(id.clone(), on, cx)))
        });
        let again = case.came_back().and(case.signs.first()).map(|sign| {
            let subject = subject(&sign.thing);
            action("case-ask", ask::ICON, "Ask again")
                .on_click(move |_, _, cx| ask::ask_about(subject.clone(), None, cx))
        });
        let copied = case.clone();
        let copy = action("case-copy", IconName::Copy, "Copy report")
            .on_click(cx.listener(move |this, _, _, cx| this.copy_report(&copied, cx)));
        actions()
            .children(again)
            .children(watch)
            .child(write("case-note", IconName::Pencil, "Add note", Form::Note, cx))
            .child(write(
                "case-tried",
                IconName::ListChecks,
                "Add what was tried",
                Form::Tried,
                cx,
            ))
            .child(write("case-close", IconName::CircleCheck, close, Form::Close, cx))
            .child(copy)
            .child(self.delete(
                case.id.clone(),
                format!("Delete “{}”?", case.title),
                "What was seen, tried and noted goes with it. It cannot be undone.",
                cx,
            ))
    }

    fn delete(&self, id: String, title: String, explain: &'static str, cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity().downgrade();
        action("case-delete", IconName::Trash, "Delete case").on_click(move |_, window, cx| {
            let (this, id) = (this.clone(), id.clone());
            Confirm {
                title: title.clone().into(),
                explain: explain.into(),
                action: "Delete case",
                danger: true,
            }
            .ask(
                move |_, cx| {
                    this.update(cx, |this, cx| this.remove(id.clone(), cx)).ok();
                },
                window,
                cx,
            )
        })
    }

    fn broken(&self, broken: &Broken, cx: &mut Context<Self>) -> [Div; 2] {
        let t = theme(cx);
        let path = broken.path.display().to_string();
        let why = match broken.why.strip_prefix(&path) {
            Some(why) => format!("It{why}"),
            None => broken.why.clone(),
        };
        let head = sections()
            .child(title_whole(
                Icon::new(IconName::FileText).text_color(t.text_secondary),
                format!("{}.json", broken.id),
                "A case that sysman cannot read",
                self.closes(cx),
                cx,
            ))
            .child(body_said(why, cx))
            .child(footnote_said(
                "The file stays as it is. sysman does not write to it.",
                cx,
            ))
            .child(copyable("case-path", "File", Some(path), "", cx));
        let delete = self.delete(
            broken.id.clone(),
            format!("Delete {}.json?", broken.id),
            "A newer sysman may still be able to read it. It cannot be undone.",
            cx,
        );
        [head, actions().child(delete)]
    }
}

fn line(line: &Line, cx: &App) -> Div {
    let from = match line.at_us {
        Some(us) => format!("{}, {}", line.source, when(us, now_us())),
        None => line.source.clone(),
    };
    div()
        .child(caption_said(from, cx))
        .child(mono_said(line.text.clone(), cx))
}

/// Whether it came back, or how far that is known.
fn watched(case: &Case, tz: &TimeZone, cx: &App) -> Option<Div> {
    let (title, says) = case.watch_says(tz)?;
    let Some((_, lines)) = case.came_back() else {
        let says = div().child(body_said(title, cx)).child(footnote_said(says, cx));
        return Some(section(IconName::RotateCcw, "Whether it comes back", cx).child(says));
    };
    let (own, read): (Vec<&Line>, Vec<&Line>) = lines.iter().partition(|l| l.source == SYSMAN);
    let own = own.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
    let read = read.iter().enumerate();
    let read: Vec<_> = read.map(|(i, l)| line(l, cx).id(("case-return", i))).collect();
    let tint = Tone::Warning.colour(theme(cx));
    Some(
        div()
            .flex()
            .flex_col()
            .gap(rem_px(8.))
            .child(callout(IconName::RotateCcw, tint, title, own, cx))
            .when(!read.is_empty(), |d| d.child(facts_card(cx).children(read))),
    )
}

fn tried(i: usize, tried: &Tried, cx: &App) -> impl IntoElement + use<> {
    let t = theme(cx);
    let (tone, word) = match tried.helped {
        Some(true) => ended(State::Helped),
        Some(false) => ended(State::DidNotHelp),
        None => (Tone::Quiet, "Not known if it helped"),
    };
    let line = div().flex().flex_row().items_center().gap(rem_px(4.));
    div()
        .id(("case-tried", i))
        .flex()
        .flex_col()
        .gap(rem_px(4.))
        .child(wrote(tried.by.as_deref(), &tried.what, tried.at_us, cx))
        .children(tried.command.clone().map(|c| line.children(command(c, cx))))
        .child(
            div()
                .text_size(t.small_caption)
                .child(status_said(tone.colour(t), word)),
        )
}

fn note(i: usize, note: &Note, cx: &App) -> impl IntoElement + use<> {
    div()
        .id(("case-note", i))
        .child(wrote(note.by.as_deref(), &note.text, note.at_us, cx))
}

fn wrote(by: Option<&str>, text: &str, at_us: u64, cx: &App) -> Div {
    let at = when(at_us, now_us());
    match by {
        Some(_) => words(format!("{}, {at}", sentence_case(&writer(by))), text.to_owned(), cx),
        None => div().child(caption_said(at, cx)).child(body_said(text.to_owned(), cx)),
    }
}
