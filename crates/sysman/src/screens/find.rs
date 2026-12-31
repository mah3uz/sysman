#[cfg(debug_assertions)]
mod dev;
mod model;
mod page;
mod table;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AppContext, ClipboardItem, Context, Entity, FocusHandle, Focusable, KeyDownEvent, ScrollStrategy, SharedString,
    Task, UniformListScrollHandle, Window,
};
use gpui_component::WindowExt;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::notification::Notification;
use jiff::Zoned;

use self::model::{Answer, Asked, Form, Group, Results, Row, Run, Stage, Start, What, asks_again, rows};
use self::table::{Col, Files, order_of};
use crate::charts::format::bytes;
use crate::data::diskmap;
use crate::data::find_files::{EntryKind, Hit, Order, shown};
use crate::data::logs::People;
use crate::data::process::ProcessFeed;
use crate::screens::disk::{Question, WhoUses, item, pick};
use crate::screens::disk_map::{holding, now_s};
use crate::ui::widgets::rows::{self as list, ListKey};
use crate::ui::widgets::table::{self as grid, Held, Table};

const TICK: Duration = Duration::from_millis(50);
/// Long enough that a word is typed before the folders are walked for it.
const PAUSE: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq)]
struct Found {
    answer: Answer,
    results: Results,
    /// Moved to the Trash since, which the results still name.
    gone: Vec<PathBuf>,
    /// Finds and files that `gone` took out of the list.
    removed: (u64, u64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    form: Form,
    sort: (Col, bool),
    shown: Option<Found>,
    aside: Option<Found>,
}

struct Inputs {
    name: Entity<InputState>,
    text: Entity<InputState>,
    folder: Entity<InputState>,
    inside: Entity<InputState>,
}

/// What is selected, with what it takes to say what can be done with it.
struct Chosen {
    path: PathBuf,
    hit: Option<Arc<Hit>>,
    /// The line of the file, and its text as it is shown.
    line: Option<(u64, String)>,
    refusal: Option<&'static str>,
    mapped: bool,
}

pub struct Find {
    feed: Entity<ProcessFeed>,
    form: Form,
    inputs: Option<Inputs>,
    problem: Option<SharedString>,
    run: Option<Run>,
    watching: Option<Task<()>>,
    soon: Option<Task<()>>,
    shown: Option<Found>,
    /// What the other of the two searches found.
    aside: Option<Found>,
    /// Came while the pointer was in the list, which stays as it is until then.
    later: Option<Results>,
    pointing: bool,
    files: Held<Files>,
    groups: Rc<Vec<Rc<Group>>>,
    rows: Rc<Vec<Row>>,
    row: Option<usize>,
    list: UniformListScrollHandle,
    chosen: Option<Chosen>,
    who: Option<Entity<WhoUses>>,
    people: Arc<People>,
    asked_for: HashSet<u32>,
    keys: FocusHandle,
    unfocused: bool,
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| "/".into(), PathBuf::from)
}

fn me() -> u32 {
    // SAFETY: getuid has no preconditions.
    unsafe { libc::getuid() }
}

impl Find {
    pub fn new(feed: Entity<ProcessFeed>, kept: Option<Kept>, cx: &mut Context<Self>) -> Self {
        let fresh = || Kept {
            form: Form::of(home()),
            sort: (Col::Changed, true),
            shown: None,
            aside: None,
        };
        let kept = kept.unwrap_or_else(fresh);
        let mut this = Self {
            feed,
            form: kept.form,
            inputs: None,
            problem: None,
            run: None,
            watching: None,
            soon: None,
            shown: kept.shown,
            aside: kept.aside,
            later: None,
            pointing: false,
            files: Held::new(Files::new(kept.sort)),
            groups: Rc::default(),
            rows: Rc::default(),
            row: None,
            list: UniformListScrollHandle::new(),
            chosen: None,
            who: None,
            people: Arc::default(),
            asked_for: HashSet::new(),
            keys: cx.focus_handle(),
            unfocused: true,
        };
        this.name_people([me(), 0], cx);
        this.list_again(cx);
        #[cfg(debug_assertions)]
        dev::begin(&mut this, cx);
        this
    }

    /// A search that is still running ends with this screen, so what is kept says that it was stopped.
    pub fn keep(&self, cx: &gpui::App) -> Kept {
        let mut shown = self.shown.clone();
        if let Some(found) = &mut shown {
            if let Some(later) = &self.later {
                found.results = later.clone();
            }
            if found.answer.stage == Stage::Looking {
                found.answer.stage = Stage::Stopped;
                found.answer.at = now_s();
            }
        }
        Kept {
            form: self.form.clone(),
            sort: self.files.read(cx).sort,
            shown,
            aside: self.aside.clone(),
        }
    }

    /// Starts afresh in `folder`, as old filters could hide what is looked for there.
    pub fn look_in(&mut self, folder: &Path, cx: &mut Context<Self>) {
        self.form = Form::of(folder.to_path_buf());
        self.inputs = None;
        self.aside = None;
        self.unfocused = true;
        self.start(cx);
    }

    fn sort(&self, cx: &gpui::App) -> (Col, bool) {
        self.files.read(cx).sort
    }

    fn asked(&self, cx: &gpui::App) -> Result<Option<Asked>, &'static str> {
        let order = order_of(self.sort(cx).0).unwrap_or(Order::Newest);
        self.form.asked(order, &Zoned::now())
    }

    /// Nothing of the search before is left once this returns.
    fn start(&mut self, cx: &mut Context<Self>) {
        (self.run, self.soon, self.watching, self.later) = (None, None, None, None);
        (self.shown, self.problem, self.pointing) = (None, None, false);
        self.choose(None, cx);
        match self.asked(cx) {
            Err(problem) => self.problem = Some(problem.into()),
            Ok(None) => {}
            Ok(Some(asked)) => {
                let (answer, run) = Run::start(asked, now_s());
                self.shown = Some(Found {
                    results: match answer.what {
                        What::Files => Results::Files(Rc::default()),
                        What::Text => Results::Text(Rc::default()),
                    },
                    answer,
                    gone: Vec::new(),
                    removed: (0, 0),
                });
                self.run = run;
                self.watch(cx);
            }
        }
        self.list_again(cx);
        self.list.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn start_soon(&mut self, cx: &mut Context<Self>) {
        self.soon = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            this.update(cx, |this, cx| this.start(cx)).ok();
        }));
    }

    fn watch(&mut self, cx: &mut Context<Self>) {
        if self.run.is_none() {
            return;
        }
        self.watching = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if !this.update(cx, |this, cx| this.poll(cx)).unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    fn poll(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(run), Some(found)) = (&mut self.run, &mut self.shown) else {
            return false;
        };
        let looked = (found.answer.looked, found.answer.found);
        let news = run.poll(&mut found.answer);
        let going = found.answer.stage == Stage::Looking;
        if !going {
            found.answer.at = now_s();
            self.run = None;
        }
        let changed = !going || news.is_some() || looked != (found.answer.looked, found.answer.found);
        self.later = news.or(self.later.take());
        let settled = !self.pointing && (!going || self.chosen.is_none());
        if self.later.is_some() && (settled || self.count(cx) == 0) {
            self.take_later(cx);
        }
        if changed {
            cx.notify();
        }
        going
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = &self.run {
            run.cancel();
        }
        cx.notify();
    }

    fn take_later(&mut self, cx: &mut Context<Self>) {
        if let (Some(later), Some(found)) = (self.later.take(), &mut self.shown) {
            found.results = later;
            self.list_again(cx);
        }
    }

    fn point(&mut self, pointing: bool, cx: &mut Context<Self>) {
        self.pointing = pointing;
        if !pointing && self.later.is_some() {
            self.take_later(cx);
            cx.notify();
        }
    }

    /// Fills the list from what was found.
    fn list_again(&mut self, cx: &mut Context<Self>) {
        let was = self.row.and_then(|row| self.at(*self.rows.get(row)?));
        let mut hits: Rc<Vec<Arc<Hit>>> = Rc::default();
        self.groups = Rc::default();
        if let Some(found) = &mut self.shown {
            let (left, finds, files) = found.results.without(&found.gone);
            found.removed = (finds, files);
            match left {
                Results::Files(of) => hits = of,
                Results::Text(of) => self.groups = of,
            }
        }
        self.name_people(hits.iter().map(|h| h.owner), cx);
        self.files.with(cx, |files| files.show(&hits));
        self.rows = rows(&self.groups).into();
        self.row = was.and_then(|(path, line)| {
            let same = |row: &Row| self.at(*row).is_some_and(|(p, l)| p == path && l == line);
            self.rows.iter().position(same)
        });
        if let Some(row) = self.row {
            self.list.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    /// The file a row belongs to, and the number of the line it shows.
    fn at(&self, row: Row) -> Option<(PathBuf, Option<u64>)> {
        let (group, line) = match row {
            Row::File(group) => (group, None),
            Row::Line(group, line) => (group, Some(line)),
            Row::More(..) => return None,
        };
        let group = self.groups.get(group)?;
        let number = line.and_then(|line| group.lines.get(line)).map(|(number, _)| *number);
        Some((group.path.clone(), number))
    }

    fn count(&self, cx: &gpui::App) -> usize {
        self.rows.len() + self.files.read(cx).hits.len()
    }

    fn name_people(&mut self, uids: impl IntoIterator<Item = u32>, cx: &mut Context<Self>) {
        let new: Vec<u32> = uids.into_iter().filter(|uid| self.asked_for.insert(*uid)).collect();
        if new.is_empty() {
            return;
        }
        let people = self.people.clone();
        // a directory server may take its time over a name
        let named = cx.background_spawn(async move { people.of(new) });
        cx.spawn(async move |this, cx| {
            let named = named.await;
            this.update(cx, |this, cx| {
                this.files.with(cx, |files| {
                    let mut people: HashMap<u32, String> = (*files.people).clone();
                    people.extend(named.into_iter().map(|(uid, name)| (uid, shown(name))));
                    files.people = people.into();
                    if files.sort.0 == Col::Owner {
                        files.arrange();
                    }
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn turn_to(&mut self, what: What, cx: &mut Context<Self>) {
        if self.form.what == what {
            return;
        }
        let kept = self.keep(cx);
        (self.run, self.soon, self.watching, self.later) = (None, None, None, None);
        (self.shown, self.aside) = (kept.aside, kept.shown);
        self.form.what = what;
        self.problem = None;
        self.pointing = false;
        self.choose(None, cx);
        self.list_again(cx);
        self.unfocused = true;
        cx.notify();
    }

    fn refine(&mut self, change: impl FnOnce(&mut Form), cx: &mut Context<Self>) {
        change(&mut self.form);
        // text is only searched for when that is asked for
        if self.form.what == What::Files || self.shown.is_some() {
            self.start(cx);
        }
        cx.notify();
    }

    fn begin(&mut self, start: &Start, cx: &mut Context<Self>) {
        self.files.with(cx, |files| files.sort = (start.sort, true));
        let (size, changed) = (start.size, start.changed);
        self.refine(
            |form| (form.size, form.changed, form.kind) = (size, changed, Some(EntryKind::File)),
            cx,
        );
    }

    /// The table was clicked or its keys were pressed.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let files = self.files.read(cx);
        let (selected, sort) = (files.selected.clone(), files.sort);
        if selected.as_ref() != self.chosen.as_ref().map(|c| &c.path) && self.form.what == What::Files {
            let hit = files.chosen().cloned();
            self.settle(hit.map(|hit| (hit.path.clone(), Some(hit), None)), cx);
        }
        if self.shown.as_ref().is_some_and(|found| asks_again(&found.answer, sort)) {
            self.start(cx);
        }
    }

    fn choose(&mut self, row: Option<usize>, cx: &mut Context<Self>) {
        self.row = row;
        self.files.with(cx, |files| files.selected = None);
        let line = row.and_then(|row| match *self.rows.get(row)? {
            Row::Line(group, line) => {
                let (number, shown) = self.groups.get(group)?.lines.get(line)?;
                Some((*number, shown.text.clone()))
            }
            _ => None,
        });
        let path = row.and_then(|row| self.at(*self.rows.get(row)?)).map(|(path, _)| path);
        self.settle(path.map(|path| (path, None, line)), cx);
    }

    fn settle(&mut self, of: Option<(PathBuf, Option<Arc<Hit>>, Option<(u64, String)>)>, cx: &mut Context<Self>) {
        self.who = None;
        self.chosen = of.map(|(path, hit, line)| Chosen {
            refusal: match diskmap::home_trash() {
                Some(trash) => diskmap::trash_refusal(&path, &trash),
                None => Some("No home folder, so no Trash."),
            },
            mapped: hit.as_ref().is_some_and(|h| h.kind == Some(EntryKind::Folder)) && holding(&path).is_some(),
            path,
            hit,
            line,
        });
        cx.notify();
    }

    fn ask_who(&mut self, of: PathBuf, cx: &mut Context<Self>) {
        let who = cx.new(|_| WhoUses::new("find-who", self.feed.clone()));
        who.update(cx, |who, cx| who.ask(Question::Users { of, drive: false }, cx));
        self.who = Some(who);
        cx.notify();
    }

    fn ask_trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chosen) = &self.chosen else { return };
        let detail = match &chosen.hit {
            Some(hit) if hit.kind == Some(EntryKind::Folder) => "The folder and all that is in it".into(),
            Some(hit) => bytes(hit.size as f64),
            None => "The whole file, and not only what was found in it".into(),
        };
        let (path, name) = (chosen.path.clone(), name_of(&chosen.path));
        let this = cx.entity().downgrade();
        let agreed = move |window: &mut Window, cx: &mut gpui::App| {
            this.update(cx, |this, cx| this.trash(path.clone(), window, cx)).ok();
        };
        item::ask_trash(&name, &detail, agreed, window, cx);
    }

    fn trash(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if item::trash(&path, &name_of(&path), window, cx) {
            self.forget(path, cx);
        }
    }

    /// Takes what is gone out of both lists.
    fn forget(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        for found in [&mut self.shown, &mut self.aside].into_iter().flatten() {
            found.gone.push(path.clone());
        }
        self.choose(None, cx);
        self.list_again(cx);
        cx.notify();
    }

    fn copy_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.asked(cx) {
            Ok(Some(asked)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(asked.command()));
                window.push_notification(Notification::success("Copied, to paste into a terminal"), cx);
            }
            Ok(None) => {}
            Err(problem) => self.problem = Some(problem.into()),
        }
        cx.notify();
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = pick(true, cx);
        cx.spawn_in(window, async move |this, cx| {
            let picked = picked.await;
            this.update_in(cx, |this, window, cx| {
                match picked {
                    Ok(None) => return,
                    Ok(Some(folder)) => {
                        this.form.folder = shown(&folder);
                        this.form.picked = Some(folder);
                        if let Some(inputs) = &this.inputs {
                            let text = this.form.folder.clone();
                            inputs.folder.update(cx, |input, cx| input.set_value(text, window, cx));
                        }
                        this.refine(|_| {}, cx);
                    }
                    Err(problem) => this.problem = Some(problem.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn make_widgets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inputs.is_none() {
            let form = &self.form;
            let mut input = |hint: &'static str, text: &str, field: fn(&mut Form) -> &mut String| {
                let text = text.to_owned();
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint).default_value(text));
                cx.subscribe(
                    &input,
                    move |this: &mut Self, input, event: &InputEvent, cx| match event {
                        InputEvent::Change => {
                            *field(&mut this.form) = input.read(cx).value().to_string();
                            let name = this.inputs.as_ref().is_some_and(|i| i.name == input);
                            if name {
                                this.start_soon(cx);
                            }
                            cx.notify();
                        }
                        InputEvent::PressEnter { .. } => this.start(cx),
                        _ => {}
                    },
                )
                .detach();
                input
            };
            self.inputs = Some(Inputs {
                name: input("Part of a name, or *.jpg", &form.name, |form| &mut form.name),
                text: input("A word or phrase", &form.text, |form| &mut form.text),
                folder: input("Folder to look in", &form.folder, |form| &mut form.folder),
                inside: input("In any file, or *.conf", &form.inside, |form| &mut form.inside),
            });
        }
        if let Some(rows) = self.files.pending.take() {
            let table = grid::state(Table::new(rows), None, window, cx);
            cx.observe(&table, |this, _, cx| this.sync(cx)).detach();
            self.files.state = Some(table);
        }
        // the table takes Tab for its columns, and what comes after it would be out of reach
        if self
            .files
            .state
            .as_ref()
            .is_some_and(|t| t.focus_handle(cx).is_focused(window))
        {
            match window.modifiers().shift {
                true => window.focus_prev(cx),
                false => window.focus_next(cx),
            }
        }
        if std::mem::take(&mut self.unfocused) {
            let listed = self.count(cx) > 0;
            match &self.inputs {
                Some(inputs) if !listed => {
                    let first = match self.form.what {
                        What::Files => &inputs.name,
                        What::Text => &inputs.text,
                    };
                    first.update(cx, |input, cx| input.focus(window, cx));
                }
                _ => self.keys.focus(window, cx),
            }
        }
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // a button or a field that has the keys keeps them
        if !self.keys.is_focused(window) {
            return;
        }
        match list::list_key(e) {
            Some(ListKey::Step(by)) if self.form.what == What::Files => self.files.step(by, cx),
            Some(ListKey::Step(by)) => {
                let lines = self.rows.clone();
                let row = list::step(self.row, lines.len(), by, |i| !matches!(lines[i], Row::More(..)));
                self.choose(row, cx);
                if let Some(row) = row {
                    self.list.scroll_to_item(row, ScrollStrategy::Nearest);
                }
            }
            Some(ListKey::Open) => {
                if let Some(chosen) = &self.chosen {
                    item::open(&chosen.path, window, cx);
                }
            }
            Some(ListKey::Copy) => self.copy(cx),
            Some(ListKey::Close) if self.chosen.is_some() => self.choose(None, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The line as it is shown, or the path.
    fn copy(&self, cx: &mut Context<Self>) {
        if let Some(chosen) = &self.chosen {
            let text = match &chosen.line {
                Some((_, line)) => line.clone(),
                None => shown(&chosen.path),
            };
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }
}

fn name_of(path: &Path) -> String {
    shown(path.file_name().unwrap_or_default())
}
