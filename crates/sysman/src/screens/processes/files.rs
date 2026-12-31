use std::collections::{HashMap, HashSet};

use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, Focusable, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, Styled, Window, div,
};
use gpui_component::input::{InputEvent, InputState};
use gpui_kit_assets::IconName;
use schema::open_files::{Answer, Entry, Kind};

use super::Key;
use crate::charts::format::thousands;
use crate::data::lookup::Lookup;
use crate::data::open_files::{Found, open_of};
use crate::ui::context::Subject;
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::rem_px;
use crate::ui::views::View;
use crate::ui::widgets::fold::fold;
use crate::ui::widgets::hint::helper_hint;
use crate::ui::widgets::inspector::{action, actions, section};
use crate::ui::widgets::open_files::{Opened, files, limits, look_again};
use crate::ui::widgets::state;
use crate::ui::widgets::text::{caption_said, footnote_said};
use crate::ui::widgets::toolbar::search_field;

const FIRST: usize = 12;
const MORE: usize = 100;
/// More lines than this do not fit beside the rest of the inspector, so they get a filter.
const LONG: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Group {
    Files,
    Deleted,
    Devices,
    Sockets,
    Loaded,
    Other,
}

impl Group {
    const ALL: [Group; 6] = [
        Self::Files,
        Self::Deleted,
        Self::Devices,
        Self::Sockets,
        Self::Loaded,
        Self::Other,
    ];

    fn of(file: &Opened) -> Self {
        match file.kind {
            Kind::File if file.deleted == Some(true) => Self::Deleted,
            Kind::File if file.only_loaded() => Self::Loaded,
            Kind::File | Kind::Folder => Self::Files,
            Kind::Device => Self::Devices,
            Kind::Socket => Self::Sockets,
            Kind::Pipe | Kind::Memory | Kind::Anon => Self::Other,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Files => "Files and folders",
            Self::Deleted => "Deleted, still taking space",
            Self::Devices => "Devices",
            Self::Sockets => "Connections",
            Self::Loaded => "Libraries and loaded files",
            Self::Other => "Pipes and memory",
        }
    }

    /// Their names are only numbers, so the count is all there is to say.
    fn note(self) -> Option<&'static str> {
        match self {
            Self::Sockets => Some("To other programs on this computer and to the network."),
            Self::Other => Some("For talking to other programs and to itself; they take no disk space."),
            Self::Deleted => Some("The space comes back when the program closes them."),
            _ => None,
        }
    }

    fn named(self) -> bool {
        !matches!(self, Self::Sockets | Self::Other)
    }
}

struct Listed {
    files: Vec<(Group, Opened)>,
    found: Found<Answer>,
}

fn list(found: Found<Answer>) -> Listed {
    let entries: Vec<&Entry> = found.answer.processes.iter().flat_map(|p| &p.entries).collect();
    let lines = Opened::all(entries).into_iter();
    Listed {
        files: lines.map(|f| (Group::of(&f), f)).collect(),
        found,
    }
}

impl Listed {
    fn matching(&self, group: Group, filter: &str) -> Vec<&Opened> {
        let filter = filter.to_lowercase();
        let of = self.files.iter().filter(|(g, _)| *g == group);
        of.map(|(_, f)| f)
            .filter(|f| filter.is_empty() || (group.named() && f.path.to_lowercase().contains(&filter)))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Of {
    pub key: Key,
    pub comm: String,
    pub theirs: bool,
}

/// What the selected process has open, read only while this is unfolded.
pub struct OpenFiles {
    of: Option<Of>,
    open: bool,
    lookup: Option<Lookup<Listed>>,
    folded: HashSet<Group>,
    counts: HashMap<Group, usize>,
    filter: Option<Entity<InputState>>,
}

impl OpenFiles {
    pub fn new() -> Self {
        Self {
            of: None,
            open: false,
            lookup: None,
            folded: HashSet::from([Group::Devices, Group::Sockets, Group::Loaded, Group::Other]),
            counts: HashMap::new(),
            filter: None,
        }
    }

    pub fn aim(&mut self, of: Option<Of>, cx: &mut Context<Self>) {
        if self.of == of {
            return;
        }
        self.of = of;
        self.lookup = None;
        self.counts.clear();
        self.filter = None;
        self.look(cx);
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        self.lookup = None;
        if let Some(Of { key: (pid, start), .. }) = self.of.as_ref().filter(|_| self.open) {
            let (pid, start) = (*pid, *start);
            let work = move |cancel: &_| open_of(pid, start, cancel).map(list);
            self.lookup = Some(Lookup::start(work, |this: &mut Self| &mut this.lookup, cx));
        }
        cx.notify();
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        self.look(cx);
    }

    fn toggle_group(&mut self, group: Group, cx: &mut Context<Self>) {
        if !self.folded.remove(&group) {
            self.folded.insert(group);
        }
        cx.notify();
    }

    pub fn typing(&self, window: &Window, cx: &App) -> bool {
        let filter = self.filter.as_ref();
        filter.is_some_and(|f| f.read(cx).focus_handle(cx).is_focused(window))
    }

    fn filter_text(&self, cx: &App) -> String {
        let filter = self.filter.as_ref();
        filter.map_or_else(String::new, |f| f.read(cx).value().trim().to_owned())
    }

    fn ensure_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let long = self.lookup.as_ref().and_then(Lookup::found);
        if self.filter.is_some() || long.is_none_or(|l| l.files.len() <= LONG) {
            return;
        }
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter by name or folder"));
        cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        self.filter = Some(filter);
    }

    fn answer(&self, cx: &Context<Self>) -> Div {
        let body = div().flex().flex_col().gap(rem_px(8.));
        let Some(answer) = self.lookup.as_ref().and_then(|l| l.answer.as_ref()) else {
            return body.child(state::reading("Reading what it has open…", cx));
        };
        let again = look_again("open-files-again", answer.at, self.on(|this, cx| this.look(cx), cx), cx);
        let listed = match &answer.result {
            Ok(listed) => listed,
            Err(why) if self.of.as_ref().is_some_and(|of| of.theirs) => {
                return body
                    .child(helper_hint(
                        "open-files-enable",
                        format!("Another user's open files can't be seen. {why}."),
                        cx,
                    ))
                    .child(again);
            }
            Err(why) => return body.child(footnote_said(format!("{why}."), cx)).child(again),
        };
        let filter = self.filter_text(cx);
        let groups: Vec<AnyElement> = Group::ALL
            .into_iter()
            .filter_map(|group| self.group(group, listed, &filter, cx))
            .collect();
        let none = groups.is_empty().then(|| match filter.is_empty() {
            true => footnote_said("It has nothing open.", cx),
            false => footnote_said("Nothing it has open matches the filter.", cx),
        });
        let missed = &listed.found.answer.missed;
        let cut = listed.found.answer.total.map(|total| {
            let left = total.saturating_sub(
                listed
                    .found
                    .answer
                    .processes
                    .iter()
                    .map(|p| p.entries.len() as u64)
                    .sum(),
            );
            caption_said(format!("{} more are not listed.", thousands(left as i64)), cx)
        });
        body.children(self.filter.as_ref().map(|input| {
            div()
                .flex()
                .flex_row()
                .child(search_field(Some(input), Vec::new(), None, cx))
        }))
        .children(none)
        .child(div().flex().flex_col().gap(rem_px(4.)).children(groups))
        .children(cut)
        .children(limits("open-files-limits", missed, listed.found.others.as_deref(), cx))
        .child(again)
    }

    fn group(&self, group: Group, listed: &Listed, filter: &str, cx: &Context<Self>) -> Option<AnyElement> {
        let lines = listed.matching(group, filter);
        if lines.is_empty() {
            return None;
        }
        let open = !filter.is_empty() || !self.folded.contains(&group);
        let label = format!("{} · {}", group.label(), thousands(lines.len() as i64));
        let head = fold(
            ("open-files-group", group as usize),
            label,
            open,
            self.on(move |this, cx| this.toggle_group(group, cx), cx),
        );
        let part = div().flex().flex_col().gap(rem_px(3.)).child(head);
        if !open {
            return Some(part.into_any_element());
        }
        let note = group.note().map(|note| caption_said(note, cx).px(rem_px(8.)));
        let list = group.named().then(|| {
            let count = self.counts.get(&group).copied().unwrap_or(FIRST);
            let more = self.on(
                move |this, cx| {
                    *this.counts.entry(group).or_insert(FIRST) += MORE;
                    cx.notify();
                },
                cx,
            );
            files(&format!("open-files-{}", group as usize), &lines, count, more, cx)
        });
        let network = self.of.as_ref().filter(|_| group == Group::Sockets).map(|of| {
            let subject = Subject::Process {
                comm: of.comm.clone(),
                instance: Some(of.key),
            };
            actions().child(
                action("open-files-network", IconName::Network, "Show its network connections")
                    .on_click(move |_, _, cx| navigate(Tab::Network, View::Connections, subject.clone().into(), cx)),
            )
        });
        Some(part.children(note).children(list).children(network).into_any_element())
    }

    fn on(
        &self,
        act: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let this = cx.weak_entity();
        move |_, cx| {
            this.update(cx, |this, cx| act(this, cx)).ok();
        }
    }
}

impl Render for OpenFiles {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_filter(window, cx);
        let found = self.lookup.as_ref().and_then(Lookup::found);
        let label = found.map_or_else(
            || "What it has open".to_owned(),
            |l| format!("What it has open · {}", thousands(l.files.len() as i64)),
        );
        section(IconName::FolderOpen, "Open files", cx)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" && this.typing(window, cx) && !this.filter_text(cx).is_empty() {
                    if let Some(filter) = &this.filter {
                        filter.update(cx, |f, cx| f.set_value("", window, cx));
                    }
                    cx.stop_propagation();
                }
            }))
            .child(fold(
                "open-files",
                label,
                self.open,
                self.on(|this, cx| this.toggle(cx), cx),
            ))
            .children(self.open.then(|| self.answer(cx)))
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use serde_json::json;

    use super::*;

    fn listed(entries: serde_json::Value) -> Listed {
        let answer = json!({
            "processes": [{"pid": 1, "start_ticks": 1, "entries": entries}],
            "unread": 0, "unreached": 0, "unchecked": 0, "hidden": false
        });
        list(Found {
            answer: serde_json::from_value(answer).unwrap(),
            others: None,
        })
    }

    #[test]
    fn a_document_is_not_buried_under_the_libraries_that_were_loaded_with_it() {
        let l = listed(json!([
            {"use": "mapped", "kind": "file", "path": "/usr/lib/libc.so.6", "deleted": false},
            {"use": "read", "kind": "file", "path": "/home/a/letter.odt", "deleted": false},
            {"use": "mapped", "kind": "file", "path": "/home/a/letter.odt", "deleted": false},
            {"use": "write", "kind": "file", "path": "/tmp/big", "deleted": true, "held": 5},
            {"use": "readwrite", "kind": "socket", "path": "socket:[77]", "deleted": false},
            {"use": "readwrite", "kind": "device", "path": "/dev/snd/pcm", "deleted": false},
        ]));
        let paths = |g| -> Vec<String> { l.matching(g, "").iter().map(|f| f.path.to_string()).collect() };
        assert_eq!(paths(Group::Files), ["/home/a/letter.odt"]);
        assert_eq!(paths(Group::Loaded), ["/usr/lib/libc.so.6"]);
        assert_eq!(paths(Group::Deleted), ["/tmp/big"]);
        assert_eq!(paths(Group::Devices), ["/dev/snd/pcm"]);
        assert_eq!(l.matching(Group::Files, "LETTER").len(), 1, "a filter ignores case");
        assert!(
            l.matching(Group::Sockets, "7").is_empty(),
            "a socket's number is not shown, so it cannot match"
        );
    }

    #[gpui::test]
    fn nothing_is_read_until_the_section_is_opened_and_a_new_selection_starts_over(cx: &mut TestAppContext) {
        let of = |pid| {
            Some(Of {
                key: (pid, 1),
                comm: "a".into(),
                theirs: false,
            })
        };
        let section = cx.new(|_| OpenFiles::new());
        section.update(cx, |s, cx| {
            s.aim(of(u32::MAX), cx);
            assert!(s.lookup.is_none(), "folded, so nobody asked");
            s.toggle(cx);
            assert!(s.lookup.is_some());
        });
        cx.run_until_parked();
        section.update(cx, |s, cx| {
            assert!(s.lookup.as_ref().unwrap().answer.is_some());
            s.aim(of(u32::MAX - 1), cx);
            let next = s.lookup.as_ref().unwrap();
            assert!(
                next.answer.is_none(),
                "one process's files must not stand under another"
            );
            s.aim(None, cx);
            assert!(s.lookup.is_none(), "nothing is selected, so nothing is read");
        });
    }
}
