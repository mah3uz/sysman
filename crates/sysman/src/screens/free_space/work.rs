use std::path::Path;

use gpui::{App, Context, IntoElement, ParentElement, Styled, div, prelude::FluentBuilder};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use super::counted_seconds;
use super::review::{Page, Review, entry, frame, icon, mono, small};
use super::store::{Stopping, Turn, Work};
use super::up_to;
use crate::charts::format::bytes;
use crate::data::diskmap;
use crate::data::free_space::clear::{Done, Outcome, Step, Summary};
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::button::{button, labelled};
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::text::footnote_said;

const LOST: &str = "sysman could not follow it to the end. Look again to see what is still there.";

/// What came of it, as measured: a title and what stands under it.
pub(super) fn told(work: &Work) -> (String, String) {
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
            match several {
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

fn result(step: &Step, done: &Done, cx: &App) -> gpui::Div {
    let t = theme(cx);
    let of = format!("of {}", up_to(step.bytes));
    let (amount, under) = match done.outcome {
        Outcome::Unclear => ("Not known".into(), of),
        _ if done.in_trash > 0 => (bytes(done.in_trash as f64), "waits in the Trash".into()),
        Outcome::Cleared | Outcome::Partly if done.freed.is_none() => ("Not known".into(), of),
        _ => (bytes(done.freed.unwrap_or(0) as f64), of),
    };
    let amount = div()
        .child(
            footnote_said(amount, cx)
                .text_color(t.text)
                .font_weight(t.weight_semibold),
        )
        .child(small(under, cx));
    let mut lines = Vec::new();
    if !done.text.is_empty() {
        lines.push(footnote_said(done.text.clone(), cx).into_any_element());
    }
    // the first reason is already in the text
    for (path, why) in done.left.iter().skip(1) {
        lines.push(mono(path.display().to_string(), cx));
        lines.push(footnote_said(why.clone(), cx).into_any_element());
    }
    entry(sign(done.outcome, t), step.name.clone(), lines, amount, cx)
}

fn turn(step: &Step, turn: &Turn, cx: &App) -> gpui::Div {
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
    let amount = div().child(footnote_said(up_to(step.bytes), cx).text_color(t.text));
    entry(
        front,
        step.name.clone(),
        vec![footnote_said(text, cx).into_any_element()],
        amount,
        cx,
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
            under: "You can close this window; it goes on, and the page shows the result.".into(),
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
        let (title, under) = told(work);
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
            let names = again.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join(", ");
            let text = format!(
                "The Trash could not take {names}. It can only be deleted for good. That is asked about once more \
                 before anything goes."
            );
            let line = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(12.))
                .px(rem_px(14.))
                .py(rem_px(10.))
                .child(icon(IconName::TriangleAlert, t.ink(t.orange)))
                .child(footnote_said(text, cx).flex_1().min_w_0())
                .child(
                    button("free-space-offer", "Delete for good…", cx)
                        .on_click(cx.listener(|this, _, window, cx| this.offer_for_good(window, cx))),
                );
            body.push(frame(vec![line], cx).into_any_element());
        }
        let measured = work.summary.as_ref().is_some_and(|s| !s.disks.is_empty());
        if measured {
            body.push(footnote_said(Summary::NOTE, cx).into_any_element());
        }
        let trash = work.summary.as_ref().is_some_and(|s| s.in_trash > 0);
        Page {
            title,
            under,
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
