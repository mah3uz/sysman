use gpui::{
    Anchor, App, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::data::now::{Now, Verdict};
use crate::ui::theme::sizes::{self, BODY};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::button;
use crate::ui::widgets::hairline;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::now::{checks, explained, line, lines, reading, verdict, with_way};
use crate::ui::widgets::popover::{PRESSING, popover};
use crate::ui::widgets::text::{footnote, footnote_said, said};

const HEIGHT: f32 = 36.;
const LINE: f32 = sizes::line(BODY) + 7.;
/// Lines text up with that of a link, inside its padding and border.
const INSET: f32 = 7.;

/// The same height in every state, so what is under it never moves.
pub fn strip(now: Option<&Now>, cx: &App) -> impl IntoElement + use<> {
    let t = theme(cx);
    let strip = hairline(
        div()
            .id("now")
            .role(Role::Group)
            .aria_label("Now")
            .debug_selector(|| "now".into())
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .h(rem_px(HEIGHT))
            .gap(rem_px(8.))
            .px(rem_px(8.))
            .rounded(t.card_radius)
            .bg(t.panel)
            .border_color(t.hairline),
        t.hairline_width,
    );
    let Some(now) = now else {
        return strip.child(reading(cx).pl(rem_px(INSET))).test_support();
    };
    let about = now.clone();
    let strip = strip.tooltip(move |window, cx| {
        let about = about.clone();
        Tooltip::element(move |_, cx| {
            checks(&about, cx)
                .max_w(rem_px(380.))
                .py(rem_px(4.))
                .child(footnote("Findings, in Ask, follows memory, CPU and GPU over time.", cx))
        })
        .build(window, cx)
    });
    let state = now.verdict();
    if state == Verdict::Attention {
        return strip
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(rem_px(LINE))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .overflow_hidden()
                    .gap_x(rem_px(6.))
                    // a line that does not fit wraps out of sight, so only the first may take the focus
                    .children(now.items.iter().enumerate().map(|(i, item)| {
                        let line = line(("now-item", i), item, explained(item), cx)
                            .h(rem_px(LINE))
                            .truncate()
                            .when(i > 0, |d| d.tab_stop(false))
                            .test_support();
                        with_way(("now-way", i), line, item, i == 0).h(rem_px(LINE))
                    })),
            )
            .when(now.items.len() > 1, |d| d.child(all(now, cx)))
            .test_support();
    }
    let (icon, tone, title) = verdict(state);
    let unread = now.unread().len();
    strip
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(8.))
                .pl(rem_px(INSET))
                .text_size(t.body)
                .child(
                    Icon::new(icon)
                        .size_3p5()
                        .flex_shrink_0()
                        .text_color(t.ink(tone.colour(t))),
                )
                .child(div().min_w_0().truncate().child(said(title))),
        )
        .when(state == Verdict::Partly, |d| {
            let text = format!("{unread} of {} checks incomplete", now.checked.len());
            d.child(footnote_said(text, cx).flex_shrink_0().pr(rem_px(INSET)))
        })
        .test_support()
}

fn all(now: &Now, cx: &App) -> impl IntoElement + use<> {
    let t = theme(cx);
    let count = now.items.len();
    let now = now.clone();
    popover("now-all", t)
        .anchor(Anchor::TopRight)
        .map(|p| {
            #[cfg(debug_assertions)]
            let p = p.default_open(std::env::var_os("SYSMAN_DEV_NOW_OPEN").is_some());
            p
        })
        .trigger(
            button("now-all-button", format!("All {count}"), cx)
                .xsmall()
                .text_size(t.caption)
                .icon(Icon::new(IconName::ChevronDown)),
        )
        .content(move |_, _, cx| {
            div()
                .w(rem_px(420.))
                .key_context(PRESSING)
                .flex()
                .flex_col()
                .gap(rem_px(10.))
                .child(
                    div()
                        .id("now-list")
                        .max_h(rem_px(260.))
                        .px(rem_px(6.))
                        .overflow_y_scroll()
                        .child(lines("now-line", &now, explained, cx)),
                )
                .child(checks(&now, cx))
        })
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, point, px, size};

    use super::*;
    use crate::data::insights::Severity;
    use crate::data::now::{Check, Item, Kind, Subject, Target};
    use crate::screens::ask::AskScreen;
    use crate::ui::now::fake;
    use crate::ui::shell::{settle, test_window};
    use crate::ui::widgets::{met, nameless, press};

    fn items(n: usize) -> Now {
        let item = |i| Item {
            kind: Kind::DiskFilling,
            severity: Severity::Warning,
            text: format!("/mnt/a-disk-with-a-rather-long-name-{i}: full in about 9 days at this rate"),
            target: Target::Mount("/".into()),
            keys: Vec::new(),
            state: None,
        };
        Now {
            items: (0..n).map(item).collect(),
            checked: vec![Check {
                subject: Subject::Disks,
                unread: None,
            }],
            ..Default::default()
        }
    }

    fn strip(now: Option<Now>, cx: &mut VisualTestContext) -> Bounds<Pixels> {
        cx.update(|_, cx| fake::show(now, cx));
        settle(cx);
        cx.debug_bounds("now").expect("the strip is drawn")
    }

    #[gpui::test]
    fn what_is_under_it_never_moves(cx: &mut TestAppContext) {
        let (_, cx) = test_window(cx);
        cx.simulate_resize(size(px(860.), px(520.)));
        let loading = strip(None, cx);
        for n in [0, 1, 12] {
            assert_eq!(strip(Some(items(n)), cx), loading, "{n} items");
        }
    }

    #[gpui::test]
    fn the_strip_says_how_bad_each_item_is_and_not_only_by_its_colour(cx: &mut TestAppContext) {
        let (_, cx) = test_window(cx);
        cx.simulate_resize(size(px(1400.), px(800.)));
        strip(Some(items(2)), cx);
        let all = met(cx);
        assert_eq!(nameless(&all), Vec::<String>::new());
        let named: Vec<&str> = all.iter().filter_map(|e| e.label()).collect();
        let first = format!("Warning: {}", items(2).items[0].text);
        for needed in [first.as_str(), "All 2"] {
            assert!(named.contains(&needed), "{needed:?} is not among {named:?}");
        }
    }

    #[gpui::test]
    fn a_click_on_an_item_asks_for_its_cause(cx: &mut TestAppContext) {
        let (shell, cx) = test_window(cx);
        let strip = strip(Some(items(3)), cx);
        cx.simulate_click(
            strip.origin + point(px(40.), strip.size.height / 2.),
            Modifiers::default(),
        );
        settle(cx);
        assert!(shell.read_with(cx, |shell, _| shell.screen::<AskScreen>().is_some()));
    }

    #[gpui::test]
    fn a_line_of_the_whole_list_is_pressed_by_enter(cx: &mut TestAppContext) {
        let (shell, cx) = test_window(cx);
        cx.simulate_resize(size(px(1400.), px(800.)));
        cx.update(|window, _| window.activate_window());
        strip(Some(items(12)), cx);
        let all = met(cx)
            .into_iter()
            .find(|e| e.label() == Some("All 12"))
            .expect("a button");
        cx.simulate_click(all.bounds().center(), Modifiers::default());
        settle(cx);
        press("tab", cx);
        press("enter", cx);
        settle(cx);
        assert!(shell.read_with(cx, |shell, _| shell.screen::<AskScreen>().is_some()));
    }
}
