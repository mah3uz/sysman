use gpui::{App, ClickEvent, Div, ElementId, Entity, InteractiveElement, ParentElement, SharedString, Styled, div};
use gpui_component::Disableable;
use gpui_component::button::Button;

use super::{Assistants, Came, Next};
use crate::charts::format::bytes;
use crate::data::agent::setup::Offer;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::button;
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::text::{caption_said, footnote_said, proportion};

/// The button of the next step and the one that stops it have one id, so that the keys stay where they are.
fn act(place: &str, name: &str) -> ElementId {
    SharedString::from(format!("{place}-{name}")).into()
}

/// How far the one that is being set up is, with the button that stops it.
pub fn progress(place: &str, all: &Entity<Assistants>, cx: &App) -> Option<Div> {
    let t = theme(cx);
    let this = all.read(cx);
    let (name, now) = (this.at_work()?, this.progress()?);
    let (done, of) = (bytes(now.done as f64), bytes(now.of as f64));
    let counted = match (now.done, now.of) {
        (0, 0) => None,
        (_, 0) => Some(done),
        _ => Some(format!("{done} of {of}")),
    };
    let bar = div().h(rem_px(5.)).w_full();
    let bar = match now.of {
        0 => bar,
        of => bar.child(proportion(now.done as f64 / of as f64, t.blue, cx)),
    };
    let row = div().flex().flex_row().items_center().gap(rem_px(7.));
    let text = row
        .children((now.of == 0).then(|| spinner(cx)))
        .child(
            footnote_said(now.phase.text(), cx)
                .flex_1()
                .min_w_0()
                .text_color(t.text),
        )
        .children(counted.map(|text| caption_said(text, cx).font_features(t.numbers.clone())));
    let (stops, all) = (this.stopping(), all.clone());
    let stop = button(act(place, name), "Stop", cx)
        .accessibility_label(format!("Stop setting up {name}"))
        .debug_selector(|| "assistant-stop".into())
        .disabled(stops)
        .on_click(move |click: &ClickEvent, _, cx| {
            // it stands where the button was that began it, and a double click there must not end it
            if click.click_count() < 2 {
                all.update(cx, |all, cx| all.stop(cx));
            }
        });
    let how_far = div().flex_1().min_w_0().flex().flex_col().gap(rem_px(5.));
    Some(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(12.))
            .child(how_far.child(text).child(bar))
            .child(stop),
    )
}

/// The one button that brings it further.
pub fn next_step(place: &str, all: &Entity<Assistants>, offer: &Offer, cx: &App) -> Option<Button> {
    let this = all.read(cx);
    let (name, next) = (offer.name, this.next(offer)?);
    let label = match this.came(name) {
        Some(Came::Failed(_)) if next != Next::SignIn => "Try again",
        _ => next.label(),
    };
    let said = match label == next.label() {
        true => format!("{label} {name}"),
        false => format!("{label} to set up {name}"),
    };
    let all = all.clone();
    let selector = format!("assistant-{name}");
    let press = button(act(place, name), label, cx)
        .accessibility_label(said)
        .debug_selector(move || selector.clone())
        .disabled(this.busy())
        .on_click(move |_, _, cx| {
            all.update(cx, |all, cx| match next {
                Next::SignIn => all.sign_in(name, cx),
                _ => all.start(name, cx),
            });
        });
    let other = this.at_work().filter(|other| *other != name);
    Some(match other {
        Some(other) => press.tooltip(format!("One after the other: {other} is being set up")),
        None => press,
    })
}
