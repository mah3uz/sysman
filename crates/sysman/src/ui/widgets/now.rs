use gpui::{
    App, Div, ElementId, Entity, InteractiveElement, IntoElement, ParentElement, Stateful, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder,
};
use gpui_base::{ObservedElement, TestSupportExt as _};
use gpui_component::menu::{ContextMenu, ContextMenuExt, PopupMenu};
use gpui_kit_assets::IconName;

use crate::data::now::{Item, Now, Verdict};
use crate::screens::processes::Icons;
use crate::ui::ask;
use crate::ui::context::{Link, free_space};
use crate::ui::now::ItemLook as _;
use crate::ui::now::{self, ItemPlace as _};
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::app_icon::known_icon;
use crate::ui::widgets::dismiss::{self, Dismiss};
use crate::ui::widgets::fold::fold;
use crate::ui::widgets::inspector::action;
use crate::ui::widgets::link_line::{glyph, link_line_of};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::popover::InnerMenu;
use crate::ui::widgets::rows::menu_by_key;
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::text::footnote_said;

const CARD: f32 = 16.;
const GROUP: &str = "now-item";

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
    line_in(tone, id, item, (tab, link), cx).aria_label(name)
}

fn line_in(tone: Tone, id: impl Into<ElementId>, item: &Item, (tab, link): (Tab, Link), cx: &App) -> Stateful<Div> {
    let state = glyph(item.kind.icon(), tone.colour(theme(cx)), cx);
    let card = item.who().and_then(|who| known_icon(who, &Icons::index(cx), CARD));
    link_line_of(id, [state].into_iter().chain(card), item.text.clone(), cx)
        .on_click(move |_, _, cx| ask::follow((tab, link.clone()), cx))
}

#[derive(Clone, Copy)]
pub struct Place {
    /// Among what was dismissed.
    pub aside: bool,
    /// Whether Tab stops here.
    pub stop: bool,
    /// The keys of the next one come to stand where these were, and after the last one there is none.
    pub last: bool,
}

fn offered(item: &Item, aside: bool) -> &'static [Dismiss] {
    match item.state {
        _ if aside => &[Dismiss::TakeBack],
        Some(_) => &[Dismiss::UntilChanged, Dismiss::Never],
        None => &[Dismiss::UntilNext, Dismiss::Never],
    }
}

/// For a block of the group `group` that shows `item`.
pub fn dismiss_button(item: &Item, place: Place, group: &'static str, cx: &App) -> ObservedElement<Stateful<Div>> {
    let how = offered(item, place.aside)[0];
    let item = item.clone();
    dismiss::button("dismiss", how, group, cx)
        .tab_stop(place.stop)
        .on_click(move |e, window, cx| {
            cx.stop_propagation();
            if e.is_keyboard() && place.last {
                window.focus_next(cx);
            }
            now::dismiss(&item, how, cx);
        })
        .test_support()
}

pub fn dismiss_menu(menu: PopupMenu, item: &Item, aside: bool) -> PopupMenu {
    let of = item.clone();
    dismiss::choices(menu, offered(item, aside), move |how, cx| now::dismiss(&of, how, cx))
}

/// A line and what can be done about its item: the way to clear something where that would help, and to dismiss it.
pub fn row(
    id: impl Into<ElementId>,
    line: impl IntoElement + Styled,
    item: &Item,
    place: Place,
    inner: Option<Entity<InnerMenu>>,
    cx: &App,
) -> ContextMenu<Stateful<Div>> {
    let way = (item.wants_space() && !place.aside).then(|| {
        action("way", IconName::ArrowRight, "Free up space")
            .flex_shrink_0()
            .tab_stop(place.stop)
            .on_click(|_, _, cx| {
                let (tab, view, link) = free_space(None);
                navigate(tab, view, link, cx);
            })
    });
    let of = item.clone();
    menu_by_key(div().id(id))
        .group(GROUP)
        .flex()
        .flex_row()
        .items_center()
        .max_w_full()
        .gap(rem_px(2.))
        .child(line.min_w_0())
        .children(way)
        .child(dismiss_button(item, place, GROUP, cx))
        .context_menu(move |menu, _, cx| {
            if let Some(inner) = &inner {
                let menu = cx.entity();
                inner.update(cx, |inner, cx| inner.opened(&menu, cx));
            }
            dismiss_menu(menu, &of, place.aside)
        })
}

/// To the screen that shows it.
pub fn seen(item: &Item) -> (Tab, Link) {
    item.screen()
}

/// To Ask, which looks for the cause; what has none to look for goes to the screen that shows it.
pub fn explained(item: &Item) -> (Tab, Link) {
    item.question().map_or_else(|| item.screen(), ask::way)
}

pub struct Lines {
    pub to: fn(&Item) -> (Tab, Link),
    /// Whether the buttons stand below each other at the end.
    pub filled: bool,
    pub inner: Option<Entity<InnerMenu>>,
}

impl Lines {
    pub fn of(&self, now: &Now, cx: &App) -> Div {
        self.list(&now.items, false, cx)
    }

    /// What was dismissed, behind a line that opens it.
    pub fn dismissed(
        &self,
        id: &'static str,
        now: &Now,
        open: bool,
        on_toggle: impl Fn(&mut Window, &mut App) + 'static,
        cx: &App,
    ) -> Option<Div> {
        let count = now.dismissed.len();
        (count > 0).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(rem_px(4.))
                .child(fold(id, dismissed_words(count), open, on_toggle))
                .when(open, |d| d.child(self.list(&now.dismissed, true, cx)))
        })
    }

    fn list(&self, items: &[Item], aside: bool, cx: &App) -> Div {
        let id = if aside { "now-dismissed" } else { "now-line" };
        let rows = items.iter().enumerate().map(|(i, item)| {
            let to = (self.to)(item);
            let line = match aside {
                true => line_in(Tone::Quiet, "line", item, to, cx).text_color(theme(cx).text_secondary),
                false => line("line", item, to, cx),
            };
            let line = line.when(self.filled, |d| d.flex_1()).test_support();
            let place = Place {
                aside,
                stop: true,
                last: i + 1 == items.len(),
            };
            row((id, i), line, item, place, self.inner.clone(), cx)
        });
        div().flex().flex_col().gap(rem_px(2.)).mx(rem_px(-6.)).children(rows)
    }
}

pub fn dismissed_words(count: usize) -> String {
    format!("{count} dismissed")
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
