//! What the four views of the tab share: the panes around a table of rows, and the keys of its list.

use std::sync::PoisonError;

use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Pixels, Render, ScrollStrategy, Styled, Window, div,
};
use gpui_component::button::Button;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{Selectable, Sizable};

use crate::data::prefs::prefs;
use crate::screens::processes::InspectorPref;
use crate::ui::shell::Tab;
use crate::ui::views;
use crate::ui::widgets::inspector as panel;
use crate::ui::widgets::rows::{ListKey, list_key, step};
use crate::ui::widgets::sidebar::{self, Side, Sidebar, Toggled, Widths};
use crate::ui::widgets::table::{self, Held, Rows, Table};
use crate::ui::widgets::toolbar::{inspector_button, search_field, sidebar_button, toolbar};

const SIDEBAR: Widths = Widths::new(200., 176., 300.);
const INSPECTOR: Widths = Widths::new(372., 300., 600.);
const INSPECTOR_KEY: &str = "services.inspector";

pub(super) struct Frame<R: Rows> {
    pub held: Held<R>,
    search: Option<Entity<InputState>>,
    left: Entity<Sidebar>,
    right: Entity<Sidebar>,
    folded: InspectorPref,
    pub keys: FocusHandle,
    /// The selection has yet to be scrolled to.
    reveal: bool,
}

impl<R: Rows> Frame<R> {
    pub fn new<V: Framed<Rows = R>>(rows: R, cx: &mut Context<V>) -> Self {
        let left = cx.new(|_| Sidebar::new("services.left", Side::Left, SIDEBAR));
        let right = cx.new(|_| Sidebar::on_demand("services.right", Side::Right, INSPECTOR));
        cx.observe(&left, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&right, |this: &mut V, sidebar, _: &Toggled, cx| {
            let collapsed = sidebar.read(cx).collapsed();
            if collapsed == this.inspector_open(cx) {
                this.fold(collapsed, cx);
            }
        })
        .detach();
        cx.observe(&right, |_, _, cx| cx.notify()).detach();
        Self {
            reveal: rows.selected().is_some(),
            held: Held::new(rows),
            search: None,
            left,
            right,
            folded: prefs()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(INSPECTOR_KEY)
                .unwrap_or_default(),
            keys: cx.focus_handle(),
        }
    }

    pub fn put(&mut self, key: Option<R::Key>, cx: &mut App) {
        self.reveal = key.is_some();
        self.held.with(cx, |rows| rows.select(key));
    }

    pub fn empty_search(&self, window: &mut Window, cx: &mut App) {
        if let Some(search) = &self.search {
            search.update(cx, |s, cx| s.set_value("", window, cx));
        }
    }

    pub fn fit(&self, cols: Vec<R::Col>, room: Pixels, window: &Window, cx: &mut App) {
        if let Some(state) = &self.held.state {
            table::fit(state, cols, room, window, cx);
        }
    }

    pub fn table(&self, cx: &App) -> AnyElement {
        let state = self.held.state.as_ref().expect("built before the body");
        table::table(state, &self.keys, cx).into_any_element()
    }
}

fn selected_row<R: Rows>(rows: &R) -> Option<usize> {
    let key = rows.selected()?;
    (0..rows.count()).find(|&i| rows.key(i).as_ref() == Some(&key))
}

pub(super) struct Panes {
    left: AnyElement,
    right: AnyElement,
    /// The width left for the column between them.
    pub room: Pixels,
}

pub(super) trait Framed: Render + Sized {
    type Rows: Rows;

    fn frame(&self) -> &Frame<Self::Rows>;

    fn frame_mut(&mut self) -> &mut Frame<Self::Rows>;

    /// Whether the inspector has something to show.
    fn inspecting(&self, cx: &App) -> bool;

    fn select(&mut self, key: Option<<Self::Rows as Rows>::Key>, cx: &mut Context<Self>);

    /// The table changed, as by a click on a row.
    fn follow(&mut self, cx: &mut Context<Self>);

    fn set_query(&mut self, query: String, cx: &mut Context<Self>);

    fn unfilter(&mut self, cx: &mut Context<Self>);

    fn inspector_open(&self, cx: &App) -> bool {
        self.inspecting(cx) && !self.frame().folded.collapsed
    }

    fn sync_inspector(&mut self, cx: &mut Context<Self>) {
        let open = self.inspector_open(cx);
        self.frame().right.update(cx, |s, cx| s.set_collapsed(!open, cx));
    }

    fn fold(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        self.frame_mut().folded.collapsed = collapsed;
        prefs()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set(INSPECTOR_KEY, &self.frame().folded);
        self.sync_inspector(cx);
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let rows = self.frame().held.read(cx);
        let next = step(selected_row(rows), rows.count(), by, |_| true).and_then(|row| rows.key(row));
        if next.is_some() {
            self.select(next, cx);
        }
    }

    fn clear_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.frame().empty_search(window, cx);
        self.unfilter(cx);
    }

    fn clear_button(&self, id: &'static str, cx: &mut Context<Self>) -> Button {
        Button::new(id)
            .small()
            .label("Clear the search and filters")
            .on_click(cx.listener(|this, _, window, cx| this.clear_filters(window, cx)))
    }

    /// Makes what needs a window, on the first draw, and scrolls to a selection made elsewhere.
    fn ensure_widgets(
        &mut self,
        placeholder: &'static str,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.frame().search.is_none() {
            let search = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(query)
            });
            cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = search.read(cx).value().to_string();
                    this.set_query(query, cx);
                }
            })
            .detach();
            self.frame_mut().search = Some(search);
        }
        if let Some(rows) = self.frame_mut().held.pending.take() {
            let state = table::state(Table::new(rows), None, window, cx);
            cx.observe(&state, |this, _, cx| this.follow(cx)).detach();
            self.frame_mut().held.state = Some(state);
        }
        let frame = self.frame();
        if frame.reveal
            && let Some(row) = selected_row(frame.held.read(cx))
            && let Some(state) = &frame.held.state
        {
            state
                .read(cx)
                .vertical_scroll_handle
                .scroll_to_item(row, ScrollStrategy::Nearest);
            self.frame_mut().reveal = false;
        }
    }

    /// The view switch, the sidebar's button and the search field.
    fn toolbar_start(&self, cx: &mut Context<Self>) -> Div {
        let frame = self.frame();
        toolbar(cx)
            .children(views::switch(Tab::Services, cx))
            .child(sidebar_button(&frame.left, cx))
            .child(search_field(frame.search.as_ref(), Vec::new(), None, cx))
    }

    fn inspector_toggle(&self, row: &str, cx: &mut Context<Self>) -> Button {
        let (selected, open) = (self.inspecting(cx), self.inspector_open(cx));
        inspector_button(Button::new("services-inspector").small(), row, selected, open)
            .selected(open)
            .on_click(cx.listener(|this, _, _, cx| this.fold(!this.frame().folded.collapsed, cx)))
    }

    fn panes(
        &self,
        id: &'static str,
        groups: impl FnOnce(&Self, &mut Context<Self>) -> AnyElement,
        inspector: impl FnOnce(&Self, &mut Context<Self>) -> AnyElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Panes {
        let (left, right) = (self.frame().left.clone(), self.frame().right.clone());
        let groups = sidebar::showing(&left, cx).then(|| groups(self, cx));
        let groups = sidebar::sidebar(&left, groups, window, cx);
        let inspector = sidebar::showing(&right, cx)
            .then(|| panel::inspector(id, cx).child(inspector(self, cx)).into_any_element());
        let inspector = sidebar::sidebar(&right, inspector, window, cx);
        Panes {
            left: groups,
            right: inspector,
            room: window.viewport_size().width - left.read(cx).width() - right.read(cx).width(),
        }
    }

    /// The toolbar and banners above the panes, with `column` between them.
    fn page(
        &self,
        toolbar: Div,
        banners: Vec<AnyElement>,
        panes: Panes,
        column: impl IntoIterator<Item = AnyElement>,
        cx: &mut Context<Self>,
    ) -> Div {
        let keys = self.frame().keys.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.frame().keys)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let search = this.frame().search.as_ref();
                if search.is_some_and(|s| s.read(cx).focus_handle(cx).contains_focused(window, cx)) {
                    return;
                }
                match list_key(e) {
                    Some(ListKey::Close) if this.inspecting(cx) => this.select(None, cx),
                    Some(ListKey::Open)
                        if this.frame().keys.is_focused(window)
                            && this.inspecting(cx)
                            && this.frame().folded.collapsed =>
                    {
                        this.fold(false, cx)
                    }
                    Some(ListKey::Step(by)) => this.step(by, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(toolbar)
            .children(banners)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(panes.left)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| keys.focus(window, cx))
                            .children(column),
                    )
                    .child(panes.right),
            )
    }
}
