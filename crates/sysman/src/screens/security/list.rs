use std::cmp::{Ordering, Reverse};

use gpui::{AnyElement, App, Context, IntoElement, ParentElement, SharedString, Styled, div};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use jiff::tz::TimeZone;

use super::blocked;
use super::privileges;
use super::signins::{self, plural};
use crate::charts::format::thousands;
use crate::charts::trend::clock;
use crate::data::checks::Kind;
use crate::data::connections::Network;
use crate::data::logs::now_us;
use crate::data::security::recorded::{KEY_ADDED, SECOND_ROOT};
use crate::data::security::{Field, Group, Outcome, Part, Text, between};
use crate::ui::context::{Link, Subject};
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::theme;
use crate::ui::views::View;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, dot, dot_said};
use crate::ui::widgets::save::Export;
use crate::ui::widgets::table::{self, State, absent_because, disclosure, number, text};

const SECOND: u64 = 1_000_000;
const DAY_S: f64 = 86_400.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Col {
    User,
    Who,
    Account,
    From,
    How,
    As,
    Command,
    Result,
    Change,
    Group,
    By,
    Terminal,
    Through,
    Count,
    First,
    Last,
    What,
    Stopper,
}

impl Col {
    pub fn field(self) -> Option<Field> {
        Some(match self {
            Self::User | Self::Who | Self::Account => Field::User,
            Self::From => Field::From,
            Self::How => Field::How,
            Self::As => Field::As,
            Self::Command => Field::Command,
            Self::Result => Field::Result,
            Self::Change => Field::Change,
            Self::Group => Field::Group,
            Self::By => Field::By,
            Self::Terminal => Field::Terminal,
            Self::Through => Field::Through,
            Self::Stopper => Field::Guard,
            Self::What | Self::Count | Self::First | Self::Last => return None,
        })
    }
}

/// The first to stay when there is no room for all.
const NEEDED: [Col; 18] = [
    Col::What,
    Col::User,
    Col::Who,
    Col::Account,
    Col::From,
    Col::Command,
    Col::Change,
    Col::Result,
    Col::Count,
    Col::Last,
    Col::Stopper,
    Col::How,
    Col::As,
    Col::Group,
    Col::By,
    Col::First,
    Col::Terminal,
    Col::Through,
];

impl table::Col for Col {
    fn key(self) -> &'static str {
        self.label()
    }

    fn label(self) -> &'static str {
        match self {
            Self::User => "User",
            Self::Who => "Who",
            Self::Account => "Account",
            Self::From => "From",
            Self::How => "How",
            Self::As => "As",
            Self::Command => "Command",
            Self::Result => "Result",
            Self::Change => "Change",
            Self::Group => "Group",
            Self::By => "By",
            Self::Terminal => "Terminal",
            Self::Through => "Through",
            Self::Count => "Count",
            Self::First => "First",
            Self::Last => "Last",
            Self::What => "What happened",
            Self::Stopper => "Stopped by",
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::User | Self::Account | Self::How => 96.,
            Self::Who => 84.,
            Self::From => 112.,
            Self::As => 64.,
            Self::Command => 170.,
            Self::Result => 128.,
            Self::Change => 170.,
            Self::Group | Self::By => 90.,
            Self::Terminal | Self::Through => 92.,
            Self::Count => 62.,
            Self::What => 240.,
            Self::Stopper => 96.,
            Self::First | Self::Last => 104.,
        }
    }

    fn share(self) -> f32 {
        match self {
            Self::How => 1.8,
            Self::User | Self::Account => 2.,
            Self::From => 2.2,
            Self::Result => 3.,
            Self::Command | Self::Change => 4.5,
            Self::What => 8.,
            _ => 0.,
        }
    }

    fn numeric(self) -> bool {
        matches!(self, Self::Count | Self::First | Self::Last)
    }

    fn leads(self) -> bool {
        matches!(self, Self::User | Self::Who | Self::Account)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cond {
    Value(Field, Text),
    Network(Network),
    Outcome(Outcome),
}

impl Cond {
    fn kind(&self) -> (u8, Option<Field>) {
        match self {
            Self::Value(field, _) => (0, Some(*field)),
            Self::Network(_) => (1, None),
            Self::Outcome(_) => (2, None),
        }
    }

    fn holds(&self, g: &Group) -> bool {
        match self {
            Self::Value(field, value) => g.get(*field) == Some(value),
            Self::Network(n) => g.network == Some(*n),
            Self::Outcome(o) => g.outcome == *o,
        }
    }

    pub fn words(&self, part: Part) -> (&'static str, SharedString) {
        match self {
            Self::Value(field, value) => (field_label(*field, part), SharedString::from(value.to_string())),
            Self::Network(n) => ("from", network_label(*n).into()),
            Self::Outcome(o) => ("", outcome_label(*o, part).into()),
        }
    }
}

pub fn network_label(n: Network) -> &'static str {
    match n {
        Network::Machine => "This computer",
        n => n.label(),
    }
}

pub fn outcome_label(o: Outcome, part: Part) -> &'static str {
    match (o, part) {
        (Outcome::Refused, Part::Blocked) => "Blocked",
        (Outcome::Changed, Part::Blocked) => "Would be blocked",
        (Outcome::Failed, Part::Blocked) => "Logged only",
        (Outcome::Allowed, Part::SignIns) => "Signed in",
        (Outcome::Allowed, _) => "Allowed",
        (Outcome::Failed, Part::SignIns) => "Did not get in",
        (Outcome::Failed, _) => "Not run",
        (Outcome::Refused, _) => "Refused",
        (Outcome::Changed, _) => "Changed",
    }
}

pub fn field_label(field: Field, part: Part) -> &'static str {
    match field {
        Field::User if part == Part::SignIns => "user",
        Field::User if part == Part::Rights => "who",
        Field::User => "account",
        Field::From => "from",
        Field::How => "how",
        Field::Result => "result",
        Field::As => "as",
        Field::Command => "command",
        Field::Terminal => "terminal",
        Field::Through => "through",
        Field::Change => "change",
        Field::Group => "group",
        Field::By => "by",
        Field::Key => "key",
        Field::Guard => "stopped by",
        Field::Program => "program",
        Field::Rule => "rule",
        Field::Wanted => "wanted",
        Field::Operation => "operation",
        Field::Object => "of type",
        Field::Mask => "access",
        Field::RuleFile => "rule file",
        Field::To => "to",
    }
}

/// A change worth a second look, shown with the warning's colour.
pub fn worth_a_look(line: &Line) -> bool {
    let change = line.get(Field::Change);
    change.is_some_and(|c| [SECOND_ROOT, KEY_ADDED].contains(&&**c))
}

pub fn tone(o: Outcome) -> Tone {
    match o {
        Outcome::Allowed => Tone::Good,
        Outcome::Failed => Tone::Quiet,
        Outcome::Refused => Tone::Warning,
        Outcome::Changed => Tone::Notice,
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Filters {
    pub conds: Vec<Cond>,
    pub window: Option<(u64, u64)>,
}

impl Filters {
    pub fn toggle(&mut self, cond: Cond) {
        match self.conds.iter().position(|c| *c == cond) {
            Some(at) => drop(self.conds.remove(at)),
            None => self.conds.push(cond),
        }
    }

    pub fn only(&mut self, cond: Cond) {
        self.conds.retain(|c| c.kind() != cond.kind());
        self.conds.push(cond);
    }

    /// Conditions of one kind widen each other, and those of different kinds narrow.
    fn hold(&self, g: &Group) -> bool {
        let of_kind = |kind| self.conds.iter().filter(move |c| c.kind() == kind);
        self.conds.iter().all(|c| of_kind(c.kind()).any(|c| c.holds(g)))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Key {
    /// Everyone on the internet who did not get in, as one line.
    Internet,
    Group(Part, Vec<(Field, Text)>),
    Session(String),
    Check(Kind),
}

#[derive(Debug, Clone)]
pub struct Line {
    pub key: Key,
    pub outcome: Outcome,
    pub values: Vec<(Field, Text)>,
    pub open: Option<bool>,
    pub depth: u16,
    pub count: u64,
    /// The most wrong passwords before one of them, and how many had any.
    pub wrong: u32,
    pub after: u32,
    pub first_us: u64,
    pub last_us: u64,
    /// Of the book, for the times and the way to its lines.
    pub groups: Vec<usize>,
}

impl Line {
    pub fn get(&self, field: Field) -> Option<&Text> {
        self.values.iter().find(|(f, _)| *f == field).map(|(_, v)| v)
    }

    pub fn result(&self) -> String {
        let result = self.get(Field::Result).map_or("", |r| r);
        match (self.outcome, self.wrong) {
            (Outcome::Allowed, n @ 1..) => {
                let wrong = plural(n.into(), "wrong password", "wrong passwords");
                match (self.count, self.after) {
                    (1, _) => format!("{wrong}, then {}", result.to_lowercase()),
                    (_, 1) => format!("{result}, once after {wrong}"),
                    (_, times) => format!("{result}, {times} times after wrong passwords"),
                }
            }
            _ => result.to_owned(),
        }
    }
}

pub fn when(us: u64) -> String {
    let (s, now) = ((us / SECOND) as f64, (now_us() / SECOND) as f64);
    let today = now - s < DAY_S && clock(s, "%F") == clock(now, "%F");
    clock(s, if today { "%H:%M:%S" } else { "%b %-d %H:%M" })
}

pub fn exactly(us: u64) -> String {
    clock((us / SECOND) as f64, "%a %-d %b %Y %H:%M:%S")
}

#[derive(Default)]
pub struct List {
    pub part: Part,
    pub groups: Vec<Group>,
    pub filters: Filters,
    /// Lower case; every word has to be somewhere in the line.
    pub words: Vec<String>,
    pub lines: Vec<Line>,
    pub selected: Option<Key>,
    pub open: bool,
    pub sort: Option<(Col, bool)>,
}

impl List {
    pub fn cols(&self, room: f32) -> Vec<Col> {
        let all = match self.part {
            Part::SignIns => signins::cols(room),
            Part::Rights => privileges::rights_cols(room),
            Part::Accounts => privileges::account_cols(room),
            Part::Blocked => blocked::cols(room),
        };
        let needed: Vec<Col> = NEEDED.into_iter().filter(|c| all.contains(c)).collect();
        table::fitting(&all, &needed, 2, room - table::SCROLLBAR)
    }

    fn found(&self, g: &Group) -> bool {
        let has = |w: &String| g.values.iter().any(|(_, v)| v.to_lowercase().contains(w.as_str()));
        g.part == self.part && self.filters.hold(g) && self.words.iter().all(has)
    }

    fn line(&self, at: usize) -> Option<Line> {
        let g = &self.groups[at];
        let (from, to) = self.filters.window.unwrap_or((0, u64::MAX));
        let mut times = g.times.iter().filter(|t| (from..=to).contains(&t.t_us)).peekable();
        let first_us = times.peek()?.t_us;
        let (mut count, mut wrong, mut after, mut last_us) = (0, 0, 0, first_us);
        for t in times {
            count += u64::from(t.n);
            wrong = wrong.max(t.wrong);
            after += u32::from(t.wrong > 0);
            last_us = t.t_us;
        }
        Some(Line {
            key: Key::Group(g.part, g.values.clone()),
            outcome: g.outcome,
            values: g.values.clone(),
            open: None,
            depth: 0,
            count,
            wrong,
            after,
            first_us,
            last_us,
            groups: vec![at],
        })
    }

    pub fn rebuild(&mut self) {
        let found = (0..self.groups.len()).filter(|&i| self.found(&self.groups[i]));
        let lines: Vec<Line> = found.filter_map(|i| self.line(i)).collect();
        let (mut lines, mut folded) = match self.part {
            Part::SignIns => signins::fold_internet(lines, &self.groups, self.open),
            Part::Blocked => (blocked::merge(lines), vec![]),
            _ => (lines, vec![]),
        };
        self.order(&mut lines);
        self.order(&mut folded);
        if let Some(at) = lines.iter().position(|l| l.key == Key::Internet) {
            lines.splice(at + 1..at + 1, folded);
        }
        self.lines = lines;
    }

    fn sorted_by(&self) -> (Col, bool) {
        self.sort.unwrap_or(match self.part {
            Part::Rights => (Col::Result, false),
            _ => (Col::Last, true),
        })
    }

    fn order(&self, lines: &mut [Line]) {
        let (col, descending) = self.sorted_by();
        let rank = |l: &Line| match l.outcome {
            Outcome::Refused => 0,
            Outcome::Failed => 1,
            _ => 2,
        };
        let by = |a: &Line, b: &Line| -> Ordering {
            match col {
                Col::Count => a.count.cmp(&b.count),
                Col::First => a.first_us.cmp(&b.first_us),
                Col::Last => a.last_us.cmp(&b.last_us),
                Col::Result => rank(a).cmp(&rank(b)),
                Col::What => blocked::say(a, &self.groups).cmp(&blocked::say(b, &self.groups)),
                col => {
                    let value = |l: &Line| col.field().and_then(|f| l.get(f)).map(|v| v.to_lowercase());
                    value(a).cmp(&value(b))
                }
            }
        };
        lines.sort_by(|a, b| {
            let order = if descending { by(b, a) } else { by(a, b) };
            // the noise every server has goes below the people, until a column is chosen
            let noise = |l: &Line| self.sort.is_none() && l.key == Key::Internet;
            let order = noise(a).cmp(&noise(b)).then(order);
            order.then_with(|| Reverse(a.last_us).cmp(&Reverse(b.last_us)))
        });
    }

    pub fn chosen(&self) -> Option<&Line> {
        let key = self.selected.as_ref()?;
        self.lines.iter().find(|l| l.key == *key)
    }

    pub fn logs_query(&self, line: &Line) -> String {
        let query = match line.groups[..] {
            [one, ..] if self.part == Part::Blocked => self.groups[one].query.clone(),
            [one] => self.groups[one].query.clone(),
            _ => signins::internet_query(line),
        };
        between(&query, line.first_us, line.last_us, &TimeZone::system())
    }

    pub fn copied(&self, line: &Line) -> String {
        match self.part {
            Part::Blocked => format!("{}\n{}", blocked::say(line, &self.groups), details(line, self.part)),
            part => details(line, part),
        }
    }

    pub fn export(&self) -> Export {
        const HEAD: [&str; 17] = [
            "user",
            "from",
            "how",
            "as",
            "command",
            "result",
            "change",
            "group",
            "by",
            "terminal",
            "through",
            "count",
            "wrong_passwords_before",
            "first",
            "last",
            "part",
            "key",
        ];
        const FIELDS: [Field; 11] = [
            Field::User,
            Field::From,
            Field::How,
            Field::As,
            Field::Command,
            Field::Result,
            Field::Change,
            Field::Group,
            Field::By,
            Field::Terminal,
            Field::Through,
        ];
        let stamp = |us: u64| jiff::Timestamp::from_microsecond(us as i64).map_or(String::new(), |t| t.to_string());
        if self.part == Part::Blocked {
            let rows = self.lines.iter().map(|l| blocked::row(l, &self.groups, stamp));
            return Export {
                head: &blocked::HEAD,
                rows: rows.collect(),
            };
        }
        let part = match self.part {
            Part::Blocked => "blocked",
            Part::SignIns => "sign-ins",
            Part::Rights => "administrator",
            Part::Accounts => "accounts",
        };
        let row = |l: &Line| {
            let values = FIELDS
                .iter()
                .map(|f| l.get(*f).map_or(String::new(), |v| v.to_string()));
            let rest = [
                l.count.to_string(),
                l.wrong.to_string(),
                stamp(l.first_us),
                stamp(l.last_us),
                part.to_owned(),
            ];
            let key = l.get(Field::Key).map_or(String::new(), |v| v.to_string());
            values.chain(rest).chain([key]).collect()
        };
        // the folded line is saved as what is in it
        let folded = self
            .lines
            .iter()
            .find(|l| l.key == Key::Internet && l.open == Some(false));
        let inside: Vec<Line> = folded.map_or(vec![], |l| l.groups.iter().filter_map(|&i| self.line(i)).collect());
        let listed = self.lines.iter().filter(|l| l.key != Key::Internet);
        Export {
            head: &HEAD,
            rows: listed.chain(&inside).map(row).collect(),
        }
    }
}

pub fn open_logs(query: String, cx: &mut App) {
    navigate(Tab::Logs, View::Main, Link::from(Subject::LogQuery(query)), cx);
}

fn missing(col: Col) -> &'static str {
    match col {
        Col::Group => "This change is about no group",
        Col::Account => "This change is about no account",
        _ => "The log line does not say",
    }
}

impl table::Rows for List {
    type Col = Col;
    type Key = Key;

    fn count(&self) -> usize {
        self.lines.len()
    }

    fn key(&self, row: usize) -> Option<Key> {
        self.lines.get(row).map(|l| l.key.clone())
    }

    fn selected(&self) -> Option<Key> {
        self.selected.clone()
    }

    fn select(&mut self, key: Option<Key>) {
        self.selected = key;
    }

    fn sort(&self) -> (Col, bool) {
        self.sorted_by()
    }

    fn set_sort(&mut self, sort: (Col, bool)) {
        self.sort = Some(sort);
        self.rebuild();
    }

    fn name(&self, row: usize, _: &App) -> String {
        let Some(line) = self.lines.get(row) else {
            return String::new();
        };
        let what = blocked::say(line, &self.groups);
        let (count, result) = (thousands(line.count as i64), line.result());
        let look = if worth_a_look(line) {
            ", Worth a look: make sure that you did this"
        } else {
            ""
        };
        format!("{what}, {result}, {count} times, last {}{look}", when(line.last_us))
    }

    fn cell(&self, row: usize, col: Col, cx: &mut Context<State<Self>>) -> AnyElement {
        let Some(line) = self.lines.get(row) else {
            return div().into_any_element();
        };
        let t = theme(cx);
        let (main, quiet) = (t.text, t.text_secondary);
        let beside = || div().w_full().flex().flex_row().items_center().gap_1p5().min_w_0();
        match col {
            Col::Count => number(thousands(line.count as i64), cx),
            Col::What => beside()
                .child(dot(tone(line.outcome).colour(t), 6.))
                .child(text(blocked::say(line, &self.groups), main))
                .into_any_element(),
            Col::First => number(when(line.first_us), cx),
            Col::Last => number(when(line.last_us), cx),
            Col::Result => {
                let colour = tone(line.outcome).colour(t);
                beside()
                    .child(dot(colour, 6.))
                    .child(text(line.result(), main))
                    .into_any_element()
            }
            Col::User if line.open.is_some() || line.depth > 0 => {
                let name = match line.get(Field::User) {
                    Some(name) => text(name.to_string(), main),
                    None => absent_because(row, col, missing(col), cx),
                };
                let open = |list: &mut Self| {
                    list.open = !list.open;
                    list.rebuild();
                };
                beside()
                    .child(disclosure(row, line.depth, line.open, open, cx))
                    .child(name)
                    .into_any_element()
            }
            Col::Change if line.get(Field::Key).is_some() || worth_a_look(line) => {
                let value = |f| line.get(f).map_or(String::new(), |v| v.to_string());
                beside()
                    .children(
                        worth_a_look(line)
                            .then(|| dot_said(Tone::Warning.colour(t), "Worth a look: make sure that you did this")),
                    )
                    .child(div().flex_shrink_0().text_color(main).child(value(Field::Change)))
                    .child(text(value(Field::Key), quiet))
                    .into_any_element()
            }
            col => match col.field().and_then(|f| line.get(f)) {
                Some(value) => {
                    let leading = table::Col::leads(col) || matches!(col, Col::Command | Col::Change | Col::From);
                    text(value.to_string(), if leading { main } else { quiet })
                }
                None => absent_because(row, col, missing(col), cx),
            },
        }
    }

    fn menu(&self, row: usize, menu: PopupMenu) -> PopupMenu {
        let Some(line) = self.lines.get(row) else {
            return menu;
        };
        let query = self.logs_query(line);
        let details = self.copied(line);
        menu.item(PopupMenuItem::new("Show in Logs").on_click(move |_, _, cx| open_logs(query.clone(), cx)))
            .item(PopupMenuItem::new("Copy details").on_click(move |_, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(details.clone()));
            }))
    }

    fn empty(&self) -> &'static str {
        "No matching lines"
    }
}

pub fn details(line: &Line, part: Part) -> String {
    let value = |(field, value): &(Field, Text)| match field {
        Field::Result => format!("result: {}", line.result()),
        field => format!("{}: {value}", field_label(*field, part)),
    };
    let mut out: Vec<String> = line.values.iter().map(value).collect();
    out.push(format!("count: {}", line.count));
    out.push(format!("first: {}", exactly(line.first_us)));
    out.push(format!("last: {}", exactly(line.last_us)));
    out.join("\n")
}
