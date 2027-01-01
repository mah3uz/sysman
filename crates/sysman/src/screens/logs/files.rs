use crate::ui::widgets::rows::menu_by_key;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, PathPromptOptions, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, div,
};
use gpui_component::button::Button;
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Sizable, WindowExt};
use gpui_kit_assets::IconName;
use journal::Entry;
use journal::files::log::{CLOCK, CUT, FILE};
use journal::files::{Found, Listing, Source, Why};

use super::model::{self, thousands};
use super::{Logs, chips};
use crate::charts::format::bytes;
use crate::data::diskmap::show_in_file_manager;
use crate::data::logs::files::{self as data, FileRead, Files, LogFilesPref, REACH_MAX};
use crate::data::logs::{JOURNAL, Moment, Part, Query, time, tokens};
use crate::data::prefs::prefs;
use crate::ui::theme::rem_px;
use crate::ui::theme::sizes::BODY;
use crate::ui::widgets::inspector::{action, actions, copyable, fact, section};
use crate::ui::widgets::sidebar_list::{fold, item, item_count, item_note, more, remove, value_item};
use crate::ui::widgets::state::{State, banner, command, state};
use crate::ui::widgets::text::caption;

pub(super) const PART: Part = Part::Key("file");
const PROGRAMS: usize = 12;
const FILES: usize = 10;
const NOTES: usize = 3;
const DAY_US: u64 = 86_400_000_000;
const LABEL_WIDTH: f32 = 6.75 * BODY;
const INDENT: f32 = 24.;
const RIGHTS: &str = "Needs administrator rights";

#[derive(Default)]
pub(super) struct LogFiles {
    added: Vec<PathBuf>,
    open: bool,
    looking: bool,
    listing: Option<Arc<Listing>>,
    /// Programs and added folders whose files are listed, and those listed past [`FILES`].
    unfolded: HashSet<String>,
    whole: HashSet<String>,
    all: bool,
    pub reach: usize,
}

impl LogFiles {
    pub fn load(pref: LogFilesPref) -> LogFiles {
        LogFiles {
            added: pref.added,
            listing: data::listed(),
            reach: 1,
            ..LogFiles::default()
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn known(&self) -> Vec<(String, String)> {
        let known = |s: &Source| (s.path.to_string_lossy().into_owned(), s.program.clone());
        let listing = self.listing.iter().flat_map(|l| &l.sources);
        listing.map(known).collect()
    }
}

pub(super) fn asked(query: &Query, reach: usize) -> Files {
    Files::asked(&query.only.files, reach)
}

pub(super) fn name(path: &str) -> String {
    let name = Path::new(path).file_name();
    name.map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

fn named(path: &Path) -> String {
    name(&path.to_string_lossy())
}

/// With its folder, as many logs go by the same few names.
fn within(path: &Path) -> String {
    match path.parent().and_then(Path::file_name) {
        Some(folder) => format!("{}/{}", folder.to_string_lossy(), named(path)),
        None => named(path),
    }
}

fn reason(why: Why) -> &'static str {
    match why {
        Why::Denied => "needs administrator rights",
        why => why.text(),
    }
}

/// The query with this file asked for, or no longer. Without any file only the journal is left, which needs no saying.
pub(super) fn toggled(text: &str, path: &Path) -> String {
    let values = |text: &str| -> Vec<String> {
        let files = tokens(text).into_iter().filter(|t| t.part == PART);
        files.map(|t| t.value).filter(|v| v != JOURNAL).collect()
    };
    let is = |v: &String| Files::asked(std::slice::from_ref(v), 1).paths == [path];
    let out = match values(text).iter().find(|v| is(v)) {
        Some(value) => chips::dropped(text, &PART, value),
        None => chips::also(text, &PART, &path.to_string_lossy()),
    };
    match values(&out).is_empty() {
        true => chips::without_only(&out, &PART),
        false => out,
    }
}

struct Program<'a> {
    name: &'a str,
    files: Vec<&'a Source>,
    modified_us: u64,
}

impl<'a> Program<'a> {
    fn of(name: &'a str, mut files: Vec<&'a Source>) -> Program<'a> {
        files.sort_by_key(|s| std::cmp::Reverse(s.modified_us));
        Program {
            name,
            modified_us: files.first().map_or(0, |s| s.modified_us),
            files,
        }
    }

    fn size(&self) -> u64 {
        self.files.iter().map(|s| s.total()).sum()
    }

    fn label(&self, of: &Source) -> String {
        let name = named(&of.path);
        let twice = self.files.iter().filter(|s| named(&s.path) == name).count() > 1;
        if twice { within(&of.path) } else { name }
    }
}

/// Last written to first.
fn programs<'a>(listing: &'a Listing, added: &[PathBuf]) -> Vec<Program<'a>> {
    let mut by_name: BTreeMap<String, Vec<&Source>> = BTreeMap::new();
    for s in &listing.sources {
        let shown = matches!(s.closed, None | Some(Why::Remote));
        if shown && !added.iter().any(|a| s.path.starts_with(a)) {
            by_name.entry(s.program.to_lowercase()).or_default().push(s);
        }
    }
    let mut out: Vec<Program> = by_name.into_values().map(|f| Program::of(&f[0].program, f)).collect();
    out.sort_by_key(|p| std::cmp::Reverse(p.modified_us));
    out
}

fn denied(listing: &Listing) -> Vec<&Path> {
    let files = listing.sources.iter().filter(|s| s.closed == Some(Why::Denied));
    let folders = listing.closed.iter().map(PathBuf::as_path);
    files.map(|s| s.path.as_path()).chain(folders).collect()
}

fn estimate(clock: &str) -> Option<&'static str> {
    Some(match clock {
        "completed" => "The line leaves out the year or the date: they were worked out from the lines after it.",
        "uptime" => "The line counts from a start, not by the clock: its time was worked out from that.",
        "nearest" => "The line gives no time: it has that of the line nearest to it.",
        "last-write" => "The file gives no times: this is when it was last written to.",
        _ => return None,
    })
}

fn tip(text: String) -> impl Fn(&mut Window, &mut gpui::App) -> gpui::AnyView {
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}

impl Logs {
    pub(super) fn has_journal(&self) -> bool {
        asked(&self.parsed, 1).journal
    }

    pub(super) fn files_name(&self) -> Option<String> {
        match &asked(&self.parsed, 1).paths[..] {
            [] => None,
            [one] => Some(named(one)),
            many => Some(format!("{} log files", many.len())),
        }
    }

    pub(super) fn sources_name(&self) -> String {
        let journal = self.has_journal().then(|| "the journal".to_string());
        let names: Vec<String> = journal.into_iter().chain(self.files_name()).collect();
        names.join(" and ")
    }

    pub(super) fn open_files(&mut self, cx: &mut Context<Self>) {
        self.files.open = true;
        if self.files.listing.is_none() {
            self.look_for_files(cx);
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn dev_files(&mut self, program: String, cx: &mut Context<Self>) {
        self.files.all = program == "all";
        self.files.unfolded.insert(program);
        self.open_files(cx);
    }

    fn look_for_files(&mut self, cx: &mut Context<Self>) {
        if self.files.looking {
            return;
        }
        self.files.looking = true;
        let added = self.files.added.clone();
        let find = cx.background_executor().spawn({
            let added = added.clone();
            async move { data::find(added) }
        });
        cx.spawn(async move |this, cx| {
            let listing = find.await;
            this.update(cx, |this, cx| {
                this.files.looking = false;
                this.files.listing = Some(listing);
                if this.files.added != added {
                    this.look_for_files(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toggle_files(&mut self, cx: &mut Context<Self>) {
        self.files.open = !self.files.open;
        if self.files.open {
            self.look_for_files(cx);
        }
        cx.notify();
    }

    fn toggle_file(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.edit(toggled(&self.text, path), cx);
    }

    fn toggle_journal(&mut self, cx: &mut Context<Self>) {
        let text = match self.has_journal() {
            true => chips::dropped(&self.text, &PART, JOURNAL),
            false => chips::also(&self.text, &PART, JOURNAL),
        };
        self.edit(text, cx);
    }

    fn unfold(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.files.unfolded.remove(key) {
            self.files.unfolded.insert(key.to_string());
        }
        self.files.whole.remove(key);
        cx.notify();
    }

    fn save_added(&self) {
        let pref = LogFilesPref {
            added: self.files.added.clone(),
        };
        let prefs = prefs().lock();
        prefs
            .unwrap_or_else(PoisonError::into_inner)
            .set(LogFilesPref::KEY, &pref);
    }

    fn ask_for_files(&mut self, folders: bool, window: &mut Window, cx: &mut Context<Self>) {
        let asked = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let paths = match asked.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Err(e)) => {
                    let text = format!(
                        "No file chooser could be opened: {e}. A file can also be typed into the search, as in \
                         file:/var/log/boot.log"
                    );
                    let note = Notification::error(text);
                    cx.update(|window, cx| window.push_notification(note, cx)).ok();
                    return;
                }
                _ => return,
            };
            // the list has files by where they really are
            let real = |p: PathBuf| std::fs::canonicalize(&p).unwrap_or(p);
            let paths = cx
                .background_executor()
                .spawn(async move { paths.into_iter().map(real).collect() });
            let paths: Vec<PathBuf> = paths.await;
            this.update(cx, |this, cx| this.add_files(paths, !folders, cx)).ok();
        })
        .detach();
    }

    pub(super) fn add_files(&mut self, paths: Vec<PathBuf>, show: bool, cx: &mut Context<Self>) {
        if let [one] = &paths[..]
            && show
            && !asked(&self.parsed, 1).paths.contains(one)
        {
            self.toggle_file(one, cx);
        }
        for path in paths {
            if !self.files.added.contains(&path) {
                self.files.added.push(path);
            }
        }
        self.save_added();
        self.look_for_files(cx);
        cx.notify();
    }

    fn remove_added(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.files.added.retain(|p| p != path);
        self.save_added();
        self.look_for_files(cx);
        cx.notify();
    }

    pub(super) fn log_files(&self, cx: &Context<Self>) -> AnyElement {
        let files = &self.files;
        let note = (files.open && files.looking).then_some("looking…");
        let head = fold("logs-files", "Log files", files.open, note, cx)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_files(cx)));
        let group = div().flex().flex_col().child(head);
        if !files.open {
            return group.into_any_element();
        }
        let chosen = asked(&self.parsed, 1);
        let journal = (!chosen.paths.is_empty()).then(|| {
            item(
                "logs-files-journal",
                IconName::Layers,
                "With the journal",
                chosen.journal,
                cx,
            )
            .tooltip(tip("Put the entries of both in one list, in order of time".into()))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_journal(cx)))
        });
        let add = |id: &'static str, label: &'static str, folders: bool| {
            item(id, IconName::Plus, label, false, cx)
                .on_click(cx.listener(move |this, _, window, cx| this.ask_for_files(folders, window, cx)))
        };
        let listed = files.listing.as_ref().map(|l| self.listed_files(l, &chosen.paths, cx));
        group
            .children(journal)
            .children(listed.into_iter().flatten())
            .child(add("logs-files-add", "Add a file…", false))
            .child(add("logs-files-add-folder", "Add a folder…", true))
            .into_any_element()
    }

    fn listed_files(&self, listing: &Listing, chosen: &[PathBuf], cx: &Context<Self>) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = vec![];
        for (i, path) in self.files.added.iter().enumerate() {
            out.extend(self.added(i, path, listing, chosen, cx));
        }
        let mut programs = programs(listing, &self.files.added);
        let n = programs.len();
        if self.files.all {
            programs.sort_by_key(|p| p.name.to_lowercase());
        } else {
            programs.truncate(PROGRAMS);
        }
        for p in &programs {
            let key = p.name.to_lowercase();
            match &p.files[..] {
                [one] => out.push(
                    self.file(p.name.to_string(), one, false, chosen, None, cx)
                        .into_any_element(),
                ),
                _ => {
                    out.push(
                        self.folded(&key, p.name.to_string(), p, chosen, None, cx)
                            .into_any_element(),
                    );
                    out.extend(self.unfolded(&key, p, chosen, cx));
                }
            }
        }
        if n > PROGRAMS {
            let text = match self.files.all {
                true => "Show the latest only".to_string(),
                false => format!("Show all {n} programs"),
            };
            let line = more("logs-files-all", text, cx).pl(rem_px(INDENT));
            let line = line.on_click(cx.listener(|this, _, _, cx| {
                this.files.all = !this.files.all;
                cx.notify();
            }));
            out.push(line.into_any_element());
        }
        let note = |text: &str| item_note(text.to_string(), cx).into_any_element();
        if n == 0 {
            out.push(note(
                "None found: not in /var/log, not in the usual places of your home folder, and none open in a program.",
            ));
        }
        if listing.cut_short {
            out.push(note("There may be more: the search stopped after a few seconds."));
        }
        let denied = denied(listing);
        if !denied.is_empty() {
            out.push(item_note(RIGHTS, cx).pl(rem_px(8.)).pt(rem_px(4.)).into_any_element());
        }
        for path in denied {
            let folder = listing.closed.iter().any(|c| c == path);
            let label = if folder {
                format!("{}/", named(path))
            } else {
                within(path)
            };
            let shown = path.display().to_string();
            let row = item(
                format!("logs-file-{shown}"),
                IconName::Lock,
                label,
                chosen.iter().any(|c| c == path),
                cx,
            );
            let row = if folder {
                row.cursor_default().tooltip(tip(format!("{shown} · {RIGHTS}")))
            } else {
                let path = path.to_path_buf();
                row.tooltip(tip(format!("{shown} · {RIGHTS}")))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_file(&path, cx)))
            };
            out.push(row.into_any_element());
        }
        out
    }

    fn file(
        &self,
        label: String,
        s: &Source,
        nested: bool,
        chosen: &[PathBuf],
        end: Option<Stateful<Div>>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let shown = s.path.display().to_string();
        let selected = chosen.contains(&s.path);
        let id = format!("logs-file-{shown}");
        let row = match nested {
            true => value_item(id, label, selected, false, cx),
            false => item(id, IconName::FileText, label, selected, cx),
        };
        let size = bytes(s.total() as f64);
        let what = match (s.closed, s.parts.len()) {
            (Some(why), _) => reason(why).to_string(),
            (None, 0 | 1) => size.clone(),
            (None, n) => format!("{size} in {n} files"),
        };
        let path = s.path.clone();
        row.children(end)
            .children(s.closed.is_none().then(|| item_count(size, cx)))
            .tooltip(tip(format!("{shown} · {what}")))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_file(&path, cx)))
    }

    fn folded(
        &self,
        key: &str,
        label: String,
        p: &Program,
        chosen: &[PathBuf],
        end: Option<Stateful<Div>>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let open = self.files.unfolded.contains(key);
        let inside = p.files.iter().any(|s| chosen.contains(&s.path));
        let icon = if open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let unfold = key.to_string();
        item(format!("logs-files-{key}"), icon, label, inside && !open, cx)
            .children(end)
            .child(item_count(bytes(p.size() as f64), cx))
            .tooltip(tip(format!("{} files", thousands(p.files.len() as u64))))
            .on_click(cx.listener(move |this, _, _, cx| this.unfold(&unfold, cx)))
    }

    fn unfolded(&self, key: &str, p: &Program, chosen: &[PathBuf], cx: &Context<Self>) -> Vec<AnyElement> {
        if !self.files.unfolded.contains(key) {
            return vec![];
        }
        let whole = self.files.whole.contains(key);
        let most = if whole { usize::MAX } else { FILES };
        let shown = |(i, s): &(usize, &&Source)| *i < most || chosen.contains(&s.path);
        let files = p.files.iter().enumerate().filter(shown);
        let mut out: Vec<AnyElement> = files
            .map(|(_, s)| self.file(p.label(s), s, true, chosen, None, cx).into_any_element())
            .collect();
        if p.files.len() > out.len() {
            let left = format!("Show {} more", p.files.len() - out.len());
            let key = key.to_string();
            let line = more(SharedString::from(format!("logs-files-more-{key}")), left, cx).pl(rem_px(INDENT));
            let line = line.on_click(cx.listener(move |this, _, _, cx| {
                this.files.whole.insert(key.clone());
                cx.notify();
            }));
            out.push(line.into_any_element());
        }
        out
    }

    fn added(
        &self,
        i: usize,
        path: &Path,
        listing: &Listing,
        chosen: &[PathBuf],
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let key = path.display().to_string();
        let inside: Vec<&Source> = listing.sources.iter().filter(|s| s.path.starts_with(path)).collect();
        let mut note = None;
        let mut below = vec![];
        let gone = path.to_path_buf();
        let take_off = remove(
            ("logs-files-remove", i),
            "logs-files-added",
            "Take it off this list",
            cx,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.remove_added(&gone, cx);
        }));
        let row = match &inside[..] {
            [one] if one.path == path => {
                note = one.closed.map(reason);
                self.file(named(path), one, false, chosen, Some(take_off), cx)
            }
            [] => {
                note = (!self.files.looking).then_some("no log files found here");
                item(format!("logs-files-{key}"), IconName::Folder, within(path), false, cx)
                    .cursor_default()
                    .child(take_off)
            }
            _ => {
                let p = Program::of("", inside);
                below = self.unfolded(&key, &p, chosen, cx);
                self.folded(&key, format!("{}/", within(path)), &p, chosen, Some(take_off), cx)
            }
        };
        let (menu, this) = (path.to_path_buf(), cx.entity().downgrade());
        let row = menu_by_key(row).group("logs-files-added").context_menu(move |m, _, _| {
            let (this, path) = (this.clone(), menu.clone());
            m.item(PopupMenuItem::new("Take off this list").on_click(move |_, _, cx| {
                this.update(cx, |this, cx| this.remove_added(&path, cx)).ok();
            }))
        });
        let mut out = vec![row.into_any_element()];
        out.extend(note.map(|n| item_note(n, cx).into_any_element()));
        out.append(&mut below);
        out
    }

    /// Where the files asked for differ from what the range would have them show.
    pub(super) fn file_notes(&self) -> Vec<String> {
        let reads = &self.view.files;
        if self.stale() || (self.view.items.is_empty() && !self.has_journal() && reads.len() == 1) {
            return vec![];
        }
        let note = |r: &FileRead| {
            let name = named(&r.path);
            Some(match (r.closed, &r.error, r.newest_us) {
                (Some(Why::Denied), ..) => format!("{name} {}.", reason(Why::Denied)),
                (Some(why), ..) => format!("{name} is {}.", why.text()),
                (_, Some(e), _) => format!("{name} could not be read to its end: {e}"),
                (_, _, None) => format!("{name} is empty."),
                (_, _, Some(us)) if us < self.view.range.0 => {
                    format!(
                        "{name} has nothing in this range: its newest entry is from {}.",
                        self.day(us)
                    )
                }
                _ => return None,
            })
        };
        let mut notes: Vec<String> = reads.iter().filter_map(note).collect();
        if notes.len() > NOTES {
            let left = notes.len() - (NOTES - 1);
            notes.truncate(NOTES - 1);
            notes.push(format!("{left} more files have nothing to show here."));
        }
        notes
    }

    fn day(&self, us: u64) -> String {
        model::clock(us, "%-d %b %Y %H:%M", &self.tz)
    }

    pub(super) fn further_banner(&self, cx: &Context<Self>) -> Option<Div> {
        let cut: Vec<(&FileRead, u64)> = self
            .view
            .files
            .iter()
            .filter_map(|r| Some((r, r.back_to_us?)))
            .collect();
        let &(latest, us) = cut.iter().max_by_key(|(_, us)| *us)?;
        let what = match cut.len() {
            1 => format!("{} is", named(&latest.path)),
            n => format!("{n} log files are"),
        };
        let further = self.files.reach < REACH_MAX;
        let rest = if further {
            ""
        } else {
            " For older ones, narrow the range."
        };
        let text = format!(
            "{what} read back to {}; older entries are left out.{rest}",
            self.day(us)
        );
        let button = further.then(|| {
            Button::new("logs-files-further")
                .outline()
                .xsmall()
                .flex_shrink_0()
                .label("Read further back")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.files.reach = (this.files.reach * 2).min(REACH_MAX);
                    this.rescan(cx);
                }))
        });
        Some(banner(IconName::Info, text, cx).children(button))
    }

    /// Why the files asked for show nothing, when it is not the rest of the query.
    pub(super) fn empty_files(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.has_journal() {
            return None;
        }
        let reads = &self.view.files;
        let first = reads.first()?;
        let name = named(&first.path);
        let path = first.path.display();
        if reads.iter().all(|r| r.closed == Some(Why::Denied)) {
            let detail = format!("{path} may be read only by an administrator. In a terminal:");
            let run = div().flex().flex_row().items_center().gap(rem_px(4.));
            let run = run.children(command(data::as_administrator(&first.path), cx));
            let title = format!("{name} needs administrator rights");
            return Some(
                state(State::NotPermitted, title, detail, cx)
                    .child(run)
                    .into_any_element(),
            );
        }
        if let Some(why) = first.closed.filter(|_| reads.iter().all(|r| r.closed.is_some())) {
            let title = format!("{name} cannot be read");
            let detail = format!("{path} is {}.", why.text());
            return Some(state(State::Unavailable, title, detail, cx).into_any_element());
        }
        if let Some(e) = first.error.as_ref().filter(|_| reads.len() == 1) {
            return Some(state(State::Failed, format!("{name} could not be read"), e.clone(), cx).into_any_element());
        }
        let Some(newest) = reads.iter().filter_map(|r| r.newest_us).max() else {
            return Some(state(State::Nothing, format!("{name} is empty"), path.to_string(), cx).into_any_element());
        };
        if newest >= self.view.range.0 {
            return None;
        }
        let title = format!("Nothing was written to {} in {}", self.files_name()?, self.scope_name());
        let detail = format!("The newest entry is from {}.", self.day(newest));
        let button = Button::new("logs-files-newest")
            .small()
            .outline()
            .label("Show the newest");
        let button = button.on_click(cx.listener(move |this, _, _, cx| {
            let from = newest.saturating_sub(DAY_US);
            let from = time::write(&Moment::at(from - from % 1_000_000), &this.tz);
            this.use_times(&format!("since:{from}"), vec![], cx);
        }));
        Some(
            state(State::Nothing, title, detail, cx)
                .child(button)
                .into_any_element(),
        )
    }

    pub(super) fn file_section(&self, e: &Entry, cx: &Context<Self>) -> Option<AnyElement> {
        let path = PathBuf::from(e.get(FILE)?);
        let mut sources = self.view.files.iter().filter_map(|r| r.source.as_ref());
        let source = sources.find(|s| s.path == path || s.parts.iter().any(|p| p.path == path));
        let line = |label: &'static str, value: String| fact(label, value, LABEL_WIDTH, cx);
        let facts = source.map(|s| {
            let part = s.parts.iter().find(|p| p.path == path);
            let size = part.map(|p| line("Size", bytes(p.size as f64)));
            let parts = (s.parts.len() > 1).then(|| {
                line(
                    "All parts",
                    format!("{} in {} files", bytes(s.total() as f64), s.parts.len()),
                )
            });
            let open = s.found.iter().find_map(|f| match f {
                Found::Open(pid) => Some(format!("{} · process {pid}", s.program)),
                _ => None,
            });
            let program = line("Program", open.unwrap_or_else(|| s.program.clone()));
            div()
                .flex()
                .flex_col()
                .gap(rem_px(3.))
                .child(program)
                .children(size)
                .children(parts)
        });
        let notes = [
            e.get(CLOCK).and_then(estimate),
            e.get(CUT).map(|_| "The line is very long: only its start is shown."),
        ];
        let shown = path.clone();
        let show = action("logs-file-show", IconName::Folder, "Show in file manager")
            .on_click(move |_, _, _| show_in_file_manager(&shown));
        let out = section(IconName::FileText, "Log file", cx)
            .child(copyable(
                "logs-file-path",
                "Path",
                Some(path.display().to_string()),
                "",
                cx,
            ))
            .children(facts)
            .children(notes.into_iter().flatten().map(|n| caption(n, cx)))
            .child(actions().child(show));
        Some(out.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::super::model::Span;
    use super::super::testing::{entries, open, shown};
    use super::*;
    use crate::data::logs::now_us;
    use crate::ui::shell::settle;
    use crate::ui::widgets::range::Range;

    fn source(path: &str, program: &str, modified_us: u64, closed: Option<Why>) -> Source {
        Source {
            path: path.into(),
            program: program.into(),
            found: vec![Found::Known],
            size: 10,
            modified_us,
            closed,
            format: None,
            parts: vec![],
        }
    }

    #[test]
    fn a_click_adds_a_file_and_the_next_takes_it_out_with_all_that_was_about_files() {
        let (a, b) = (Path::new("/var/log/a.log"), Path::new("/var/log/b c.log"));
        let one = toggled("prio:err", a);
        assert_eq!(one, "prio:err file:/var/log/a.log");
        let two = toggled(&one, b);
        assert_eq!(asked(&Query::parse(&two, 0, &jiff::tz::TimeZone::UTC), 1).paths, [a, b]);
        let with = chips::also(&toggled(&two, a), &PART, JOURNAL);
        assert_eq!(toggled(&with, b), "prio:err", "only the journal is left, as before");
    }

    #[test]
    fn a_file_written_with_a_tilde_is_the_same_file() {
        let Some(home) = std::env::var_os("HOME") else { return };
        let path = Path::new(&home).join("a.log");
        assert_eq!(toggled("file:~/a.log", &path), "");
    }

    #[test]
    fn what_may_not_be_read_is_listed_apart_and_never_left_out() {
        let listing = Listing {
            sources: vec![
                source("/var/log/nginx/access.log", "nginx", 5, None),
                source("/var/log/nginx/error.log", "Nginx", 9, None),
                source("/var/log/pacman.log", "pacman", 7, None),
                source("/var/log/mysql/error.log", "mysql", 8, Some(Why::Denied)),
                source("/srv/shop/a.log", "shop", 1, None),
            ],
            closed: vec!["/var/log/audit".into()],
            cut_short: false,
        };
        let programs = programs(&listing, &["/srv/shop".into()]);
        let brief: Vec<_> = programs.iter().map(|p| (p.name, p.files.len())).collect();
        assert_eq!(
            brief,
            [("nginx", 2), ("pacman", 1)],
            "the added folder has a place of its own"
        );
        assert_eq!(
            denied(&listing),
            [Path::new("/var/log/mysql/error.log"), Path::new("/var/log/audit")]
        );
    }

    #[test]
    fn two_files_of_one_name_are_told_apart() {
        let (a, b) = (
            source("/home/a/one/debug.log", "x", 1, None),
            source("/home/a/two/debug.log", "x", 2, None),
        );
        let p = Program::of("x", vec![&a, &b]);
        assert_eq!(
            (p.label(&a), p.label(&b)),
            ("one/debug.log".into(), "two/debug.log".into())
        );
    }

    fn file(dir: &tempfile::TempDir, name: &str, ago_s: u64, text: &str) -> PathBuf {
        let path = dir.path().canonicalize().unwrap().join(name);
        let at = jiff::Timestamp::from_microsecond((now_us() - ago_s * 1_000_000) as i64).unwrap();
        fs::write(&path, format!("{at} {text}\n")).unwrap();
        path
    }

    fn messages(logs: &Entity<Logs>, cx: &mut VisualTestContext) -> Vec<String> {
        settle(cx);
        logs.read_with(cx, |l, _| {
            let index = l.scan.index();
            let held = |(_, r): (usize, u32)| index.held(index.row(r)?).map(|h| h.message().to_string());
            l.entry_rows().filter_map(held).collect()
        })
    }

    #[gpui::test]
    fn a_file_is_shown_alone_then_beside_the_journal_and_then_not_at_all(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir, "shop.log", 10, "ERROR the shop is closed");
        let (logs, cx) = open(entries(), cx);
        let journal = shown(&logs, cx);
        logs.update(cx, |l, cx| l.toggle_file(&path, cx));
        assert_eq!(messages(&logs, cx), ["the shop is closed"]);
        assert_eq!(shown(&logs, cx), 1, "nothing of the journal");
        logs.update(cx, |l, cx| l.toggle_journal(cx));
        assert_eq!(shown(&logs, cx), journal + 1);
        logs.read_with(cx, |l, _| {
            let index = l.scan.index();
            assert!(index.rows().is_sorted_by_key(|r| r.t_us), "one list in order of time");
        });
        logs.update(cx, |l, cx| l.set_category(None, cx));
        assert_eq!(shown(&logs, cx), journal);
        logs.read_with(cx, |l, _| assert_eq!(l.text, "", "“All sources” is the journal again"));
    }

    #[gpui::test]
    fn an_old_file_beside_the_journal_says_when_it_was_last_written_to(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir, "old.log", 30 * 86_400, "INFO long ago");
        let (logs, cx) = open(entries(), cx);
        logs.update(cx, |l, cx| {
            l.set_span(Span::Last(Range::M30), cx);
            l.toggle_file(&path, cx);
            l.toggle_journal(cx);
        });
        assert!(messages(&logs, cx).is_empty());
        logs.read_with(cx, |l, _| {
            let notes = l.file_notes();
            assert!(notes[0].starts_with("old.log has nothing in this range"), "{notes:?}");
        });
    }

    #[gpui::test]
    fn a_file_that_is_gone_is_said_and_the_list_still_works(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        let journal = shown(&logs, cx);
        logs.update(cx, |l, cx| l.edit("file:/nonexistent/a.log file:journal".into(), cx));
        assert_eq!(shown(&logs, cx), journal);
        logs.read_with(cx, |l, _| assert_eq!(l.file_notes(), ["a.log is not there."]));
    }
}
