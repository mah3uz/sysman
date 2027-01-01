use gpui::{
    App, Background, Div, ElementId, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    Stateful, StatefulInteractiveElement, Styled, div, px,
};
use gpui_base::TestSupportExt as _;

use crate::ui::theme::{rem_px, theme};

/// One thing a chart draws: its swatch, then its name.
pub fn item(swatch: Div, name: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(6.))
        .child(swatch.flex_shrink_0())
        .child(div().min_w_0().truncate().child(name.into()))
}

pub fn line(colour: Hsla) -> Div {
    div().w(rem_px(14.)).h(rem_px(2.)).rounded(px(1.)).bg(colour)
}

pub fn band(colour: Hsla) -> Div {
    div().w(rem_px(14.)).h(rem_px(8.)).rounded(rem_px(2.)).bg(colour)
}

pub fn square(fill: impl Into<Background>) -> Div {
    div()
        .size(rem_px(8.))
        .rounded(rem_px(2.))
        .overflow_hidden()
        .bg(fill.into())
}

/// "Average (15 s)" line swatch and "Recorded range" band swatch, under every trend chart.
pub fn legend(width_s: i64, cx: &App) -> impl IntoElement {
    legend_of(&[], width_s, cx)
}

/// [`legend`] that also names the lines, for a chart that names them nowhere else.
pub fn legend_of(lines: &[(Hsla, &str)], width_s: i64, cx: &App) -> Div {
    let t = theme(cx);
    let step = if width_s < 60 {
        format!("{width_s} s")
    } else if width_s < 3600 {
        format!("{} min", width_s / 60)
    } else {
        format!("{} h", width_s / 3600)
    };
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap_x(rem_px(16.))
        .text_size(t.body)
        .text_color(t.text_secondary)
        .children(lines.iter().map(|&(colour, name)| {
            let name = SharedString::from(name.to_owned());
            item(line(colour), name.clone())
                .id(name.clone())
                .role(Role::Label)
                .aria_label(name)
                .test_support()
        }))
        .child(item(line(t.text_secondary), format!("Average ({step})")))
        .child(item(band(t.text_secondary.opacity(0.3)), "Recorded range"))
}

/// One series of a chart: its fill as drawn, its name and its total.
pub fn series(
    id: impl Into<ElementId>,
    fill: Background,
    name: impl Into<SharedString>,
    value: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    item(square(fill), name)
        .id(id)
        .flex_shrink_0()
        .max_w(rem_px(220.))
        .text_size(t.body)
        .font_features(t.numbers.clone())
        .child(div().flex_shrink_0().text_color(t.text_secondary).child(value.into()))
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, TestAppContext, Window};

    use super::*;
    use crate::ui::theme::{Appearance, TextSize, install};
    use crate::ui::widgets::met;

    struct Keys;

    impl Render for Keys {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            legend_of(&[(gpui::red(), "Download")], 15, cx)
        }
    }

    #[gpui::test]
    fn a_legend_with_lines_names_each_of_them(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install(Appearance::Dark, TextSize::default(), cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| Keys);
        let said: Vec<String> = met(cx).iter().filter_map(|e| e.label().map(str::to_owned)).collect();
        assert_eq!(said, ["Download"]);
    }
}
