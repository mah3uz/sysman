mod inspector;
mod list;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::PoisonError;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Global, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use gpui_component::button::Button;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{Disableable, Icon, Selectable, Sizable};
use gpui_kit_assets::IconName;
use schema::startup::Answer;

use self::list::{Col, Counts, Filter, For, KINDS, Show, StartupRows, icon, kinds, rows};
use super::{INSPECTOR, INSPECTOR_KEY, SIDEBAR};
use crate::charts::trend::clock;
use crate::data::prefs::prefs;
use crate::data::startup::{self, Item, Items, Kind, Marks, OWNERSHIP, Set, Unreadable};
use crate::data::units::ActError;
use crate::screens::processes::{InspectorPref, wall_clock};
use crate::ui::places::{self, Keep};
use crate::ui::shell::Tab;
use crate::ui::theme::{rem_px, theme};
use crate::ui::views;
use crate::ui::widgets::hint::helper_hint;
use crate::ui::widgets::rows::{ListKey, list_key, step};
use crate::ui::widgets::sidebar::{self, Side, Sidebar, Toggled};
use crate::ui::widgets::sidebar_list::{group, item, item_count, item_note, sidebar_list};
use crate::ui::widgets::state::{State, banner, reading, state};
use crate::ui::widgets::table::{self, Table};
use crate::ui::widgets::text::caption;
use crate::ui::widgets::toolbar::{inspector_button, search_field, sidebar_button, toolbar};
use crate::ui::widgets::{hairline_bottom, hairline_top, inspector as panel};

/// Beside the details in a small window, whole sentences would take more room than the list.
const NARROW: f32 = 420.;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Kept {
    filter: Filter,
    selected: Option<String>,
}

/// What had been seen when the app was started: leaving the view for a moment must not make what is new old.
#[derive(Default)]
struct Before(Option<Option<Set>>);

impl Global for Before {}

#[cfg(test)]
#[derive(Clone)]
struct Machine {
    items: Vec<Item>,
    unreadable: Vec<Unreadable>,
    others: Result<Answer, String>,
    marks: PathBuf,
}

#[cfg(test)]
thread_local! {
    static MACHINE: std::cell::RefCell<Option<Machine>> = const { std::cell::RefCell::new(None) };
}

fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_default()
}

fn find() -> Items {
    #[cfg(test)]
    return MACHINE.with_borrow(|m| {
        m.as_ref().map_or_else(Items::default, |m| Items {
            items: m.items.clone(),
            unreadable: m.unreadable.clone(),
        })
    });
    #[cfg(not(test))]
    {
        let (root, home) = (Path::new("/"), home());
        #[cfg(debug_assertions)]
        let dev = std::env::var_os("SYSMAN_DEV_STARTUP_ROOT");
        #[cfg(debug_assertions)]
        let root = dev.as_deref().map_or(root, Path::new);
        // SAFETY: getuid has no preconditions.
        let uid = unsafe { libc::getuid() };
        let session = startup::Session::current(&home);
        startup::load(root, &home, uid, &crate::data::systemd::System, &session)
    }
}

fn find_others() -> Result<Answer, String> {
    #[cfg(test)]
    return MACHINE.with_borrow(|m| m.as_ref().map_or_else(|| Err("not asked".into()), |m| m.others.clone()));
    #[cfg(not(test))]
    {
        #[cfg(debug_assertions)]
        if let Some(path) = std::env::var_os("SYSMAN_DEV_STARTUP_OTHERS") {
            let text = std::fs::read(path).map_err(|e| e.to_string())?;
            return serde_json::from_slice(&text).map_err(|e| e.to_string());
        }
        startup::others(&Default::default())
    }
}

fn marks_path() -> PathBuf {
    #[cfg(test)]
    return MACHINE.with_borrow(|m| m.as_ref().map(|m| m.marks.clone()).unwrap_or_default());
    #[cfg(not(test))]
    Marks::path()
}

/// Turning one item off, `still_on` once it was looked at again.
struct Off {
    id: String,
    name: String,
    result: Option<Result<String, ActError>>,
    still_on: Option<bool>,
}

pub struct Startup {
    table: Option<Entity<table::State<StartupRows>>>,
    /// The rows until the first render, which has the window the table and search field need.
    pending: Option<StartupRows>,
    search: Option<Entity<InputState>>,
    left: Entity<Sidebar>,
    right: Entity<Sidebar>,
    folded: InspectorPref,
    keys: FocusHandle,
    found: Option<Items>,
    others: Option<Result<Answer, String>>,
    others_items: Vec<Item>,
    marks: Marks,
    /// Why what was seen is not known or could not be kept.
    marks_error: Option<String>,
    /// Counts the readings, so that an older one cannot replace a newer.
    reading: u64,
    busy: bool,
    read_at: f64,
    inspected: Option<String>,
    off: Option<Off>,
    reveal: bool,
}

impl Keep for Startup {
    type State = Kept;

    fn keep(&self, cx: &App) -> Kept {
        let rows = self.rows(cx);
        Kept {
            filter: Filter {
                query: places::text(&rows.filter.query),
                ..rows.filter.clone()
            },
            selected: rows.selected.clone(),
        }
    }
}

impl Startup {
    pub fn new(kept: Option<Kept>, cx: &mut Context<Self>) -> Self {
        let kept = kept.unwrap_or_default();
        let left = cx.new(|_| Sidebar::new("services.left", Side::Left, SIDEBAR));
        let right = cx.new(|_| Sidebar::on_demand("services.right", Side::Right, INSPECTOR));
        cx.observe(&left, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&right, |this: &mut Self, sidebar, _: &Toggled, cx| {
            let collapsed = sidebar.read(cx).collapsed();
            if collapsed == this.inspector_open() {
                this.fold(collapsed, cx);
            }
        })
        .detach();
        cx.observe(&right, |_, _, cx| cx.notify()).detach();
        let (marks, marks_error) = match Marks::load(&marks_path()) {
            Ok(marks) => (marks, None),
            Err(e) => (Marks::default(), Some(e)),
        };
        let before = cx.default_global::<Before>();
        before.0.get_or_insert_with(|| marks.seen.clone());
        let mut this = Self {
            table: None,
            reveal: kept.selected.is_some(),
            pending: Some(StartupRows::new(kept.filter, kept.selected)),
            search: None,
            left,
            right,
            folded: prefs()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(INSPECTOR_KEY)
                .unwrap_or_default(),
            keys: cx.focus_handle(),
            found: None,
            others: None,
            others_items: Vec::new(),
            marks,
            marks_error,
            reading: 0,
            busy: false,
            read_at: 0.,
            inspected: None,
            off: None,
        };
        this.read(cx);
        this
    }

    fn rows<'a>(&'a self, cx: &'a App) -> &'a StartupRows {
        match &self.table {
            Some(table) => &table.read(cx).delegate().rows,
            None => self
                .pending
                .as_ref()
                .expect("the rows are pending until the table exists"),
        }
    }

    fn with_rows<R>(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut StartupRows) -> R) -> R {
        match &self.table {
            Some(table) => table.update(cx, |state, cx| {
                let r = f(&mut state.delegate_mut().rows);
                cx.notify();
                r
            }),
            None => f(self
                .pending
                .as_mut()
                .expect("the rows are pending until the table exists")),
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        self.reading += 1;
        self.busy = true;
        let reading = self.reading;
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async { find() }).await;
            let show = |this: &mut Self, cx: &mut Context<Self>| {
                let latest = this.reading == reading;
                if latest {
                    this.show(found, cx);
                }
                latest
            };
            if !this.update(cx, show).unwrap_or(false) {
                return;
            }
            let others = cx.background_executor().spawn(async { find_others() }).await;
            this.update(cx, |this, cx| {
                if this.reading == reading {
                    this.show_others(others, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn show(&mut self, found: Items, cx: &mut Context<Self>) {
        self.read_at = wall_clock();
        self.marks.look(&found.items);
        if let Some(off) = self.off.as_mut().filter(|o| matches!(o.result, Some(Ok(_)))) {
            let now = found.items.iter().find(|i| i.id == off.id);
            off.still_on.get_or_insert(now.is_some_and(|i| i.enabled));
        }
        self.found = Some(found);
        self.save_marks();
        self.list(cx);
    }

    fn show_others(&mut self, others: Result<Answer, String>, cx: &mut Context<Self>) {
        self.busy = false;
        self.others_items = others.as_ref().map(startup::items_of).unwrap_or_default();
        if let Ok(answer) = &others {
            let homes = answer.homes_error.is_none();
            self.marks.look_at_others(&self.others_items, homes);
            self.save_marks();
        }
        self.others = Some(others);
        self.list(cx);
    }

    fn save_marks(&mut self) {
        // marks that could not be read are still on disk, and empty ones must not replace them
        if self.marks_error.is_none()
            && let Err(e) = self.marks.save(&marks_path())
        {
            self.marks_error = Some(format!("{}: {e}", marks_path().display()));
        }
    }

    fn list(&mut self, cx: &mut Context<Self>) {
        let Some(found) = &self.found else { return };
        let items: Vec<Item> = found.items.iter().chain(&self.others_items).cloned().collect();
        let mut unreadable: Vec<(Unreadable, bool)> = found.unreadable.iter().map(|u| (u.clone(), false)).collect();
        if let Some(Ok(answer)) = &self.others {
            unreadable.extend(answer.unreadable.iter().map(|u| {
                let (what, why) = (u.what.clone(), u.why.clone());
                (Unreadable { what, why }, true)
            }));
        }
        let before = cx.default_global::<Before>().0.clone().flatten();
        let all = rows(&items, &unreadable, before.as_ref(), &self.marks, &home());
        self.with_rows(cx, |rows| {
            rows.all = all;
            rows.rebuild();
        });
        self.sync_selection(cx);
        cx.notify();
    }

    fn mark_seen(&mut self, cx: &mut Context<Self>) {
        cx.default_global::<Before>().0 = Some(self.marks.seen.clone());
        self.list(cx);
    }

    fn expect(&mut self, item: &Item, expected: bool, cx: &mut Context<Self>) {
        self.marks.expect(item, expected);
        self.save_marks();
        self.list(cx);
    }

    fn turn_off(&mut self, item: Item, name: String, cx: &mut Context<Self>) {
        self.off = Some(Off {
            id: item.id.clone(),
            name,
            result: None,
            still_on: None,
        });
        cx.notify();
        let id = item.id.clone();
        let task = cx.background_executor().spawn(async move {
            let config = startup::Session::config_home(&home());
            startup::disable(&item, Path::new("/"), &config)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Some(off) = this.off.as_mut().filter(|o| o.id == id) {
                    off.result = Some(result);
                }
                this.read(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_filter(&mut self, f: impl FnOnce(&mut Filter), cx: &mut Context<Self>) {
        self.with_rows(cx, |rows| {
            f(&mut rows.filter);
            rows.rebuild();
        });
        cx.notify();
    }

    fn clear_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = self.search.clone() {
            search.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.set_filter(|f| *f = Filter::default(), cx);
    }

    fn select(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        self.reveal = key.is_some();
        self.with_rows(cx, |rows| rows.selected = key);
        self.sync_selection(cx);
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let at = rows.selected.as_ref().and_then(|key| rows.row_of(key));
        let next = step(at, rows.shown.len(), by, |_| true).and_then(|row| rows.row(row).map(|r| r.key()));
        if next.is_some() {
            self.select(next, cx);
        }
    }

    fn sync_selection(&mut self, cx: &mut Context<Self>) {
        let selected = self.rows(cx).selected.clone();
        if selected != self.inspected {
            self.inspected = selected;
            self.sync_inspector(cx);
        }
    }

    fn inspector_open(&self) -> bool {
        self.inspected.is_some() && !self.folded.collapsed
    }

    fn sync_inspector(&mut self, cx: &mut Context<Self>) {
        let open = self.inspector_open();
        self.right.update(cx, |s, cx| s.set_collapsed(!open, cx));
    }

    fn fold(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        self.folded.collapsed = collapsed;
        prefs()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set(INSPECTOR_KEY, &self.folded);
        self.sync_inspector(cx);
        cx.notify();
    }

    fn ensure_widgets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_none() {
            let query = self.rows(cx).filter.query.clone();
            let search = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Search by name, command, file or package")
                    .default_value(query)
            });
            cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = search.read(cx).value().to_string();
                    this.set_filter(|f| f.query = query, cx);
                }
            })
            .detach();
            self.search = Some(search);
        }
        if let Some(rows) = self.pending.take() {
            let table = table::state(Table::new(rows), None, window, cx);
            cx.observe(&table, |this, _, cx| this.sync_selection(cx)).detach();
            self.table = Some(table);
        }
        let rows = self.rows(cx);
        if self.reveal
            && let Some(row) = rows.selected.as_ref().and_then(|key| rows.row_of(key))
            && let Some(table) = &self.table
        {
            table
                .read(cx)
                .vertical_scroll_handle
                .scroll_to_item(row, ScrollStrategy::Nearest);
            self.reveal = false;
        }
    }

    fn typing(&self, window: &Window, cx: &App) -> bool {
        use gpui::Focusable;
        let search = self.search.as_ref();
        search.is_some_and(|s| s.read(cx).focus_handle(cx).contains_focused(window, cx))
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (selected, open) = (self.inspected.is_some(), self.inspector_open());
        let read = match self.found {
            Some(_) => format!("Read again (last read at {})", clock(self.read_at, "%H:%M")),
            None => "Reading…".to_owned(),
        };
        toolbar(cx)
            .children(views::switch(Tab::Services, cx))
            .child(sidebar_button(&self.left, cx))
            .child(search_field(self.search.as_ref(), Vec::new(), None, cx))
            .child(
                Button::new("startup-reload")
                    .small()
                    .ml_auto()
                    .icon(Icon::new(IconName::RefreshCw))
                    .tooltip(read)
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.read(cx);
                        cx.notify();
                    })),
            )
            .child(
                inspector_button(Button::new("services-inspector").small(), "item", selected, open)
                    .selected(open)
                    .on_click(cx.listener(|this, _, _, cx| this.fold(!this.folded.collapsed, cx))),
            )
    }

    fn groups(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows(cx);
        let (filter, counts) = (&rows.filter, &rows.counts);
        let known = self.found.is_some();
        let number = |n: usize| item_count(if known { n.to_string() } else { "…".into() }, cx);
        let noted = |row: gpui::Stateful<gpui::Div>, note: Option<SharedString>| {
            div()
                .flex()
                .flex_col()
                .child(row)
                .children(note.map(|note| item_note(note, cx)))
        };
        let shows = Show::ALL.into_iter().zip(counts.show).map(|(s, n)| {
            let id = format!("startup-show-{}", s.label());
            let row = item(id, s.icon(), s.label(), filter.show == s, cx)
                .child(number(n))
                .on_click(cx.listener(move |this, _, _, cx| this.set_filter(|f| f.show = s, cx)));
            noted(row, s.note().map(Into::into))
        });
        let of_kind = KINDS.into_iter().zip(counts.kind).map(|(k, n)| {
            let id = format!("startup-kind-{}", kinds(k));
            item(id, icon(k), kinds(k), filter.kind == k, cx)
                .child(number(n))
                .on_click(cx.listener(move |this, _, _, cx| this.set_filter(|f| f.kind = k, cx)))
        });
        let users = For::ALL.into_iter().zip(counts.of).map(|(o, n)| {
            let (count, note) = match (o, &self.others) {
                (For::Others, None) => (item_count("…", cx), None),
                (For::Others, Some(Err(_))) => (item_count("–", cx), Some("Not shown".into())),
                _ => (number(n), None),
            };
            let row = item(
                format!("startup-of-{}", o.label()),
                o.icon(),
                o.label(),
                filter.of == o,
                cx,
            )
            .child(count)
            .on_click(cx.listener(move |this, _, _, cx| this.set_filter(|f| f.of = o, cx)));
            noted(row, note)
        });
        sidebar_list("startup-groups", cx)
            .child(group("Show", cx))
            .children(shows)
            .child(group("Kind", cx))
            .children(of_kind)
            .child(group("Run by", cx))
            .children(users)
    }

    fn head(&self, room: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let all = &self.rows(cx).all;
        let count = |show: Show| all.iter().filter(|r| r.is(show)).count();
        let sums = Sums {
            on: all.iter().filter(|r| r.item().is_some_and(|i| i.enabled)).count(),
            new: count(Show::New),
            unpackaged: count(Show::Unpackaged),
            unread: count(Show::Unread),
            first: cx
                .try_global::<Before>()
                .is_none_or(|b| matches!(b.0, None | Some(None))),
        };
        let said = match &self.found {
            None => "Reading what starts by itself…".into(),
            Some(_) => summary(&sums, room < NARROW),
        };
        hairline_bottom(
            div()
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(12.))
                .px(rem_px(14.))
                .min_h(rem_px(38.))
                .py(rem_px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(t.caption)
                        .text_color(t.text_secondary)
                        .font_features(t.numbers.clone())
                        .child(said),
                )
                .children((sums.new > 0).then(|| {
                    Button::new("startup-seen")
                        .xsmall()
                        .label("Mark as seen")
                        .on_click(cx.listener(|this, _, _, cx| this.mark_seen(cx)))
                })),
            t,
        )
    }

    fn banners(&self, cx: &App) -> Vec<AnyElement> {
        let found = self.found.as_ref();
        let whose = found.and_then(|f| f.unreadable.iter().find(|u| u.what == OWNERSHIP));
        let whose = whose.map(|u| {
            format!(
                "Which package put these here is not known, so nothing is called \u{201c}not from a package\u{201d}. {}",
                u.why
            )
        });
        let marks = self.marks_error.as_ref();
        let marks = marks.map(|e| format!("What you have seen and marked as expected could not be kept: {e}"));
        [whose, marks]
            .into_iter()
            .flatten()
            .map(|text| banner(IconName::TriangleAlert, text, cx).into_any_element())
            .collect()
    }

    /// What of the other users is not listed, so that an empty list is not taken for "they start nothing".
    fn foot(&self, cx: &App) -> Option<AnyElement> {
        let bar = || hairline_top(div().flex_shrink_0().px(rem_px(14.)).py(rem_px(5.)), theme(cx));
        let answer = match self.others.as_ref()? {
            Err(why) => {
                let text = format!("Other users' items are not shown. {why}.");
                return Some(bar().child(helper_hint("startup-enable", text, cx)).into_any_element());
            }
            Ok(answer) => answer,
        };
        if let Some(why) = &answer.homes_error {
            let text = format!("Of other users only crontabs are shown. {why}.");
            return Some(bar().child(helper_hint("startup-enable", text, cx)).into_any_element());
        }
        let cut = answer
            .total
            .map(|n| format!("{} of {n} items of other users are shown.", answer.items.len()));
        let more = (answer.more_unreadable > 0).then(|| {
            format!(
                "{} more files of other users could not be read.",
                answer.more_unreadable
            )
        });
        let notes: Vec<String> = [cut, more].into_iter().flatten().collect();
        (!notes.is_empty()).then(|| bar().child(caption(notes.join(" "), cx)).into_any_element())
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.rows(cx);
        if self.found.is_none() {
            return reading("Reading what starts by itself…", cx).into_any_element();
        }
        if rows.shown.is_empty() {
            let missed = rows.all.iter().filter(|r| r.is(Show::Unread)).count();
            let others = self
                .others
                .as_ref()
                .map(|o| o.as_ref().map_err(String::as_str).map(|_| ()));
            let (title, detail) = nothing(&rows.filter, &rows.counts, missed, others);
            return state(State::Nothing, title, detail, cx)
                .when(rows.filter != Filter::default(), |d| {
                    d.child(
                        Button::new("startup-clear")
                            .small()
                            .label("Clear the search and filters")
                            .on_click(cx.listener(|this, _, window, cx| this.clear_filters(window, cx))),
                    )
                })
                .into_any_element();
        }
        let table = self.table.as_ref().expect("built before the body");
        table::table(table, &self.keys, cx).into_any_element()
    }
}

#[derive(Default)]
struct Sums {
    on: usize,
    new: usize,
    unpackaged: usize,
    unread: usize,
    first: bool,
}

fn summary(s: &Sums, short: bool) -> String {
    if short {
        return format!(
            "{} start by themselves, {} new, {} not from a package",
            s.on, s.new, s.unpackaged
        );
    }
    let mut out = vec![match s.on {
        0 => "Nothing was found that starts by itself.".to_owned(),
        1 => "1 thing starts by itself.".to_owned(),
        n => format!("{n} things start by themselves."),
    }];
    match s.new {
        _ if s.first => out.push("This is the first look, so nothing counts as new yet.".into()),
        0 => out.push("Nothing is new since you last looked.".into()),
        1 => out.push("1 is new since you last looked.".into()),
        n => out.push(format!("{n} are new since you last looked.")),
    }
    match s.unpackaged {
        0 => {}
        1 => out.push("1 is not from a package; your own scripts count as that too.".into()),
        n => out.push(format!(
            "{n} are not from a package; your own scripts count as that too."
        )),
    }
    out.extend(unread(s.unread));
    out.join(" ")
}

fn unread(n: usize) -> Option<String> {
    match n {
        0 => None,
        1 => Some("1 place could not be read, so there may be more.".into()),
        n => Some(format!("{n} places could not be read, so there may be more.")),
    }
}

/// What was looked at, so an empty list is not taken for a machine that starts nothing.
fn nothing(
    filter: &Filter,
    counts: &Counts,
    missed: usize,
    others: Option<Result<(), &str>>,
) -> (SharedString, String) {
    const LOOKED: &str = "Looked at the services and timers of the system and your user, crontabs, desktop autostart, \
                          shell start-up files, preloaded libraries, device rules, kernel modules and your SSH keys.";
    if !filter.query.trim().is_empty() {
        let n = counts.show[Show::ALL.iter().position(|s| *s == filter.show).unwrap_or(0)];
        return (
            format!("Nothing matches \u{201c}{}\u{201d}", filter.query.trim()).into(),
            format!("Looked at the name, command, file and package of {n} items."),
        );
    }
    if filter.of == For::Others {
        match others {
            None => return ("Reading what other users start…".into(), String::new()),
            Some(Err(why)) => return ("Other users' items are not shown".into(), format!("{why}.")),
            Some(Ok(())) => {}
        }
    }
    let kind = filter.kind.map(|k| kinds(Some(k)).to_lowercase());
    let kind = kind.unwrap_or_else(|| "items".into());
    let title = match filter.show {
        Show::All => format!("No {kind} found"),
        Show::New => "Nothing new since you last looked".into(),
        Show::Unpackaged => "Nothing that is not from a package".into(),
        Show::Changed => "No packaged file was changed".into(),
        Show::Expected => "Nothing is marked as expected".into(),
        Show::Off => "Nothing is switched off".into(),
        Show::Unread => "Everything could be read".into(),
    };
    let detail = match filter.show {
        Show::Changed => "A file is compared with its package only where the package manager keeps a checksum of it.",
        Show::Expected => "Select an item you know and mark it as expected; it is then no longer pointed out.",
        _ if filter.kind == Some(Kind::Timer) => {
            "Only timers that were switched on are listed here. Those built into the system are under Scheduled."
        }
        _ => LOOKED,
    };
    let detail = [Some(detail.to_owned()), unread(missed)];
    (title.into(), detail.into_iter().flatten().collect::<Vec<_>>().join(" "))
}

impl Render for Startup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_widgets(window, cx);
        let toolbar = self.toolbar(cx).into_any_element();
        let groups = sidebar::showing(&self.left, cx).then(|| self.groups(cx).into_any_element());
        let groups = sidebar::sidebar(&self.left, groups, window, cx);
        let inspector = sidebar::showing(&self.right, cx).then(|| {
            panel::inspector("startup-inspector", cx)
                .child(self.inspector(cx))
                .into_any_element()
        });
        let inspector = sidebar::sidebar(&self.right, inspector, window, cx);
        let room = window.viewport_size().width - self.left.read(cx).width() - self.right.read(cx).width();
        let scale = window.rem_size() / px(16.);
        if let Some(table) = &self.table {
            table::fit(table, Col::fitting(f32::from(room) / scale - 16.), room, window, cx);
        }
        let head = self.head(f32::from(room) / scale, cx).into_any_element();
        let banners = self.banners(cx);
        let body = self.body(cx);
        let foot = self.foot(cx);
        let keys = self.keys.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.keys)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if this.typing(window, cx) {
                    return;
                }
                match list_key(e) {
                    Some(ListKey::Close) if this.inspected.is_some() => this.select(None, cx),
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
                    .child(groups)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| keys.focus(window, cx))
                            .child(head)
                            .child(body)
                            .children(foot),
                    )
                    .child(inspector),
            )
    }
}
