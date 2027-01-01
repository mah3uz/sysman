use gpui::{
    Anchor, App, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::data::now::{Now, Verdict};
use crate::ui::theme::sizes::{self, BODY};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::{button, labelled};
use crate::ui::widgets::hairline;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::now::{Lines, Place, checks, dismissed_words, explained, line, reading, row, verdict};
use crate::ui::widgets::popover::{InnerMenu, PRESSING, popover};
use crate::ui::widgets::text::{footnote, footnote_said, said};

const HEIGHT: f32 = 36.;
const LINE: f32 = sizes::line(BODY) + 7.;
/// Lines text up with that of a link, inside its padding and border.
const INSET: f32 = 7.;

/// The same height in every state, so what is under it never moves.
pub fn strip(now: Option<&Now>, window: &mut Window, cx: &mut App) -> impl IntoElement + use<> {
    let all = now.and_then(|now| all(now, window, cx));
    let cx: &App = cx;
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
                        let line = line("line", item, explained(item), cx)
                            .h(rem_px(LINE))
                            .truncate()
                            .when(i > 0, |d| d.tab_stop(false))
                            .test_support();
                        let place = Place {
                            aside: false,
                            stop: i == 0,
                            last: now.items.len() == 1,
                        };
                        row(("now-row", i), line, item, place, None, cx).h(rem_px(LINE))
                    })),
            )
            .children(all)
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
                .child(
                    div()
                        .debug_selector(move || title.into())
                        .min_w_0()
                        .truncate()
                        .child(said(title)),
                ),
        )
        .when(state == Verdict::Partly, |d| {
            let text = format!("{unread} of {} checks incomplete", now.checked.len());
            d.child(footnote_said(text, cx).flex_shrink_0().pr(rem_px(INSET)))
        })
        .children(all)
        .test_support()
}

/// What does not fit in the strip, and what was dismissed.
fn all(now: &Now, window: &mut Window, cx: &mut App) -> Option<impl IntoElement + use<>> {
    let (count, dismissed) = (now.items.len(), now.dismissed.len());
    if count < 2 && dismissed == 0 {
        return None;
    }
    let inner = window.use_keyed_state("now-all-menu", cx, |_, _| InnerMenu::default());
    // who opens it beside at most one item wants to see what was dismissed
    let unfolded = window.use_keyed_state("now-all-unfolded", cx, |_, _| count < 2);
    let cx: &App = cx;
    let t = theme(cx);
    let trigger = if count > 1 {
        button("now-all-button", format!("All {count}"), cx)
    } else {
        let quiet = Button::new("now-all-button").ghost().text_color(t.text_secondary);
        labelled(quiet, dismissed_words(dismissed), cx)
    };
    let now = now.clone();
    let all = popover("now-all", t)
        .anchor(Anchor::TopRight)
        .map(|p| {
            #[cfg(debug_assertions)]
            let p = p.default_open(std::env::var_os("SYSMAN_DEV_NOW_OPEN").is_some());
            p
        })
        .overlay_closable(!inner.read(cx).is_open())
        .on_open_change({
            let unfolded = unfolded.clone();
            move |open, _, cx| {
                if *open {
                    unfolded.write(cx, count < 2);
                }
            }
        })
        .trigger(
            trigger
                .xsmall()
                .text_size(t.caption)
                .icon(Icon::new(IconName::ChevronDown)),
        )
        .content(move |_, _, cx| {
            let lines = Lines {
                to: explained,
                filled: true,
                inner: Some(inner.clone()),
            };
            let toggled = unfolded.clone();
            let fold = move |_: &mut Window, cx: &mut App| {
                toggled.update(cx, |open, cx| {
                    *open = !*open;
                    cx.notify();
                })
            };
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
                        .flex()
                        .flex_col()
                        .gap(rem_px(6.))
                        .when(count > 0, |d| d.child(lines.of(&now, cx)))
                        .children(lines.dismissed("now-all-dismissed", &now, *unfolded.read(cx), fold, cx)),
                )
                .child(checks(&now, cx))
        });
    Some(all)
}

#[cfg(test)]
mod tests {
    use gpui::{
        Bounds, Entity, Modifiers, MouseButton, MouseDownEvent, Pixels, Point, TestAppContext, VisualTestContext,
        point, px, size,
    };

    use super::*;
    use crate::data::insights::Severity;
    use crate::data::now::{Check, Item, Kind, Subject, Target};
    use crate::screens::ask::AskScreen;
    use crate::ui::context::Link;
    use crate::ui::now::fake;
    use crate::ui::shell::{Shell, Tab, navigate, settle, test_window};
    use crate::ui::views::View;
    use crate::ui::widgets::dismiss::Dismiss;
    use crate::ui::widgets::{met, nameless, press};

    fn items(n: usize) -> Now {
        let item = |i| Item {
            kind: Kind::DiskFilling,
            severity: Severity::Warning,
            text: format!("/mnt/a-disk-with-a-rather-long-name-{i}: full in about 9 days at this rate"),
            target: Target::Mount("/".into()),
            keys: vec![format!("disk/{i}")],
            state: Some("warning".into()),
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

    /// The places of everything of this name, from the top.
    fn named(label: &str, cx: &mut VisualTestContext) -> Vec<Point<Pixels>> {
        let all = met(cx).into_iter().filter(|e| e.label() == Some(label));
        let mut places: Vec<_> = all.map(|e| e.bounds().center()).collect();
        places.sort_by_key(|at| (at.y, at.x));
        places
    }

    #[track_caller]
    fn click(label: &str, cx: &mut VisualTestContext) {
        let at = *named(label, cx).first().unwrap_or_else(|| panic!("no {label:?}"));
        cx.simulate_click(at, Modifiers::default());
        settle(cx);
    }

    fn item(i: usize) -> String {
        format!("Warning: {}", items(i + 1).items[i].text)
    }

    fn on_ask(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
        shell.read_with(cx, |shell, _| shell.screen::<AskScreen>().is_some())
    }

    fn wide(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        let (shell, cx) = test_window(cx);
        cx.simulate_resize(size(px(1400.), px(800.)));
        cx.update(|window, _| window.activate_window());
        (shell, cx)
    }

    #[gpui::test]
    fn the_button_dismisses_where_it_stands_and_everywhere_else_and_follows_no_link(cx: &mut TestAppContext) {
        let (shell, cx) = wide(cx);
        let before = strip(Some(items(2)), cx);
        click("Dismiss", cx);
        assert!(!on_ask(&shell, cx));
        assert_eq!((named(&item(0), cx).len(), named(&item(1), cx).len()), (0, 1));
        assert_eq!(cx.debug_bounds("now"), Some(before));
        cx.update(|_, cx| navigate(Tab::Ask, View::Main, Link::default(), cx));
        settle(cx);
        let all = met(cx);
        assert_eq!(nameless(&all), Vec::<String>::new());
        let told = |i: usize| all.iter().any(|e| e.label().is_some_and(|l| l.starts_with(&item(i))));
        assert!(!told(0) && told(1), "Ask reads the same");
        click("Dismiss", cx);
        click("2 dismissed", cx);
        click(Dismiss::TakeBack.label(), cx);
        assert_eq!(named("1 dismissed", cx).len(), 1);
    }

    #[gpui::test]
    fn with_everything_dismissed_nothing_needs_attention_and_the_way_back_stays(cx: &mut TestAppContext) {
        let (shell, cx) = wide(cx);
        let before = strip(Some(items(1)), cx);
        assert!(!met(cx).iter().any(|e| e.label().is_some_and(|l| l.starts_with("All "))));
        click("Dismiss", cx);
        assert_eq!(cx.debug_bounds("now"), Some(before));
        assert!(cx.debug_bounds("Nothing needs attention").is_some());
        click("1 dismissed", cx);
        click(Dismiss::TakeBack.label(), cx);
        assert_eq!((named(&item(0), cx).len(), named("1 dismissed", cx).len()), (1, 0));
        assert!(!on_ask(&shell, cx));
    }

    #[gpui::test]
    fn the_keys_reach_every_button_and_stay_in_the_list(cx: &mut TestAppContext) {
        let (shell, cx) = wide(cx);
        strip(Some(items(3)), cx);
        click("All 3", cx);
        for _ in ["line", "free up space", "dismiss"] {
            press("tab", cx);
        }
        press("enter", cx);
        // the strip and the list each show what is left
        assert_eq!((named(&item(0), cx).len(), named(&item(1), cx).len()), (0, 2));
        press("enter", cx);
        assert_eq!(
            named(&item(1), cx).len(),
            0,
            "the next line came to stand under the keys"
        );
        press("enter", cx);
        assert!(cx.debug_bounds("Nothing needs attention").is_some());
        assert!(!on_ask(&shell, cx));
    }

    #[gpui::test]
    fn a_choice_of_the_menu_counts_where_it_reaches_over_the_edge_of_the_list(cx: &mut TestAppContext) {
        let (_, cx) = wide(cx);
        strip(Some(items(3)), cx);
        click("All 3", cx);
        let at = *named("Dismiss", cx).last().expect("the button of the last line");
        let press = MouseDownEvent {
            position: at,
            button: MouseButton::Right,
            click_count: 1,
            ..Default::default()
        };
        cx.simulate_event(press);
        settle(cx);
        assert_eq!(
            named(Dismiss::UntilChanged.label(), cx).len(),
            1,
            "what lasts does not happen again"
        );
        let never = met(cx).into_iter().find(|e| e.label() == Some(Dismiss::Never.label()));
        let edge = never.expect("the other choice").bounds();
        cx.simulate_click(point(edge.right() - px(4.), edge.center().y), Modifiers::default());
        settle(cx);
        assert_eq!(named(&item(2), cx).len(), 0);
        assert_eq!(
            named("Dismiss", cx).len(),
            4,
            "two in the strip and two in the list, which stays open"
        );
    }
}
