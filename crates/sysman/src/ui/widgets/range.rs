use std::collections::HashMap;

use gpui::{App, AppContext, Div, Global, Styled};
use sysman_config::Retention;

use crate::charts::trend::clock;
use crate::data::live::Live;
use crate::ui::shell::Tab;
use crate::ui::theme::theme;
use crate::ui::views::View;
use crate::ui::widgets::text::caption;

mod exact;
mod picker;

#[cfg(debug_assertions)]
pub use exact::pick_from_env;
pub(crate) use exact::{Form, Typed, typed};
pub use picker::{link_mark, range_picker};

/// Narrower than this, a series read every few seconds shows too little to read.
pub const LEAST_S: i64 = 60;
/// The collector writes what it holds every minute or two, so a read this long after an exact end is final.
const SETTLED_S: i64 = 240;
/// Pruning runs now and then, so a range of exactly the time kept is not short of it.
const PRUNED_S: i64 = 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Range {
    M5,
    M30,
    H1,
    H6,
    H24,
    D7,
}

impl Range {
    pub const ALL: [Range; 6] = [Self::M5, Self::M30, Self::H1, Self::H6, Self::H24, Self::D7];

    pub fn label(self) -> &'static str {
        match self {
            Self::M5 => "5 min",
            Self::M30 => "30 min",
            Self::H1 => "1 hr",
            Self::H6 => "6 hr",
            Self::H24 => "24 hr",
            Self::D7 => "7 day",
        }
    }

    fn short(self) -> &'static str {
        match self {
            Self::M5 => "5m",
            Self::M30 => "30m",
            Self::H1 => "1h",
            Self::H6 => "6h",
            Self::H24 => "24h",
            Self::D7 => "7d",
        }
    }

    fn over(self) -> &'static str {
        match self {
            Self::M5 => "The last 5 min",
            Self::M30 => "The last 30 min",
            Self::H1 => "The last 1 hr",
            Self::H6 => "The last 6 hr",
            Self::H24 => "The last 24 hr",
            Self::D7 => "The last 7 days",
        }
    }

    pub fn span_s(self) -> i64 {
        match self {
            Self::M5 => 300,
            Self::M30 => 1800,
            Self::H1 => 3600,
            Self::H6 => 6 * 3600,
            Self::H24 => 86400,
            Self::D7 => 7 * 86400,
        }
    }
}

/// What a screen shows: a span that ends now and moves with it, or one between two fixed times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    Last(Range),
    /// Unix seconds.
    Exact(i64, i64),
}

impl Period {
    pub fn live(self) -> bool {
        matches!(self, Self::Last(_))
    }

    pub fn span_s(self) -> i64 {
        match self {
            Self::Last(range) => range.span_s(),
            Self::Exact(from, to) => to - from,
        }
    }

    pub fn bounds(self, now: f64) -> (i64, i64) {
        match self {
            Self::Last(range) => (now as i64 - range.span_s(), now as i64),
            Self::Exact(from, to) => (from, to),
        }
    }

    /// [`Self::bounds`] for a chart, whose newest end is this moment and not the second it began.
    pub fn span(self, now: f64) -> (f64, f64) {
        let (from, to) = self.bounds(now);
        (from as f64, if self.live() { now } else { to as f64 })
    }

    /// Whether what was read at `read_at` has to be read again.
    pub fn due(self, live: &Live, read_at: f64, now: f64, every_s: f64) -> bool {
        match self {
            Self::Last(range) => live.reload_due(read_at, now, range.span_s() as f64, every_s),
            Self::Exact(..) => self.unsettled(read_at, now, every_s),
        }
    }

    /// [`Self::due`] for what has no live rings to fill a pause.
    pub fn due_unaided(self, read_at: f64, now: f64, every_s: f64) -> bool {
        match self {
            Self::Last(_) => now - read_at > every_s,
            Self::Exact(..) => self.unsettled(read_at, now, every_s),
        }
    }

    fn unsettled(self, read_at: f64, now: f64, every_s: f64) -> bool {
        now - read_at > every_s && read_at < (self.bounds(now).1 + SETTLED_S) as f64
    }

    pub fn label(self) -> String {
        match self {
            Self::Last(range) => range.label().into(),
            Self::Exact(from, to) => {
                let (from, to) = ends(from, to, now_s());
                format!("{from} – {to}")
            }
        }
    }

    /// `in the last 30 min`, or `from 30 Dec 22:00 to 31 Dec 06:00`.
    pub fn within(self) -> String {
        match self {
            Self::Last(range) => format!("in the last {}", range.over().trim_start_matches("The last ")),
            Self::Exact(from, to) => {
                let (from, to) = ends(from, to, now_s());
                format!("from {from} to {to}")
            }
        }
    }
}

/// Both ends in as few words as leave no doubt which day is meant.
fn ends(from: i64, to: i64, now: i64) -> (String, String) {
    let at = |t: i64, pattern: &str| clock(t as f64, pattern);
    let time = if to - from < 600 { "%H:%M:%S" } else { "%H:%M" };
    let day = |t: i64| at(t, "%F");
    let dated = |t: i64| {
        let date = if at(t, "%Y") == at(now, "%Y") {
            "%-d %b"
        } else {
            "%-d %b %Y"
        };
        at(t, &format!("{date} {time}"))
    };
    match (day(from) == day(to), day(from) == day(now)) {
        (true, true) => (at(from, time), at(to, time)),
        (true, false) => (dated(from), at(to, time)),
        _ => (dated(from), dated(to)),
    }
}

pub(crate) fn now_s() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Each part of the app that has a range to pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    Dashboard,
    Processes,
    /// The selected process.
    Process,
    Groups,
    Services,
    /// The selected unit.
    Unit,
    Network,
    Disk,
    Gpu,
    Energy,
    Hardware,
    Logs,
    Security,
    Activity,
    Findings,
    Connections,
    Explorer,
}

impl Scope {
    const ALL: [Scope; 17] = [
        Self::Dashboard,
        Self::Processes,
        Self::Process,
        Self::Groups,
        Self::Services,
        Self::Unit,
        Self::Network,
        Self::Disk,
        Self::Gpu,
        Self::Energy,
        Self::Hardware,
        Self::Logs,
        Self::Security,
        Self::Activity,
        Self::Findings,
        Self::Connections,
        Self::Explorer,
    ];

    fn place(self) -> (Tab, View) {
        let tab = match self {
            Self::Groups => return (Tab::Processes, View::Groups),
            Self::Dashboard => Tab::Dashboard,
            Self::Processes | Self::Process => Tab::Processes,
            Self::Services | Self::Unit => Tab::Services,
            Self::Network => Tab::Network,
            Self::Disk => Tab::Disk,
            Self::Gpu => Tab::Gpu,
            Self::Energy => Tab::Energy,
            Self::Hardware => Tab::Hardware,
            Self::Logs => Tab::Logs,
            Self::Security | Self::Activity => return (Tab::Logs, View::Security),
            Self::Findings => return (Tab::Help, View::Findings),
            Self::Connections => return (Tab::Network, View::Connections),
            Self::Explorer => Tab::Explorer,
        };
        (tab, View::Main)
    }

    fn at(tab: Tab, view: View) -> impl Iterator<Item = Scope> {
        Self::ALL.into_iter().filter(move |s| s.place() == (tab, view))
    }

    /// What it shows until a range is picked anywhere.
    fn first(self) -> Range {
        match self {
            Self::Services | Self::Activity => Range::H24,
            Self::Disk | Self::Findings | Self::Connections | Self::Explorer => Range::H1,
            Self::Security => Range::D7,
            _ => Range::M30,
        }
    }

    /// What it reads, and for how many days that is kept.
    fn kept(self, r: &Retention) -> (&'static str, u32) {
        match self {
            Self::Process | Self::Groups | Self::Unit | Self::Findings => ("Process detail is", r.proc_rollup_days),
            Self::Services => ("Failures are", r.events_days),
            _ => ("Readings are", r.rollup_15m_days.max(r.rollup_1m_days)),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Picked {
    /// Kept under an exact range, to go back to.
    preset: Option<Range>,
    exact: Option<(i64, i64)>,
}

impl Picked {
    fn chosen(self) -> Option<Period> {
        let exact = self.exact.map(|(from, to)| Period::Exact(from, to));
        exact.or(self.preset.map(Period::Last))
    }

    fn period(self, scope: Scope) -> Period {
        match self.exact {
            Some((from, to)) => Period::Exact(from, to),
            None => Period::Last(self.preset.unwrap_or(scope.first())),
        }
    }

    fn pick(&mut self, period: Period) {
        match period {
            Period::Last(range) => {
                *self = Self {
                    preset: Some(range),
                    exact: None,
                }
            }
            Period::Exact(from, to) => self.exact = Some((from, to)),
        }
    }
}

/// The range every linked part shows, and those that keep their own, for the session.
#[derive(Default)]
pub struct Ranges {
    shared: Picked,
    own: HashMap<Scope, Picked>,
}

impl Global for Ranges {}

impl Ranges {
    fn of(&self, scope: Scope) -> Picked {
        self.own.get(&scope).copied().unwrap_or(self.shared)
    }

    fn of_mut(&mut self, scope: Scope) -> &mut Picked {
        self.own.get_mut(&scope).unwrap_or(&mut self.shared)
    }
}

pub fn period(scope: Scope, cx: &App) -> Period {
    let picked = cx.try_global::<Ranges>().map(|r| r.of(scope));
    picked.unwrap_or_default().period(scope)
}

/// `None` until a range is picked, for a screen whose own default is not a [`Range`].
pub fn picked(scope: Scope, cx: &App) -> Option<Period> {
    cx.try_global::<Ranges>().and_then(|r| r.of(scope).chosen())
}

pub fn linked(scope: Scope, cx: &App) -> bool {
    cx.try_global::<Ranges>().is_none_or(|r| !r.own.contains_key(&scope))
}

pub fn pick(scope: Scope, period: Period, cx: &mut App) {
    read_limits(cx);
    cx.default_global::<Ranges>().of_mut(scope).pick(period);
}

/// Picks the time between two moments, in either order, as far as it has passed.
pub fn pick_between(scope: Scope, a: f64, b: f64, cx: &mut App) {
    if let Some((from, to)) = passed(a.min(b) as i64, a.max(b).ceil() as i64, now_s(), LEAST_S) {
        pick(scope, Period::Exact(from, to), cx);
    }
}

/// `None` for a time still to come; one too short to show anything is widened around its middle.
fn passed(from: i64, to: i64, now: i64, least_s: i64) -> Option<(i64, i64)> {
    let to = to.min(now);
    if from >= to {
        return None;
    }
    if to - from >= least_s {
        return Some((from, to));
    }
    let to = ((from + to) / 2 + least_s / 2).min(now);
    Some((to - least_s, to))
}

pub fn go_live(scope: Scope, cx: &mut App) {
    cx.default_global::<Ranges>().of_mut(scope).exact = None;
}

pub fn link(scope: Scope, on: bool, cx: &mut App) {
    let ranges = cx.default_global::<Ranges>();
    if on {
        ranges.own.remove(&scope);
    } else {
        ranges.own.insert(scope, ranges.shared);
    }
}

/// The time being dragged across a chart, which every chart of its scope marks.
#[derive(Default)]
struct Dragged(Option<(Scope, f64, f64)>);

impl Global for Dragged {}

pub fn drag(scope: Scope, from: f64, to: f64, cx: &mut App) {
    cx.set_global(Dragged(Some((scope, from, to))));
}

pub fn dragged(scope: Scope, cx: &App) -> Option<(f64, f64)> {
    let (of, from, to) = cx.try_global::<Dragged>()?.0?;
    (of == scope).then_some((from, to))
}

pub fn dropped(cx: &mut App) -> Option<(f64, f64)> {
    let (_, from, to) = cx.default_global::<Dragged>().0.take()?;
    Some((from, to))
}

/// Opens a screen at the time a link carries, whether or not it follows the others.
pub fn arrive(tab: Tab, view: View, (from, to): (i64, i64), cx: &mut App) {
    for scope in Scope::at(tab, view) {
        pick_between(scope, from as f64, to as f64, cx);
    }
}

/// Escape on a screen: takes back a drag, else an exact time. `false` where there is neither.
pub fn leave_exact(tab: Tab, view: View, cx: &mut App) -> bool {
    if dropped(cx).is_some() {
        return true;
    }
    // Logs and Security have presets that are exact times to the others, and Activity goes back by steps of its own
    let exact: Vec<Scope> = Scope::at(tab, view)
        .filter(|&s| !matches!(s, Scope::Logs | Scope::Security | Scope::Activity) && !period(s, cx).live())
        .collect();
    for &scope in &exact {
        go_live(scope, cx);
    }
    !exact.is_empty()
}

/// How long the collector keeps what the screens read.
#[derive(Default)]
struct Limits(Retention);

impl Global for Limits {}

fn read_limits(cx: &mut App) {
    if cfg!(test) {
        return;
    }
    let read =
        cx.background_spawn(async { sysman_config::Config::load(&sysman_config::config_path()).map(|c| c.retention) });
    cx.spawn(async move |cx| {
        // a file the collector refuses is told of in Settings
        if let Ok(retention) = read.await {
            cx.update(|cx| {
                cx.set_global(Limits(retention));
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

/// How many days process detail is kept.
pub fn process_days(cx: &App) -> u32 {
    cx.try_global::<Limits>()
        .map_or_else(|| Retention::default().proc_rollup_days, |l| l.0.proc_rollup_days)
}

/// Said where the range asked for is shorter than any a screen offers.
pub fn shortest(scope: Scope, least: Range, cx: &App) -> Option<Div> {
    let short = matches!(period(scope, cx), Period::Last(r) if r.span_s() < least.span_s());
    let text = format!("{} is the shortest here", least.label());
    short.then(|| caption(text, cx).text_color(theme(cx).text_secondary))
}

/// Said where a screen has nothing, or not all, for the range because it is no longer kept.
pub fn not_kept(scope: Scope, cx: &App) -> Option<Div> {
    let defaults = Retention::default();
    let limits = cx.try_global::<Limits>().map_or(&defaults, |l| &l.0);
    let now = now_s();
    let text = too_old(scope.kept(limits), period(scope, cx).bounds(now as f64), now)?;
    let t = theme(cx);
    Some(caption(text, cx).text_color(t.ink(t.orange)))
}

fn too_old((what, days): (&str, u32), (from, to): (i64, i64), now: i64) -> Option<String> {
    let oldest = now - i64::from(days) * 86400;
    if from >= oldest - PRUNED_S {
        return None;
    }
    let kept = format!("{what} kept for {days} {}", if days == 1 { "day" } else { "days" });
    Some(if to <= oldest {
        format!("{kept}; this time is older")
    } else {
        format!("{kept}; the start of this time is older")
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::TestAppContext;

    use super::*;

    const LAST_NIGHT: Period = Period::Exact(1_798_574_400, 1_798_603_200);

    #[gpui::test]
    fn a_range_picked_on_one_screen_is_the_range_of_every_linked_one(cx: &mut TestAppContext) {
        cx.update(|cx| {
            pick(Scope::Dashboard, Period::Last(Range::H6), cx);
            for scope in Scope::ALL {
                assert_eq!(period(scope, cx), Period::Last(Range::H6), "{scope:?}");
            }
            pick(Scope::Disk, LAST_NIGHT, cx);
            assert_eq!(period(Scope::Energy, cx), LAST_NIGHT, "an exact time is shared as well");
        });
    }

    #[gpui::test]
    fn an_unlinked_screen_keeps_its_own_and_gives_none_away(cx: &mut TestAppContext) {
        cx.update(|cx| {
            pick(Scope::Dashboard, Period::Last(Range::H1), cx);
            link(Scope::Gpu, false, cx);
            assert_eq!(
                period(Scope::Gpu, cx),
                Period::Last(Range::H1),
                "it starts from what it showed"
            );
            pick(Scope::Dashboard, LAST_NIGHT, cx);
            assert_eq!(period(Scope::Gpu, cx), Period::Last(Range::H1));
            pick(Scope::Gpu, Period::Last(Range::M5), cx);
            assert_eq!(period(Scope::Dashboard, cx), LAST_NIGHT);
            link(Scope::Gpu, true, cx);
            assert_eq!(
                period(Scope::Gpu, cx),
                LAST_NIGHT,
                "linked again, it shows what the others do"
            );
        });
    }

    #[gpui::test]
    fn until_a_range_is_picked_each_screen_opens_on_the_one_it_always_did(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert_eq!(period(Scope::Dashboard, cx), Period::Last(Range::M30));
            assert_eq!(period(Scope::Disk, cx), Period::Last(Range::H1));
            assert_eq!(
                period(Scope::Services, cx),
                Period::Last(Range::H24),
                "half an hour would hide the failures of the night"
            );
            assert!(Scope::ALL.iter().all(|&s| linked(s, cx)));
        });
    }

    #[gpui::test]
    fn live_goes_back_to_the_preset_from_before_the_exact_time(cx: &mut TestAppContext) {
        cx.update(|cx| {
            pick(Scope::Network, Period::Last(Range::H24), cx);
            pick(Scope::Network, LAST_NIGHT, cx);
            assert!(leave_exact(Tab::Network, View::Main, cx));
            assert_eq!(period(Scope::Dashboard, cx), Period::Last(Range::H24));
            assert!(
                !leave_exact(Tab::Network, View::Main, cx),
                "an Escape with nothing to leave is for somebody else"
            );
        });
    }

    #[gpui::test]
    fn escape_takes_a_drag_back_before_it_leaves_the_time_on_screen(cx: &mut TestAppContext) {
        cx.update(|cx| {
            pick(Scope::Disk, LAST_NIGHT, cx);
            drag(Scope::Disk, 1., 2., cx);
            assert!(leave_exact(Tab::Disk, View::Main, cx));
            assert_eq!((dragged(Scope::Disk, cx), period(Scope::Disk, cx)), (None, LAST_NIGHT));
        });
    }

    #[gpui::test]
    fn a_link_opens_its_screen_at_its_time_even_where_the_screen_keeps_its_own(cx: &mut TestAppContext) {
        let Period::Exact(from, to) = LAST_NIGHT else {
            unreachable!()
        };
        cx.update(|cx| {
            link(Scope::Process, false, cx);
            arrive(Tab::Processes, View::Main, (from, to), cx);
            assert_eq!(period(Scope::Process, cx), LAST_NIGHT);
            assert_eq!(period(Scope::Processes, cx), LAST_NIGHT);
            assert_eq!(period(Scope::Groups, cx), LAST_NIGHT, "it is linked to the rest");
        });
    }

    #[test]
    fn a_live_range_moves_on_and_an_exact_one_stays() {
        let (now, later) = (1_798_700_000.4, 1_798_700_060.4);
        let live = Period::Last(Range::M5);
        assert_eq!(live.bounds(now), (1_798_699_700, 1_798_700_000));
        assert_eq!(live.bounds(later), (1_798_699_760, 1_798_700_060));
        assert_eq!(live.span(now).1, now, "the line reaches this moment");
        assert_eq!(LAST_NIGHT.bounds(now), LAST_NIGHT.bounds(later));
        assert_eq!(LAST_NIGHT.span(now), (1_798_574_400., 1_798_603_200.));
    }

    #[test]
    fn an_exact_time_is_read_again_only_until_the_collector_has_written_all_of_it() {
        let live = Live::default();
        let recent = Period::Exact(1000, 2000);
        assert!(!recent.due(&live, 2010., 2030., 60.), "not on every tick");
        assert!(
            recent.due(&live, 2010., 2080., 60.),
            "its last minute may not have been written yet"
        );
        assert!(!recent.due(&live, 2300., 90_000., 60.), "what is over does not change");
        assert!(!recent.due_unaided(2300., 90_000., 60.));
    }

    #[test]
    fn a_time_still_to_come_is_refused_and_one_too_short_is_widened() {
        assert_eq!(
            passed(100, 900, 500, LEAST_S),
            Some((100, 500)),
            "as far as it has passed"
        );
        assert_eq!(passed(600, 900, 500, LEAST_S), None);
        assert_eq!(passed(200, 210, 5000, LEAST_S), Some((175, 235)));
        assert_eq!(passed(490, 500, 500, LEAST_S), Some((440, 500)), "never past now");
    }

    #[test]
    fn what_is_no_longer_kept_is_said_with_the_limit_that_was_set() {
        let (now, day) = (100 * 86400, 86400);
        let kept = Retention {
            proc_rollup_days: 3,
            ..Retention::default()
        };
        let of = |scope: Scope, from: i64, to: i64| too_old(scope.kept(&kept), (now - from * day, now - to * day), now);
        assert_eq!(of(Scope::Process, 3, 0), None, "exactly what is kept");
        assert_eq!(
            of(Scope::Process, 7, 0).as_deref(),
            Some("Process detail is kept for 3 days; the start of this time is older")
        );
        assert_eq!(
            of(Scope::Unit, 9, 8).as_deref(),
            Some("Process detail is kept for 3 days; this time is older")
        );
        assert_eq!(
            of(Scope::Dashboard, 9, 8),
            None,
            "readings are kept far longer than processes"
        );
        assert_eq!(
            of(Scope::Services, 95, 94).as_deref(),
            Some("Failures are kept for 90 days; this time is older")
        );
    }

    #[test]
    fn a_label_names_the_day_unless_it_is_today() {
        let at = |text: &str| {
            let civil: jiff::civil::DateTime = text.parse().unwrap();
            civil
                .to_zoned(jiff::tz::TimeZone::system())
                .unwrap()
                .timestamp()
                .as_second()
        };
        let label = |from: &str, to: &str| {
            let (from, to) = ends(at(from), at(to), at("2026-12-31T12:00:00"));
            format!("{from} – {to}")
        };
        assert_eq!(label("2026-12-31T03:00:00", "2026-12-31T04:00:00"), "03:00 – 04:00");
        assert_eq!(
            label("2026-12-30T03:00:00", "2026-12-30T04:00:00"),
            "30 Dec 03:00 – 04:00"
        );
        assert_eq!(
            label("2026-12-30T22:00:00", "2026-12-31T06:00:00"),
            "30 Dec 22:00 – 31 Dec 06:00"
        );
        assert_eq!(
            label("2025-12-30T22:00:00", "2025-12-30T22:05:30"),
            "30 Dec 2025 22:00:00 – 22:05:30",
            "seconds matter in a few minutes"
        );
    }

    #[gpui::test]
    fn an_exact_time_survives_changing_screens_and_escape_leaves_it(cx: &mut TestAppContext) {
        use crate::ui::context::Link;
        use crate::ui::shell::{navigate, settle, test_window};

        let (_, cx) = test_window(cx);
        let Period::Exact(from, to) = LAST_NIGHT else {
            unreachable!()
        };
        let link = Link {
            range: Some((from, to)),
            ..Link::default()
        };
        cx.update(|_, cx| navigate(Tab::Network, View::Main, link, cx));
        settle(cx);
        for tab in [Tab::Disk, Tab::Services, Tab::Energy, Tab::Processes, Tab::Dashboard] {
            cx.update(|_, cx| navigate(tab, View::Main, Link::default(), cx));
            settle(cx);
        }
        cx.update(|_, cx| assert_eq!(period(Scope::Dashboard, cx), LAST_NIGHT));
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.simulate_keystrokes("escape");
        cx.update(|_, cx| assert_eq!(period(Scope::Dashboard, cx), Period::Last(Range::M30)));
    }
}
