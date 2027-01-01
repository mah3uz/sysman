use gpui::App;
use std::cmp::Ordering;
use std::collections::HashSet;

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div};
use gpui_kit_assets::IconName;

use crate::charts::trend::clock;
use crate::data::desktop::{Program, Who};
use crate::data::startup::{self, Item, Kind, Marks, OWNERSHIP, Owner, Set, Unreadable, clean};
use crate::data::why::unescape;
use crate::screens::processes::Icons;
use crate::screens::processes::wall_clock;
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::app_icon::{RowLooks, card, no_app_icon};
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, status};
use crate::ui::widgets::table::{self, number, text};
use crate::ui::widgets::text::exact;

#[derive(Debug, Clone, PartialEq)]
pub enum What {
    Item(Item),
    Unread(Unreadable),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub what: What,
    pub of: For,
    pub new: bool,
    pub expected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Show {
    #[default]
    All,
    New,
    Unpackaged,
    Changed,
    Expected,
    Off,
    Unread,
}

impl Show {
    pub const ALL: [Show; 7] = [
        Self::All,
        Self::New,
        Self::Unpackaged,
        Self::Changed,
        Self::Expected,
        Self::Off,
        Self::Unread,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::New => "New",
            Self::Unpackaged => "Not from a package",
            Self::Changed => "Changed",
            Self::Expected => "Expected",
            Self::Off => "Off",
            Self::Unread => "Not read",
        }
    }

    pub fn note(self) -> Option<&'static str> {
        match self {
            Self::New => Some("Since you last looked"),
            Self::Changed => Some("Since it was installed"),
            _ => None,
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::All => IconName::List,
            Self::New => IconName::Plus,
            Self::Unpackaged => IconName::User,
            Self::Changed => IconName::Pencil,
            Self::Expected => IconName::CircleCheck,
            Self::Off => IconName::CircleSlash,
            Self::Unread => IconName::Lock,
        }
    }
}

pub const KINDS: [Option<Kind>; 11] = [
    None,
    Some(Kind::Unit),
    Some(Kind::Timer),
    Some(Kind::DropIn),
    Some(Kind::Cron),
    Some(Kind::Autostart),
    Some(Kind::Shell),
    Some(Kind::Preload),
    Some(Kind::Udev),
    Some(Kind::Modules),
    Some(Kind::SshKey),
];

pub fn kinds(kind: Option<Kind>) -> &'static str {
    match kind {
        None => "All kinds",
        Some(Kind::Unit) => "Services",
        Some(Kind::Timer) => "Timers",
        Some(Kind::DropIn) => "Service changes",
        Some(Kind::Cron) => "Cron jobs",
        Some(Kind::Autostart) => "Desktop autostart",
        Some(Kind::Shell) => "Shell start-up",
        Some(Kind::Preload) => "Preloaded libraries",
        Some(Kind::Udev) => "Device rules",
        Some(Kind::Modules) => "Kernel modules",
        Some(Kind::SshKey) => "SSH keys",
    }
}

pub fn noun(kind: Kind) -> &'static str {
    match kind {
        Kind::Unit => "Service",
        Kind::Timer => "Timer",
        Kind::DropIn => "Service change",
        Kind::Cron => "Cron job",
        Kind::Autostart => "Desktop autostart",
        Kind::Shell => "Shell start-up",
        Kind::Preload => "Preloaded library",
        Kind::Udev => "Device rule",
        Kind::Modules => "Kernel module",
        Kind::SshKey => "SSH key",
    }
}

pub fn icon(kind: Option<Kind>) -> IconName {
    match kind {
        None => IconName::List,
        Some(Kind::Unit) => IconName::Layers,
        Some(Kind::Timer) => IconName::Timer,
        Some(Kind::DropIn) => IconName::SlidersHorizontal,
        Some(Kind::Cron) => IconName::Calendar,
        Some(Kind::Autostart) => IconName::AppWindow,
        Some(Kind::Shell) => IconName::SquareTerminal,
        Some(Kind::Preload) => IconName::Blocks,
        Some(Kind::Udev) => IconName::Usb,
        Some(Kind::Modules) => IconName::CircuitBoard,
        Some(Kind::SshKey) => IconName::KeyRound,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum For {
    #[default]
    Anyone,
    System,
    User,
    Others,
}

impl For {
    pub const ALL: [For; 4] = [Self::Anyone, Self::System, Self::User, Self::Others];

    pub fn label(self) -> &'static str {
        match self {
            Self::Anyone => "Anyone",
            Self::System => "System",
            Self::User => "User",
            Self::Others => "Other users",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Anyone => IconName::List,
            Self::System => IconName::Laptop,
            Self::User => IconName::AppWindow,
            Self::Others => IconName::User,
        }
    }

    /// A crontab without a path is the user's own.
    fn of(item: &Item, home: &std::path::Path) -> Self {
        let own = item.user_manager
            || matches!(item.kind, Kind::Autostart | Kind::SshKey)
            || !item.path.is_absolute()
            || item.path.starts_with(home);
        match own {
            _ if item.of_others() => Self::Others,
            true => Self::User,
            false => Self::System,
        }
    }
}

impl Row {
    /// The unit or the program that starts, where it is one.
    pub fn who(&self) -> Option<Who<'_>> {
        let item = self.item()?;
        match item.kind {
            Kind::Unit | Kind::Timer => item.id.rsplit_once(':').map(|(_, name)| Who::Unit(name)),
            Kind::Cron | Kind::Autostart => Program::run_by(&item.runs).map(Who::Program),
            _ => None,
        }
    }

    pub fn item(&self) -> Option<&Item> {
        match &self.what {
            What::Item(item) => Some(item),
            What::Unread(_) => None,
        }
    }

    pub fn key(&self) -> String {
        match &self.what {
            What::Item(item) => item.id.clone(),
            What::Unread(u) => format!("unread:{}", u.what),
        }
    }

    pub fn kind(&self) -> Option<Kind> {
        self.item().map(|i| i.kind)
    }

    fn why_blank(&self) -> &'static str {
        match self.what {
            What::Unread(_) => "This place could not be read",
            What::Item(_) => "Not known",
        }
    }

    pub fn name(&self) -> String {
        match &self.what {
            What::Item(i) => match i.kind {
                // an escape may stand for a character that is not safe to draw
                Kind::Unit => clean(&unescape(i.name.strip_suffix(".service").unwrap_or(&i.name))),
                Kind::Timer | Kind::DropIn => clean(&unescape(&i.name)),
                _ => i.name.clone(),
            },
            What::Unread(u) => u.what.clone(),
        }
    }

    pub fn runs(&self) -> &str {
        match &self.what {
            What::Item(i) => &i.runs,
            What::Unread(u) => &u.why,
        }
    }

    pub fn path(&self) -> String {
        self.item()
            .map_or_else(String::new, |i| clean(&i.path.to_string_lossy()))
    }

    pub fn from(&self) -> String {
        let Some(item) = self.item() else {
            return String::new();
        };
        match &item.owner {
            Owner::Package(name) => name.clone(),
            Owner::Generator(_) => "Written at start-up".into(),
            Owner::None => "Not from a package".into(),
            Owner::Unknown(_) => "Owner not known".into(),
        }
    }

    pub fn word(&self) -> (Tone, &'static str) {
        match self.item() {
            None => (Tone::Warning, "Not read"),
            Some(i) if !i.enabled => (Tone::Quiet, "Off"),
            _ if self.new => (Tone::Notice, "New"),
            _ if self.expected => (Tone::Good, "Expected"),
            _ => (Tone::Quiet, "On"),
        }
    }

    pub fn is(&self, show: Show) -> bool {
        let on = |f: &dyn Fn(&Item) -> bool| self.item().is_some_and(|i| i.enabled && f(i));
        match show {
            Show::All => true,
            Show::New => self.new,
            Show::Unpackaged => !self.expected && on(&|i| i.owner == Owner::None),
            Show::Changed => !self.expected && on(&|i| i.modified_since_install == Some(true)),
            Show::Expected => self.expected && on(&|_| true),
            Show::Off => self.item().is_some_and(|i| !i.enabled),
            Show::Unread => self.item().is_none(),
        }
    }

    fn rank(&self) -> usize {
        let order = [Show::New, Show::Unread, Show::Unpackaged, Show::Changed];
        let last = if self.is(Show::Off) { 5 } else { 4 };
        order.iter().position(|s| self.is(*s)).unwrap_or(last)
    }
}

/// `before` is what had been seen when the app was started, so what is new stays marked while it is looked at.
pub fn rows(
    items: &[Item],
    unreadable: &[(Unreadable, bool)],
    before: Option<&Set>,
    marks: &Marks,
    home: &std::path::Path,
) -> Vec<Row> {
    let ids = |of: Vec<&Item>| -> HashSet<String> { of.iter().map(|i| i.id.clone()).collect() };
    let expected = ids(startup::expected(items, &marks.expected));
    let new = ids(startup::new_since(items, before));
    let listed = items.iter().map(|i| Row {
        what: What::Item(i.clone()),
        of: For::of(i, home),
        new: new.contains(&i.id) && !expected.contains(&i.id),
        expected: expected.contains(&i.id),
    });
    let unread = unreadable.iter().filter(|(u, _)| u.what != OWNERSHIP);
    let unread = unread.map(|(u, others)| Row {
        what: What::Unread(u.clone()),
        of: if *others { For::Others } else { For::System },
        new: false,
        expected: false,
    });
    let mut rows: Vec<Row> = listed.chain(unread).collect();
    rows.sort_by_cached_key(|r| (r.rank(), r.kind(), r.name().to_lowercase(), r.key()));
    rows
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Col {
    State,
    Name,
    From,
    Runs,
    Kind,
    User,
    Changed,
}

impl Col {
    const ALL: [Col; 7] = [
        Self::State,
        Self::Name,
        Self::From,
        Self::Runs,
        Self::Kind,
        Self::User,
        Self::Changed,
    ];
    const NEEDED: [Col; 7] = [
        Self::State,
        Self::Name,
        Self::From,
        Self::Kind,
        Self::Runs,
        Self::Changed,
        Self::User,
    ];

    /// `room` in pixels at the standard text size.
    pub fn fitting(room: f32) -> Vec<Col> {
        table::fitting(&Self::ALL, &Self::NEEDED, 2, room)
    }
}

impl table::Col for Col {
    fn key(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Name => "name",
            Self::From => "from",
            Self::Runs => "runs",
            Self::Kind => "kind",
            Self::User => "user",
            Self::Changed => "changed",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::State => "State",
            Self::Name => "Name",
            Self::From => "Package",
            Self::Runs => "What it runs",
            Self::Kind => "Kind",
            Self::User => "Run by",
            Self::Changed => "Changed",
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::State => 90.,
            Self::Name => 200.,
            Self::From => 150.,
            Self::Runs => 190.,
            Self::Kind => 138.,
            Self::User => 90.,
            Self::Changed => 100.,
        }
    }

    fn share(self) -> f32 {
        match self {
            // in the measure of their widths, so that none is given less than it needs
            Self::Name | Self::Runs | Self::From => self.width(),
            _ => 0.,
        }
    }

    fn numeric(self) -> bool {
        self == Self::Changed
    }

    fn leads(self) -> bool {
        self == Self::State
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Filter {
    pub show: Show,
    pub kind: Option<Kind>,
    pub of: For,
    pub query: String,
}

impl Filter {
    fn takes_text(&self, r: &Row) -> bool {
        let query = self.query.trim().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&query);
        query.is_empty()
            || has(&r.name())
            || has(r.runs())
            || has(&r.path())
            || has(&r.from())
            || r.item()
                .is_some_and(|i| has(&i.name) || has(&i.description) || has(&i.user))
    }

    pub fn takes(&self, r: &Row) -> bool {
        r.is(self.show)
            && (self.kind.is_none() || self.kind == r.kind())
            && (self.of == For::Anyone || self.of == r.of)
            && self.takes_text(r)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Counts {
    pub show: [usize; 7],
    pub kind: [usize; 11],
    pub of: [usize; 4],
}

pub struct StartupRows {
    pub looks: RowLooks<usize>,
    pub all: Vec<Row>,
    pub filter: Filter,
    pub selected: Option<String>,
    pub sort: (Col, bool),
    pub shown: Vec<usize>,
    pub counts: Counts,
}

impl StartupRows {
    pub fn new(filter: Filter, selected: Option<String>) -> Self {
        Self {
            looks: RowLooks::default(),
            all: Vec::new(),
            filter,
            selected,
            sort: (Col::State, false),
            shown: Vec::new(),
            counts: Counts::default(),
        }
    }

    pub fn rebuild(&mut self) {
        self.looks = RowLooks::default();
        let mut shown: Vec<usize> = (0..self.all.len())
            .filter(|i| self.filter.takes(&self.all[*i]))
            .collect();
        let (col, descending) = self.sort;
        if self.sort != (Col::State, false) {
            shown.sort_by(|a, b| {
                let by = compare(&self.all[*a], &self.all[*b], col);
                if descending { by.reverse() } else { by }
            });
        }
        self.shown = shown;
        self.counts = count(&self.all, &self.filter);
    }

    pub fn row(&self, row: usize) -> Option<&Row> {
        self.all.get(*self.shown.get(row)?)
    }

    pub fn get(&self, key: &str) -> Option<&Row> {
        self.all.iter().find(|r| r.key() == key)
    }
}

fn compare(a: &Row, b: &Row, col: Col) -> Ordering {
    let changed = |r: &Row| r.item().and_then(|i| i.changed);
    let user = |r: &Row| r.item().map(|i| i.user.clone());
    match col {
        Col::State => a.rank().cmp(&b.rank()),
        Col::Name => a.name().to_lowercase().cmp(&b.name().to_lowercase()),
        Col::From => a.from().to_lowercase().cmp(&b.from().to_lowercase()),
        Col::Runs => a.runs().cmp(b.runs()),
        Col::Kind => a.kind().cmp(&b.kind()),
        Col::User => user(a).cmp(&user(b)),
        Col::Changed => changed(a).cmp(&changed(b)),
    }
}

fn count(rows: &[Row], filter: &Filter) -> Counts {
    let filter = Filter {
        query: String::new(),
        ..filter.clone()
    };
    let of = |f: Filter| rows.iter().filter(|r| f.takes(r)).count();
    Counts {
        show: Show::ALL.map(|show| of(Filter { show, ..filter.clone() })),
        kind: KINDS.map(|kind| of(Filter { kind, ..filter.clone() })),
        of: For::ALL.map(|who| {
            of(Filter {
                of: who,
                ..filter.clone()
            })
        }),
    }
}

fn day(s: u64) -> String {
    let same = clock(s as f64, "%Y") == clock(wall_clock(), "%Y");
    clock(s as f64, if same { "%b %-d" } else { "%b %-d, %Y" })
}

pub fn colour(tone: Tone, t: &Theme) -> gpui::Hsla {
    match tone {
        Tone::Quiet => t.text_secondary,
        tone => tone.colour(t),
    }
}

const ICON: f32 = 18.;

impl table::Rows for StartupRows {
    type Col = Col;
    type Key = String;

    fn count(&self) -> usize {
        self.shown.len()
    }

    fn key(&self, row: usize) -> Option<String> {
        self.row(row).map(Row::key)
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
        let Some(r) = self.row(row) else {
            return String::new();
        };
        let mut said = format!("{}, {}", r.name(), r.word().1.to_lowercase());
        let from = r.from();
        if !from.is_empty() {
            said = format!("{said}, from {from}");
        }
        if r.is(Show::Changed) {
            said.push_str(", changed");
        }
        said
    }

    fn cell(&self, row: usize, col: Col, cx: &mut Context<table::State<Self>>) -> AnyElement {
        let Some(r) = self.row(row) else {
            return div().into_any_element();
        };
        let t = theme(cx);
        let absent = || table::absent_because(row, col, r.why_blank(), cx);
        let quiet = |said: String| match said.is_empty() {
            true => absent(),
            false => text(said, t.text_secondary),
        };
        match col {
            Col::State => {
                let (tone, word) = r.word();
                status(tone.colour(t), word)
                    .text_color(t.ink(colour(tone, t)))
                    .into_any_element()
            }
            Col::Name => {
                let kind = icon(r.kind());
                let card = match r.who() {
                    Some(who) => card(self.looks.of(row, who, &Icons::index(cx)), kind, ICON),
                    None => no_app_icon(kind, ICON),
                };
                let name = text(r.name(), if r.is(Show::Off) { t.text_secondary } else { t.text });
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(6.))
                    .child(card)
                    .child(name)
                    .into_any_element()
            }
            Col::From if r.is(Show::Changed) => quiet(format!("{}, changed", r.from())),
            Col::From => quiet(r.from()),
            Col::Runs => match r.item() {
                None => quiet(r.runs().to_owned()),
                Some(i) if i.runs.is_empty() => absent(),
                Some(i) => {
                    table::cut(exact(cx).w_full().text_color(t.text_secondary), i.runs.clone()).into_any_element()
                }
            },
            Col::Kind => quiet(r.kind().map_or_else(String::new, |k| noun(k).to_owned())),
            Col::User => quiet(r.item().map_or_else(String::new, |i| i.user.clone())),
            Col::Changed => match r.item().and_then(|i| i.changed) {
                Some(s) => number(day(s), cx),
                None => absent(),
            },
        }
    }

    fn empty(&self) -> &'static str {
        "Nothing starts by itself"
    }
}
