use std::path::Path;

use gpui::{
    App, Context, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use super::counted_seconds;
use super::review::{Line, Page, Review, entry, frame, icon};
use super::store::{Stopping, Turn, Work};
use super::up_to;
use crate::charts::format::bytes;
use crate::data::diskmap;
use crate::data::free_space::clear::{Done, Outcome, Step, Summary};
use crate::data::free_space::{Disk, Item, Removal};
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::button::{button, labelled};
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::text::{footnote, footnote_said};

const LOST: &str = "sysman could not follow it to the end. Look again to see what is still there.";

/// What came of it, as measured: a title and what stands under it.
pub(super) fn told(work: &Work, home: Option<&Disk>) -> (String, String) {
    let Some(summary) = &work.summary else {
        return (Summary::UNKNOWN.into(), LOST.into());
    };
    let trash = match summary.in_trash {
        0 => None,
        n => Some(format!("{} waits in the Trash", bytes(n as f64))),
    };
    let title = match (summary.came_free(), &trash) {
        (None, _) => Summary::UNKNOWN.into(),
        (Some(0), Some(trash)) => trash.clone(),
        (Some(0), None) => "Nothing came free".into(),
        (Some(n), _) => format!("{} came free", bytes(n as f64)),
    };
    let several = summary.disks.len() > 1;
    let mut under: Vec<String> = summary
        .disks
        .iter()
        .map(|m| {
            let (now, before) = (bytes(m.after.free as f64), bytes(m.before.free as f64));
            let named = several || home.is_none_or(|home| !home.same(&m.disk));
            match named {
                true => format!("{}: {now} free now, {before} before.", m.disk.mount.display()),
                false => format!("You now have {now} free. Before, it was {before}."),
            }
        })
        .collect();
    if let Some(trash) = trash {
        under.push(match title == trash {
            true => "The space comes free when you empty it.".into(),
            false => format!("{trash}."),
        });
    }
    if summary.disks.iter().any(|m| m.so_far) {
        under.push("This disk gives space back a little later, so more may follow.".into());
    }
    (title, under.join(" "))
}

fn sign(outcome: Outcome, t: &Theme) -> gpui::AnyElement {
    let (name, ink) = match outcome {
        Outcome::Cleared => (IconName::Check, t.ink(t.green)),
        Outcome::InTrash => (IconName::Trash, t.text_secondary),
        Outcome::Partly | Outcome::Unclear => (IconName::TriangleAlert, t.ink(t.orange)),
        Outcome::Left => (IconName::CircleX, t.ink(t.orange)),
        Outcome::NotBegun => (IconName::CircleSlash, t.text_secondary),
    };
    icon(name, ink)
}

fn result(step: &Step, done: &Done, cx: &App) -> gpui::AnyElement {
    let t = theme(cx);
    let of = format!("of {}", up_to(step.bytes));
    let (amount, under) = match done.outcome {
        Outcome::Unclear => ("Not known".into(), of),
        _ if done.in_trash > 0 => (bytes(done.in_trash as f64), "waits in the Trash".into()),
        Outcome::Cleared | Outcome::Partly if done.freed.is_none() => ("Not known".into(), of),
        _ => (bytes(done.freed.unwrap_or(0) as f64), of),
    };
    let mut lines = Vec::new();
    if !done.text.is_empty() {
        lines.push(Line::Plain(done.text.clone()));
    }
    // the first reason is already in the text
    for (path, why) in done.left.iter().skip(1) {
        lines.push(Line::Mono(path.display().to_string()));
        lines.push(Line::Plain(why.clone()));
    }
    let (id, icon) = (format!("done-{}", step.id), sign(done.outcome, t));
    entry(id, icon, step.name.clone(), lines, [amount, under], cx)
}

fn turn(step: &Step, turn: &Turn, cx: &App) -> gpui::AnyElement {
    let t = theme(cx);
    let (front, text) = match turn {
        Turn::Waits => (icon(IconName::Clock, t.text_secondary), "Waits for its turn".to_owned()),
        Turn::Now(since) => (
            spinner(cx),
            format!(
                "{}, {} so far",
                step.working(),
                counted_seconds(since.elapsed().as_secs())
            ),
        ),
        Turn::Done(done) => {
            let text = match done.outcome {
                Outcome::Cleared => "Cleared",
                Outcome::InTrash => "In the Trash",
                Outcome::NotBegun => "Not begun",
                _ => done.text.as_str(),
            };
            (sign(done.outcome, t), text.to_owned())
        }
    };
    let (id, lines) = (format!("turn-{}", step.id), vec![Line::Plain(text)]);
    entry(id, front, step.name.clone(), lines, [up_to(step.bytes)], cx)
}

/// What the Trash did not take, by the reason, and what can be done about it.
fn refusal(items: &[Item], full: bool) -> String {
    let mut reasons: Vec<(&str, Vec<&str>)> = Vec::new();
    for item in items {
        let why = match &item.removal {
            Removal::Delete { why } => why.as_str(),
            _ => "",
        };
        match reasons.iter_mut().find(|r| r.0 == why) {
            Some(same) => same.1.push(&item.name),
            None => reasons.push((why, vec![&item.name])),
        }
    }
    let them = if items.len() == 1 { "it" } else { "them" };
    let fix = match full {
        true => "Empty the Trash first and try again",
        false => "You can fix that and try again",
    };
    let reasons = reasons.iter().map(|(why, names)| {
        let mut why = why.chars();
        let start = why.next().map(|c| c.to_lowercase().to_string()).unwrap_or_default();
        format!("The Trash could not take {}: {start}{}", names.join(", "), why.as_str())
    });
    format!(
        "{} {fix}, or delete {them} for good.",
        reasons.collect::<Vec<_>>().join(" ")
    )
}

impl Review {
    pub(super) fn work(&self, cx: &Context<Self>) -> Page {
        match &self.store.read(cx).work {
            Some(work) if work.going() => self.going(work, cx),
            Some(work) => self.over(work, cx),
            None => Page {
                title: "Nothing is being cleared".into(),
                under: String::new(),
                count: None,
                body: vec![],
                foot: div(),
            },
        }
    }

    fn going(&self, work: &Work, cx: &Context<Self>) -> Page {
        let steps = work.plan().steps();
        let rows = steps.iter().zip(&work.turns).map(|(s, t)| turn(s, t, cx));
        let more = work.at() < steps.len();
        let mut body = vec![frame(rows.collect(), cx).into_any_element()];
        let means = match work.stopping {
            Some(Stopping::AfterThis) => vec!["It stops after the one at work."],
            Some(Stopping::Now) => vec!["It stops as soon as the one at work can be left."],
            None => {
                let after = "Stop after this one: the one at work is finished, and nothing after it is begun.";
                let now = "Stop now: the one at work is left part of the way. What is gone by then stays gone.";
                more.then_some(after).into_iter().chain([now]).collect()
            }
        };
        body.extend(means.into_iter().map(|m| footnote_said(m, cx).into_any_element()));
        let stop = |id: &'static str, label: &'static str, how: Stopping| {
            button(id, label, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.store.update(cx, |s, cx| s.stop(how, cx))))
        };
        let (after, now) = (work.stopping.is_none() && more, work.stopping != Some(Stopping::Now));
        Page {
            title: format!("Clearing {} of {}", work.at(), steps.len()),
            under: "You can close this and go on working. The page shows the result.".into(),
            count: None,
            body,
            foot: div()
                .child(footnote_said("What is done stays done.", cx).flex_1().min_w_0())
                .when(now, |d| d.child(stop("free-space-stop-now", "Stop now", Stopping::Now)))
                .when(after, |d| {
                    d.child(stop(
                        "free-space-stop-after",
                        "Stop after this one",
                        Stopping::AfterThis,
                    ))
                }),
        }
    }

    fn over(&self, work: &Work, cx: &Context<Self>) -> Page {
        let t = theme(cx);
        let (title, under) = told(work, self.store.read(cx).home.as_ref());
        let rows = work
            .plan()
            .steps()
            .iter()
            .zip(&work.turns)
            .map(|(step, turn_)| match turn_ {
                Turn::Done(done) => result(step, done, cx),
                _ => turn(step, turn_, cx),
            });
        let mut body = vec![frame(rows.collect(), cx).into_any_element()];
        let again = work.for_good();
        if !again.is_empty() {
            let trash = self.store.read(cx).trash_in_the_way();
            let retried = again.iter().cloned().map(|mut item| {
                item.removal = Removal::Trash;
                item
            });
            let retried: Vec<Item> = retried.collect();
            let first: Vec<Item> = trash.into_iter().chain(retried.clone()).collect();
            let offer = |id: &'static str, label: &'static str, items: Vec<Item>| {
                button(id, label, cx)
                    .on_click(cx.listener(move |this, _, window, cx| this.offer(items.clone(), window, cx)))
            };
            let told = refusal(&again, first.len() > retried.len());
            let words = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(12.))
                .child(icon(IconName::TriangleAlert, t.ink(t.orange)))
                .child(footnote(told.clone(), cx).flex_1().min_w_0());
            let buttons = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .justify_end()
                .gap(rem_px(8.))
                .when(first.len() > retried.len(), |d| {
                    d.child(offer("free-space-empty-first", "Empty the Trash and try again…", first))
                })
                .child(offer("free-space-retry", "Try again…", retried))
                .child(offer("free-space-offer", "Delete for good…", again));
            let line = div()
                .id("free-space-refused")
                .role(Role::Group)
                .aria_label(told)
                .flex()
                .flex_col()
                .gap(rem_px(8.))
                .px(rem_px(14.))
                .py(rem_px(10.))
                .child(words)
                .child(buttons)
                .test_support();
            body.push(frame(vec![line.into_any_element()], cx).into_any_element());
        }
        let measured = work.summary.as_ref().is_some_and(|s| !s.disks.is_empty());
        if measured {
            body.push(footnote_said(Summary::NOTE, cx).into_any_element());
        }
        let trash = work.summary.as_ref().is_some_and(|s| s.in_trash > 0);
        Page {
            title,
            under,
            count: None,
            body,
            foot: div()
                .child(div().flex_1())
                .when(trash, |d| {
                    d.child(
                        button("free-space-trash", "Open the Trash", cx)
                            .icon(Icon::new(IconName::ExternalLink))
                            .on_click(|_, _, _| {
                                if let Err(e) = diskmap::open(Path::new("trash:///")) {
                                    eprintln!("sysman: could not open the Trash: {e}");
                                }
                            }),
                    )
                })
                .child(
                    labelled(Button::new("free-space-finish").small().primary(), "Done", cx).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.store.update(cx, |s, cx| s.put_away(cx));
                            window.close_dialog(cx);
                        },
                    )),
                ),
        }
    }
}
