mod activity;
mod blocked;
mod checks;
mod inspector;
mod list;
mod privileges;
mod signins;

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, ClipboardItem, Context, Div, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, StatefulInteractiveElement, Styled, Task, WeakEntity, Window,
    div, prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable, Icon, Selectable, Sizable};
use gpui_kit_assets::IconName;
use jiff::tz::TimeZone;
use journal::reader::Access;

use self::activity::{Activity, Leaving};
use self::checks::{Checks, Shown};
use self::list::{Cond, Filters, Key, List, network_label, open_logs, outcome_label, tone, when};
use self::signins::plural;
use crate::charts::format::thousands;
use crate::charts::trend::clock;
use crate::data::checks::Kind;
use crate::data::connections::Network;
use crate::data::logs::{self as journal_data, Part as Word, Scope, Status, booted_us, now_us, written};
use crate::data::security::sessions::{Session, sessions};
use crate::data::security::{Book, Field, Group, Outcome, Part, Reading, Short, Text, recorded};
use crate::screens::logs::model::ticks;
use crate::screens::logs::toolbar::JOIN_GROUP;
use crate::ui::actions::{CopyRow, ToggleDetails};
use crate::ui::context::{Link, Subject};
use crate::ui::places::{self, Keep};
use crate::ui::shell::{Tab, left, paused};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views;
use crate::ui::widgets::chip::{chip, remove_button, words};
use crate::ui::widgets::hairline_bottom;
use crate::ui::widgets::inspector as panel;
use crate::ui::widgets::layout;
use crate::ui::widgets::mark::{Tone, status};
use crate::ui::widgets::range::{self, Period, Range, Ranges, pick, pick_between, picked, range_picker, shortest};
use crate::ui::widgets::rows::{LIST_CONTEXT, ListKey, list_key};
use crate::ui::widgets::save::{Export, export_button};
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::sidebar::{self, Side, Sidebar, Toggled, Widths};
use crate::ui::widgets::sidebar_list::{group, item, item_count, item_note, sidebar_list};
use crate::ui::widgets::state::{State, banner, command, reading, spinner, state};
use crate::ui::widgets::table::{self as grid, Held, Table};
use crate::ui::widgets::tally::{tallies, tally};
use crate::ui::widgets::timeline::{self, Brush, Brushed, brushable};
use crate::ui::widgets::toolbar::{inspector_button, search_field, sidebar_button, status_bar, toolbar};

const SIDEBAR: Widths = Widths::new(208., 176., 320.);
const INSPECTOR: Widths = Widths::new(336., 280., 560.);
const SESSIONS_EVERY: Duration = Duration::from_secs(15);
const PAUSED_POLL: Duration = Duration::from_secs(1);
const VALUES: usize = 10;
const PROGRAMS: usize = 6;
const SECOND: u64 = 1_000_000;
const HOUR: u64 = 3600 * SECOND;
const DAY: u64 = 24 * HOUR;
const BARS_MOST: u64 = 180;
const BARS: [(u64, &str); 6] = [
    (HOUR / 12, "5 minutes"),
    (HOUR, "1 hour"),
    (4 * HOUR, "4 hours"),
    (DAY, "1 day"),
    (7 * DAY, "1 week"),
    (30 * DAY, "30 days"),
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Since {
    Day,
    #[default]
    Week,
    Month,
    Boot,
    Start,
    /// Unix seconds.
    Exact(i64, i64),
}

impl Since {
    const ALL: [(Since, &'static str); 5] = [
        (Self::Day, "24 hr"),
        (Self::Week, "7 day"),
        (Self::Month, "30 day"),
        (Self::Boot, "This boot"),
        (Self::Start, "All"),
    ];

    fn scope(self) -> Scope {
        let last = |us| Scope::since(now_us().saturating_sub(us));
        match self {
            Self::Day => last(DAY),
            Self::Week => last(7 * DAY),
            Self::Month => last(30 * DAY),
            Self::Boot => Scope::this_boot(),
            Self::Start => Scope::since(0),
            Self::Exact(from, to) => Scope::range(from as u64 * SECOND, to as u64 * SECOND),
        }
    }

    /// The nearest it has to the shared range.
    fn following(shared: Option<Period>) -> Self {
        match shared {
            None | Some(Period::Last(Range::D7)) => Self::Week,
            Some(Period::Last(_)) => Self::Day,
            Some(Period::Exact(from, to)) => Self::Exact(from, to),
        }
    }

    /// Gives the shared range what this shows; "All" has no start to give.
    fn share(self, cx: &mut App) {
        let now = (now_us() / SECOND) as f64;
        let scope = range::Scope::Security;
        match self {
            Self::Day => pick(scope, Period::Last(Range::H24), cx),
            Self::Week => pick(scope, Period::Last(Range::D7), cx),
            Self::Month => pick_between(scope, now - (30 * DAY / SECOND) as f64, now, cx),
            Self::Boot => pick_between(scope, (booted_us() / SECOND) as f64, now, cx),
            Self::Start | Self::Exact(..) => {}
        }
    }
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Kept {
    part: Part,
    since: Since,
    /// The shared range as last followed or set here.
    seen: Option<Period>,
    text: String,
    filters: HashMap<Part, Filters>,
    sorts: HashMap<Part, (list::Col, bool)>,
    selected: Option<Key>,
    open: bool,
    folded: bool,
    on_checks: bool,
    only: Option<Shown>,
    check: Option<Kind>,
    checks_sort: Option<(checks::Col, bool)>,
    on_activity: bool,
    activity: Option<activity::Kept>,
}

pub struct Security {
    list: Held<List>,
    checks: Checks,
    on_checks: bool,
    since: Since,
    seen: Option<Period>,
    text: String,
    filters: HashMap<Part, Filters>,
    sorts: HashMap<Part, (list::Col, bool)>,
    input: Option<Entity<InputState>>,
    /// What was read last, without its groups, which the list holds.
    book: Option<Book>,
    read_at: u64,
    error: Option<String>,
    access: Option<Status>,
    reading: Option<Reading>,
    asked: u64,
    sessions: Option<Result<Vec<Session>, String>>,
    all_sessions: bool,
    left: Entity<Sidebar>,
    right: Entity<Sidebar>,
    folded: bool,
    keys: FocusHandle,
    brush: Brush,
    shown: Option<Key>,
    /// While it is the one looked at, which draws all of the screen itself.
    activity: Option<Entity<Activity>>,
    activity_kept: Option<activity::Kept>,
    /// The journal was asked for while Activity was looked at, which does not need it.
    unread: bool,
    _poll: Task<()>,
}

impl Keep for Security {
    type State = Kept;

    fn keys(&self) -> Option<FocusHandle> {
        Some(self.keys.clone())
    }

    fn keep(&self, cx: &App) -> Kept {
        let (list, checks) = (self.list.read(cx), self.checks.list.read(cx));
        let (mut filters, mut sorts) = (self.filters.clone(), self.sorts.clone());
        filters.insert(list.part, list.filters.clone());
        sorts.extend(list.sort.map(|s| (list.part, s)));
        Kept {
            part: list.part,
            since: self.since,
            seen: self.seen,
            text: places::text(&self.text),
            filters,
            sorts,
            selected: list.selected.clone(),
            open: list.open,
            folded: self.folded,
            on_checks: self.on_checks,
            only: checks.only,
            check: checks.selected,
            checks_sort: checks.sort,
            on_activity: self.activity.is_some(),
            activity: match &self.activity {
                Some(shown) => Some(shown.read(cx).keep(cx)),
                None => self.activity_kept.clone(),
            },
        }
    }
}

impl Kept {
    /// Makes the shared range the one this showed, which is a part of what it was.
    pub fn take_range(&self, cx: &mut App) {
        if let Some(kept) = self.activity.as_ref().filter(|_| self.on_activity) {
            kept.take_range(cx);
        }
    }

    /// The changes to accounts around a moment; the shared range stays as it is.
    fn accounts_at(self, at_us: u64) -> Self {
        let at = (at_us / SECOND) as i64;
        Self {
            part: Part::Accounts,
            since: Since::Exact(at - ABOUT_S, at + ABOUT_S),
            seen: self.seen,
            folded: self.folded,
            ..Self::default()
        }
    }

    /// The day's failed sign-ins; the shared range stays as it is.
    fn failed_sign_ins(self) -> Self {
        let failed = list::Filters {
            conds: vec![list::Cond::Outcome(Outcome::Failed)],
            window: None,
        };
        Self {
            part: Part::SignIns,
            since: Since::Day,
            seen: self.seen,
            filters: HashMap::from([(Part::SignIns, failed)]),
            folded: self.folded,
            ..Self::default()
        }
    }
}

/// How far either side of a change's time is shown when it is opened from elsewhere.
const ABOUT_S: i64 = 3600;

fn search_words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_lowercase).collect()
}

impl Security {
    pub fn new(kept: Option<Kept>, link: &Link, cx: &mut Context<Self>) -> Self {
        #[allow(unused_mut)]
        let mut kept = kept.unwrap_or_default();
        let shared = picked(range::Scope::Security, cx);
        if shared != kept.seen {
            (kept.seen, kept.since) = (shared, Since::following(shared));
            kept.filters.values_mut().for_each(|f| f.window = None);
        }
        if link.subject == Some(Subject::SignIns) {
            kept = kept.failed_sign_ins();
        }
        if let (Some(Subject::Accounts), Some(at_us)) = (&link.subject, link.at_us) {
            kept = kept.accounts_at(at_us);
        }
        if let Some(Subject::Activity(whose)) = &link.subject {
            let own = kept
                .activity
                .take()
                .unwrap_or_else(|| activity::Kept::new(whose.clone(), cx));
            (kept.activity, kept.on_activity) = (Some(own.of(whose.clone(), cx)), true);
        } else if link.subject.is_some() {
            kept.on_activity = false;
        }
        #[cfg(debug_assertions)]
        {
            let var = |name: &str| std::env::var(format!("SYSMAN_DEV_SECURITY_{name}")).ok();
            match var("PART").as_deref() {
                Some("rights") => kept.part = Part::Rights,
                Some("accounts") => kept.part = Part::Accounts,
                Some("blocked") => kept.part = Part::Blocked,
                Some("checks") => kept.on_checks = true,
                Some("activity") => {
                    let own = activity::Kept::new(crate::data::activity::Subject::Everything, cx);
                    (kept.activity, kept.on_activity) = (Some(own.from_env()), true);
                }
                _ => {}
            }
            kept.text = var("QUERY").unwrap_or(kept.text);
            kept.open |= var("OPEN").is_some();
        }
        let list = List {
            part: kept.part,
            filters: kept.filters.get(&kept.part).cloned().unwrap_or_default(),
            words: search_words(&kept.text),
            selected: kept.selected,
            open: kept.open,
            sort: kept.sorts.get(&kept.part).copied(),
            ..List::default()
        };
        let left = cx.new(|_| Sidebar::new("security.left", Side::Left, SIDEBAR));
        cx.observe(&left, |_, _, cx| cx.notify()).detach();
        let right = cx.new(|_| Sidebar::on_demand("security.right", Side::Right, INSPECTOR));
        cx.subscribe(&right, |this: &mut Self, right, _: &Toggled, cx| {
            let collapsed = right.read(cx).collapsed();
            if this.shown.is_some() && collapsed != this.folded {
                this.folded = collapsed;
                cx.notify();
            }
        })
        .detach();
        let words = search_words(&kept.text);
        let mut this = Self {
            list: Held::new(list),
            checks: Checks::new(kept.only, kept.check, kept.checks_sort, words),
            on_checks: kept.on_checks,
            since: kept.since,
            seen: kept.seen,
            text: kept.text,
            filters: kept.filters,
            sorts: kept.sorts,
            input: None,
            book: None,
            read_at: 0,
            error: None,
            access: None,
            reading: None,
            asked: 0,
            sessions: None,
            all_sessions: false,
            left,
            right,
            folded: kept.folded,
            keys: cx.focus_handle(),
            brush: Brush::default(),
            shown: None,
            activity: None,
            activity_kept: kept.activity,
            unread: false,
            _poll: Self::poll(cx),
        };
        cx.observe_global::<Ranges>(Self::follow_range).detach();
        if kept.on_activity {
            this.show_activity(cx);
        }
        this.sync(cx);
        this.read(cx);
        if this.on_checks {
            this.open_checks(cx);
        }
        this
    }

    /// Ends with the screen.
    fn poll(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                if cx.update(|cx| paused(cx)) {
                    cx.background_executor().timer(PAUSED_POLL).await;
                    continue;
                }
                let got = cx.background_executor().spawn(async { sessions() }).await;
                let told = this.update(cx, |this, cx| {
                    this.sessions = Some(got);
                    cx.notify();
                });
                if told.is_err() {
                    return;
                }
                cx.background_executor().timer(SESSIONS_EVERY).await;
            }
        })
    }

    /// Reads the journal once; what was read before stays on screen until then.
    fn read(&mut self, cx: &mut Context<Self>) {
        self.unread = self.activity.is_some();
        if self.unread {
            return;
        }
        let reading = Reading::default();
        let (scope, since) = (self.since.scope(), self.since);
        let job = reading.job(scope.clone());
        self.reading = Some(reading);
        self.asked += 1;
        let asked = self.asked;
        let task = cx.background_executor().spawn(async move {
            let status = journal_data::status();
            let got = job().map(|got| {
                got.map(|mut book| {
                    recorded::add(&mut book, &scope);
                    book
                })
            });
            (status, got)
        });
        cx.spawn(async move |this, cx| {
            let (access, got) = task.await;
            this.update(cx, |this, cx| {
                let Some(got) = got.filter(|_| this.asked == asked && this.since == since) else {
                    return;
                };
                this.access = Some(access);
                this.apply(got, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn apply(&mut self, got: Result<Book, String>, cx: &mut Context<Self>) {
        self.reading = None;
        self.read_at = now_us();
        match got {
            Ok(mut book) => {
                let groups = std::mem::take(&mut book.groups);
                self.error = None;
                self.book = Some(book);
                self.list.with(cx, |l| {
                    l.groups = groups;
                    l.rebuild();
                });
            }
            Err(why) => self.error = Some(why),
        }
        #[cfg(debug_assertions)]
        self.dev_selection(cx);
        self.sync(cx);
        cx.notify();
    }

    #[cfg(debug_assertions)]
    fn dev_selection(&mut self, cx: &mut Context<Self>) {
        use crate::ui::widgets::table::Rows;
        let Ok(which) = std::env::var("SYSMAN_DEV_SECURITY_SELECT") else {
            return;
        };
        let key = match which.strip_prefix("session:") {
            Some(id) => Some(Key::Session(id.to_owned())),
            None => which.parse().ok().and_then(|row| self.list.read(cx).key(row)),
        };
        self.list.with(cx, |l| l.selected = key);
    }

    fn set_since(&mut self, since: Since, cx: &mut Context<Self>) {
        since.share(cx);
        self.seen = picked(range::Scope::Security, cx);
        self.show_since(since, cx);
    }

    fn follow_range(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let shared = picked(range::Scope::Security, cx);
        if shared == self.seen {
            return;
        }
        self.seen = shared;
        let since = Since::following(shared);
        if since != self.since {
            self.show_since(since, cx);
        }
    }

    fn show_since(&mut self, since: Since, cx: &mut Context<Self>) {
        self.since = since;
        self.filters.values_mut().for_each(|f| f.window = None);
        self.list.with(cx, |l| l.filters.window = None);
        self.read(cx);
    }

    fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        if page != Page::Activity {
            self.leave_activity(cx);
        }
        match page {
            Page::Part(part) => self.set_part(part, cx),
            Page::Checks => self.show_checks(cx),
            Page::Activity => self.show_activity(cx),
        }
    }

    fn show_activity(&mut self, cx: &mut Context<Self>) {
        if self.activity.is_some() {
            return;
        }
        let kept = match self.activity_kept.take() {
            Some(kept) => kept.now(cx),
            None => activity::Kept::new(crate::data::activity::Subject::Everything, cx),
        };
        let (keys, this) = (self.keys.clone(), cx.weak_entity());
        let activity = cx.new(|cx| Activity::new(kept, keys, this, cx));
        cx.subscribe(&activity, |this, _, Leaving(before): &Leaving, cx| {
            let kept = Kept {
                activity: Some(before.clone()),
                ..this.keep(cx)
            };
            left(Rc::new(kept), cx);
        })
        .detach();
        self.activity = Some(activity);
        cx.notify();
    }

    fn leave_activity(&mut self, cx: &mut Context<Self>) {
        let Some(activity) = self.activity.take() else { return };
        self.activity_kept = Some(activity.read(cx).keep(cx));
        if self.unread {
            self.read(cx);
        }
    }

    /// Goes to what a link or Back leads to without a new screen, so that the last picture stays while it is read.
    pub fn follow(&mut self, kept: Option<Kept>, link: &Link, cx: &mut Context<Self>) -> bool {
        let Some(activity) = self.activity.clone() else {
            return false;
        };
        if let Some(Subject::Activity(whose)) = &link.subject {
            activity.update(cx, |activity, cx| activity.follow(whose.clone(), cx));
            return true;
        }
        let kept = kept.filter(|k| k.on_activity && *link == Link::default());
        let Some(kept) = kept.and_then(|k| k.activity) else {
            return false;
        };
        activity.update(cx, |activity, cx| activity.restore(kept, cx));
        true
    }

    fn show_checks(&mut self, cx: &mut Context<Self>) {
        self.on_checks = true;
        self.open_checks(cx);
        self.sync(cx);
        cx.notify();
    }

    fn set_part(&mut self, part: Part, cx: &mut Context<Self>) {
        self.on_checks = false;
        let (filters, sorts) = (&mut self.filters, &mut self.sorts);
        self.list.with(cx, |l| {
            if l.part == part {
                return;
            }
            filters.insert(l.part, std::mem::take(&mut l.filters));
            sorts.extend(l.sort.take().map(|s| (l.part, s)));
            l.part = part;
            l.filters = filters.get(&part).cloned().unwrap_or_default();
            l.sort = sorts.get(&part).copied();
            l.selected = None;
            l.rebuild();
        });
        self.sync(cx);
        cx.notify();
    }

    fn filter(&mut self, change: impl FnOnce(&mut Filters), cx: &mut Context<Self>) {
        self.list.with(cx, |l| {
            change(&mut l.filters);
            l.rebuild();
        });
        self.sync(cx);
        cx.notify();
    }

    fn search(&mut self, text: String, cx: &mut Context<Self>) {
        self.list.with(cx, |l| {
            l.words = search_words(&text);
            l.rebuild();
        });
        self.checks.search(search_words(&text), cx);
        self.text = text;
        cx.notify();
    }

    fn selected(&self, cx: &App) -> Option<Key> {
        self.list.read(cx).selected.clone()
    }

    fn select(&mut self, key: Option<Key>, cx: &mut Context<Self>) {
        if self.on_checks {
            self.checks.list.with(cx, |l| l.selected = None);
        } else {
            self.list.with(cx, |l| l.selected = key);
        }
        self.sync(cx);
        cx.notify();
    }

    /// The table changes its selection by itself, so the pane follows it.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let list = self.list.read(cx);
        let key = match &list.selected {
            _ if self.on_checks => self.checks.list.read(cx).chosen().map(|c| Key::Check(c.kind)),
            Some(key @ Key::Session(_)) => Some(key.clone()),
            _ => list.chosen().map(|l| l.key.clone()),
        };
        if key != self.shown {
            self.shown = key;
            cx.notify();
        }
        let open = self.inspector_open();
        if self.right.read(cx).collapsed() == open {
            self.right.update(cx, |s, cx| s.set_collapsed(!open, cx));
        }
    }

    fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        self.folded = !self.folded;
        self.sync(cx);
        cx.notify();
    }

    fn copy_row(&self, cx: &mut Context<Self>) {
        let text = if self.on_checks {
            self.checks.list.read(cx).copied()
        } else {
            let list = self.list.read(cx);
            list.chosen().map(|line| list.copied(line))
        };
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn inspector_open(&self) -> bool {
        self.shown.is_some() && !self.folded
    }

    fn typing(&self, window: &Window, cx: &App) -> bool {
        self.input
            .as_ref()
            .is_some_and(|i| i.read(cx).focus_handle(cx).contains_focused(window, cx))
    }

    fn ensure_widgets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.is_none() {
            let (text, hint) = (self.text.clone(), self.hint(cx));
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint).default_value(text));
            cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    this.search(text, cx);
                }
            })
            .detach();
            self.input = Some(input);
        }
        if let Some(rows) = self.list.pending.take() {
            let table = grid::state(Table::new(rows), None, window, cx);
            cx.observe(&table, |this, _, cx| this.sync(cx)).detach();
            self.list.state = Some(table);
        }
    }

    fn hint(&self, cx: &App) -> &'static str {
        match self.list.read(cx).part {
            _ if self.on_checks => "Search the checks",
            Part::Blocked => "Search programs, files, ports",
            _ => "Search users, addresses, commands",
        }
    }

    fn toolbar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity().downgrade();
        let list = self.list.read(cx);
        let (selected, open) = (self.shown.is_some(), self.inspector_open());
        let page = match self.on_checks {
            true => Page::Checks,
            false => Page::Part(list.part),
        };
        toolbar(cx)
            .children(views::switch(Tab::Logs, cx))
            .child(sidebar_button(&self.left, cx))
            .child(self.search_box(cx))
            .child(parts(page, this.clone(), cx))
            .child(export_button("security-export", this, Self::export))
            .child(
                inspector_button(Button::new("security-inspector").small(), "line", selected, open)
                    .ml_auto()
                    .selected(open)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_inspector(cx))),
            )
    }

    fn search_box(&self, cx: &Context<Self>) -> Div {
        if self.on_checks {
            return search_field(
                self.input.as_ref(),
                self.checks_chip(cx).into_iter().collect(),
                None,
                cx,
            );
        }
        let t = theme(cx);
        let list = self.list.read(cx);
        let mut chips: Vec<AnyElement> = list
            .filters
            .conds
            .iter()
            .enumerate()
            .map(|(i, cond)| {
                let (key, value) = cond.words(list.part);
                let remove = cond.clone();
                chip(
                    ("security-chip", i),
                    t.selection,
                    words(key, value, cx),
                    "Remove this filter",
                    cx.listener(move |this, _, _, cx| this.filter(|f| f.toggle(remove.clone()), cx)),
                    cx,
                )
                .into_any_element()
            })
            .collect();
        chips.extend(list.filters.window.map(|(from, to)| {
            chip(
                "security-window",
                t.selection,
                words("time", format!("{} – {}", when(from), when(to)), cx),
                "Show the whole time again",
                cx.listener(|this, _, _, cx| this.filter(|f| f.window = None, cx)),
                cx,
            )
            .into_any_element()
        }));
        let clear = (!chips.is_empty()).then(|| {
            remove_button("security-clear", "Remove every filter", cx)
                .mr(rem_px(6.))
                .on_click(cx.listener(|this, _, _, cx| this.filter(|f| *f = Filters::default(), cx)))
                .into_any_element()
        });
        search_field(self.input.as_ref(), chips, clear, cx)
    }

    fn export(&self, cx: &App) -> (String, Export) {
        let list = self.list.read(cx);
        let what = match list.part {
            _ if self.on_checks => "checks",
            Part::SignIns => "sign-ins",
            Part::Rights => "administrator",
            Part::Accounts => "accounts",
            Part::Blocked => "blocked",
        };
        let now = clock((now_us() / SECOND) as f64, "%Y%m%d-%H%M%S");
        let rows = if self.on_checks {
            self.checks.list.read(cx).export()
        } else {
            list.export()
        };
        (format!("sysman-{what}-{now}.csv"), rows)
    }

    fn header(&self, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let this = cx.entity().downgrade();
        let list = self.list.read(cx);
        let count = |outcome, strangers: Option<bool>| -> u64 {
            let of = |g: &&Group| {
                let far = g.network == Some(Network::Internet);
                g.part == list.part && g.outcome == outcome && strangers.is_none_or(|s| s == far)
            };
            let times = list.groups.iter().filter(of).flat_map(|g| &g.times);
            times.map(|t| u64::from(t.n)).sum()
        };
        let colour = |o| Some(tone(o).colour(t));
        let say = |n: u64, label: &'static str, o| tally(thousands(n as i64), label, colour(o), cx);
        let told = match list.part {
            Part::SignIns => {
                let mut told = vec![
                    say(count(Outcome::Allowed, None), "signed in", Outcome::Allowed),
                    say(count(Outcome::Failed, Some(false)), "failed locally", Outcome::Failed),
                ];
                let far = count(Outcome::Failed, Some(true));
                told.extend((far > 0).then(|| say(far, "failed from the internet", Outcome::Failed)));
                let refused = count(Outcome::Refused, None);
                told.extend((refused > 0).then(|| say(refused, "refused", Outcome::Refused)));
                told
            }
            Part::Rights => {
                let mut told = vec![
                    say(count(Outcome::Allowed, None), "allowed", Outcome::Allowed),
                    say(count(Outcome::Refused, None), "refused", Outcome::Refused),
                ];
                let failed = count(Outcome::Failed, None);
                told.extend((failed > 0).then(|| say(failed, "not run", Outcome::Failed)));
                told
            }
            Part::Accounts => vec![say(count(Outcome::Changed, None), "changes", Outcome::Changed)],
            Part::Blocked => [
                (Outcome::Refused, "blocked"),
                (Outcome::Changed, "would be blocked"),
                (Outcome::Failed, "logged only"),
            ]
            .into_iter()
            .map(|(o, label)| (count(o, None), label, o))
            .filter(|(n, ..)| *n > 0)
            .map(|(n, label, o)| say(n, label, o))
            .collect(),
        };
        let exact = matches!(self.since, Since::Exact(..));
        let short = (self.since == Since::Day).then(|| shortest(range::Scope::Security, Range::H24, cx));
        tallies(cx)
            .child(range_picker(range::Scope::Security).bare(exact))
            .child(
                segmented(
                    "security-range",
                    Since::ALL,
                    &self.since,
                    move |since, _, cx| {
                        this.update(cx, |this, cx| this.set_since(since, cx)).ok();
                    },
                    cx,
                )
                .flex_shrink_0(),
            )
            .children(short.flatten())
            .when(self.book.is_some() && !self.blind(cx), |d| d.children(told))
            .child(
                div()
                    .ml_auto()
                    .flex()
                    .flex_row()
                    .items_center()
                    .children(self.reading.is_some().then(|| spinner(cx)))
                    .child(
                        Button::new("security-again")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::RefreshCw))
                            .disabled(self.reading.is_some())
                            .map(|b| crate::ui::widgets::button::named(b, "Read the journal again"))
                            .on_click(cx.listener(|this, _, _, cx| this.read(cx))),
                    ),
            )
    }

    fn span(&self, cx: &App) -> Option<(u64, u64)> {
        let blocked = self.list.read(cx).part == Part::Blocked;
        self.book
            .as_ref()
            .map(|b| (if blocked { b.blocked.from_us } else { b.from_us }, b.to_us))
            .filter(|(from, to)| to > from)
    }

    fn strip(&self, cx: &Context<Self>) -> Option<Div> {
        let t = theme(cx);
        let (from, to) = self.span(cx)?;
        let list = self.list.read(cx);
        let (stacks, of) = bars(list.part, &list.groups, from, to);
        if stacks.iter().flatten().all(|n| *n == 0) {
            return None;
        }
        let order = [Outcome::Allowed, Outcome::Failed, Outcome::Refused, Outcome::Changed];
        let slice = self.brush.dragged().or_else(|| {
            let (a, b) = list.filters.window?;
            let f = |us: u64| (us.saturating_sub(from) as f32 / (to - from) as f32).clamp(0., 1.);
            Some((f(a), f(b)))
        });
        let drawn = timeline::bars(
            "security-strip",
            stacks.iter().copied(),
            order.map(|o| tone(o).colour(t)),
            cx,
        );
        let drawn = drawn.children(slice.map(|s| {
            timeline::slice(s)
                .top(px(-2.))
                .bottom(px(-2.))
                .rounded(rem_px(3.))
                .border_1()
                .border_color(t.blue.opacity(0.8))
                .bg(t.blue.opacity(0.08))
        }));
        let tip = format!("Each bar is {of} · drag across to narrow the time, double-click to clear");
        let drawn = brushable(drawn, |this| &mut this.brush, Self::brushed, cx)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
        Some(
            hairline_bottom(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(rem_px(3.))
                    .px(rem_px(14.))
                    .pt(rem_px(6.))
                    .pb(rem_px(6.)),
                t,
            )
            .child(div().flex().flex_row().child(drawn))
            .child(timeline::ticks(ticks(from, to, &TimeZone::system()), cx)),
        )
    }

    fn brushed(&mut self, brushed: Brushed, cx: &mut Context<Self>) {
        let Some((from, to)) = self.span(cx) else { return };
        match brushed {
            Brushed::Slice(a, b) => {
                let at = |f: f32| from + ((to - from) as f64 * f64::from(f)) as u64;
                self.filter(|f| f.window = Some((at(a), at(b))), cx);
            }
            Brushed::DoubleClick => self.filter(|f| f.window = None, cx),
            Brushed::Click => {}
        }
    }

    fn sidebar_items(&self, cx: &Context<Self>) -> AnyElement {
        let list = self.list.read(cx);
        let part = list.part;
        let groups = || list.groups.iter().filter(move |g| g.part == part);
        let size = |g: &Group| g.times.iter().map(|t| u64::from(t.n)).sum::<u64>();
        let entry = |icon: IconName, label: String, n: u64, cond: Cond| {
            let on = list.filters.conds.contains(&cond);
            item(format!("security-{label}-{icon:?}"), icon, label, on, cx)
                .child(item_count(thousands(n as i64), cx))
                .on_click(cx.listener(move |this, _, _, cx| this.filter(|f| f.toggle(cond.clone()), cx)))
        };
        let total = groups().map(size).sum::<u64>();
        let all = item(
            "security-all",
            IconName::LayoutList,
            "All",
            list.filters.conds.is_empty(),
            cx,
        )
        .child(item_count(thousands(total as i64), cx))
        .on_click(cx.listener(|this, _, _, cx| this.filter(|f| f.conds.clear(), cx)));
        let outcomes = [
            (Outcome::Allowed, IconName::CircleCheck),
            (Outcome::Failed, IconName::CircleStop),
            (Outcome::Refused, IconName::Hand),
        ];
        let outcomes = outcomes
            .into_iter()
            .filter(|_| part != Part::Accounts && part != Part::Blocked)
            .map(|(o, icon)| {
                let n = groups().filter(|g| g.outcome == o).map(size).sum();
                entry(icon, outcome_label(o, part).into(), n, Cond::Outcome(o))
            });
        let stopped = [
            (Outcome::Refused, IconName::Hand),
            (Outcome::Changed, IconName::CircleStop),
            (Outcome::Failed, IconName::FileText),
        ];
        let stopped = stopped
            .into_iter()
            .filter(|_| part == Part::Blocked)
            .filter_map(|(o, icon)| {
                let n: u64 = groups().filter(|g| g.outcome == o).map(size).sum();
                (n > 0).then(|| entry(icon, outcome_label(o, part).into(), n, Cond::Outcome(o)))
            });
        let networks = [
            (Network::Machine, IconName::Monitor),
            (Network::Local, IconName::Router),
            (Network::Provider, IconName::Waypoints),
            (Network::Internet, IconName::Globe),
        ];
        let networks: Vec<_> = networks
            .into_iter()
            .filter_map(|(network, icon)| {
                let n: u64 = groups().filter(|g| g.network == Some(network)).map(size).sum();
                (n > 0).then(|| entry(icon, network_label(network).into(), n, Cond::Network(network)))
            })
            .collect();
        let values = |title: &str, field: Field, icon: IconName| -> Vec<AnyElement> {
            let mut counts: HashMap<&Text, u64> = HashMap::new();
            for g in groups() {
                if let Some(value) = g.get(field) {
                    *counts.entry(value).or_default() += size(g);
                }
            }
            let mut counts: Vec<(&Text, u64)> = counts.into_iter().collect();
            counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            let rest = counts.len().saturating_sub(VALUES);
            let shown = counts.into_iter().take(VALUES).map(|(value, n)| {
                entry(icon, value.to_string(), n, Cond::Value(field, value.clone())).into_any_element()
            });
            let mut out: Vec<AnyElement> = shown.collect();
            if !out.is_empty() {
                out.insert(0, group(title, cx).into_any_element());
            }
            if rest > 0 {
                out.push(item_note(format!("and {rest} more; search for them"), cx).into_any_element());
            }
            out
        };
        let sections: Vec<AnyElement> = match part {
            Part::SignIns => {
                let mut out = values("User", Field::User, IconName::User);
                out.extend(values("How", Field::How, IconName::Lock));
                out
            }
            Part::Rights => {
                let mut out = values("Who", Field::User, IconName::User);
                out.extend(values("As", Field::As, IconName::ShieldCheck));
                out.extend(values("Through", Field::Through, IconName::SquareTerminal));
                out
            }
            Part::Accounts => {
                let mut out = values("Change", Field::Change, IconName::Pencil);
                out.extend(values("Account", Field::User, IconName::User));
                out.extend(values("By", Field::By, IconName::ShieldCheck));
                out
            }
            Part::Blocked => {
                let mut out = values("Stopped by", Field::Guard, IconName::ShieldCheck);
                out.extend(values("Program", Field::Program, IconName::SquareTerminal));
                out
            }
        };
        let title = match part {
            Part::SignIns => "Sign-ins",
            Part::Rights => "Administrator rights",
            Part::Accounts => "Accounts",
            Part::Blocked => "Blocked",
        };
        sidebar_list("security-filters", cx)
            .child(group(title, cx))
            .child(all)
            .children(outcomes)
            .children(stopped)
            .when(!networks.is_empty(), |d| d.child(group("From", cx)).children(networks))
            .children(sections)
            .when(part != Part::Blocked, |d| d.children(self.unknown(cx)))
            .into_any_element()
    }

    fn unknown(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(book) = self.book.as_ref().filter(|b| !b.unknown.is_empty()) else {
            return vec![];
        };
        let rest: u64 = book.unknown.iter().skip(PROGRAMS).map(|(_, n)| n).sum();
        let programs = book.unknown.iter().take(PROGRAMS).map(|(program, n)| {
            let source = written(false, &Word::Key("source"), program);
            let query = format!("{} {source}", written(false, &Word::Key("cat"), "signins"));
            item(
                format!("security-unknown-{program}"),
                IconName::FileText,
                program.to_string(),
                false,
                cx,
            )
            .child(item_count(thousands(*n as i64), cx))
            .tooltip(|window, cx| Tooltip::new("Lines not understood here; opens them in Logs").build(window, cx))
            .on_click(move |_, _, cx| open_logs(query.clone(), cx))
            .into_any_element()
        });
        let mut out = vec![group("Not recognised", cx).into_any_element()];
        out.extend(programs);
        if rest > 0 {
            out.push(
                item_note(format!("and {} lines of other programs", thousands(rest as i64)), cx).into_any_element(),
            );
        }
        out
    }

    fn own_only(&self) -> bool {
        self.access.is_some_and(|s| s.access == Access::OwnOnly)
    }

    /// A zero would say "nobody" where the answer is "not known".
    fn blind(&self, cx: &App) -> bool {
        let list = self.list.read(cx);
        let none = list.groups.iter().all(|g| g.part != list.part);
        // the blocked list's empty words say what is known, which counts of nothing would contradict
        none && (self.own_only() || list.part == Part::Blocked)
    }

    fn banners(&self, cx: &App) -> Option<Div> {
        if let Some(book) = self.book.as_ref().filter(|_| self.list.read(cx).part == Part::Blocked) {
            return self.blocked_banners(book, cx);
        }
        let own = self.own_only().then(|| {
            let text = "Showing only your own entries; who else signed in needs the system journal. To read it, join \
                        the systemd-journal group and sign in again:";
            banner(IconName::Lock, text, cx).children(command(JOIN_GROUP, cx))
        });
        let book = self.book.as_ref();
        let many = book.filter(|b| b.short == Some(Short::TooMany)).map(|b| {
            let text = format!(
                "There are more lines than are read at once. Nothing before {} is shown; choose a shorter range to see all of it.",
                when(b.from_us)
            );
            banner(IconName::Info, text, cx)
        });
        let failed = self.error.as_ref().filter(|_| book.is_some());
        let failed = failed.map(|e| {
            banner(
                IconName::TriangleAlert,
                format!("The journal could not be read again: {e}"),
                cx,
            )
        });
        let shown: Vec<Div> = [own, many, failed].into_iter().flatten().collect();
        (!shown.is_empty()).then(|| div().flex().flex_col().flex_shrink_0().children(shown))
    }

    fn looked_at(&self, book: &Book, part: Part) -> String {
        let blocked = part == Part::Blocked;
        let (lines, from, short) = match blocked {
            true => (book.blocked.lines, book.blocked.from_us, book.blocked.short),
            false => (book.lines, book.from_us, book.short),
        };
        let read = match lines {
            0 if blocked => "The journal has no kernel or audit lines".to_owned(),
            n if blocked => plural(n, "kernel or audit line was read", "kernel and audit lines were read"),
            0 => "The journal has no lines about sign-ins or rights".to_owned(),
            n => plural(n, "journal line was read", "journal lines were read"),
        };
        let mut text = format!("{read} from {} until {}.", when(from), when(book.to_us));
        if short == Some(Short::Younger) {
            text.push_str(" The journal holds nothing older.");
        }
        text
    }

    fn body(&self, cx: &App) -> AnyElement {
        let list = self.list.read(cx);
        let Some(book) = &self.book else {
            return match &self.error {
                Some(why) if self.access.is_some_and(|s| s.backend.is_none()) => state(
                    State::Unavailable,
                    "There is no journal to read here",
                    format!("Sign-ins are read from the systemd journal: {why}"),
                    cx,
                ),
                Some(why) => state(State::Failed, "The journal could not be read", why.clone(), cx),
                None if list.part == Part::Blocked => reading("Reading the journal…", cx),
                None => reading("Reading sign-ins from the journal…", cx),
            }
            .into_any_element();
        };
        if !list.lines.is_empty() {
            let table = self.list.state.as_ref().expect("built before the first draw");
            return grid::table(table, &self.keys, cx).into_any_element();
        }
        let looked = self.looked_at(book, list.part);
        let any = list.groups.iter().any(|g| g.part == list.part);
        if any {
            let some = "Something was found, but none of it fits the search and the filters.";
            return state(State::Nothing, "Nothing matches", some, cx).into_any_element();
        }
        if self.own_only() {
            let detail = "Only your own entries can be read, and they say nothing about this.";
            return state(State::NotPermitted, "Not known", detail, cx).into_any_element();
        }
        if list.part == Part::Blocked {
            return self.blocked_empty(book, cx).into_any_element();
        }
        let title = match list.part {
            Part::Blocked => "",
            Part::SignIns => "No sign-ins in this time",
            Part::Rights => "Nobody used administrator rights in this time",
            Part::Accounts => "No account changes in this time",
        };
        let looked = match list.part {
            Part::Rights => {
                format!("{looked} Polkit, which asks for a password in a window, logs only what it refused.")
            }
            _ => looked,
        };
        state(State::Nothing, title, looked, cx).into_any_element()
    }

    fn status(&self, cx: &App) -> Div {
        let t = theme(cx);
        let part = self.list.read(cx).part;
        let (tone, text) = match (&self.reading, &self.book, &self.error) {
            (Some(r), ..) if r.lines() > 0 => {
                (Tone::Notice, format!("Reading · {} lines", thousands(r.lines() as i64)))
            }
            (Some(_), ..) => (Tone::Notice, "Reading the journal".into()),
            (_, _, Some(_)) | (_, None, _) => (Tone::Bad, "Not read".into()),
            (_, Some(book), _) => (
                Tone::Good,
                format!(
                    "Read at {} · {}",
                    when(self.read_at),
                    self.looked_at(book, part).trim_end_matches('.')
                ),
            ),
        };
        let by_root = self.book.as_ref().map_or(0, |b| b.by_root);
        let note = match part {
            Part::Rights if by_root > 0 => Some(format!(
                "Not listed: {} by the system itself · polkit logs only what it refused",
                plural(by_root, "command", "commands")
            )),
            Part::Rights => Some("Polkit logs only what it refused".to_owned()),
            _ => None,
        };
        status_bar(cx)
            .child(status(tone.colour(t), text).min_w_0().truncate())
            .child(div().flex_1())
            .children(note.map(|n| div().min_w_0().truncate().child(n)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Part(Part),
    Checks,
    Activity,
}

/// The switch between the parts of Security, which Activity draws in a toolbar of its own.
fn parts(shown: Page, security: WeakEntity<Security>, cx: &App) -> impl IntoElement + use<> {
    let parts = [
        (Page::Part(Part::SignIns), "Sign-ins"),
        (Page::Part(Part::Rights), "Administrator"),
        (Page::Part(Part::Accounts), "Accounts"),
        (Page::Part(Part::Blocked), "Blocked"),
        (Page::Checks, "Checks"),
        (Page::Activity, "Activity"),
    ];
    let pick = move |page: Page, window: &mut Window, cx: &mut App| {
        let pick = |this: &mut Security, cx: &mut Context<Security>| {
            this.show(page, cx);
            if let Some(input) = &this.input {
                let hint = this.hint(cx);
                input.update(cx, |i, cx| i.set_placeholder(hint, window, cx));
            }
        };
        security.update(cx, pick).ok();
    };
    segmented("security-part", parts, &shown, pick, cx).flex_shrink_0()
}

/// Per bar, how many of each outcome in the order of [`Outcome`], and how long a bar is.
fn bars(part: Part, groups: &[Group], from: u64, to: u64) -> (Vec<[u64; 4]>, &'static str) {
    let long = (to - from).max(1);
    let smallest = if long > DAY / 4 { HOUR } else { 0 };
    let fits = BARS
        .iter()
        .find(|(w, _)| *w >= smallest && long.div_ceil(*w) <= BARS_MOST);
    let (width, name) = *fits.unwrap_or(&BARS[BARS.len() - 1]);
    let mut out = vec![[0; 4]; long.div_ceil(width) as usize];
    for g in groups.iter().filter(|g| g.part == part) {
        for t in g.times.iter().filter(|t| (from..=to).contains(&t.t_us)) {
            let at = ((t.t_us - from) / width) as usize;
            if let Some(bar) = out.get_mut(at) {
                bar[g.outcome as usize] += u64::from(t.n);
            }
        }
    }
    (out, name)
}

impl Render for Security {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(activity) = &self.activity {
            return activity.clone().into_any_element();
        }
        self.ensure_widgets(window, cx);
        let room = layout::place(Some(&self.left), Some(&self.right), window, cx);
        if let Some(state) = &self.list.state {
            let cols = self.list.read(cx).cols(room / window.rem_size() * 16.);
            grid::fit(state, cols, room, window, cx);
        }
        let rem = window.rem_size() / px(16.);
        let space = (f32::from(room) / rem, f32::from(window.viewport_size().height) / rem);
        self.fit_checks(room, window, cx);
        let on_checks = self.on_checks;
        let ready = if on_checks {
            self.checks_ready()
        } else {
            self.book.is_some() && !self.blind(cx)
        };
        let filters = sidebar::showing(&self.left, cx).then(|| {
            if on_checks {
                self.checks_sidebar(cx)
            } else {
                self.sidebar_items(cx)
            }
        });
        let filters = sidebar::sidebar(&self.left, filters, window, cx);
        let inspector = sidebar::showing(&self.right, cx).then(|| {
            panel::inspector("security-details", cx)
                .child(self.inspector(cx))
                .into_any_element()
        });
        let inspector = sidebar::sidebar(&self.right, inspector, window, cx);
        let main = div().flex().flex_col().flex_1().min_w_0().h_full();
        let main = if on_checks {
            main.child(self.checks_header(cx)).child(self.checks_body(cx))
        } else {
            let sign_ins = self.list.read(cx).part == Part::SignIns;
            main.child(self.header(cx))
                .children(self.banners(cx))
                .when(sign_ins, |d| d.child(self.now(space, cx)))
                .children(self.strip(cx))
                .child(self.body(cx))
        };
        let foot = if on_checks {
            self.checks_status(cx)
        } else {
            self.status(cx)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.keys)
            .key_context(LIST_CONTEXT)
            .when(self.shown.is_some(), |d| {
                d.on_action(cx.listener(|this, _: &ToggleDetails, _, cx| this.toggle_inspector(cx)))
                    .on_action(cx.listener(|this, _: &CopyRow, _, cx| this.copy_row(cx)))
            })
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if this.typing(window, cx) {
                    return;
                }
                match list_key(e) {
                    Some(ListKey::Close) if this.shown.is_some() => this.select(None, cx),
                    Some(ListKey::Open) if this.keys.is_focused(window) && this.shown.is_some() && this.folded => {
                        this.toggle_inspector(cx)
                    }
                    Some(ListKey::Copy) if this.keys.is_focused(window) && this.shown.is_some() => this.copy_row(cx),
                    Some(ListKey::Menu) if this.keys.is_focused(window) => crate::ui::widgets::rows::open_menu(window),
                    Some(ListKey::Step(by)) if this.on_checks => this.checks.list.step(by, cx),
                    Some(ListKey::Step(by)) => this.list.step(by, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(self.toolbar(cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .when(ready, |d| d.child(filters))
                    .child(main)
                    .child(inspector),
            )
            .child(foot)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;
