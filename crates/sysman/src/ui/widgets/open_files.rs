use std::path::Path;

use gpui::{
    AnyElement, App, Div, ElementId, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use gpui_component::tooltip::Tooltip;
use gpui_kit_assets::IconName;
use schema::open_files::{Entry, Held, Kind, Missed, Use};

use crate::charts::format::{bytes, thousands};
use crate::charts::trend::clock;
use crate::data::open_files::{grouped, rank, why_short};
use crate::data::startup::clean;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::hint::helper_hint;
use crate::ui::widgets::inspector::{action, actions};
use crate::ui::widgets::ring::ring;
use crate::ui::widgets::sidebar_list::more;
use crate::ui::widgets::text::caption;

/// A path as another program or disk gave it, safe to draw. Never use it to find the file again.
pub fn shown(path: &Path) -> String {
    match clean(&path.to_string_lossy()) {
        text if text.is_empty() => "(a path too long to name)".into(),
        text => text,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Opened {
    pub path: SharedString,
    pub kind: Kind,
    pub deleted: Option<bool>,
    pub uses: Vec<Use>,
    pub held: Option<u64>,
}

impl Opened {
    pub fn all<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> Vec<Self> {
        let mut out: Vec<Self> = grouped(entries)
            .into_iter()
            .map(|f| Self {
                path: shown(&f.path).into(),
                kind: f.kind,
                deleted: f.deleted,
                uses: f.uses,
                held: f.held,
            })
            .collect();
        out.sort_by(|a, b| (rank(a.kind, &a.uses), &a.path).cmp(&(rank(b.kind, &b.uses), &b.path)));
        out
    }

    pub fn held(file: &Held) -> Self {
        Self {
            path: shown(&file.path).into(),
            kind: Kind::File,
            deleted: Some(true),
            uses: Vec::new(),
            held: Some(file.held),
        }
    }

    pub fn is(&self, used: Use) -> bool {
        self.uses.contains(&used)
    }

    pub fn writes(&self) -> bool {
        self.is(Use::Write) || self.is(Use::ReadWrite)
    }

    pub fn reads(&self) -> bool {
        self.is(Use::Read) || self.is(Use::ReadWrite)
    }

    /// Only loaded as code or data: a program has hundreds of these and the user chose none of them.
    pub fn only_loaded(&self) -> bool {
        self.uses == [Use::Mapped]
    }

    pub fn name(&self) -> &str {
        match self.path.rsplit_once('/') {
            Some((_, name)) if !name.is_empty() => name,
            _ => &self.path,
        }
    }

    fn folder(&self) -> Option<SharedString> {
        match self.path.rsplit_once('/')? {
            (_, "") => None,
            ("", _) => Some("/".into()),
            (folder, _) => Some(folder.to_owned().into()),
        }
    }

    fn how(&self) -> String {
        match (self.deleted, self.held) {
            (Some(true), Some(held)) => return bytes(held as f64),
            (Some(true), None) => return "size not known".into(),
            _ => {}
        }
        let how = match self.kind {
            _ if self.is(Use::Cwd) => "works here",
            Kind::Folder if self.is(Use::Root) => "its root",
            Kind::Folder => "has it open",
            _ if self.reads() && self.writes() => "reads and writes",
            _ if self.writes() => "writes",
            _ if self.reads() => "reads",
            _ if self.is(Use::Program) => "its program",
            _ if self.is(Use::Handle) => "has it open",
            _ => "loaded",
        };
        match self.deleted {
            None => format!("{how}, perhaps deleted"),
            Some(_) => how.into(),
        }
    }
}

pub fn files(
    id: &str,
    files: &[&Opened],
    count: usize,
    on_more: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let left = files.len().saturating_sub(count);
    div()
        .flex()
        .flex_col()
        .gap(rem_px(5.))
        .children(files.iter().take(count).enumerate().map(|(i, f)| {
            let id = ElementId::NamedInteger(SharedString::from(id.to_owned()), i as u64);
            file(id, f, cx)
        }))
        .when(left > 0, |d| {
            let id = SharedString::from(format!("{id}-more"));
            d.child(
                more(id, format!("Show {} more", thousands(left as i64)), cx)
                    .on_click(move |_, window, cx| on_more(window, cx)),
            )
        })
}

fn file(id: ElementId, file: &Opened, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    let full = file.path.clone();
    div()
        .id(id)
        .flex()
        .flex_col()
        .px(rem_px(8.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(rem_px(8.))
                .text_size(t.caption)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .child(file.name().to_owned()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(t.text_secondary)
                        .font_features(t.numbers.clone())
                        .child(file.how()),
                ),
        )
        .children(file.folder().map(|folder| {
            caption(folder, cx)
                .text_color(t.text_tertiary)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_start()
        }))
        .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
}

pub fn program(
    id: impl Into<ElementId>,
    icon: AnyElement,
    name: impl Into<SharedString>,
    who: impl Into<SharedString>,
    does: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    let line = div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(9.))
        .px(rem_px(8.))
        .py(rem_px(4.))
        .rounded(rem_px(6.))
        .cursor_pointer()
        .hover(|d| d.bg(t.card_hover))
        .child(icon)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap(rem_px(6.))
                        .text_size(t.caption)
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(t.weight_medium)
                                .child(name.into()),
                        )
                        .child(
                            caption(who, cx)
                                .flex_shrink_0()
                                .text_color(t.text_tertiary)
                                .font_features(t.numbers.clone()),
                        ),
                )
                .child(caption(does, cx).truncate()),
        );
    ring(line, t.blue)
}

/// Why a list may be short. Empty only when everything was read.
pub fn limits(id: impl Into<ElementId>, missed: &Missed, others: Option<&str>, cx: &App) -> Vec<AnyElement> {
    let mut id = Some(id.into());
    why_short(missed, others)
        .into_iter()
        .map(|short| match short.helper.then(|| id.take()).flatten() {
            Some(id) => helper_hint(id, short.line, cx).into_any_element(),
            None => caption(short.line, cx).into_any_element(),
        })
        .collect()
}

pub fn whole(missed: &Missed) -> bool {
    *missed == Missed::default()
}

pub fn look_again(
    id: impl Into<ElementId>,
    at: f64,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    actions()
        .child(action(id, IconName::RefreshCw, "Look again").on_click(move |_, window, cx| on_click(window, cx)))
        .child(div().flex_1())
        .child(caption(clock(at, "As it was at %H:%M:%S"), cx).font_features(theme(cx).numbers.clone()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn entry(used: &str, kind: &str, path: &str) -> Entry {
        serde_json::from_value(json!({"use": used, "kind": kind, "path": path, "deleted": false})).unwrap()
    }

    #[test]
    fn a_file_opened_many_times_is_one_line_that_says_all_it_is_used_for() {
        let entries = [
            entry("read", "file", "/a/film.mkv"),
            entry("read", "file", "/a/film.mkv"),
            entry("write", "file", "/a/film.mkv"),
        ];
        let lines = Opened::all(&entries);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].how(), "reads and writes");
        assert_eq!(
            (lines[0].name(), lines[0].folder().as_deref()),
            ("film.mkv", Some("/a"))
        );
    }

    #[test]
    fn two_deleted_files_of_one_name_both_count() {
        let gone = |ino: u64| Entry {
            deleted: Some(true),
            ino: Some(ino),
            held: Some(ino),
            ..entry("write", "file", "/log")
        };
        let lines = Opened::all(&[gone(1), gone(2)]);
        assert_eq!(lines.len(), 2, "a log rotated twice holds the space of both");
    }

    #[test]
    fn what_the_user_works_on_comes_before_what_every_program_has() {
        let entries = [
            entry("root", "folder", "/"),
            entry("program", "file", "/usr/bin/vim"),
            entry("cwd", "folder", "/home"),
            entry("mapped", "file", "/a-library.so"),
            entry("write", "file", "/home/letter.txt"),
        ];
        let lines = Opened::all(&entries);
        let order: Vec<&str> = lines.iter().map(|l| l.path.as_ref()).collect();
        assert_eq!(
            order,
            ["/home/letter.txt", "/home", "/usr/bin/vim", "/", "/a-library.so"]
        );
    }

    #[test]
    fn a_name_cannot_forge_a_line_or_turn_the_text_around() {
        let text = shown(Path::new("/x/invoice\u{202e}fdp.exe\nroot"));
        assert!(!text.contains(['\n', '\u{202e}']), "{text:?}");
        assert!(!shown(Path::new("")).is_empty(), "the kernel cannot name every path");
    }
}
