use gpui::{
    AnyElement, App, Div, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled,
    div, prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::review;
use super::store::{Store, Turn, Work, known};
use super::up_to;
use crate::charts::format::bytes;
use crate::data::free_space::clear::Outcome;
use crate::data::free_space::{Disk, Removal, totals};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::{button, labelled};
use crate::ui::widgets::hairline_top;
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::text::footnote;

/// What is ticked, what is being cleared, or what came of it: the same below every list with boxes.
pub(crate) fn foot(cx: &App) -> Option<AnyElement> {
    let store = known(cx)?.read(cx);
    if let Some(work) = &store.work {
        return Some(at_work(work, store.home.as_ref(), cx).into_any_element());
    }
    store.ticked().next()?;
    Some(ticked(store, cx).into_any_element())
}

fn bar(cx: &App) -> Div {
    let t = theme(cx);
    hairline_top(
        div()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap(rem_px(10.))
            .min_h(rem_px(52.))
            .px(rem_px(14.))
            .py(rem_px(7.))
            .bg(t.card),
        t,
    )
}

fn words(bold: String, rest: String, cx: &App) -> impl IntoElement + use<> {
    let t = theme(cx);
    div()
        .id("free-space-words")
        .role(Role::Status)
        .aria_label(format!("{bold}. {rest}"))
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(rem_px(1.))
        .font_features(t.numbers.clone())
        .child(
            div()
                .text_size(t.panel_title)
                .font_weight(t.weight_semibold)
                .child(bold),
        )
        .when(!rest.is_empty(), |d| d.child(footnote(rest, cx)))
        .test_support()
}

pub(super) fn sums(store: &Store) -> String {
    let all = totals(store.ticked());
    let trash = totals(store.ticked().filter(|i| i.removal == Removal::Trash)).all();
    let parts = [
        ("Comes back by itself", all.comes_back),
        ("To look at first", all.look_first - all.your_decision),
        ("Your decision", all.your_decision),
        ("In the Trash until you empty it", trash),
    ];
    let parts = parts.iter().filter(|p| p.1 > 0);
    parts
        .map(|(name, n)| format!("{name}: {}.", bytes(*n as f64)))
        .collect::<Vec<_>>()
        .join(" ")
}

fn ticked(store: &Store, cx: &App) -> Div {
    let sum = totals(store.ticked()).all();
    let bold = format!("{} ticked, {}", store.ticked().count(), up_to(sum));
    bar(cx)
        .child(words(bold, sums(store), cx))
        .child(button("free-space-untick", "Untick all", cx).on_click(|_, _, cx| {
            if let Some(store) = known(cx).cloned() {
                store.update(cx, |s, cx| s.untick_all(cx));
            }
        }))
        .child(
            labelled(Button::new("free-space-review").small().primary(), "Review…", cx)
                .flex_shrink_0()
                .on_click(|_, window, cx| {
                    review::open(window, cx);
                }),
        )
}

fn at_work(work: &Work, home: Option<&Disk>, cx: &App) -> Div {
    let t = theme(cx);
    let show = button("free-space-show", "Show", cx).on_click(|_, window, cx| {
        review::open(window, cx);
    });
    if work.going() {
        let (at, steps) = (work.at(), work.plan().steps());
        let step = &steps[at - 1];
        let text = format!("{}: {}", step.name, step.working());
        return bar(cx)
            .child(spinner(cx))
            .child(words(format!("Clearing {at} of {}", steps.len()), text, cx))
            .child(show);
    }
    let (title, detail) = super::work::told(work, home);
    let went = |t: &Turn| matches!(t, Turn::Done(d) if matches!(d.outcome, Outcome::Cleared | Outcome::InTrash));
    let good = work.summary.is_some() && work.turns.iter().all(went);
    bar(cx)
        .child(
            Icon::new(if good {
                IconName::CircleCheck
            } else {
                IconName::TriangleAlert
            })
            .small()
            .flex_shrink_0()
            .text_color(t.ink(if good { t.green } else { t.orange })),
        )
        .child(words(title, detail, cx))
        .child(show)
        .child(button("free-space-done", "Done", cx).on_click(|_, _, cx| {
            if let Some(store) = known(cx).cloned() {
                store.update(cx, |s, cx| s.put_away(cx));
            }
        }))
}
