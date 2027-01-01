use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Div, Hsla, InteractiveElement, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement,
    Styled, div, px, relative,
};
use gpui_base::TestSupportExt as _;
use gpui_component::tooltip::Tooltip;

use crate::data::format::bytes;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::legend::square;

/// A thin track with a part for each of `parts` of the `whole`; what is not filled is what is left.
pub fn meter(parts: impl IntoIterator<Item = (Hsla, u64)>, whole: u64, cx: &App) -> Div {
    let filled = parts.into_iter().filter(|p| p.1 > 0);
    track(cx).children(filled.map(|(colour, bytes)| segment(colour, bytes, whole)))
}

fn track(cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .gap(px(2.))
        .h(rem_px(6.))
        .w_full()
        .rounded_full()
        .overflow_hidden()
        .bg(theme(cx).text.opacity(0.08))
}

fn segment(colour: Hsla, bytes: u64, whole: u64) -> Div {
    div()
        .h_full()
        .min_w(px(3.))
        .bg(colour)
        .w(relative((bytes as f64 / whole.max(1) as f64) as f32))
}

/// A share of a whole with a name; one that does not fill is what the track has left.
pub struct Part {
    pub colour: Hsla,
    pub name: SharedString,
    pub bytes: u64,
    pub detail: Option<SharedString>,
    pub fills: bool,
}

fn tip(part: &Part, whole: u64) -> SharedString {
    let share = part.bytes as f64 * 100. / whole.max(1) as f64;
    let share = match share {
        s if s > 0. && s < 1. => "<1%".to_owned(),
        s => format!("{s:.0}%"),
    };
    format!("{} · {} · {share}", part.name, bytes(part.bytes as f64)).into()
}

fn pointed(d: Div, part: &Part, whole: u64) -> Stateful<Div> {
    let tip = tip(part, whole);
    d.id(SharedString::from(format!("part-{}", part.name)))
        .role(Role::Label)
        .aria_label(tip.clone())
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
}

/// [`meter`] whose every part says its name, size and share when pointed at.
pub fn named_meter(parts: &[Part], whole: u64, cx: &App) -> Div {
    let filled = parts.iter().filter(|p| p.fills && p.bytes > 0);
    let rest = parts.iter().find(|p| !p.fills);
    track(cx)
        .children(filled.map(|p| pointed(segment(p.colour, p.bytes, whole), p, whole).test_support()))
        .children(rest.map(|p| pointed(div().h_full().flex_1(), p, whole).test_support()))
}

/// A square, name and size for each part, on as many lines as the window needs.
pub fn names(parts: &[Part], cx: &App) -> Div {
    let t = theme(cx);
    let each = parts.iter().map(|p| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(6.))
            .max_w_full()
            .map(|d| match p.detail {
                Some(_) => d.min_w_0(),
                None => d.flex_shrink_0(),
            })
            .child(square(p.colour).flex_shrink_0())
            .child(div().flex_shrink_0().child(p.name.clone()))
            .child(
                div()
                    .flex_shrink_0()
                    .font_weight(t.weight_medium)
                    .text_color(t.text)
                    .child(bytes(p.bytes as f64)),
            )
            .when_some(p.detail.clone(), |d, detail| {
                d.child(div().min_w_0().truncate().child(detail))
            })
    });
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .min_w_0()
        .min_h(rem_px(20.))
        .gap_x(rem_px(16.))
        .text_size(t.caption)
        .text_color(t.text_secondary)
        .font_features(t.numbers.clone())
        .children(each)
}

#[cfg(test)]
mod tests {
    use gpui::{Context, IntoElement, Render, TestAppContext, Window};

    use super::*;
    use crate::ui::theme::{Appearance, TextSize, install};
    use crate::ui::widgets::met;

    struct Bar;

    impl Render for Bar {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let part = |name: &'static str, bytes, fills| Part {
                colour: gpui::red(),
                name: name.into(),
                bytes,
                detail: None,
                fills,
            };
            let parts = [part("Used", 750, true), part("Free", 250, false)];
            div().w(px(400.)).child(named_meter(&parts, 1000, cx))
        }
    }

    #[gpui::test]
    fn every_part_of_a_named_line_says_what_it_is(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install(Appearance::Dark, TextSize::default(), cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| Bar);
        let mut said: Vec<String> = met(cx).iter().filter_map(|e| e.label().map(str::to_owned)).collect();
        said.sort();
        assert_eq!(said, ["Free · 250 bytes · 25%", "Used · 750 bytes · 75%"]);
    }
}
