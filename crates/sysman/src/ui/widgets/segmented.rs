use std::rc::Rc;

use gpui::{
    App, Div, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, accesskit::Toggled, div, prelude::FluentBuilder, px,
};
use gpui_base::TestSupportExt as _;
use gpui_component::Selectable;

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::ring::ring;

/// A segmented switch in the range picker's style, the selected segment filled in the accent colour.
pub fn segmented<T: Clone + PartialEq + 'static>(
    id: impl Into<ElementId>,
    options: impl IntoIterator<Item = (T, impl Into<SharedString>)>,
    current: &T,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    build(id.into(), options, current, Rc::new(on_select), false, true, cx)
}

/// [`segmented`] stretched to its container's width, the segments sharing it equally.
pub fn segmented_full<T: Clone + PartialEq + 'static>(
    id: impl Into<ElementId>,
    options: impl IntoIterator<Item = (T, impl Into<SharedString>)>,
    current: &T,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    build(id.into(), options, current, Rc::new(on_select), true, true, cx)
}

/// A lone segment that a popover opens from, filled while its choice is the one in force.
#[derive(IntoElement)]
pub struct Segment {
    id: &'static str,
    label: &'static str,
    active: bool,
}

pub fn segment(id: &'static str, label: &'static str, active: bool) -> Segment {
    Segment { id, label, active }
}

impl Selectable for Segment {
    fn selected(mut self, selected: bool) -> Self {
        self.active = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.active
    }

    // an open popover is not a chosen range
    fn open(self, _: bool) -> Self {
        self
    }
}

impl RenderOnce for Segment {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let options = [(true, self.label)];
        build(
            self.id.into(),
            options,
            &self.active,
            Rc::new(|_, _, _| {}),
            false,
            false,
            cx,
        )
    }
}

type OnSelect<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;

fn build<T: Clone + PartialEq + 'static>(
    id: ElementId,
    options: impl IntoIterator<Item = (T, impl Into<SharedString>)>,
    current: &T,
    on_select: OnSelect<T>,
    full_width: bool,
    group: bool,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    div()
        .id(id.clone())
        .when(group, |d| d.role(Role::RadioGroup))
        .flex()
        .flex_row()
        .p(px(2.))
        .rounded(rem_px(6.))
        .bg(t.card)
        .text_size(t.caption)
        .when(full_width, |d| d.w_full())
        .children(options.into_iter().enumerate().map(|(i, (value, label))| {
            let on_select = on_select.clone();
            let selected = value == *current;
            let label: SharedString = label.into();
            // a lone segment only opens a popover, so it is a button and no choice among others
            let role = if group { Role::RadioButton } else { Role::Button };
            div()
                .id(ElementId::NamedInteger(format!("{id}").into(), i as u64))
                .role(role)
                .aria_label(label.clone())
                .aria_toggled(if selected { Toggled::True } else { Toggled::False })
                .h(rem_px(20.))
                .px(rem_px(8.))
                .flex()
                .items_center()
                // a zero basis makes every segment the same width whatever its label
                .when(full_width, |d| d.flex_1().flex_basis(px(0.)).min_w_0().justify_center())
                .rounded(rem_px(4.))
                .when(selected, |d| d.bg(t.blue).text_color(gpui::white()))
                .when(!selected, |d| {
                    d.text_color(t.text_secondary).hover(|d| d.text_color(t.text))
                })
                .map(|d| ring(d, if selected { t.text } else { t.blue }))
                .child(label)
                .on_click(move |_, window, cx| on_select(value.clone(), window, cx))
                .test_support()
        }))
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext, Context, TestAppContext};

    use super::*;
    use crate::ui::theme::{Appearance, TextSize, install};
    use crate::ui::widgets::met;

    struct Switch;

    impl gpui::Render for Switch {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            segmented("side", [(false, "Above"), (true, "Below")], &true, |_, _, _| {}, cx)
        }
    }

    #[gpui::test]
    fn the_chosen_segment_says_so_and_not_only_by_its_fill(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install(Appearance::Dark, TextSize::default(), cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| Switch);
        let mut told: Vec<(String, Option<Role>, Option<bool>)> = met(cx)
            .iter()
            .map(|e| (e.label().unwrap_or_default().to_owned(), e.role(), e.checked()))
            .collect();
        told.sort_by(|a, b| a.0.cmp(&b.0));
        let radio = Some(Role::RadioButton);
        assert_eq!(
            told,
            [
                ("Above".to_owned(), radio, Some(false)),
                ("Below".to_owned(), radio, Some(true)),
            ]
        );
    }

    struct Picker(Rc<std::cell::Cell<bool>>);

    impl gpui::Render for Picker {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let open = self.0.clone();
            gpui_component::popover::Popover::new("picker")
                .on_open_change(move |is, _, _| open.set(*is))
                .trigger(segment("custom", "Custom…", false))
                .content(|_, _, _| div())
        }
    }

    #[gpui::test]
    fn a_lone_segment_is_reached_by_tab_and_opens_by_enter(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install(Appearance::Dark, TextSize::default(), cx);
        });
        let open = Rc::new(std::cell::Cell::new(false));
        let seen = open.clone();
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| Picker(seen));
            gpui_component::Root::new(view, window, cx)
        });
        cx.run_until_parked();
        // Tab only moves from something that has the keys
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        assert!(open.get());
    }
}
