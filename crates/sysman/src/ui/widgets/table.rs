use gpui::{
    AnyElement, App, AppContext, Context, Div, ElementId, Empty, Entity, FocusHandle, Focusable, Hsla,
    InteractiveElement, IntoElement, ParentElement, Pixels, Role, SharedString, Stateful, StatefulInteractiveElement,
    Styled, StyledText, TextLayout, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::menu::PopupMenu;
use gpui_component::table::{Column, DataTable, TableDelegate, TableState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable, Size};
use gpui_kit_assets::IconName;

use crate::ui::theme::sizes::{TABLE, line};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::rows;

pub const SCROLLBAR: f32 = 16.;
const CELL_PAD: f32 = 6.;
const LEAD_PAD: f32 = 12.;
/// Columns are as wide as their words are at this text size, and follow the text from there.
const FITTED_AT: f32 = 14.;
/// A row of a table or of a list that looks like one.
pub const ROW: f32 = line(TABLE) + 12.;
const INDENT: f32 = 14.;
const GONE: f32 = 0.4;

pub trait Col: Copy + PartialEq + 'static {
    fn key(self) -> &'static str;

    fn label(self) -> &'static str;

    fn width(self) -> f32;

    fn share(self) -> f32 {
        0.
    }

    fn least(self) -> f32 {
        self.width() * TABLE / FITTED_AT
    }

    fn numeric(self) -> bool {
        false
    }

    fn leads(self) -> bool {
        false
    }

    /// What the head means, where its word alone does not say.
    fn meaning(self) -> Option<&'static str> {
        None
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Age {
    New,
    #[default]
    Steady,
    Gone,
}

pub trait Rows: Sized + 'static {
    type Col: Col;
    /// Outlives a refresh and a new sort, so the selection stays with its subject and not with a line number.
    type Key: Clone + PartialEq + 'static;

    fn count(&self) -> usize;

    fn key(&self, row: usize) -> Option<Self::Key>;

    fn selected(&self) -> Option<Self::Key>;

    fn select(&mut self, key: Option<Self::Key>);

    fn sort(&self) -> (Self::Col, bool);

    fn set_sort(&mut self, sort: (Self::Col, bool));

    fn cell(&self, row: usize, col: Self::Col, cx: &mut Context<State<Self>>) -> AnyElement;

    /// A new row stands out and one that has ended stays dimmed for as long as the screen says so.
    fn age(&self, _row: usize) -> Age {
        Age::Steady
    }

    fn menu(&self, _row: usize, menu: PopupMenu) -> PopupMenu {
        menu
    }

    fn empty(&self) -> &'static str;

    /// The row in one sentence for a screen reader, which is not told the cells one by one.
    fn name(&self, _row: usize, _cx: &App) -> String {
        String::new()
    }
}

pub type State<R> = TableState<Table<R>>;

pub struct Table<R: Rows> {
    pub rows: R,
    cols: Vec<R::Col>,
    widths: Vec<f32>,
}

impl<R: Rows> Table<R> {
    pub fn new(rows: R) -> Self {
        Self {
            rows,
            cols: Vec::new(),
            widths: Vec::new(),
        }
    }

    pub fn cols(&self) -> &[R::Col] {
        &self.cols
    }
}

/// The rows of a table, which cannot be made before the first render has a window.
pub struct Held<R: Rows> {
    pub state: Option<Entity<State<R>>>,
    pub pending: Option<R>,
}

impl<R: Rows> Held<R> {
    pub fn new(rows: R) -> Self {
        Self {
            state: None,
            pending: Some(rows),
        }
    }

    pub fn read<'a>(&'a self, cx: &'a App) -> &'a R {
        match &self.state {
            Some(state) => &state.read(cx).delegate().rows,
            None => self.pending.as_ref().expect("pending until the table exists"),
        }
    }

    pub fn with<T>(&mut self, cx: &mut App, f: impl FnOnce(&mut R) -> T) -> T {
        match &self.state {
            Some(state) => state.update(cx, |state, cx| {
                cx.notify();
                f(&mut state.delegate_mut().rows)
            }),
            None => f(self.pending.as_mut().expect("pending until the table exists")),
        }
    }

    pub fn step(&mut self, by: isize, cx: &mut App) {
        if let Some(state) = &self.state {
            step(state, by, cx);
        }
    }
}

pub fn state<R: Rows>(table: Table<R>, show: Option<usize>, window: &mut Window, cx: &mut App) -> Entity<State<R>> {
    cx.new(|cx| {
        let mut state = TableState::new(table, window, cx)
            .row_selectable(false)
            .col_selectable(false)
            .col_movable(false);
        if let Some(row) = show {
            state.scroll_to_row(row, cx);
        }
        let handle = state.focus_handle(cx);
        // the component keeps Tab for its columns, and a click must not be passed on as a Tab is
        cx.on_focus(&handle, window, |_, window, cx| {
            match (window.last_input_was_keyboard(), window.modifiers().shift) {
                (true, true) => window.focus_prev(cx),
                (true, false) => window.focus_next(cx),
                (false, _) => {}
            }
        })
        .detach();
        state
    })
}

pub fn selected_row<R: Rows>(rows: &R) -> Option<usize> {
    let key = rows.selected()?;
    (0..rows.count()).find(|&i| rows.key(i).as_ref() == Some(&key))
}

/// Moves the selection as `rows::step` does and keeps it in sight.
pub fn step<R: Rows>(state: &Entity<State<R>>, by: isize, cx: &mut App) {
    state.update(cx, |state, cx| {
        let rows = &mut state.delegate_mut().rows;
        let count = rows.count();
        let from = rows.selected();
        let from = from.and_then(|key| (0..count).find(|&i| rows.key(i).as_ref() == Some(&key)));
        if let Some(to) = rows::step(from, count, by, |_| true) {
            rows.select(rows.key(to));
            state.scroll_to_row(to, cx);
            cx.notify();
        }
    });
}

pub fn fit<R: Rows>(state: &Entity<State<R>>, cols: Vec<R::Col>, room: Pixels, window: &Window, cx: &mut App) {
    let widths = widths(&cols, f32::from(room) - SCROLLBAR, window.rem_size() / px(16.));
    let table = state.read(cx).delegate();
    if table.widths != widths || table.cols != cols {
        state.update(cx, |state, cx| {
            let table = state.delegate_mut();
            (table.cols, table.widths) = (cols, widths);
            state.refresh(cx);
        });
    }
}

pub fn table<R: Rows>(state: &Entity<State<R>>, keys: &FocusHandle, cx: &App) -> Div {
    let keys = keys.clone();
    div()
        .flex_1()
        .min_h_0()
        .text_size(theme(cx).table)
        .font_features(theme(cx).numbers.clone())
        // so the list's keys reach the screen after a row is clicked
        .on_any_mouse_down(move |_, window, cx| keys.focus(window, cx))
        .child(
            DataTable::new(state)
                .stripe(true)
                .bordered(false)
                // its named sizes bring their own text size
                .with_size(Size::Size(theme(cx).scaled(ROW))),
        )
}

/// The columns of `all` that have room, given up from the end of `needed`, of which the first `least` always stay.
pub fn fitting<C: Col>(all: &[C], needed: &[C], least: usize, room: f32) -> Vec<C> {
    let mut left = room;
    let kept: Vec<C> = needed
        .iter()
        .enumerate()
        .take_while(|(i, c)| {
            left -= c.least();
            *i < least || left >= 0.
        })
        .map(|(_, c)| *c)
        .collect();
    all.iter().copied().filter(|c| kept.contains(c)).collect()
}

pub fn widths<C: Col>(cols: &[C], total: f32, scale: f32) -> Vec<f32> {
    let mut held: Vec<bool> = cols.iter().map(|c| c.share() == 0.).collect();
    loop {
        let (kept, free): (Vec<_>, Vec<_>) = cols.iter().zip(&held).partition(|(_, held)| **held);
        let spare = (total - kept.iter().map(|(c, _)| c.least() * scale).sum::<f32>()).max(0.);
        let shares: f32 = free.iter().map(|(c, _)| c.share()).sum();
        let width = |c: &C| spare * (c.share() / shares);
        // a column held at its least leaves less for the others
        match (0..cols.len()).find(|&i| !held[i] && width(&cols[i]) < cols[i].least() * scale) {
            Some(i) => held[i] = true,
            None => {
                return cols
                    .iter()
                    .zip(&held)
                    .map(|(c, held)| if *held { c.least() * scale } else { width(c).floor() })
                    .collect();
            }
        }
    }
}

pub fn place<C: Col>(cols: &[C], of: C, room: f32, scale: f32) -> (f32, f32) {
    let widths = widths(cols, room - SCROLLBAR, scale);
    let at = cols.iter().position(|c| *c == of).unwrap_or(0);
    let before: f32 = widths[..at].iter().sum();
    let pad = CELL_PAD * scale;
    (before + pad, room - before - widths[at] + pad)
}

pub fn toggle_sort<C: Col>((sort, descending): (C, bool), clicked: C) -> (C, bool) {
    if clicked == sort {
        (sort, !descending)
    } else {
        (clicked, clicked.numeric())
    }
}

pub fn number(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .w_full()
        .flex()
        .justify_end()
        .font_features(theme(cx).numbers.clone())
        .child(text.into())
        .into_any_element()
}

pub fn text(text: impl Into<SharedString>, colour: Hsla) -> AnyElement {
    cut(div().w_full().text_color(colour), text).into_any_element()
}

/// One line of `full` in `d`, which says it whole when pointed at only where it was cut.
pub fn cut(d: Div, full: impl Into<SharedString>) -> Stateful<Div> {
    let full = full.into();
    let drawn = StyledText::new(full.clone());
    let lost = lost(drawn.layout().clone(), full.clone());
    d.min_w_0()
        .truncate()
        .id(ElementId::Name(full))
        .child(drawn)
        .tooltip(move |window, cx| match lost() {
            Some(full) => Tooltip::new(full).build(window, cx),
            None => cx.new(|_| Empty).into(),
        })
}

/// `full`, if `layout` as last drawn does not show all of it.
fn lost(layout: TextLayout, full: SharedString) -> impl Fn() -> Option<SharedString> {
    move || (layout.text() != full.as_ref()).then(|| full.clone())
}

fn described(col: impl Col, sorted: Option<bool>) -> Option<SharedString> {
    let sorted = sorted.map(|descending| {
        if descending {
            "Sorted, largest first"
        } else {
            "Sorted, smallest first"
        }
    });
    match (sorted, col.meaning()) {
        (Some(sorted), Some(meaning)) => Some(format!("{sorted}. {meaning}").into()),
        (sorted, meaning) => sorted.or(meaning).map(Into::into),
    }
}

pub fn absent(col: impl Col, cx: &App) -> Div {
    div()
        .w_full()
        .flex()
        .when(col.numeric(), |d| d.justify_end())
        .text_color(theme(cx).text_tertiary)
        .child("–")
}

pub fn not_permitted(row: usize, col: impl Col, cx: &App) -> AnyElement {
    absent_because(row, col, "not permitted", cx)
}

/// A dash with its reason, since a value that was not read is not a zero.
pub fn absent_because(row: usize, col: impl Col, why: &'static str, cx: &App) -> AnyElement {
    absent(col, cx)
        .id((col.key(), row))
        .tooltip(move |window, cx| Tooltip::new(why).build(window, cx))
        .into_any_element()
}

/// The room a tree's first cell starts with: its depth, then the arrow of a row that opens.
pub fn disclosure<R: Rows>(
    row: usize,
    depth: u16,
    open: Option<bool>,
    toggle: impl Fn(&mut R) + 'static,
    cx: &mut Context<State<R>>,
) -> Div {
    let t = theme(cx);
    let arrow = div().w(rem_px(12.)).flex_shrink_0();
    let arrow = match open {
        None => arrow.into_any_element(),
        Some(open) => arrow
            .id(("disclose", row))
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(rem_px(12.))
                .text_color(t.text_secondary),
            )
            .role(Role::Button)
            .aria_label(if open { "Close the branch" } else { "Open the branch" })
            .aria_expanded(open)
            .on_click(cx.listener(move |state, _, _, cx| {
                cx.stop_propagation();
                toggle(&mut state.delegate_mut().rows);
                cx.notify();
            }))
            .into_any_element(),
    };
    div().flex_shrink_0().pl(rem_px(f32::from(depth) * INDENT)).child(arrow)
}

impl<R: Rows> TableDelegate for Table<R> {
    fn columns_count(&self, _: &App) -> usize {
        self.cols.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.count()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let col = self.cols[col_ix];
        let width = self.widths.get(col_ix).copied().unwrap_or_else(|| col.least());
        // cells pad themselves, so the whole header cell takes the click
        Column::new(col.key(), col.label()).width(px(width)).p_0()
    }

    fn render_th(&mut self, col_ix: usize, _: &mut Window, cx: &mut Context<State<R>>) -> impl IntoElement {
        let col = self.cols[col_ix];
        let t = theme(cx);
        let (sort, descending) = self.rows.sort();
        div()
            .id(("th", col_ix))
            .role(Role::ColumnHeader)
            .aria_label(col.label())
            .when_some(described(col, (col == sort).then_some(descending)), |d, said| {
                d.aria_description(said)
            })
            .size_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(3.))
            .px(rem_px(CELL_PAD))
            .when(col.leads(), |d| d.pl(rem_px(LEAD_PAD)))
            .when(col.numeric(), |d| d.justify_end())
            .cursor_pointer()
            .text_size(t.body)
            .font_weight(t.weight_semibold)
            .text_color(t.text)
            .child(
                div()
                    .id("label")
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(col.label())
                    .when_some(col.meaning(), |d, meaning| {
                        d.tooltip(move |window, cx| Tooltip::new(meaning).build(window, cx))
                    }),
            )
            .when(col == sort, |d| {
                d.child(
                    Icon::new(if descending {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronUp
                    })
                    .size(rem_px(12.))
                    .flex_shrink_0()
                    .text_color(t.text_secondary),
                )
            })
            .on_click(cx.listener(move |state, _, _, cx| {
                let rows = &mut state.delegate_mut().rows;
                rows.set_sort(toggle_sort(rows.sort(), col));
                cx.notify();
            }))
    }

    fn render_tr(&mut self, row: usize, _: &mut Window, cx: &mut Context<State<R>>) -> Stateful<Div> {
        let t = theme(cx);
        let (tint, new) = (t.row_selected, t.green.opacity(0.14));
        let age = self.rows.age(row);
        let key = self.rows.key(row);
        let selected = key.is_some() && key == self.rows.selected();
        let mut name = self.rows.name(row, cx);
        match age {
            Age::New => name.push_str(", just opened"),
            Age::Gone => name.push_str(", just closed"),
            Age::Steady => {}
        }
        let name = SharedString::from(name);
        div()
            .id(("row", row))
            .role(Role::Row)
            .aria_label(name)
            .when(selected, |d| d.child(rows::menu_anchor()))
            .aria_selected(selected)
            .aria_row_index(row + 1)
            .when(age == Age::New, |d| d.bg(new))
            .when(age == Age::Gone, |d| d.opacity(GONE))
            .when(selected, |d| d.bg(tint))
            .on_click(cx.listener(move |state, _, _, cx| {
                state.delegate_mut().rows.select(key.clone().filter(|_| !selected));
                cx.notify();
            }))
    }

    fn render_td(&mut self, row: usize, col_ix: usize, _: &mut Window, cx: &mut Context<State<R>>) -> impl IntoElement {
        let col = self.cols[col_ix];
        div()
            .id(("td", col_ix))
            .size_full()
            .min_w_0()
            .flex()
            .items_center()
            .px(rem_px(CELL_PAD))
            .when(col.leads(), |d| d.pl(rem_px(LEAD_PAD)))
            .overflow_hidden()
            .child(self.rows.cell(row, col, cx))
    }

    fn context_menu(&mut self, row: usize, menu: PopupMenu, _: &mut Window, _: &mut Context<State<R>>) -> PopupMenu {
        self.rows.menu(row, menu)
    }

    fn render_empty(&mut self, _: &mut Window, cx: &mut Context<State<R>>) -> impl IntoElement {
        let t = theme(cx);
        div()
            .size_full()
            .flex()
            .justify_center()
            .pt(rem_px(40.))
            .text_size(t.caption)
            .text_color(t.text_secondary)
            .child(self.rows.empty())
    }
}

/// Takes a list by mouse and then by keys, after every way the mouse or a dialog hands the focus about.
#[cfg(test)]
pub(crate) fn worked_by_mouse<K: PartialEq + std::fmt::Debug>(
    keys: FocusHandle,
    has_menu: bool,
    selected: impl Fn(&mut gpui::VisualTestContext) -> Option<K>,
    cx: &mut gpui::VisualTestContext,
) {
    use gpui::{Modifiers, MouseButton, VisualTestContext, point};

    use gpui_base::test_support::ElementSnapshot;

    use crate::ui::shell::settle;

    let press = |at, button, modifiers, cx: &mut VisualTestContext| {
        cx.simulate_mouse_down(at, button, modifiers);
        cx.simulate_mouse_up(at, button, modifiers);
        settle(cx);
    };
    cx.update(|window, _| window.activate_window());
    settle(cx);
    let row = |e: &ElementSnapshot| e.path().last().is_some_and(|last| last.to_string() == "row-0");
    let first = super::met(cx).into_iter().find(row).expect("a row").bounds();
    let first = point(px(420.), first.center().y);
    press(first, MouseButton::Left, Modifiers::default(), cx);
    assert!(selected(cx).is_some(), "a row was clicked");
    let walks = |after: &str, cx: &mut VisualTestContext| {
        let focused = cx.update(|window, cx| window.focused(cx));
        assert!(focused.as_ref() == Some(&keys), "after {after} the list has the keys");
        cx.simulate_keystrokes("home");
        settle(cx);
        let top = selected(cx);
        cx.simulate_keystrokes("down");
        settle(cx);
        assert!(selected(cx) != top, "after {after} Down moves the selection");
    };
    walks("a click", cx);
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    cx.simulate_modifiers_change(shift);
    press(first, MouseButton::Left, shift, cx);
    cx.simulate_modifiers_change(Modifiers::default());
    walks("a click with Shift held", cx);
    press(first, MouseButton::Right, Modifiers::default(), cx);
    if has_menu {
        let focused = cx.update(|window, cx| window.focused(cx));
        assert!(
            focused.is_some() && focused.as_ref() != Some(&keys),
            "the menu has the keys"
        );
    }
    cx.simulate_keystrokes("escape");
    settle(cx);
    walks("a menu", cx);
    press(first, MouseButton::Middle, Modifiers::default(), cx);
    walks("a middle click", cx);
    cx.simulate_keystrokes("?");
    settle(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    walks("a dialog", cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Of {
        Name,
        Bar,
        Took,
    }

    impl Col for Of {
        fn key(self) -> &'static str {
            ""
        }

        fn label(self) -> &'static str {
            ""
        }

        fn width(self) -> f32 {
            [200., 100., 80.][self as usize]
        }

        fn share(self) -> f32 {
            [0.4, 1., 0.][self as usize]
        }
    }

    const COLS: [Of; 3] = [Of::Name, Of::Bar, Of::Took];

    #[test]
    fn a_column_at_its_least_does_not_push_the_last_one_out_of_sight() {
        assert_eq!(widths(&COLS, 480., 1.), [200., 200., 80.]);
        assert_eq!(widths(&COLS, 1480., 1.), [400., 1000., 80.]);
    }

    #[derive(Clone, Copy, PartialEq)]
    struct Said;

    impl Col for Said {
        fn key(self) -> &'static str {
            ""
        }

        fn label(self) -> &'static str {
            "FDs"
        }

        fn width(self) -> f32 {
            80.
        }

        fn meaning(self) -> Option<&'static str> {
            Some("Open files and connections")
        }
    }

    #[test]
    fn a_head_says_what_it_means_beside_how_it_is_sorted() {
        assert_eq!(described(Said, None).as_deref(), Some("Open files and connections"));
        assert_eq!(
            described(Said, Some(true)).as_deref(),
            Some("Sorted, largest first. Open files and connections")
        );
        assert_eq!(described(Of::Name, None), None);
    }

    type Lost = Box<dyn Fn() -> Option<SharedString>>;

    struct Two(std::rc::Rc<std::cell::RefCell<Vec<Lost>>>);

    impl gpui::Render for Two {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let full = SharedString::from("a command line that goes on and on and on");
            self.0.borrow_mut().clear();
            let cells = [40., 2000.].map(|width| {
                let drawn = StyledText::new(full.clone());
                self.0
                    .borrow_mut()
                    .push(Box::new(lost(drawn.layout().clone(), full.clone())));
                div().w(px(width)).truncate().child(drawn)
            });
            div().children(cells)
        }
    }

    #[gpui::test]
    fn only_a_text_that_is_cut_is_said_whole(cx: &mut gpui::TestAppContext) {
        let held = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view(|_, _| Two(held.clone()));
        cx.run_until_parked();
        let said: Vec<bool> = held.borrow().iter().map(|lost| lost().is_some()).collect();
        assert_eq!(said, [true, false]);
    }

    #[test]
    fn what_stands_above_a_column_lines_up_with_its_text() {
        let (before, after) = place(&COLS, Of::Bar, 480. + SCROLLBAR, 1.);
        assert_eq!((before, after), (206., 80. + SCROLLBAR + 6.));
    }
}
