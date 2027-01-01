use gpui::{
    App, Div, Hsla, InteractiveElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, div,
};
use gpui_base::TestSupportExt as _;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::charts::format::Unit;
use crate::charts::sparkline::Sparkline;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::Block;
use crate::ui::widgets::hairline;
use crate::ui::widgets::panel::caption_label;
use crate::ui::widgets::text::caption;

pub fn metric_card<V: Into<SharedString>>(
    id: &'static str,
    label: &str,
    color: Hsla,
    value: V,
    spark: Sparkline,
    unit: Unit,
    cx: &App,
) -> impl Block + use<V> {
    let t = theme(cx);
    let value = value.into();
    let name = card_name(label, &value, &spark, |v| unit.format(v));
    card(id, label, color, cx)
        .role(Role::Button)
        .aria_label(name)
        .child(
            div()
                .text_size(t.card_value)
                .font_weight(t.weight_semibold)
                .font_features(t.numbers.clone())
                .child(value),
        )
        .child(spark)
}

/// A card's value, and a detail at the right or below it where the card is narrow.
pub fn value_row(value: String, detail: Option<String>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_baseline()
        .gap_x(rem_px(6.))
        .child(
            div()
                .flex_shrink_0()
                .text_size(t.card_value)
                .font_weight(t.weight_semibold)
                .font_features(t.numbers.clone())
                .child(value),
        )
        .children(detail.map(|d| {
            caption(d, cx)
                .ml_auto()
                .max_w_full()
                .text_right()
                .font_features(t.numbers.clone())
        }))
}

/// What a card with a chart says: the value now, then the lowest and highest the chart shows.
pub fn card_name(label: &str, value: &str, spark: &Sparkline, say: impl Fn(f64) -> String) -> String {
    match spark.range() {
        Some((low, high)) => format!("{label}: {value}, lowest {}, highest {}", say(low), say(high)),
        None => format!("{label}: {value}"),
    }
}

/// The card frame and its dotted caption row; callers add the body.
pub fn card(id: &'static str, label: &str, color: Hsla, cx: &App) -> impl Block + use<> {
    let t = theme(cx);
    let hover = (t.card_hover, color.opacity(0.45));
    let focus = t.blue;
    hairline(
        div()
            .id(id)
            .tab_index(0)
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(rem_px(5.))
            .py(t.card_padding_y)
            .px(t.card_padding_x)
            .rounded(t.card_radius)
            // raised like a panel: it sits on the window, where a card's tint would read as sunken in light
            .bg(t.panel)
            .border_color(t.hairline),
        t.hairline_width,
    )
    .hover(move |s| s.bg(hover.0).border_color(hover.1))
    .focus_visible(move |s| s.border_1().border_color(focus))
    .child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(4.))
            .child(div().flex_shrink_0().size(rem_px(6.)).rounded_full().bg(color))
            .child(div().flex_1().min_w_0().truncate().child(caption_label(label, cx)))
            .child(Icon::new(IconName::Info).xsmall().text_color(t.text_tertiary)),
    )
    .test_support()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{Context, IntoElement, Render, TestAppContext, Window, px};

    use super::*;
    use crate::data::history::Bucket;
    use crate::ui::theme::{Appearance, TextSize, install};
    use crate::ui::widgets::panel::expand;
    use crate::ui::widgets::{met, nameless, press};

    struct Pressed(Rc<Cell<(u32, u32)>>);

    impl Render for Pressed {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let data = Rc::from([Bucket {
                t: 10,
                min: 3.,
                avg: 4.,
                max: 9.,
            }]);
            let spark = Sparkline::new("spark", data, gpui::red(), (0., 20.), 1., 3.);
            let (card, arrow) = (self.0.clone(), self.0.clone());
            div()
                .w(px(400.))
                .child(
                    metric_card("card", "Swap", gpui::red(), "4%", spark, Unit::Percent, cx)
                        .on_click(move |_, _, _| card.set((card.get().0 + 1, card.get().1))),
                )
                .child(expand(
                    "arrow",
                    move |_, _, _| arrow.set((arrow.get().0, arrow.get().1 + 1)),
                    cx,
                ))
        }
    }

    #[gpui::test]
    fn a_card_and_a_panel_arrow_are_named_and_worked_without_a_mouse(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install(Appearance::Dark, TextSize::default(), cx);
        });
        let pressed = Rc::new(Cell::new((0, 0)));
        let (_, cx) = cx.add_window_view(|_, _| Pressed(pressed.clone()));
        let all = met(cx);
        assert_eq!(nameless(&all), Vec::<String>::new());
        assert!(all.iter().any(|e| e.label() == Some("Swap: 4%, lowest 3%, highest 9%")));
        for (key, then) in [("enter", (1, 0)), ("space", (1, 1))] {
            cx.update(|window, cx| window.focus_next(cx));
            cx.run_until_parked();
            press(key, cx);
            assert_eq!(pressed.get(), then, "{key}");
        }
    }
}
