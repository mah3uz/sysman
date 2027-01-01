use gpui::{
    AnyElement, App, Div, ElementId, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_base::SelectableText;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::charts::trend::TrendChart;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::named;
use crate::ui::widgets::hairline;
use crate::ui::widgets::mark::dot;
use crate::ui::widgets::panel::heading;
use crate::ui::widgets::state;
use crate::ui::widgets::text::{caption, caption_said, pair, said};

pub fn inspector(id: &'static str, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    div()
        .id(id)
        .size_full()
        .overflow_y_scroll()
        .border_l_1()
        .border_t_1()
        .rounded_tl(t.panel_radius)
        .border_color(t.hairline)
        .bg(t.panel)
}

pub fn sections() -> Div {
    div().flex().flex_col().gap(rem_px(16.)).p(rem_px(16.))
}

pub fn section(icon: IconName, title: &'static str, cx: &App) -> Div {
    div().flex().flex_col().gap(rem_px(8.)).child(heading(icon, title, cx))
}

pub fn chart_section(
    icon: IconName,
    title: &'static str,
    chart: TrendChart,
    legend: Option<AnyElement>,
    note: impl Into<SharedString>,
    cx: &App,
) -> Div {
    let head = heading(icon, title, cx).child(div().flex_1()).children(legend);
    div()
        .flex()
        .flex_col()
        .gap(rem_px(6.))
        .child(head)
        .child(chart)
        .child(caption(note, cx))
}

pub fn title(
    icon: impl IntoElement,
    name: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let name = div()
        .overflow_hidden()
        .text_ellipsis()
        .whitespace_nowrap()
        .child(said(name));
    head(icon, name, detail.into(), on_close, cx)
}

/// [`title`] for a name that is a sentence, so it takes as many lines as it needs.
pub fn title_whole(
    icon: impl IntoElement,
    name: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    head(icon, div().child(said(name)), detail.into(), on_close, cx)
}

fn head(
    icon: impl IntoElement,
    name: Div,
    detail: SharedString,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(10.))
        .child(icon)
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(name.text_size(t.card_value).font_weight(t.weight_semibold))
                .child(caption_said(detail, cx).font_features(t.numbers.clone())),
        )
        .child(div().flex_1())
        .child(
            named(Button::new("inspector-close"), "Close (Esc)")
                .ghost()
                .small()
                .icon(Icon::new(IconName::X))
                .on_click(move |_, window, cx| on_close(window, cx)),
        )
}

pub fn state_line(
    colour: Hsla,
    word: impl Into<SharedString>,
    of: impl Into<SharedString>,
    at: impl Into<SharedString>,
    cx: &App,
) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(6.))
        .text_size(t.body)
        .font_features(t.numbers.clone())
        .child(dot(colour, 7.))
        .child(
            div()
                .flex_shrink_0()
                .text_color(t.ink(colour))
                .font_weight(t.weight_semibold)
                .child(said(word)),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(t.text_secondary)
                .child(said(format!("· {}", of.into()))),
        )
        .child(div().flex_1())
        .child(div().flex_shrink_0().text_color(t.text_secondary).child(said(at)))
}

pub fn facts_card(cx: &App) -> Div {
    let t = theme(cx);
    hairline(
        div()
            .flex()
            .flex_col()
            .gap(rem_px(6.))
            .py(rem_px(10.))
            .px(rem_px(12.))
            .rounded(t.card_radius)
            .bg(t.card)
            .border_color(t.hairline),
        t.hairline_width,
    )
}

#[track_caller]
pub fn fact(label: impl Into<SharedString>, value: impl Into<SharedString>, label_width: f32, cx: &App) -> Div {
    let value: SharedString = value.into();
    fact_with(label.into(), &value, value.clone(), label_width, cx)
}

/// [`fact`] whose value can be selected.
pub fn fact_to_select(
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    label_width: f32,
    cx: &App,
) -> Div {
    let value: SharedString = value.into();
    let text = SelectableText::new("value", value.clone()).selection_color(theme(cx).selection);
    fact_with(label.into(), &value, text, label_width, cx)
}

fn fact_with(label: SharedString, value: &str, drawn: impl IntoElement, label_width: f32, cx: &App) -> Div {
    let t = theme(cx);
    let row = pair(&label, value)
        .flex()
        .flex_row()
        .gap(rem_px(8.))
        .text_size(t.body)
        .child(div().w(rem_px(label_width)).text_color(t.text_secondary).child(label))
        .child(div().flex_1().min_w_0().font_features(t.numbers.clone()).child(drawn));
    div().child(row)
}

pub fn copyable(id: &'static str, label: &str, value: Option<String>, absent: &str, cx: &App) -> Div {
    let t = theme(cx);
    let text = div().text_size(t.caption).font_family(t.mono.clone());
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .child(caption(label.to_owned(), cx))
                .child(div().flex_1())
                .when_some(value.clone(), |d, value| {
                    d.child(
                        named(Button::new(id), format!("Copy {}", label.to_lowercase()))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Copy))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(value.clone()))
                            }),
                    )
                }),
        )
        .child(match value {
            Some(value) => text.text_color(t.text).child(said(value)),
            None => text.text_color(t.text_tertiary).child(said(absent.to_owned())),
        })
}

pub fn actions() -> Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(rem_px(2.))
        // a ghost button's padding would indent its label from the text above
        .ml(rem_px(-6.))
}

pub fn action(id: impl Into<ElementId>, icon: IconName, label: impl Into<SharedString>) -> Button {
    Button::new(id).ghost().xsmall().icon(Icon::new(icon)).label(label)
}

pub enum Outcome {
    Running(String),
    Done(String),
    Failed {
        title: String,
        error: String,
    },
    /// Nothing on the desktop asks for a password, so the user is given the command.
    NoAgent {
        title: String,
        command: String,
    },
}

pub fn outcome_box(cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(rem_px(6.))
        .px(rem_px(10.))
        .py(rem_px(7.))
        .rounded(t.card_radius)
        .bg(t.card)
        .text_size(t.body)
}

pub fn outcome(outcome: Outcome, cx: &App) -> Div {
    let t = theme(cx);
    let line = outcome_box(cx);
    match outcome {
        Outcome::Running(text) => line.text_color(t.text_secondary).child(text),
        Outcome::Done(text) => line
            .text_color(t.ink(t.green))
            .child(Icon::new(IconName::Check).xsmall())
            .child(text),
        Outcome::Failed { title, error } => line
            .flex_col()
            .items_start()
            .gap(rem_px(2.))
            .child(
                div()
                    .text_color(t.ink(t.red))
                    .font_weight(t.weight_semibold)
                    .child(title),
            )
            .child(caption(error, cx)),
        Outcome::NoAgent { title, command } => line
            .flex_col()
            .items_start()
            .gap(rem_px(4.))
            .child(div().font_weight(t.weight_semibold).child(title))
            .child(caption("No polkit agent is running to ask for your password. Run:", cx))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(4.))
                    .children(state::command(command, cx)),
            ),
    }
}
