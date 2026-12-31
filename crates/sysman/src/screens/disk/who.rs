use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement,
    PathPromptOptions, Render, SharedString, StatefulInteractiveElement, Styled, Task, Window, div,
    prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;
use schema::open_files::{Entry, Kind, Missed, Use};

use crate::charts::format::{bytes, plural, thousands};
use crate::data::connections::command_line;
use crate::data::desktop::IconIndex;
use crate::data::logs::user_name;
use crate::data::lookup::Lookup;
use crate::data::open_files::{Cancel, Target, deleted_held, started_at, users_of};
use crate::data::process::ProcessFeed;
use crate::data::startup::clean;
use crate::data::why::{self, Cause};
use crate::screens::processes::Icons;
use crate::ui::context::Subject;
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::app_icon::app_icon;
use crate::ui::widgets::button::button;
use crate::ui::widgets::inspector::{action, actions};
use crate::ui::widgets::open_files::{Opened, files, limits, look_again, program, shown, whole};
use crate::ui::widgets::sidebar_list::more;
use crate::ui::widgets::state::{self, State};
use crate::ui::widgets::text::{body, caption, footnote};
use crate::ui::widgets::toolbar::field;

/// Less than this is what an ordinary update leaves in running programs, and explains no full disk.
pub const WORTH_TELLING: u64 = 500 << 20;
const FIRST: usize = 6;
const MORE: usize = 50;
const FILES: usize = 8;
const NAMED: usize = 3;

#[derive(Debug, Clone, PartialEq)]
pub enum Question {
    /// `drive` when the user means to take it out, so what blocks that is said too.
    Users { of: PathBuf, drive: bool },
    Deleted {
        /// Some disk can hold snapshots, which keep a file's space whoever closes it.
        snapshots: bool,
    },
}

struct Program {
    pid: u32,
    start_ticks: u64,
    comm: String,
    command: String,
    user: Option<String>,
    files: Vec<Opened>,
    does: String,
    /// Reaches the files only through another mount, so it does not stop this one being unmounted.
    elsewhere: bool,
    service: Option<(String, bool)>,
    held: u64,
}

struct Answered {
    programs: Vec<Program>,
    missed: Missed,
    others: Option<String>,
    inside: Vec<PathBuf>,
    deleted: u64,
    cut: bool,
}

impl Answered {
    fn whole(&self) -> bool {
        whole(&self.missed) && !self.cut
    }
}

fn ask(question: Question, cancel: &Cancel) -> Result<Answered, String> {
    match question {
        Question::Users { of, drive } => users(of, drive, cancel),
        Question::Deleted { .. } => deleted(cancel),
    }
}

fn users(of: PathBuf, drive: bool, cancel: &Cancel) -> Result<Answered, String> {
    let users = users_of(Target::Path(of), cancel).map_err(plain)?;
    let mut people = HashMap::new();
    let mut programs: Vec<Program> = users
        .found
        .answer
        .processes
        .iter()
        .map(|p| {
            let files = Opened::all(&p.entries);
            let more = p.total.map_or(0, |total| total.saturating_sub(p.entries.len() as u64));
            Program {
                does: does(&files, more as usize),
                elsewhere: drive && elsewhere(&p.entries, users.mount, &users.mounts_inside),
                files,
                ..who(p.pid, p.start_ticks, p.uid, &mut people)
            }
        })
        .collect();
    programs.sort_by_key(|p| (p.elsewhere, p.files.first().map(rank), p.comm.to_lowercase(), p.pid));
    Ok(Answered {
        programs,
        cut: users.found.answer.total.is_some(),
        missed: users.found.answer.missed,
        others: users.found.others,
        inside: if drive { users.mounts_inside } else { Vec::new() },
        deleted: 0,
    })
}

fn rank(file: &Opened) -> u8 {
    match () {
        _ if file.is(Use::Cwd) => 0,
        _ if file.writes() => 1,
        _ if file.reads() => 2,
        _ => 3,
    }
}

fn deleted(cancel: &Cancel) -> Result<Answered, String> {
    let found = deleted_held(cancel).map_err(plain)?;
    let mut people = HashMap::new();
    let mut programs: Vec<Program> = Vec::new();
    for file in found.answer.files.iter().filter(|f| !f.memory) {
        for h in &file.holders {
            let known = programs
                .iter()
                .position(|p| (p.pid, p.start_ticks) == (h.pid, h.start_ticks));
            let at = known.unwrap_or_else(|| {
                programs.push(Program {
                    service: service(h.pid),
                    ..who(h.pid, h.start_ticks, h.uid, &mut people)
                });
                programs.len() - 1
            });
            programs[at].held += file.held;
            programs[at].files.push(Opened::held(file));
        }
    }
    for p in &mut programs {
        let count = plural(p.files.len(), "deleted file", "deleted files");
        p.does = format!("holds {} in {count}", bytes(p.held as f64));
    }
    programs.sort_by_key(|p| (std::cmp::Reverse(p.held), p.pid));
    Ok(Answered {
        programs,
        cut: found.answer.total.is_some(),
        missed: found.answer.missed,
        others: found.others,
        inside: Vec::new(),
        deleted: found.answer.bytes,
    })
}

fn who(pid: u32, start_ticks: u64, uid: Option<u32>, people: &mut HashMap<u32, String>) -> Program {
    let comm = std::fs::read(format!("/proc/{pid}/comm")).unwrap_or_default();
    let comm = clean(String::from_utf8_lossy(&comm).trim());
    let user = uid.filter(|&uid| uid != me()).map(|uid| {
        let name = people.entry(uid);
        name.or_insert_with(|| user_name(uid).unwrap_or_else(|| format!("user {uid}")))
            .clone()
    });
    Program {
        pid,
        start_ticks,
        comm: if comm.is_empty() {
            format!("process {pid}")
        } else {
            comm
        },
        command: command_line(pid),
        user,
        files: Vec::new(),
        does: String::new(),
        elsewhere: false,
        service: None,
        held: 0,
    }
}

fn service(pid: u32) -> Option<(String, bool)> {
    let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let Cause::Service(unit) = why::classify(&cgroup, &[]) else {
        return None;
    };
    match unit.uid {
        None => Some((unit.name, false)),
        // the desktop itself is such a service, and what it started must not be answered with a link to end it all
        Some(uid) => (uid == me() && started_by_manager(pid)).then_some((unit.name, true)),
    }
}

fn started_by_manager(pid: u32) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let parent = stat
        .rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().nth(1));
    let name = parent.and_then(|p| std::fs::read_to_string(format!("/proc/{p}/comm")).ok());
    name.is_some_and(|name| name.trim() == "systemd")
}

fn me() -> u32 {
    // SAFETY: getuid has no preconditions.
    unsafe { libc::getuid() }
}

/// The system's error number says nothing to a reader.
fn plain(error: String) -> String {
    match error.split_once(" (os error") {
        Some((text, _)) => text.to_owned(),
        None => error,
    }
}

fn elsewhere(entries: &[Entry], mount: Option<u32>, inside: &[PathBuf]) -> bool {
    let through_another =
        |e: &Entry| e.mount.is_some() && e.mount != mount && !inside.iter().any(|m| e.path.starts_with(m));
    mount.is_some() && !entries.is_empty() && entries.iter().all(through_another)
}

/// What best says why the program is in the way, and how much more there is.
fn does(files: &[Opened], uncounted: usize) -> String {
    let of = |pick: fn(&Opened) -> bool| files.iter().filter(|f| pick(f)).collect::<Vec<_>>();
    let folder = |f: &Opened| f.kind == Kind::Folder;
    let ways = [
        ("works in the folder", of(|f| f.is(Use::Cwd))),
        ("writes to", of(|f| f.kind != Kind::Folder && f.writes())),
        ("reads", of(|f| f.kind != Kind::Folder && f.reads())),
        (
            "has open the folder",
            of(|f| f.kind == Kind::Folder && !f.is(Use::Root)),
        ),
        ("runs", of(|f| f.is(Use::Program))),
        ("has loaded", of(Opened::only_loaded)),
        ("has open", of(|_| true)),
    ];
    let Some((way, found)) = ways.into_iter().find(|(_, found)| !found.is_empty()) else {
        return String::new();
    };
    let first = match found.as_slice() {
        [file] => format!("{way} “{}”", file.name()),
        [file, ..] if folder(file) => format!("has open {}", plural(found.len(), "folder", "folders")),
        _ => format!("{way} {}", plural(found.len(), "file", "files")),
    };
    match files.len() - found.len() + uncounted {
        0 => first,
        more => format!("{first}, and {} more", thousands(more as i64)),
    }
}

fn headline(count: usize, drive: bool, whole: bool) -> String {
    let it = if drive { "this drive" } else { "it" };
    match (count, whole) {
        (0, true) => format!("No program uses {it}"),
        (0, false) => format!("None of the programs that could be read uses {it}"),
        (1, true) => format!("1 program uses {it}"),
        (n, true) => format!("{} use {it}", plural(n, "program", "programs")),
        (n, false) => {
            let some = plural(n, "program uses", "programs use");
            format!("At least {some} {it}")
        }
    }
}

pub struct WhoUses {
    id: &'static str,
    feed: Entity<ProcessFeed>,
    question: Option<Question>,
    lookup: Option<Lookup<Answered>>,
    unfolded: HashSet<u32>,
    counts: HashMap<u32, usize>,
    further: usize,
}

impl WhoUses {
    pub fn new(id: &'static str, feed: Entity<ProcessFeed>) -> Self {
        Self {
            id,
            feed,
            question: None,
            lookup: None,
            unfolded: HashSet::new(),
            counts: HashMap::new(),
            further: 0,
        }
    }

    pub fn ask(&mut self, question: Question, cx: &mut Context<Self>) {
        if self.question.as_ref() != Some(&question) {
            self.unfolded.clear();
            self.counts.clear();
            self.further = 0;
        }
        self.question = Some(question.clone());
        self.lookup = Some(Lookup::start(
            move |cancel| ask(question, cancel),
            |this: &mut Self| &mut this.lookup,
            cx,
        ));
        Icons::want(cx);
        cx.notify();
    }

    pub fn forget(&mut self, cx: &mut Context<Self>) {
        self.question = None;
        self.lookup = None;
        cx.notify();
    }

    pub fn asked(&self) -> Option<&Question> {
        self.question.as_ref()
    }

    pub fn held(&self) -> Option<u64> {
        self.lookup.as_ref()?.found().map(|a| a.deleted)
    }

    fn again(&mut self, cx: &mut Context<Self>) {
        if let Some(question) = self.question.clone() {
            self.ask(question, cx);
        }
    }

    fn unfold(&mut self, pid: u32, cx: &mut Context<Self>) {
        if !self.unfolded.remove(&pid) {
            self.unfolded.insert(pid);
        }
        cx.notify();
    }

    fn key(&self, part: &str) -> SharedString {
        format!("{}-{part}", self.id).into()
    }

    fn show(&self, p: &Program, cx: &mut App) {
        let started = started_at(p.start_ticks);
        let table = self.feed.read(cx).table();
        // the boot time moves by a second when the clock is corrected, and the table then knows it by another start
        let row = table.and_then(|t| {
            let near = |start: u64| started.is_some_and(|s| s.abs_diff(start) <= 1);
            t.rows.iter().find(|r| r.pid == p.pid && near(r.start_time))
        });
        let start = row.map(|r| r.start_time).or(started);
        let subject = Subject::Process {
            comm: row.map_or_else(|| p.comm.clone(), |r| r.comm.clone()),
            instance: start.map(|start| (p.pid, start)),
        };
        navigate(Tab::Processes, View::Main, subject.into(), cx);
    }

    fn row(&self, i: usize, p: &Program, icons: &IconIndex, cx: &Context<Self>) -> AnyElement {
        let pid = p.pid;
        let open = self.unfolded.contains(&pid);
        let id = |part: &str| self.key(&format!("{part}-{pid}"));
        let who = match &p.user {
            Some(user) => format!("PID {pid} · {user}"),
            None => format!("PID {pid}"),
        };
        let does = match p.elsewhere {
            true => format!("{}, through another mount", p.does),
            false => p.does.clone(),
        };
        let line = program(
            id("program"),
            app_icon(&p.comm, &p.command, icons, 18., cx),
            p.comm.clone(),
            who,
            does,
            cx,
        )
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            let found = this.lookup.as_ref().and_then(Lookup::found);
            if let Some(p) = found.and_then(|a| a.programs.get(i)) {
                this.show(p, cx);
            }
        }));
        let fold = Button::new(id("files"))
            .ghost()
            .xsmall()
            .icon(Icon::new(if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            }))
            .map(|b| crate::ui::widgets::button::named(b, if open { "Hide its files" } else { "Show its files" }))
            .on_click(cx.listener(move |this, _, _, cx| this.unfold(pid, cx)));
        let service = p.service.clone().map(|(name, user)| {
            let label = clean(&why::unescape(&name));
            let subject = Subject::Unit { name, user };
            actions().pl(rem_px(35.)).child(
                action(id("service"), IconName::Layers, label)
                    .tooltip("Show this service")
                    .on_click(move |_, _, cx| navigate(Tab::Services, View::Main, subject.clone().into(), cx)),
            )
        });
        div()
            .id(id("row"))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(2.))
                    .child(line.flex_1().min_w_0())
                    .child(fold),
            )
            .children(service)
            .when(open, |d| {
                let count = self.counts.get(&pid).copied().unwrap_or(FILES);
                let this = cx.weak_entity();
                let more = move |_: &mut Window, cx: &mut App| {
                    this.update(cx, |this, cx| {
                        *this.counts.entry(pid).or_insert(FILES) += MORE;
                        cx.notify();
                    })
                    .ok();
                };
                let list: Vec<&Opened> = p.files.iter().collect();
                d.child(
                    div()
                        .pl(rem_px(27.))
                        .py(rem_px(4.))
                        .child(files(&id("file"), &list, count, more, cx)),
                )
            })
            .into_any_element()
    }

    fn programs(&self, found: &Answered, cx: &Context<Self>) -> Div {
        let icons = cx.try_global::<Icons>().map(|i| i.0.clone()).unwrap_or_default();
        let listed = first(&found.programs, found.deleted) + self.further;
        let left = found.programs.len().saturating_sub(listed);
        let rows = found.programs.iter().take(listed).enumerate();
        div()
            .flex()
            .flex_col()
            .gap(rem_px(2.))
            // the text of a row lines up with the text above it, not its hover wash
            .mx(rem_px(-8.))
            .children(rows.map(|(i, p)| self.row(i, p, &icons, cx)))
            .when(left > 0, |d| {
                let label = format!("Show {} more", thousands(left as i64));
                d.child(
                    more(self.key("more"), label, cx).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.further += MORE;
                        cx.notify();
                    })),
                )
            })
    }

    fn users_part(&self, found: &Answered, drive: bool, cx: &Context<Self>) -> Div {
        let count = found.programs.len();
        let title = headline(count, drive, found.whole());
        let part = div().flex().flex_col().gap(rem_px(8.));
        if count == 0 {
            let (kind, detail) = match (found.whole(), drive) {
                (false, _) => (State::NotPermitted, ""),
                (true, true) => (
                    State::Nothing,
                    "If it is still busy, the system itself may be using it: a swap file, a disk image or a shared \
                     folder on it.",
                ),
                (true, false) => (State::Nothing, "None has it open, runs from it or works in it."),
            };
            return part.child(state::state(kind, title, detail, cx));
        }
        let advice = drive.then_some("Close them, or leave the folder in them, before you take the drive out.");
        let through = found.programs.iter().any(|p| p.elsewhere).then_some(
            "A program that reaches it through another mount, such as a container, does not stop it being \
             unmounted, but keeps the drive busy.",
        );
        let head = div().flex().flex_col().gap(rem_px(2.)).child(body(title, cx));
        part.child(head.children(advice.map(|a| footnote(a, cx))))
            .child(self.programs(found, cx))
            .children(through.map(|t| caption(t, cx)))
    }

    fn deleted_part(&self, found: &Answered, snapshots: bool, cx: &Context<Self>) -> Div {
        let part = div().flex().flex_col().gap(rem_px(8.));
        let space = bytes(found.deleted as f64);
        if found.deleted < WORTH_TELLING {
            return part.child(footnote(little(&space, found.programs.is_empty(), found.whole()), cx));
        }
        let count = plural(found.programs.len(), "program", "programs");
        let shared = found.programs.iter().map(|p| p.held).sum::<u64>() > found.deleted;
        let head = div()
            .flex()
            .flex_col()
            .gap(rem_px(2.))
            .child(body(
                match found.whole() {
                    true => format!("{space} held by {count}"),
                    false => format!("At least {space} held by {count}"),
                },
                cx,
            ))
            .child(footnote(
                "They are gone from their folders, but a program still has them open. Closing or restarting it \
                 gives the space back.",
                cx,
            ));
        part.child(head)
            .child(self.programs(found, cx))
            .when(shared, |d| {
                d.child(caption(
                    "A file held by several programs gives its space back when the last of them closes it.",
                    cx,
                ))
            })
            .when(snapshots, |d| {
                d.child(caption(
                    "On btrfs a snapshot that has the file keeps its space for as long as the snapshot exists.",
                    cx,
                ))
            })
    }
}

/// How many are listed at first. Next to one that holds gigabytes, those that hold a few kilobytes explain nothing.
fn first(programs: &[Program], deleted: u64) -> usize {
    let counts = programs.iter().take_while(|p| p.held * 100 >= deleted).count();
    counts.clamp(1, FIRST)
}

/// Too little to list. What could not be read may still hold more, so only a whole answer rules it out.
fn little(space: &str, none: bool, whole: bool) -> String {
    match (none, whole) {
        (true, true) => "No deleted file still takes space.".into(),
        (true, false) => "The programs that could be read hold no deleted files.".into(),
        (false, true) => format!("Deleted files that are still open take {space}, too little to matter."),
        (false, false) => {
            format!("The programs that could be read hold {space} in deleted files, too little to matter.")
        }
    }
}

impl Render for WhoUses {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let part = div().flex().flex_col().gap(rem_px(8.));
        let (Some(question), Some(lookup)) = (&self.question, &self.lookup) else {
            return part;
        };
        let Some(answer) = &lookup.answer else {
            return part.child(state::reading("Looking at every running program…", cx));
        };
        let this = cx.weak_entity();
        let again = look_again(
            self.key("again"),
            answer.at,
            move |_, cx| {
                this.update(cx, |this, cx| this.again(cx)).ok();
            },
            cx,
        );
        let found = match &answer.result {
            Ok(found) => found,
            Err(why) => {
                return part
                    .child(state::state(State::Failed, "Could not look", clean(why), cx))
                    .child(again);
            }
        };
        let answer = match question {
            Question::Users { drive, .. } => self.users_part(found, *drive, cx),
            Question::Deleted { snapshots } => self.deleted_part(found, *snapshots, cx),
        };
        part.child(answer)
            .children(inside(&found.inside).map(|line| caption(line, cx)))
            .when(found.cut, |d| {
                d.child(caption("There are too many open files to list them all.", cx))
            })
            .children(limits(self.key("limits"), &found.missed, found.others.as_deref(), cx))
            .child(again)
    }
}

fn inside(mounts: &[PathBuf]) -> Option<String> {
    let names: Vec<String> = mounts.iter().take(NAMED).map(|m| shown(m)).collect();
    match mounts {
        [] => None,
        [_] => Some(format!(
            "{} is mounted inside it and must be unmounted first.",
            names[0]
        )),
        _ => {
            let more = match mounts.len() - names.len() {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            Some(format!(
                "{}{more} are mounted inside it and must be unmounted first.",
                names.join(", ")
            ))
        }
    }
}

fn typed(text: &str, home: Option<&OsStr>) -> Result<PathBuf, &'static str> {
    let text = text.trim();
    let path = match (text.strip_prefix('~'), home) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
            Path::new(home).join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(text),
    };
    match path.is_absolute() {
        true => Ok(path),
        false => Err("Type the whole path, from the first /."),
    }
}

/// What a chooser gave counts for as long as the field still shows it.
pub(crate) fn entered(text: &str, picked: Option<&PathBuf>) -> Result<PathBuf, &'static str> {
    let picked = picked.filter(|p| shown(p) == text).cloned();
    picked.map_or_else(|| typed(text, std::env::var_os("HOME").as_deref()), Ok)
}

/// `Ok(None)` when the user thought better of it.
pub(crate) fn pick(folder: bool, cx: &App) -> Task<Result<Option<PathBuf>, &'static str>> {
    let prompt = cx.prompt_for_paths(PathPromptOptions {
        files: !folder,
        directories: folder,
        multiple: false,
        prompt: None,
    });
    cx.spawn(async move |_| match prompt.await {
        Ok(Ok(paths)) => Ok(paths.and_then(|p| p.into_iter().next())),
        _ => Err("This desktop offers no file chooser. Type the path instead."),
    })
}

pub struct AskPath {
    who: Entity<WhoUses>,
    input: Option<Entity<InputState>>,
    text: String,
    /// What the file chooser gave; the text in the field shows it, but may have lost bytes that are not text.
    picked: Option<PathBuf>,
    problem: Option<&'static str>,
}

impl AskPath {
    pub fn new(text: String, feed: Entity<ProcessFeed>, cx: &mut Context<Self>) -> Self {
        Self {
            who: cx.new(|_| WhoUses::new("who-path", feed)),
            input: None,
            text,
            picked: None,
            problem: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let path = entered(&self.text, self.picked.as_ref());
        self.problem = path.as_ref().err().copied();
        self.who.update(cx, |who, cx| match path {
            Ok(of) => who.ask(Question::Users { of, drive: false }, cx),
            Err(_) => who.forget(cx),
        });
        cx.notify();
    }

    fn choose(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = pick(folder, cx);
        cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await;
            this.update_in(cx, |this, window, cx| {
                match chosen {
                    Ok(None) => {}
                    Ok(Some(path)) => {
                        this.text = shown(&path);
                        this.picked = Some(path);
                        if let Some(input) = &this.input {
                            let text = this.text.clone();
                            input.update(cx, |input, cx| input.set_value(text, window, cx));
                        }
                        this.look(cx);
                    }
                    Err(problem) => this.problem = Some(problem),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for AskPath {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.input.is_none() {
            let text = self.text.clone();
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("/path/to/a/file or folder")
                    .default_value(text)
            });
            cx.subscribe(&input, |this, input, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    this.text = input.read(cx).value().to_string();
                    this.problem = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.look(cx),
                _ => {}
            })
            .detach();
            self.input = Some(input);
        }
        let asked = self.who.read(cx).asked().is_some();
        let tint = theme(cx).orange;
        div()
            .flex()
            .flex_col()
            .gap(rem_px(10.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .child(field(IconName::File, self.input.as_ref(), Vec::new(), None, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(rem_px(8.))
                    .child(
                        button("who-path-file", "File…", cx)
                            .on_click(cx.listener(|this, _, window, cx| this.choose(false, window, cx))),
                    )
                    .child(
                        button("who-path-folder", "Folder…", cx)
                            .on_click(cx.listener(|this, _, window, cx| this.choose(true, window, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        button("who-path-look", "Who uses this?", cx)
                            .disabled(self.text.trim().is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.look(cx))),
                    ),
            )
            .children(self.problem.map(|p| footnote(p, cx).text_color(theme(cx).ink(tint))))
            .when(asked, |d| d.child(self.who.clone()))
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use serde_json::json;

    use super::*;

    fn entry(used: &str, kind: &str, path: &str, mount: u32) -> Entry {
        let entry = json!({"use": used, "kind": kind, "path": path, "deleted": false, "mount": mount});
        serde_json::from_value(entry).unwrap()
    }

    fn said(entries: &[Entry]) -> String {
        does(&Opened::all(entries), 0)
    }

    fn program(held: u64) -> Program {
        Program {
            held,
            ..who(u32::MAX, 1, None, &mut HashMap::new())
        }
    }

    #[test]
    fn a_shell_left_in_a_folder_is_named_for_that_because_no_open_file_would_show_it() {
        let shell = [
            entry("cwd", "folder", "/run/media/a/STICK/photos", 9),
            entry("read", "file", "/run/media/a/STICK/list.txt", 9),
        ];
        assert_eq!(said(&shell), "works in the folder “photos”, and 1 more");
    }

    #[test]
    fn what_could_lose_data_is_said_before_what_is_only_read() {
        let copy = [
            entry("read", "file", "/s/a", 9),
            entry("read", "file", "/s/b", 9),
            entry("write", "file", "/s/backup.tar", 9),
        ];
        assert_eq!(said(&copy), "writes to “backup.tar”, and 2 more");
        assert_eq!(said(&copy[..2]), "reads 2 files");
        assert_eq!(
            said(&[entry("read", "folder", "/s/photos", 9)]),
            "has open the folder “photos”"
        );
        assert_eq!(said(&[entry("program", "file", "/s/game", 9)]), "runs “game”");
        assert_eq!(said(&[entry("mapped", "file", "/s/lib.so", 9)]), "has loaded “lib.so”");
        assert_eq!(said(&[entry("root", "folder", "/", 9)]), "has open “/”");
        assert_eq!(does(&Opened::all(&copy), 40), "writes to “backup.tar”, and 42 more");
    }

    #[test]
    fn a_short_list_never_reads_as_a_whole_one() {
        assert_eq!(headline(2, true, true), "2 programs use this drive");
        assert_eq!(headline(1, true, false), "At least 1 program uses this drive");
        assert_eq!(headline(0, true, true), "No program uses this drive");
        let unsure = headline(0, true, false);
        assert!(
            !unsure.starts_with("No program"),
            "someone would pull the stick out: {unsure}"
        );
    }

    #[test]
    fn a_program_in_a_container_is_set_apart_but_a_drive_mounted_inside_is_not() {
        let inside = [PathBuf::from("/s/inner")];
        let far = [entry("write", "file", "/data/x", 70)];
        assert!(elsewhere(&far, Some(9), &inside));
        assert!(!elsewhere(
            &[entry("write", "file", "/s/inner/x", 10)],
            Some(9),
            &inside
        ));
        let both = [entry("write", "file", "/data/x", 70), entry("read", "file", "/s/x", 9)];
        assert!(
            !elsewhere(&both, Some(9), &inside),
            "one file through this mount is enough to block it"
        );
        assert!(!elsewhere(&far, None, &[]), "a device has no mount to compare with");
    }

    #[test]
    fn a_program_that_holds_kilobytes_is_not_listed_beside_one_that_holds_the_disk() {
        let gb = 1 << 30;
        let few = [program(4 * gb), program(gb), program(4096)];
        assert_eq!(first(&few, 5 * gb), 2);
        let many: Vec<Program> = (0..200).map(|_| program(gb / 200)).collect();
        assert_eq!(first(&many, gb), 1, "never an empty list under a total that matters");
        assert_eq!(
            first(&[program(0), program(0)], 0),
            2,
            "users of a drive hold no deleted space"
        );
    }

    #[test]
    fn little_found_among_some_programs_does_not_clear_the_rest() {
        assert!(little("2 MB", false, true).starts_with("Deleted files that are still open take 2 MB"));
        for none in [true, false] {
            assert!(little("2 MB", none, false).contains("programs that could be read"));
        }
    }

    #[test]
    fn a_path_is_taken_as_people_type_it() {
        let home = OsStr::new("/home/a");
        let of = |text| typed(text, Some(home));
        assert_eq!(of("  /mnt/x "), Ok("/mnt/x".into()));
        assert_eq!(of("~/Music"), Ok("/home/a/Music".into()));
        assert_eq!(of("~"), Ok("/home/a".into()));
        assert!(of("Music").is_err(), "nobody would know which folder that starts from");
        assert!(of("~bob/x").is_err());
    }

    #[test]
    fn errors_are_for_people() {
        let raw = "/mnt/x: No such file or directory (os error 2)".to_string();
        assert_eq!(plain(raw), "/mnt/x: No such file or directory");
    }

    #[test]
    fn a_long_list_of_inner_mounts_is_cut_short() {
        let mounts: Vec<PathBuf> = (0..5).map(|n| format!("/s/{n}").into()).collect();
        assert_eq!(inside(&[]), None);
        assert!(inside(&mounts[..1]).unwrap().starts_with("/s/0 is mounted"));
        assert!(inside(&mounts).unwrap().starts_with("/s/0, /s/1, /s/2 and 2 more are"));
    }

    #[gpui::test]
    fn asking_about_something_else_drops_the_answer_that_is_shown(cx: &mut TestAppContext) {
        let feed = cx.new(|_| ProcessFeed::default());
        let who = cx.new(|_| WhoUses::new("test", feed));
        let of = |path: &str| Question::Users {
            of: path.into(),
            drive: false,
        };
        who.update(cx, |who, cx| who.ask(of("/nonexistent-a"), cx));
        cx.run_until_parked();
        who.update(cx, |who, cx| {
            assert!(who.lookup.as_ref().unwrap().answer.is_some());
            who.ask(of("/nonexistent-b"), cx);
            let next = who.lookup.as_ref().unwrap();
            assert!(
                next.answer.is_none(),
                "the users of one path must not stand under another"
            );
            who.forget(cx);
            assert!(who.asked().is_none() && who.lookup.is_none());
        });
    }
}
