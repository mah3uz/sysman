use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use gpui::App;
use gpui::{AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, div};

use super::model::{arrange, folder_of};
use crate::charts::format::bytes;
use crate::data::find_files::{EntryKind, Hit, Order};
use crate::screens::disk_map::{mark, modified_text, now_s};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::table::{self, State, absent_because, number, text};

const ICON: f32 = 16.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Col {
    Name,
    Folder,
    Size,
    Changed,
    Owner,
}

impl Col {
    pub const ALL: [Col; 5] = [Self::Name, Self::Folder, Self::Size, Self::Changed, Self::Owner];
}

impl table::Col for Col {
    fn key(self) -> &'static str {
        self.label()
    }

    fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Folder => "Folder",
            Self::Size => "Size",
            Self::Changed => "Changed",
            Self::Owner => "Owner",
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::Name => 240.,
            Self::Folder => 200.,
            Self::Size => 90.,
            Self::Changed => 120.,
            Self::Owner => 100.,
        }
    }

    fn share(self) -> f32 {
        match self {
            Self::Name => 3.,
            Self::Folder => 4.,
            _ => 0.,
        }
    }

    fn numeric(self) -> bool {
        matches!(self, Self::Size | Self::Changed)
    }

    fn leads(self) -> bool {
        self == Self::Name
    }
}

/// The order that keeps the first rows of a list sorted by `col`; `None` where any will do.
pub fn order_of(col: Col) -> Option<Order> {
    match col {
        Col::Name => Some(Order::Name),
        Col::Size => Some(Order::Largest),
        Col::Changed => Some(Order::Newest),
        Col::Folder | Col::Owner => None,
    }
}

pub fn changed(hit: &Hit) -> String {
    let at = hit
        .modified
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    modified_text(at, now_s())
}

pub fn owner(uid: u32, people: &HashMap<u32, String>) -> SharedString {
    people
        .get(&uid)
        .map_or_else(|| format!("user {uid}").into(), |name| name.clone().into())
}

pub struct Files {
    pub hits: Vec<Arc<Hit>>,
    pub sort: (Col, bool),
    pub selected: Option<PathBuf>,
    pub people: Rc<HashMap<u32, String>>,
}

impl Files {
    pub fn new(sort: (Col, bool)) -> Self {
        Self {
            hits: Vec::new(),
            sort,
            selected: None,
            people: Rc::default(),
        }
    }

    pub fn show(&mut self, hits: &[Arc<Hit>]) {
        self.hits = hits.to_vec();
        self.arrange();
    }

    pub fn arrange(&mut self) {
        arrange(&mut self.hits, self.sort, &self.people);
    }

    pub fn chosen(&self) -> Option<&Arc<Hit>> {
        let path = self.selected.as_ref()?;
        self.hits.iter().find(|h| h.path == *path)
    }
}

impl table::Rows for Files {
    type Col = Col;
    type Key = PathBuf;

    fn count(&self) -> usize {
        self.hits.len()
    }

    fn key(&self, row: usize) -> Option<PathBuf> {
        self.hits.get(row).map(|h| h.path.clone())
    }

    fn selected(&self) -> Option<PathBuf> {
        self.selected.clone()
    }

    fn select(&mut self, key: Option<PathBuf>) {
        self.selected = key;
    }

    fn sort(&self) -> (Col, bool) {
        self.sort
    }

    fn set_sort(&mut self, sort: (Col, bool)) {
        self.sort = sort;
        self.arrange();
    }

    fn name(&self, row: usize, _: &App) -> String {
        let Some(hit) = self.hits.get(row) else {
            return String::new();
        };
        let (name, folder) = (hit.name(), folder_of(&hit.path));
        match hit.kind {
            Some(EntryKind::Folder) => format!("{name}, a folder in {folder}"),
            _ => format!("{name}, {}, in {folder}", bytes(hit.size as f64)),
        }
    }

    fn cell(&self, row: usize, col: Col, cx: &mut Context<State<Self>>) -> AnyElement {
        let Some(hit) = self.hits.get(row) else {
            return div().into_any_element();
        };
        let quiet = theme(cx).text_secondary;
        let folder = hit.kind == Some(EntryKind::Folder);
        match col {
            Col::Name => {
                let name = hit.name();
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(8.))
                    .min_w_0()
                    .child(mark(&name, folder, cx).size(rem_px(ICON)).flex_shrink_0())
                    .child(div().min_w_0().truncate().child(name))
                    .into_any_element()
            }
            Col::Folder => div()
                .w_full()
                .overflow_hidden()
                .whitespace_nowrap()
                // its end is what tells one folder from another
                .text_ellipsis_start()
                .text_color(quiet)
                .child(folder_of(&hit.path))
                .into_any_element(),
            Col::Size if folder => absent_because(row, col, "What a folder holds is not added up here", cx),
            Col::Size => number(bytes(hit.size as f64), cx),
            Col::Changed => div()
                .w_full()
                .text_color(quiet)
                .child(number(changed(hit), cx))
                .into_any_element(),
            Col::Owner => text(owner(hit.owner, &self.people), quiet),
        }
    }

    fn empty(&self) -> &'static str {
        ""
    }
}
