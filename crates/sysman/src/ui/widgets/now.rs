use gpui::{
    App, Div, ElementId, IntoElement, ParentElement, Stateful, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_kit_assets::IconName;

use crate::data::now::{Item, Now, Verdict};
use crate::screens::processes::Icons;
use crate::ui::ask;
use crate::ui::context::{Link, free_space};
use crate::ui::now::ItemLook as _;
use crate::ui::now::ItemPlace as _;
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::app_icon::known_icon;
use crate::ui::widgets::inspector::action;
use crate::ui::widgets::link_line::{glyph, link_line_of};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::text::footnote_said;

const CARD: f32 = 16.;

pub fn verdict(verdict: Verdict) -> (IconName, Tone, &'static str) {
    match verdict {
        Verdict::Attention => (IconName::TriangleAlert, Tone::Warning, "Needs attention"),
        Verdict::Fine => (IconName::CircleCheck, Tone::Good, "Nothing needs attention"),
        Verdict::Partly => (IconName::CircleCheck, Tone::Quiet, "Nothing needs attention"),
        Verdict::Unknown => (IconName::CircleSlash, Tone::Quiet, "This system could not be checked"),
    }
}

pub fn line(id: impl Into<ElementId>, item: &Item, (tab, link): (Tab, Link), cx: &App) -> Stateful<Div> {
    let tone = item.severity.tone();
    let name = tone
        .word()
        .map_or_else(|| item.text.clone(), |word| format!("{word}: {}", item.text));
    let state = glyph(item.kind.icon(), tone.colour(theme(cx)), cx);
    let card = item.who().and_then(|who| known_icon(who, &Icons::index(cx), CARD));
    link_line_of(id, [state].into_iter().chain(card), item.text.clone(), cx)
        .aria_label(name)
        .on_click(move |_, _, cx| ask::follow((tab, link.clone()), cx))
}

/// A line and, where clearing something would help, the way to that.
pub fn with_way(id: impl Into<ElementId>, line: impl IntoElement + Styled, item: &Item, stop: bool) -> Div {
    let way = item.wants_space().then(|| {
        action(id, IconName::ArrowRight, "Free up space")
            .flex_shrink_0()
            .tab_stop(stop)
            .on_click(|_, _, cx| {
                let (tab, view, link) = free_space(None);
                navigate(tab, view, link, cx);
            })
    });
    let row = div().flex().flex_row().items_center().max_w_full().gap(rem_px(6.));
    row.child(line.min_w_0()).children(way)
}

/// To the screen that shows it.
pub fn seen(item: &Item) -> (Tab, Link) {
    item.screen()
}

/// To Ask, which looks for the cause; what has none to look for goes to the screen that shows it.
pub fn explained(item: &Item) -> (Tab, Link) {
    item.question().map_or_else(|| item.screen(), ask::way)
}

pub fn lines(id: &'static str, now: &Now, to: fn(&Item) -> (Tab, Link), cx: &App) -> Div {
    let lines = now.items.iter().enumerate();
    div()
        .flex()
        .flex_col()
        .gap(rem_px(2.))
        .mx(rem_px(-6.))
        .children(lines.map(|(i, item)| {
            let line = line((id, i), item, to(item), cx).test_support();
            with_way((id, 1000 + i), line, item, true)
        }))
}

pub fn checks(now: &Now, cx: &App) -> Div {
    let t = theme(cx);
    let unread = now.unread();
    div()
        .flex()
        .flex_col()
        .gap(rem_px(4.))
        .children(now.read().map(|read| footnote_said(read, cx)))
        .when(!unread.is_empty(), |d| {
            d.child(
                footnote_said("Not fully checked:", cx)
                    .text_color(t.text)
                    .font_weight(t.weight_semibold),
            )
        })
        .children(unread.into_iter().map(|line| footnote_said(line, cx)))
}

pub fn reading(cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(8.))
        .child(spinner(cx))
        .child(footnote_said("Reading what needs attention…", cx))
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, TestAppContext, Window, px};

    use super::*;
    use crate::data::insights::Severity;
    use crate::data::now::{Kind, Target};
    use crate::ui::theme::{Appearance, TextSize, install};
    use crate::ui::widgets::{met, nameless};

    struct One(Item);

    impl Render for One {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().child(line("line", &self.0, (Tab::Services, Link::default()), cx).test_support())
        }
    }

    #[gpui::test]
    fn the_card_of_a_service_does_not_take_the_place_of_what_tells_that_it_failed(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install(Appearance::Dark, TextSize::default(), cx);
        });
        let of = |name: &str| {
            One(Item {
                kind: Kind::FailedUnit,
                severity: Severity::Warning,
                text: format!("{name} has failed"),
                target: Target::Unit {
                    name: name.to_owned(),
                    user: false,
                },
                keys: Vec::new(),
                state: None,
            })
        };
        let (view, cx) = cx.add_window_view(|_, _| of("docker.service"));
        cx.run_until_parked();
        let state = cx.debug_bounds("state").expect("the state is told by its icon");
        let card = cx.debug_bounds("app-icon").expect("and the service by its card");
        assert!(state.right() < card.left() && card.size.height == px(16.));
        let all = met(cx);
        assert_eq!(nameless(&all), [] as [String; 0]);
        assert!(
            all.iter()
                .any(|e| e.label() == Some("Warning: docker.service has failed"))
        );

        view.update(cx, |one, cx| {
            *one = of("made-up.service");
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("state").is_some() && cx.debug_bounds("app-icon").is_none());
    }
}
