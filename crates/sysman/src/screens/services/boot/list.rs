use std::cmp::Reverse;

use gpui::App;
use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div};
use gpui_kit_assets::IconName;

use super::super::list::Kind;
pub use super::said::display_name;
use super::said::time;
use crate::data::boot::{Activation, Boot, Link};
use crate::data::desktop::Who;
use crate::data::why::unescape;
use crate::screens::processes::Icons;
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::app_icon::{RowLooks, card};
use crate::ui::widgets::mark::badge_said;
use crate::ui::widgets::table::{self, absent_because, number};
use crate::ui::widgets::timeline::{Span, spans};

pub fn kind(name: &str) -> Kind {
    Kind::of(name.rsplit_once('.').map_or("", |(_, k)| k))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Show {
    #[default]
    All,
    Chain,
    Unfinished,
}

impl Show {
    pub const ALL: [Show; 3] = [Self::All, Self::Chain, Self::Unfinished];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Chain => "Critical chain",
            Self::Unfinished => "Not finished",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::All => IconName::List,
            Self::Chain => IconName::Waypoints,
            Self::Unfinished => IconName::Clock,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Filter {
    pub show: Show,
    pub kind: Option<Kind>,
    pub query: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Axis {
    pub from: i64,
    pub to: i64,
    pub zero: i64,
}

impl Axis {
    pub fn new(boot: &Boot, whole: bool) -> Self {
        let first = boot.units.iter().map(|u| u.start_us).min();
        let zero = boot.phases.first().map(|p| p.start_us).or(first).unwrap_or(0);
        let last = boot.phases.last();
        let services = first.into_iter().chain(last.map(|p| p.start_us)).min();
        let end = last.and_then(|p| Some(p.start_us + p.length_us? as i64));
        let seen = boot.units.iter().map(|u| u.start_us + u.length_us.unwrap_or(0) as i64);
        Self {
            from: if whole {
                zero
            } else {
                services.unwrap_or(zero).max(zero)
            },
            to: end.or(seen.max()).unwrap_or(zero),
            zero,
        }
    }

    pub fn at(&self, us: i64) -> f32 {
        let length = (self.to - self.from).max(1) as f64;
        ((us - self.from) as f64 / length).clamp(0., 1.) as f32
    }

    pub fn bar(&self, start_us: i64, length_us: Option<u64>) -> (f32, f32) {
        let end = length_us.map_or(self.to, |us| start_us.saturating_add(us as i64));
        (self.at(start_us), self.at(end))
    }

    pub fn since(&self, us: i64) -> String {
        time((us - self.zero).max(0) as u64)
    }

    pub fn seconds(&self) -> (f64, f64) {
        let at = |us: i64| (us - self.zero) as f64 / 1e6;
        (at(self.from), at(self.to))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Col {
    Name,
    When,
    Began,
    Took,
}

impl Col {
    const ALL: [Col; 4] = [Self::Name, Self::When, Self::Began, Self::Took];
    const NEEDED: [Col; 4] = [Self::Name, Self::Took, Self::When, Self::Began];

    pub fn fitting(room: f32) -> Vec<Col> {
        table::fitting(&Self::ALL, &Self::NEEDED, 2, room)
    }
}

impl table::Col for Col {
    fn key(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::When => "when",
            Self::Began => "began",
            Self::Took => "took",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::When => "When",
            Self::Began => "Began at",
            Self::Took => "Took",
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::Name => 230.,
            Self::When => 100.,
            Self::Began => 86.,
            Self::Took => 80.,
        }
    }

    fn share(self) -> f32 {
        match self {
            Self::Name => 0.4,
            Self::When => 1.,
            _ => 0.,
        }
    }

    fn numeric(self) -> bool {
        matches!(self, Self::Began | Self::Took)
    }

    fn leads(self) -> bool {
        self == Self::Name
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Counts {
    pub show: [usize; 3],
    pub kinds: usize,
    pub kind: [usize; 8],
}

pub struct UnitRows {
    pub looks: RowLooks<usize>,
    pub units: Vec<Activation>,
    pub chain: Vec<Link>,
    pub axis: Axis,
    pub filter: Filter,
    pub selected: Option<String>,
    pub sort: (Col, bool),
    pub shown: Vec<usize>,
    pub counts: Counts,
}

impl UnitRows {
    pub fn new(filter: Filter, selected: Option<String>) -> Self {
        Self {
            looks: RowLooks::default(),
            units: Vec::new(),
            chain: Vec::new(),
            axis: Axis::default(),
            filter,
            selected,
            sort: (Col::Took, true),
            shown: Vec::new(),
            counts: Counts::default(),
        }
    }

    pub fn in_chain(&self, name: &str) -> bool {
        self.chain.iter().any(|l| l.name == name)
    }

    fn takes(&self, f: &Filter, u: &Activation) -> bool {
        let query = f.query.trim().to_lowercase();
        let shown = match f.show {
            Show::All => true,
            Show::Chain => self.in_chain(&u.name),
            Show::Unfinished => u.length_us.is_none(),
        };
        shown && f.kind.is_none_or(|k| k == kind(&u.name)) && unescape(&u.name).to_lowercase().contains(&query)
    }

    pub fn rebuild(&mut self) {
        self.looks = RowLooks::default();
        let of = |f: &Filter| self.units.iter().filter(|u| self.takes(f, u)).count();
        let plain = Filter {
            query: String::new(),
            ..self.filter.clone()
        };
        let by_kind = |kind| of(&Filter { kind, ..plain.clone() });
        let counts = Counts {
            show: Show::ALL.map(|show| of(&Filter { show, ..plain.clone() })),
            kinds: by_kind(None),
            kind: Kind::ALL.map(|k| by_kind(Some(k))),
        };
        let mut shown: Vec<usize> = (0..self.units.len())
            .filter(|i| self.takes(&self.filter, &self.units[*i]))
            .collect();
        let (col, descending) = self.sort;
        // one that is not finished has taken longest so far
        let took = |i: &usize| self.units[*i].length_us.unwrap_or(u64::MAX);
        match (col, descending) {
            (Col::Name, _) => shown.sort_by_cached_key(|i| display_name(&self.units[*i].name).to_lowercase()),
            (Col::Took, true) => shown.sort_by_key(|i| Reverse(took(i))),
            (Col::Took, false) => shown.sort_by_key(took),
            _ => shown.sort_by_key(|i| self.units[*i].start_us),
        }
        if descending && col != Col::Took {
            shown.reverse();
        }
        self.shown = shown;
        self.counts = counts;
    }

    pub fn row(&self, row: usize) -> Option<&Activation> {
        self.units.get(*self.shown.get(row)?)
    }

    pub fn get(&self, name: &str) -> Option<&Activation> {
        self.units.iter().find(|u| u.name == name)
    }

    pub fn row_of(&self, name: &str) -> Option<usize> {
        self.shown.iter().position(|i| self.units[*i].name == name)
    }

    pub fn colour(&self, u: &Activation, t: &Theme) -> gpui::Hsla {
        match u.length_us {
            None => t.teal,
            _ if self.in_chain(&u.name) => t.blue,
            _ => t.text_secondary,
        }
    }
}

const ICON: f32 = 18.;

impl table::Rows for UnitRows {
    type Col = Col;
    type Key = String;

    fn count(&self) -> usize {
        self.shown.len()
    }

    fn key(&self, row: usize) -> Option<String> {
        self.row(row).map(|u| u.name.clone())
    }

    fn selected(&self) -> Option<String> {
        self.selected.clone()
    }

    fn select(&mut self, key: Option<String>) {
        self.selected = key;
    }

    fn sort(&self) -> (Col, bool) {
        self.sort
    }

    fn set_sort(&mut self, sort: (Col, bool)) {
        self.sort = sort;
        self.rebuild();
    }

    fn name(&self, row: usize, _: &App) -> String {
        let Some(u) = self.row(row) else {
            return String::new();
        };
        let took = u.length_us.map(time);
        let took = took.map_or_else(|| "not finished".into(), |took| format!("took {took}"));
        let chain = if self.in_chain(&u.name) {
            ", in the critical chain"
        } else {
            ""
        };
        let name = display_name(&u.name);
        format!("{name}, began at {}, {took}{chain}", self.axis.since(u.start_us))
    }

    fn cell(&self, row: usize, col: Col, cx: &mut Context<table::State<Self>>) -> AnyElement {
        let Some(u) = self.row(row) else {
            return div().into_any_element();
        };
        let t = theme(cx);
        let took = u.length_us.map(time);
        match col {
            Col::Name => {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(6.))
                    .min_w_0()
                    .child(card(
                        self.looks.of(row, Who::Unit(&u.name), &Icons::index(cx)),
                        kind(&u.name).icon(),
                        ICON,
                    ))
                    .child(div().min_w_0().truncate().child(display_name(&u.name)))
                    .children(self.in_chain(&u.name).then(|| {
                        badge_said("chain", "The end of the start waited for this", t.blue, cx).flex_shrink_0()
                    }))
                    .into_any_element()
            }
            Col::When => {
                let (from, to) = self.axis.bar(u.start_us, u.length_us);
                let took = took.map_or_else(|| "not finished".into(), |took| format!("took {took}"));
                let span = Span {
                    from,
                    to,
                    colour: self.colour(u, t),
                    tip: format!(
                        "{} · began at {}, {took}",
                        unescape(&u.name),
                        self.axis.since(u.start_us)
                    )
                    .into(),
                };
                spans(&format!("boot-bar-{row}"), [span], cx).into_any_element()
            }
            Col::Began => number(self.axis.since(u.start_us), cx),
            Col::Took => took.map_or_else(|| absent_because(row, col, "not finished", cx), |took| number(took, cx)),
        }
    }

    fn empty(&self) -> &'static str {
        "No unit was started"
    }
}
