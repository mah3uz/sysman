use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, Context, Decorations, Entity, FocusHandle, Global, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, NavigationDirection, ParentElement, Pixels, Rems, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, WindowControlArea, div,
    prelude::FluentBuilder, px,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Escape, SelectAll};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable, Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;
use serde::{Deserialize, Serialize};

use crate::charts::format::TempUnit;
use crate::data::first_start;
use crate::data::helper;
use crate::data::live::{self, Conn, Event, Live};
use crate::data::prefs::prefs;
use crate::data::process::{self, Interval, ProcessFeed};
use crate::data::systemd;
use crate::screens::connections::Connections;
use crate::screens::dashboard::Dashboard;
use crate::screens::disk::Disk;
use crate::screens::energy::Energy;
use crate::screens::explorer::Explorer;
use crate::screens::gpu::Gpu;
use crate::screens::groups::Groups;
use crate::screens::hardware::Hardware;
use crate::screens::help::Help;
use crate::screens::help::cases::Cases;
#[cfg(debug_assertions)]
use crate::screens::help::picture;
use crate::screens::insights::Insights;
use crate::screens::logs::Logs;
use crate::screens::measure::Measure;
use crate::screens::network::Network;
use crate::screens::processes::Processes;
use crate::screens::security::Security;
use crate::screens::services::{Boot, Scheduled, Services, Startup};
use crate::ui::actions::{GoBack, GoForward};
use crate::ui::assistants::{CLOSED, FIRST};
use crate::ui::context::{Link, Subject};
use crate::ui::palette;
use crate::ui::places::{Keep, Kept, Mounted, Place, Places, restored};
use crate::ui::settings;
use crate::ui::theme::{self, Appearance, TextSize, Theme, rem_px, theme};
use crate::ui::views::{self, View};
use crate::ui::widgets::button::{button, named};
use crate::ui::widgets::range;
use crate::ui::widgets::ring::ring;
use crate::ui::widgets::text::said;
use crate::ui::widgets::{hairline, hairline_bottom};
use crate::ui::windows::{self, Which};

pub(crate) const TITLE_BAR_HEIGHT: Rems = rem_px(52.);
const STRIP_HEIGHT: Rems = rem_px(36.);
const STRIP_INSET: Rems = rem_px(3.);
const TAB_PADDING_X: Rems = rem_px(18.);
const TAB_MIN_WIDTH: Rems = rem_px(64.);
pub(crate) const CONTROL_HEIGHT: Rems = rem_px(32.);
const TAB_FONT: Rems = rem_px(13.);
/// Room each side of the centred strip: the refresh and settings controls and their margin.
const SIDE_WIDTH: Rems = rem_px(150.);
const DRAIN_EVERY: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tab {
    Dashboard,
    Processes,
    Services,
    Logs,
    Network,
    Disk,
    Explorer,
    Help,
    Gpu,
    Energy,
    Hardware,
}

impl Tab {
    pub const ALL: &[Tab] = &[
        Self::Dashboard,
        Self::Processes,
        Self::Services,
        Self::Logs,
        Self::Network,
        Self::Disk,
        Self::Explorer,
        Self::Help,
        Self::Gpu,
        Self::Energy,
        Self::Hardware,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Dashboard => "Dashboard",
            Self::Processes => "Processes",
            Self::Services => "Services",
            Self::Logs => "Logs",
            Self::Network => "Network",
            Self::Disk => "Disk",
            Self::Explorer => "Explorer",
            Self::Help => "Ask",
            Self::Gpu => "GPU",
            Self::Energy => "Energy",
            Self::Hardware => "Hardware",
        }
    }

    pub(crate) fn icon(self) -> IconName {
        match self {
            Self::Dashboard => IconName::Gauge,
            Self::Processes => IconName::List,
            Self::Services => IconName::Layers,
            Self::Logs => IconName::FileText,
            Self::Network => IconName::Network,
            Self::Disk => IconName::HardDrive,
            Self::Explorer => IconName::Activity,
            Self::Help => IconName::LifeBuoy,
            Self::Gpu => IconName::Monitor,
            Self::Energy => IconName::Zap,
            Self::Hardware => IconName::Cpu,
        }
    }
}

struct Navigator(WeakEntity<Shell>);

impl Global for Navigator {}

pub fn current(cx: &App) -> Option<Entity<Shell>> {
    cx.try_global::<Navigator>().and_then(|n| n.0.upgrade())
}

/// Deferred: a click may be handled inside the screen being left, which cannot be read until that returns.
pub fn navigate(tab: Tab, view: View, link: Link, cx: &mut App) {
    cx.defer(move |cx| {
        let from_ask = cx.active_window().is_some_and(|w| windows::is(Which::Ask, w, cx));
        match current(cx).filter(|_| !from_ask) {
            Some(shell) => shell.update(cx, |shell, cx| shell.show(tab, view, &link, cx)),
            None if windows::handle(Which::Ask, cx).is_some() => {
                let token = windows::token_for(Which::Main, cx);
                windows::show_main(Some((tab, view, link)), token.as_deref(), cx);
            }
            None => {}
        }
    });
}

pub fn find(window: &mut Window, cx: &mut App) {
    if let Some(shell) = current(cx) {
        let live = shell.update(cx, |shell, cx| {
            // what the screen can do is asked of what has the keys
            if !shell.body.contains_focused(window, cx) {
                shell.focus_screen(window, cx);
            }
            shell.live.clone()
        });
        palette::open(live, window, cx);
    }
}

/// The first field in the order of Tab is the screen's search; a screen without one has the palette.
pub fn search(window: &mut Window, cx: &mut App) {
    let Some(body) = current(cx).map(|s| s.read(cx).body.clone()) else {
        return;
    };
    let before = window.focused(cx);
    body.focus(window, cx);
    window.focus_next(cx);
    let first = window.focused(cx);
    while !window.context_stack().iter().any(|c| c.contains("Input")) {
        window.focus_next(cx);
        if window.focused(cx) == first {
            if let Some(before) = before {
                before.focus(window, cx);
            }
            return find(window, cx);
        }
    }
    window.dispatch_action(Box::new(SelectAll), cx);
}

pub fn step(direction: NavigationDirection, cx: &mut App) {
    with_shell(cx, move |shell, cx| shell.step(direction, cx));
}

/// For a screen that goes from one thing to another by itself: `before` is what it showed until now.
pub fn left(before: Kept, cx: &mut App) {
    with_shell(cx, |shell, cx| {
        let (tab, view) = (shell.tab, views::current(shell.tab, cx));
        let kept = Some(before);
        shell.places.leave(Place { tab, view, kept });
        cx.notify();
    });
}

/// After space came free. Other screens read it when they are opened.
pub fn space_changed(cx: &mut App) {
    crate::ui::now::again(cx);
    with_shell(cx, |shell, cx| {
        if let Some(disk) = shell.screen::<Disk>() {
            disk.update(cx, |disk, cx| disk.reread(cx));
        }
    });
}

/// Deferred: a click may be handled inside the screen being left, which cannot be read until that returns.
fn with_shell(cx: &mut App, f: impl FnOnce(&mut Shell, &mut Context<Shell>) + 'static) {
    cx.defer(move |cx| {
        if let Some(shell) = current(cx) {
            shell.update(cx, f);
        }
    });
}

/// Redraw throttle; collection always runs at the daemon's own interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refresh(Duration);

impl Refresh {
    pub const CHOICES: [Refresh; 5] = [
        Refresh(Duration::from_secs(2)),
        Refresh(Duration::from_secs(5)),
        Refresh(Duration::from_secs(10)),
        Refresh(Duration::from_secs(30)),
        Refresh(Duration::from_secs(60)),
    ];

    const KEY: &str = "app.refresh";

    pub fn label(self) -> SharedString {
        match self.0.as_secs() {
            60 => "1 min".into(),
            s => format!("{s} s").into(),
        }
    }

    /// Stored as seconds; anything else is the first choice.
    fn load() -> Self {
        Self::stored(prefs().lock().ok().and_then(|p| p.get::<u64>(Self::KEY)))
    }

    fn stored(secs: Option<u64>) -> Self {
        Self::CHOICES
            .into_iter()
            .find(|c| Some(c.0.as_secs()) == secs)
            .unwrap_or(Self::CHOICES[0])
    }

    fn save(self) {
        if let Ok(mut p) = prefs().lock() {
            p.set(Self::KEY, &self.0.as_secs());
        }
    }
}

pub fn refresh_interval() -> Duration {
    Refresh::load().0
}

/// Whether empty title-bar space moves the window; `Never` is for compositors that do not report tiling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TitlebarDrag {
    #[default]
    Auto,
    Never,
}

impl TitlebarDrag {
    pub const ALL: [TitlebarDrag; 2] = [Self::Auto, Self::Never];
    const KEY: &str = "display.titlebar_drag";

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Never => "Never",
        }
    }

    pub fn load() -> Self {
        prefs().lock().ok().and_then(|p| p.get(Self::KEY)).unwrap_or_default()
    }

    fn save(self) {
        if let Ok(mut p) = prefs().lock() {
            p.set(Self::KEY, &self);
        }
    }
}

/// What a press on empty title-bar space does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Press {
    Move,
    Maximize,
    Nothing,
}

/// While the compositor lays the window out (any tiled edge, maximised, fullscreen), a move request makes a tiled
/// window jump or float, so the title bar leaves it alone.
fn title_bar_press(
    setting: TitlebarDrag,
    decorations: Decorations,
    maximized: bool,
    fullscreen: bool,
    clicks: usize,
) -> Press {
    if setting == TitlebarDrag::Never || tiled(decorations) || maximized || fullscreen {
        Press::Nothing
    } else if clicks >= 2 {
        Press::Maximize
    } else {
        Press::Move
    }
}

/// How long the window may stay unfocused before live work pauses; `None` never pauses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseAfter(Option<Duration>);

impl PauseAfter {
    pub const CHOICES: [PauseAfter; 5] = [
        PauseAfter(Some(Duration::from_secs(60))),
        PauseAfter(Some(Duration::from_secs(180))),
        PauseAfter(Some(Duration::from_secs(300))),
        PauseAfter(Some(Duration::from_secs(600))),
        PauseAfter(None),
    ];
    const KEY: &str = "app.pause_after";

    pub fn time(self) -> Option<Duration> {
        self.0
    }

    pub fn label(self) -> SharedString {
        match self.0 {
            Some(d) => format!("After {} min", d.as_secs() / 60).into(),
            None => "Never".into(),
        }
    }

    /// Stored as seconds, 0 for never.
    pub fn load() -> Self {
        let secs = prefs().lock().ok().and_then(|p| p.get::<u64>(Self::KEY));
        Self::CHOICES
            .into_iter()
            .find(|c| Some(c.0.map_or(0, |d| d.as_secs())) == secs)
            .unwrap_or(Self::CHOICES[0])
    }

    fn save(self) {
        if let Ok(mut p) = prefs().lock() {
            p.set(Self::KEY, &self.0.map_or(0, |d| d.as_secs()));
        }
    }
}

/// Whether live work should stop: at once while the window is hidden, or once it has been unfocused for `after`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Idle {
    after: Option<Duration>,
    visible: bool,
    unfocused_since: Option<Instant>,
}

impl Idle {
    pub fn new(after: Option<Duration>) -> Self {
        Self {
            after,
            visible: true,
            unfocused_since: None,
        }
    }

    pub fn focus(&mut self, focused: bool, now: Instant) {
        if focused {
            self.unfocused_since = None;
        } else if self.unfocused_since.is_none() {
            self.unfocused_since = Some(now);
        }
    }

    pub fn show(&mut self, visible: bool) {
        self.visible = visible;
    }

    pub fn left(&self, now: Instant) -> Option<Duration> {
        let (after, since) = self.after.zip(self.unfocused_since)?;
        after
            .checked_sub(now.duration_since(since))
            .filter(|left| self.visible && !left.is_zero())
    }

    pub fn paused(&self, now: Instant) -> bool {
        !self.visible
            || self
                .after
                .zip(self.unfocused_since)
                .is_some_and(|(after, since)| now.duration_since(since) >= after)
    }
}

/// Set while live work is paused, for the animations that would otherwise keep asking for frames.
pub struct Paused(bool);

impl Global for Paused {}

pub fn paused(cx: &App) -> bool {
    cx.try_global::<Paused>().is_some_and(|p| p.0)
}

pub struct AskUnused(pub bool);

impl Global for AskUnused {}

pub fn resting(cx: &App) -> bool {
    let unused = cx.try_global::<AskUnused>().is_some_and(|u| u.0);
    match (windows::handle(Which::Main, cx), windows::handle(Which::Ask, cx)) {
        (_, None) => paused(cx),
        (None, _) => unused,
        _ => paused(cx) && unused,
    }
}

pub struct Shell {
    tab: Tab,
    active: Mounted,
    /// Around the screen, for one with no list of its own to take the keys.
    body: FocusHandle,
    /// The open screen has yet to be given the keys, which needs the window a frame has.
    unfocused: bool,
    kept: HashMap<(Tab, View), Kept>,
    places: Places,
    live: Entity<Live>,
    events: Option<Receiver<Event>>,
    feed: Entity<ProcessFeed>,
    feed_events: Option<Receiver<process::Event>>,
    feed_interval: Interval,
    refresh: Refresh,
    drawn: Instant,
    pending: bool,
    /// A process table arrived since the last redraw; it is shown with the next one, so both cost one frame.
    feed_pending: bool,
    /// The next process table is shown on arrival: a newly opened tab should not wait a whole interval for it.
    feed_eager: bool,
    helper_running: bool,
    pause_after: PauseAfter,
    drag: TitlebarDrag,
    idle: Idle,
    paused: bool,
    /// Window activation and visibility observers, made on the first render, which is the first to see the window.
    watching: Vec<Subscription>,
    /// The way to what sysman can read is offered, as this is its first start here.
    first_look: bool,
    #[cfg(debug_assertions)]
    frames: Option<(Instant, u32)>,
}

fn view_for(link: &Link, view: View) -> View {
    match link.subject {
        Some(Subject::SignIns | Subject::Accounts | Subject::Activity(_)) => View::Security,
        Some(Subject::Port(_)) => View::Connections,
        Some(Subject::Case(_)) => View::Cases,
        _ => view,
    }
}

/// A choice, and not how something looks: a history that was turned off stays off.
fn outlasts_reset(key: &str) -> bool {
    key.starts_with("app.") || key.starts_with("display.") || ["ask.history", FIRST, CLOSED].contains(&key)
}

impl Shell {
    pub fn new(open: Option<(Tab, View, Link)>, cx: &mut Context<Self>) -> Self {
        let navigator = Navigator(cx.weak_entity());
        cx.set_global(navigator);
        let live = cx.new(|_| Live::default());
        settings::install(live.clone(), cx.entity().downgrade(), Arc::new(systemd::System), cx);
        cx.observe(&live, |_, _, cx| cx.notify()).detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DRAIN_EVERY).await;
                if this.update(cx, |shell, cx| shell.drain(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let feed = cx.new(|_| ProcessFeed::default());
        let feed_interval = Interval::default();
        let (place, link) = open
            .map(|(tab, view, link)| ((tab, view_for(&link, view)), link))
            .unzip();
        #[cfg(debug_assertions)]
        let place = place.or_else(|| {
            std::env::var("SYSMAN_DEV_TAB")
                .ok()
                .and_then(|name| views::named(&name))
        });
        #[cfg(debug_assertions)]
        let place = place.or_else(picture::place);
        let (tab, view) = place.unwrap_or((Tab::Dashboard, View::Main));
        views::remember(tab, view, cx);
        #[cfg(debug_assertions)]
        range::pick_from_env(cx);
        let pause_after = PauseAfter::load();
        #[cfg(debug_assertions)]
        let idle_after = std::env::var("SYSMAN_DEV_PAUSE_AFTER_S")
            .ok()
            .and_then(|s| s.parse().ok())
            .map_or(pause_after.0, |s| Some(Duration::from_secs(s)));
        #[cfg(not(debug_assertions))]
        let idle_after = pause_after.0;
        let shell = Self {
            tab,
            active: mount(tab, None, &link.unwrap_or_default(), &live, &feed, cx),
            body: cx.focus_handle(),
            unfocused: true,
            kept: HashMap::new(),
            places: Places::default(),
            events: live::socket_path().map(live::spawn),
            feed_events: live::socket_path().map(|path| process::spawn(path, feed_interval.clone())),
            feed_interval,
            feed,
            live,
            refresh: Refresh::load(),
            drawn: Instant::now(),
            pending: false,
            feed_pending: false,
            feed_eager: true,
            helper_running: false,
            pause_after,
            drag: TitlebarDrag::load(),
            idle: Idle::new(idle_after),
            paused: false,
            watching: Vec::new(),
            first_look: first_start::offered(),
            #[cfg(debug_assertions)]
            frames: std::env::var_os("SYSMAN_DEV_FRAMES").map(|_| (Instant::now(), 0)),
        };
        shell.sync_feed(cx);
        cx.on_release(|shell, cx| {
            cx.set_global(Paused(false));
            // a feed that rests does not notice that nobody listens
            shell.feed_interval.store(1, Ordering::Relaxed);
        })
        .detach();
        shell
    }

    /// Only the tabs that show the process table pay for the daemon's scan; Network shows it only via the helper.
    fn sync_feed(&self, cx: &App) {
        let ms = match self.tab {
            _ if self.paused => 0,
            Tab::Help if views::current(self.tab, cx) == View::Main => 0,
            Tab::Dashboard | Tab::Processes | Tab::Disk | Tab::Help => self.refresh.0.as_millis() as u64,
            Tab::Network if self.helper_running => self.refresh.0.as_millis() as u64,
            _ => 0,
        };
        self.feed_interval.store(ms, Ordering::Relaxed);
    }

    pub fn pause_after(&self) -> PauseAfter {
        self.pause_after
    }

    pub fn set_pause_after(&mut self, choice: PauseAfter, cx: &mut Context<Self>) {
        self.pause_after = choice;
        self.idle.after = choice.0;
        choice.save();
        self.update_pause(cx);
        cx.notify();
    }

    pub fn titlebar_drag(&self) -> TitlebarDrag {
        self.drag
    }

    pub fn set_titlebar_drag(&mut self, choice: TitlebarDrag, cx: &mut Context<Self>) {
        self.drag = choice;
        choice.save();
        cx.notify();
    }

    /// Forgets sidebar widths, column choices and the like; the open tab is rebuilt to show the defaults.
    pub fn reset_layout(&mut self, cx: &mut Context<Self>) {
        if let Ok(mut p) = prefs().lock() {
            p.retain(outlasts_reset);
        }
        self.active = mount(self.tab, None, &Link::default(), &self.live, &self.feed, cx);
        self.unfocused = true;
        cx.notify();
    }

    /// Takes up preferences that were edited by hand in `ui.toml`, already reloaded.
    pub fn prefs_changed(&mut self, cx: &mut Context<Self>) {
        self.refresh = Refresh::load();
        self.sync_feed(cx);
        self.pause_after = PauseAfter::load();
        self.idle.after = self.pause_after.0;
        self.update_pause(cx);
        self.drag = TitlebarDrag::load();
        TempUnit::reload();
        let (appearance, size) = (Appearance::load(), TextSize::load());
        if (appearance, size) != (theme::appearance(cx), theme(cx).text_size) {
            theme::install(appearance, size, cx);
        }
        cx.refresh_windows();
    }

    fn watch_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        windows::main_opened(window, cx);
        let now = Instant::now();
        self.idle.focus(window.is_window_active(), now);
        self.idle.visible = window.is_visible();
        theme::window_appearance(window.appearance(), cx);
        self.watching = vec![
            cx.observe_window_activation(window, |shell, window, cx| {
                shell.idle.focus(window.is_window_active(), Instant::now());
                shell.update_pause(cx);
            }),
            cx.observe_window_visibility(window, |shell, visibility, _, cx| {
                shell.idle.visible = visibility.is_visible();
                shell.update_pause(cx);
            }),
            cx.observe_window_appearance(window, |_, window, cx| {
                theme::window_appearance(window.appearance(), cx)
            }),
        ];
        #[cfg(debug_assertions)]
        if let Ok(text) = std::env::var("SYSMAN_DEV_PALETTE") {
            palette::open_with(text, window, cx);
        }
        #[cfg(debug_assertions)]
        if std::env::var_os("SYSMAN_DEV_KEYS").is_some() {
            window.defer(cx, |window, cx| {
                window.dispatch_action(Box::new(crate::ui::actions::ShowKeys), cx)
            });
        }
        #[cfg(debug_assertions)]
        if let Ok(spec) = std::env::var("SYSMAN_DEV_DRIVE") {
            drive(&spec, window, cx);
        }
        #[cfg(debug_assertions)]
        if let Ok(keys) = std::env::var("SYSMAN_DEV_PRESS") {
            press(keys, window, cx);
        }
        self.update_pause(cx);
    }

    fn update_pause(&mut self, cx: &mut Context<Self>) {
        let paused = self.idle.paused(Instant::now());
        if paused == self.paused {
            return;
        }
        self.paused = paused;
        #[cfg(debug_assertions)]
        if self.frames.is_some() {
            eprintln!("SYSMAN_DEV_FRAMES: {}", if paused { "paused" } else { "resumed" });
        }
        cx.set_global(Paused(paused));
        self.sync_feed(cx);
        if !paused {
            self.live.update(cx, |live, _| live.resumed());
            // One catch-up render of the open tab; the rings kept ingesting, so it draws from memory.
            self.redraw(true, cx);
            self.feed_eager = true;
        }
        cx.notify();
    }

    /// Hands what arrived since the last redraw to the screens, then marks the time.
    fn redraw(&mut self, live: bool, cx: &mut Context<Self>) {
        self.drawn = Instant::now();
        if std::mem::take(&mut self.feed_pending) {
            self.feed_eager = false;
            self.feed.update(cx, |_, cx| cx.notify());
        }
        if std::mem::take(&mut self.pending) || live {
            self.live.update(cx, |_, cx| cx.notify());
        }
    }

    /// For the first-frame aid: the mounted Dashboard has a sample and its history.
    #[cfg(debug_assertions)]
    pub fn ready(&self, cx: &App) -> bool {
        let active = self.active.view.clone();
        if let Ok(v) = active.clone().downcast::<Dashboard>() {
            return v.read(cx).ready(cx);
        }
        if let Ok(v) = active.clone().downcast::<Processes>() {
            return v.read(cx).ready(cx);
        }
        if let Ok(v) = active.clone().downcast::<Gpu>() {
            return v.read(cx).ready(cx);
        }
        if let Ok(v) = active.clone().downcast::<Explorer>() {
            return v.read(cx).ready(cx);
        }
        if let Ok(v) = active.clone().downcast::<Energy>() {
            return v.read(cx).ready(cx);
        }
        if let Ok(v) = active.clone().downcast::<Network>() {
            return v.read(cx).ready(cx);
        }
        if let Ok(v) = active.clone().downcast::<Insights>() {
            return v.read(cx).ready(cx);
        }
        active.downcast::<Disk>().is_ok_and(|v| v.read(cx).ready(cx))
    }

    /// The rings ingest every sample even while paused; only the redraws they would trigger wait.
    fn drain(&mut self, cx: &mut Context<Self>) {
        if let Some(events) = &self.feed_events {
            let mut changed = false;
            self.feed.update(cx, |feed, _| {
                for event in events.try_iter() {
                    changed = true;
                    feed.apply(event);
                }
            });
            self.feed_pending |= changed;
        }
        let mut reconnected = false;
        let mut first = false;
        if let Some(events) = &self.events {
            let mut data = false;
            self.live.update(cx, |live, _| {
                let empty = live.latest.is_none();
                for event in events.try_iter() {
                    match &event {
                        Event::Conn(conn) => reconnected |= live.conn != *conn,
                        Event::Record { .. } | Event::Skipped => data = true,
                    }
                    live.apply(event);
                }
                first = empty && live.latest.is_some();
            });
            self.pending |= data;
        }
        let running = helper::running(self.live.read(cx).latest.as_deref());
        if running != self.helper_running {
            self.helper_running = running;
            self.sync_feed(cx);
        }
        self.update_pause(cx);
        if self.paused {
            return;
        }
        let due = self.drawn.elapsed() >= self.refresh.0;
        // the first values are drawn at once: until then every screen is empty
        if reconnected || first || (due && (self.pending || self.feed_pending)) {
            self.redraw(reconnected, cx);
        } else if self.feed_pending && self.feed_eager {
            self.feed_pending = false;
            self.feed_eager = false;
            self.feed.update(cx, |_, cx| cx.notify());
        }
    }

    pub fn screen<S: 'static>(&self) -> Option<Entity<S>> {
        self.active.view.clone().downcast().ok()
    }

    #[cfg(test)]
    pub fn feed_table(&mut self, rows: Vec<schema::processes::Process>, cx: &mut Context<Self>) {
        let table = schema::processes::Table {
            count: 0,
            threads: 0,
            states: Default::default(),
            rows,
        };
        self.feed.update(cx, |feed, cx| {
            feed.apply(process::Event::Table { t: 1., table });
            cx.notify();
        });
    }

    pub fn refresh(&self) -> Refresh {
        self.refresh
    }

    pub fn set_refresh(&mut self, refresh: Refresh, cx: &mut Context<Self>) {
        self.refresh = refresh;
        refresh.save();
        self.sync_feed(cx);
        cx.notify();
    }

    pub(crate) fn show(&mut self, tab: Tab, view: View, link: &Link, cx: &mut Context<Self>) {
        // the lines that lead here are shared by screens that open a tab's main view
        let view = view_for(link, view);
        if tab == self.tab && view == views::current(tab, cx) && *link == Link::default() {
            return;
        }
        let from = self.place(cx);
        self.places.leave(from);
        let kept = self.kept.get(&(tab, view)).cloned();
        self.open(Place { tab, view, kept }, link, cx);
    }

    fn step(&mut self, direction: NavigationDirection, cx: &mut Context<Self>) {
        let from = self.place(cx);
        if let Some(to) = self.places.step(direction, from) {
            if let Some(kept) = restored::<Security>(to.kept.as_ref()) {
                kept.take_range(cx);
            }
            self.open(to, &Link::default(), cx);
        }
    }

    fn place(&mut self, cx: &App) -> Place {
        let (tab, view) = (self.tab, views::current(self.tab, cx));
        let kept = self.active.keep(cx);
        if let Some(kept) = &kept {
            self.kept.insert((tab, view), kept.clone());
        }
        Place { tab, view, kept }
    }

    fn open(&mut self, to: Place, link: &Link, cx: &mut Context<Self>) {
        let same_tab = to.tab == self.tab;
        views::remember(to.tab, to.view, cx);
        if let Some(times) = link.range {
            range::arrive(to.tab, to.view, times, cx);
        }
        self.tab = to.tab;
        // Disk draws its views itself, so going from one to another keeps the map as it was
        let stays = same_tab
            && match (&link.subject, self.screen::<Disk>()) {
                (Some(Subject::Folder(folder)), Some(disk)) => {
                    disk.update(cx, |disk, cx| disk.follow(folder, cx));
                    true
                }
                (_, disk) => disk.is_some() && *link == Link::default(),
            };
        // the picture of one subject stays while that of the next is read
        let stays = stays
            || same_tab
                && to.view == View::Security
                && self.screen::<Security>().is_some_and(|screen| {
                    let kept = restored::<Security>(to.kept.as_ref());
                    screen.update(cx, |screen, cx| screen.follow(kept, link, cx))
                });
        if !stays {
            self.feed_eager = true;
            self.sync_feed(cx);
            self.active = mount(to.tab, to.kept.as_ref(), link, &self.live, &self.feed, cx);
            self.unfocused = true;
        }
        cx.notify();
    }

    /// Has the screen read the history anew, after a part of it was deleted.
    pub fn reread(&mut self, cx: &mut Context<Self>) {
        if let Some(disk) = self.screen::<Disk>() {
            disk.update(cx, |disk, cx| disk.reread(cx));
            return;
        }
        let here = self.place(cx);
        // an answer already given is no chart, and would be lost
        if (here.tab, here.view) != (Tab::Help, View::Main) {
            self.open(here, &Link::default(), cx);
        }
    }

    fn focus_screen(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.active.keys.as_ref().unwrap_or(&self.body).focus(window, cx);
    }

    fn title_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let rem = window.rem_size();
        let compact = strip_width(window, t) > window.viewport_size().width - SIDE_WIDTH.to_pixels(rem) * 2.;
        let gear = pill(Button::new("settings").ghost().icon(Icon::new(IconName::Settings)), t).w(CONTROL_HEIGHT);
        let gear = named(gear, "Settings").on_click(|_, _, cx| settings::open(cx));
        let way = |id: &'static str, icon, tooltip: &'static str, direction| {
            named(pill(Button::new(id).ghost().icon(Icon::new(icon)), t), tooltip)
                .w(CONTROL_HEIGHT)
                .disabled(!self.places.has(direction))
                .on_click(move |_, _, cx| step(direction, cx))
        };
        let ways = title_controls("title-ways")
            .child(way(
                "back",
                IconName::ChevronLeft,
                "Back (Alt+Left)",
                NavigationDirection::Back,
            ))
            .child(way(
                "forward",
                IconName::ChevronRight,
                "Forward (Alt+Right)",
                NavigationDirection::Forward,
            ));
        let controls = title_controls("title-controls")
            .child(self.refresh_control(cx))
            .child(gear);
        div()
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .h(TITLE_BAR_HEIGHT)
            .child(
                drag_area("drag-left", self.drag)
                    .flex()
                    .flex_row()
                    .items_center()
                    .pl(rem_px(14.))
                    .child(ways),
            )
            .child(self.tab_strip(compact, cx))
            .child(
                drag_area("drag-right", self.drag)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .pr(rem_px(14.))
                    .child(controls),
            )
    }

    fn tab_strip(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let active = Tab::ALL.iter().position(|&tab| tab == self.tab).unwrap_or(0);
        hairline(
            div()
                .id("tabs")
                .role(Role::TabList)
                .aria_label("Screens")
                .flex()
                .flex_row()
                .items_center()
                .flex_shrink_0()
                .h(STRIP_HEIGHT)
                .p(STRIP_INSET)
                .rounded_full()
                .bg(t.strip)
                .border_color(t.strip_border),
            t.hairline_width,
        )
        .children(Tab::ALL.iter().enumerate().map(|(i, &tab)| {
            let selected = i == active;
            // A divider only between two unselected segments, as in a native segmented control.
            let divider = i > 0 && !selected && i != active + 1;
            div()
                .id(tab.label())
                .flex()
                .flex_row()
                .items_center()
                .child(div().w(px(1.)).h(rem_px(14.)).when(divider, |d| d.bg(t.hairline)))
                .child(
                    div()
                        .id(("tab", i))
                        .role(Role::Tab)
                        .aria_label(tab.label())
                        .aria_selected(selected)
                        .h(rem_px(30.))
                        .min_w(if compact { rem_px(38.) } else { TAB_MIN_WIDTH })
                        .px(if compact { rem_px(11.) } else { TAB_PADDING_X })
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .text_size(TAB_FONT)
                        .font_weight(t.weight_medium)
                        .map(|d| ring(d, t.blue))
                        .when(selected, |d| d.bg(t.strip_active).text_color(t.text))
                        .when(!selected, |d| {
                            d.text_color(t.text_secondary).hover(|d| d.text_color(t.text))
                        })
                        .map(|d| {
                            if compact {
                                d.child(Icon::new(tab.icon()).size_4())
                                    .tooltip(move |window, cx| Tooltip::new(tab.label()).build(window, cx))
                            } else {
                                d.child(tab.label())
                            }
                        })
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.show(tab, views::current(tab, cx), &Link::default(), cx)
                        }))
                        .test_support(),
                )
        }))
    }

    fn refresh_control(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = cx.entity().downgrade();
        let current = self.refresh;
        let t = theme(cx);
        pill(
            Button::new("refresh")
                .ghost()
                .small()
                .icon(Icon::new(IconName::Timer))
                .label(current.label())
                .child(Icon::new(IconName::ChevronDown).xsmall().text_color(t.text_secondary)),
            t,
        )
        .px(rem_px(12.))
        .accessibility_label(format!("Redraw interval: {}", current.label()))
        .tooltip("Redraw interval")
        .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |mut menu, _, _| {
            for choice in Refresh::CHOICES {
                let shell = shell.clone();
                menu = menu.item(PopupMenuItem::new(choice.label()).checked(choice == current).on_click(
                    move |_, _, cx| {
                        shell.update(cx, |shell, cx| shell.set_refresh(choice, cx)).ok();
                    },
                ));
            }
            menu
        })
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.watching.is_empty() {
            self.watch_window(window, cx);
        }
        #[cfg(debug_assertions)]
        if let Some((since, n)) = &mut self.frames {
            *n += 1;
            if since.elapsed() >= Duration::from_secs(5) {
                eprintln!("SYSMAN_DEV_FRAMES: {n} in {:.1} s", since.elapsed().as_secs_f64());
                (*since, *n) = (Instant::now(), 0);
            }
        }
        if self.unfocused && !window.has_active_dialog(cx) {
            self.unfocused = false;
            self.focus_screen(window, cx);
        }
        let t = theme(cx);
        let waiting = self.live.read(cx).conn == Conn::Waiting;
        div()
            .size_full()
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Back), |_, window, cx| {
                window.dispatch_action(Box::new(GoBack), cx)
            })
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Forward), |_, window, cx| {
                window.dispatch_action(Box::new(GoForward), cx)
            })
            .flex()
            .flex_col()
            .bg(t.window)
            .text_color(t.text)
            .font_family(t.font.clone())
            .font_weight(t.weight_body)
            .child(self.title_bar(window, cx))
            .when(waiting, |d| d.child(banner(cx)))
            .when(self.first_look, |d| d.child(first_look(cx)))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .track_focus(&self.body)
                    .on_action(cx.listener(|shell, _: &Escape, window, cx| {
                        cx.propagate();
                        if let Some(list) = shell.active.keys.clone() {
                            // after the screen has had this Escape, which means something else outside its field
                            window.defer(cx, move |window, cx| list.focus(window, cx));
                        }
                    }))
                    .on_key_down(cx.listener(|shell, e: &KeyDownEvent, window, cx| {
                        let typing = || window.context_stack().iter().any(|c| c.contains("Input"));
                        if e.keystroke.key == "escape" && !e.keystroke.modifiers.modified() && !typing() {
                            let view = views::current(shell.tab, cx);
                            if range::leave_exact(shell.tab, view, cx) {
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }
                    }))
                    .child(self.active.view.clone()),
            )
    }
}

/// The bordered round control of the title bar's right side.
pub(crate) fn title_controls(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(6.))
        // it sits inside a drag area, which a press must not reach
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

pub(crate) fn drag_area(id: &'static str, setting: TitlebarDrag) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_1()
        .h_full()
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, window, _| {
            let press = title_bar_press(
                setting,
                window.window_decorations(),
                window.is_maximized(),
                window.is_fullscreen(),
                e.click_count,
            );
            match press {
                Press::Move => window.start_window_move(),
                Press::Maximize => window.zoom_window(),
                Press::Nothing => {}
            }
        })
}

/// Whether the desktop, and not the user, decides on the size of the window.
pub(crate) fn laid_out(window: &Window) -> bool {
    window.is_maximized() || window.is_fullscreen() || tiled(window.window_decorations())
}

fn tiled(decorations: Decorations) -> bool {
    matches!(decorations, Decorations::Client { tiling } if tiling.is_tiled())
}

pub(crate) fn pill(button: Button, t: &Theme) -> Button {
    hairline(
        button
            .h(CONTROL_HEIGHT)
            .rounded_full()
            .bg(t.control)
            .border_color(t.control_border),
        t.hairline_width,
    )
}

fn mount(
    tab: Tab,
    kept: Option<&Kept>,
    link: &Link,
    live: &Entity<Live>,
    feed: &Entity<ProcessFeed>,
    cx: &mut App,
) -> Mounted {
    let (live, feed) = (live.clone(), feed.clone());
    match views::current(tab, cx) {
        View::Main | View::DiskMap | View::Find | View::FreeSpace => {}
        View::Groups => return Mounted::plain(cx.new(|cx| Groups::new(live, feed, cx))),
        View::Measure => return keeping(None, cx, |_, cx| Measure::new(cx)),
        View::Scheduled => return keeping(kept, cx, |kept, cx| Scheduled::new(kept, link, cx)),
        View::Startup => return keeping(kept, cx, Startup::new),
        View::Boot => return keeping(kept, cx, |kept, cx| Boot::new(kept, link, cx)),
        View::Security => return keeping(kept, cx, |kept, cx| Security::new(kept, link, cx)),
        View::Connections => return keeping(kept, cx, |kept, cx| Connections::new(kept, link, cx)),
        View::Findings => return Mounted::plain(cx.new(|cx| Insights::new(live, feed, cx))),
        View::Cases => return keeping(kept, cx, |kept, cx| Cases::new(kept, link, cx)),
    }
    match tab {
        Tab::Dashboard => Mounted::plain(cx.new(|cx| Dashboard::new(live, feed, cx))),
        Tab::Processes => keeping(kept, cx, |kept, cx| Processes::new(live, feed, kept, link, cx)),
        Tab::Gpu => Mounted::plain(cx.new(|cx| Gpu::new(live, cx))),
        Tab::Network => Mounted::plain(cx.new(|cx| Network::new(live, feed, link, cx))),
        Tab::Disk => keeping(kept, cx, |kept, cx| Disk::new(live, feed, kept, link, cx)),
        Tab::Energy => Mounted::plain(cx.new(|cx| Energy::new(live, cx))),
        Tab::Services => keeping(kept, cx, |kept, cx| Services::new(kept, link, cx)),
        Tab::Explorer => keeping(kept, cx, |kept, cx| Explorer::new(live, kept, link, cx)),
        Tab::Hardware => Mounted::plain(cx.new(|cx| Hardware::new(live, cx))),
        Tab::Help => Mounted::plain(cx.new(|cx| Help::new(live, link, cx))),
        Tab::Logs => keeping(kept, cx, |kept, cx| Logs::new(kept, link, cx)),
    }
}

fn keeping<S: Keep>(
    kept: Option<&Kept>,
    cx: &mut App,
    build: impl FnOnce(Option<S::State>, &mut Context<S>) -> S,
) -> Mounted {
    let state = restored::<S>(kept);
    let screen = cx.new(|cx| build(state, cx));
    Mounted::keeping(screen, cx)
}

/// Width the strip needs with labels, so it can fall back to icons before it would overflow.
fn strip_width(window: &mut Window, t: &Theme) -> Pixels {
    let mut style = window.text_style();
    style.font_family = t.font.clone();
    style.font_weight = t.weight_medium;
    let rem = window.rem_size();
    let (font, padding, min) = (
        TAB_FONT.to_pixels(rem),
        TAB_PADDING_X.to_pixels(rem),
        TAB_MIN_WIDTH.to_pixels(rem),
    );
    Tab::ALL
        .iter()
        .fold(STRIP_INSET.to_pixels(rem) * 2. + px(1.), |total, tab| {
            let run = style.to_run(tab.label().len());
            let text = window
                .text_system()
                .shape_line(tab.label().into(), font, &[run], None)
                .width;
            total + (text + padding * 2.).max(min) + px(1.)
        })
}

fn banner(cx: &mut Context<Shell>) -> impl IntoElement + use<> {
    let show = answered(true, cx);
    let t = theme(cx);
    let path = live::socket_path().map_or("XDG_RUNTIME_DIR is not set".into(), |p| p.display().to_string());
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .px(t.page_padding)
        .py(rem_px(7.))
        .bg(t.orange.opacity(0.14))
        .border_b_1()
        .border_color(t.orange.opacity(0.3))
        .text_size(t.caption)
        .child(div().flex_shrink_0().size(rem_px(6.)).rounded_full().bg(t.orange))
        .child(
            div()
                .flex_shrink_0()
                .font_weight(t.weight_semibold)
                .child("Collector not running"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.text_secondary)
                .child(format!("waiting for sysmand at {path}")),
        )
        .child(button("banner-can-see", "What is missing", cx).on_click(show))
}

/// The way to what sysman can read, taken or closed, is not offered again.
fn answered(show: bool, cx: &mut Context<Shell>) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |shell, _, _, cx| {
        first_start::done();
        shell.first_look = false;
        if show {
            settings::open_can_see(cx);
        }
        cx.notify();
    })
}

fn first_look(cx: &mut Context<Shell>) -> impl IntoElement + use<> {
    let (show, close) = (answered(true, cx), answered(false, cx));
    let t = theme(cx);
    hairline_bottom(
        div()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap(rem_px(8.))
            .px(t.page_padding)
            .py(rem_px(6.))
            .bg(t.panel)
            .text_size(t.caption),
        t,
    )
    .child(
        Icon::new(IconName::Eye)
            .small()
            .flex_shrink_0()
            .text_color(t.text_secondary),
    )
    .child(
        div()
            .flex_1()
            .min_w_0()
            .child(said("See what sysman can read and what it keeps")),
    )
    .child(button("first-look-show", "Show", cx).on_click(show))
    .child(button("first-look-close", "Close", cx).on_click(close))
}

/// Development aid: presses `keys`, written as in a binding with spaces between, once the screen has been drawn.
#[cfg(debug_assertions)]
fn press(keys: String, window: &mut Window, cx: &mut Context<Shell>) {
    cx.spawn_in(window, async move |_, cx| {
        cx.background_executor().timer(Duration::from_secs(4)).await;
        for key in keys.split_whitespace().filter_map(|k| gpui::Keystroke::parse(k).ok()) {
            cx.update(|window, cx| {
                window.dispatch_keystroke(key.clone(), cx);
                // a button is pressed when the key comes up
                window.dispatch_event(gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke: key }), cx);
            })
            .ok();
            cx.background_executor().timer(Duration::from_millis(80)).await;
        }
    })
    .detach();
}

/// Development aid for measuring frame cost without input, sixty events a second: `scroll,x,y` wheels whatever is
/// under (x, y) down and back up; `hover,x0,x1,y` sweeps the pointer between x0 and x1; `menu,x,y` and `click,x,y` press once.
#[cfg(debug_assertions)]
fn drive(spec: &str, window: &mut Window, cx: &mut Context<Shell>) {
    use gpui::{
        Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta,
        ScrollWheelEvent, TouchPhase, point,
    };
    let mut parts = spec.split(',');
    let kind = parts.next().unwrap_or_default().trim().to_owned();
    let n: Vec<f32> = parts.filter_map(|s| s.trim().parse().ok()).collect();
    cx.spawn_in(window, async move |_, cx| {
        let mut step = 0u32;
        loop {
            cx.background_executor().timer(Duration::from_millis(16)).await;
            step += 1;
            let event = match (kind.as_str(), n.as_slice()) {
                ("scroll", &[x, y]) => PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position: point(px(x), px(y)),
                    delta: ScrollDelta::Pixels(point(
                        px(0.),
                        px(if (step / 60).is_multiple_of(2) { -40. } else { 40. }),
                    )),
                    modifiers: Modifiers::default(),
                    touch_phase: TouchPhase::Moved,
                }),
                ("hover", &[x0, x1, y]) => {
                    let f = (step % 120) as f32 / 60.;
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: point(px(x0 + (x1 - x0) * if f < 1. { f } else { 2. - f }), px(y)),
                        pressed_button: None,
                        modifiers: Modifiers::default(),
                    })
                }
                // once across; `hold` keeps the button down, for a picture
                ("drag" | "hold", &[x0, x1, y]) => {
                    let modifiers = Modifiers::default();
                    let button = MouseButton::Left;
                    let moved = |x, pressed_button| {
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: point(px(x), px(y)),
                            pressed_button,
                            modifiers,
                        })
                    };
                    let mut events = vec![
                        moved(x0, None),
                        PlatformInput::MouseDown(MouseDownEvent {
                            button,
                            position: point(px(x0), px(y)),
                            modifiers,
                            click_count: 1,
                            first_mouse: false,
                        }),
                        moved((x0 + x1) / 2., Some(button)),
                        moved(x1, Some(button)),
                    ];
                    if kind == "drag" {
                        events.push(PlatformInput::MouseUp(MouseUpEvent {
                            button,
                            position: point(px(x1), px(y)),
                            modifiers,
                            click_count: 1,
                        }));
                    }
                    cx.background_executor().timer(Duration::from_secs(4)).await;
                    for event in events {
                        cx.background_executor().timer(Duration::from_millis(100)).await;
                        cx.update(|window, cx| window.dispatch_event(event, cx)).ok();
                    }
                    return;
                }
                ("menu" | "click", &[x, y]) => {
                    let at = point(px(x), px(y));
                    let button = if kind == "menu" {
                        MouseButton::Right
                    } else {
                        MouseButton::Left
                    };
                    let modifiers = Modifiers::default();
                    let hover = MouseMoveEvent {
                        position: at,
                        pressed_button: None,
                        modifiers,
                    };
                    let press = MouseDownEvent {
                        button,
                        position: at,
                        modifiers,
                        click_count: 1,
                        first_mouse: false,
                    };
                    cx.background_executor().timer(Duration::from_secs(4)).await;
                    cx.update(|window, cx| window.dispatch_event(PlatformInput::MouseMove(hover), cx))
                        .ok();
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    cx.update(|window, cx| window.dispatch_event(PlatformInput::MouseDown(press), cx))
                        .ok();
                    let release = MouseUpEvent {
                        button,
                        position: at,
                        modifiers,
                        click_count: 1,
                    };
                    cx.update(|window, cx| window.dispatch_event(PlatformInput::MouseUp(release), cx))
                        .ok();
                    return;
                }
                _ => {
                    eprintln!("SYSMAN_DEV_DRIVE: expected scroll,x,y or hover|drag|hold,x0,x1,y or menu|click,x,y");
                    return;
                }
            };
            if cx.update(|window, cx| window.dispatch_event(event, cx)).is_err() {
                return;
            }
        }
    })
    .detach();
}

#[cfg(test)]
pub(crate) fn test_window(cx: &mut gpui::TestAppContext) -> (Entity<Shell>, &mut gpui::VisualTestContext) {
    let shell = cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_reduce_motion(true);
        theme::install(Appearance::Dark, TextSize::default(), cx);
        crate::ui::actions::install(cx);
        cx.new(|cx| Shell::new(None, cx))
    });
    let root = shell.clone();
    let (_, cx) = cx.add_window_view(|window, cx| gpui_component::Root::new(root, window, cx));
    cx.run_until_parked();
    (shell, cx)
}

#[cfg(test)]
pub(crate) fn settle(cx: &mut gpui::VisualTestContext) {
    for _ in 0..10 {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext, VisualTestContext, point};

    use super::*;
    use crate::data::logs::fake;

    const MINUTE: Duration = Duration::from_secs(60);

    fn offered(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        let (shell, cx) = test_window(cx);
        shell.update(cx, |shell, cx| {
            shell.first_look = true;
            cx.notify();
        });
        settle(cx);
        (shell, cx)
    }

    fn at(label: &str, cx: &mut VisualTestContext) -> Option<gpui::Point<Pixels>> {
        let all = crate::ui::widgets::met(cx);
        let found = all.iter().find(|e| e.label() == Some(label));
        found.map(|e| e.bounds().center())
    }

    // A dialog slides in by the real clock, so a click of a test could miss a button that moved on.
    #[gpui::test]
    fn what_a_test_finds_in_a_dialog_stays_where_it_is(cx: &mut TestAppContext) {
        let (_, cx) = test_window(cx);
        cx.update(|_, cx| crate::ui::settings::open_storage(cx));
        cx.run_until_parked();
        let found = at("Close", cx);
        assert!(found.is_some());
        std::thread::sleep(*gpui_component::dialog::ANIMATION_DURATION);
        cx.update(|window, _| window.refresh());
        settle(cx);
        assert_eq!(at("Close", cx), found);
    }

    // Nothing would tell the user that what they ask is kept again.
    #[test]
    fn a_reset_of_the_layout_turns_no_history_on_again() {
        crate::data::asks::set_on(true).ok();
        let kept: Option<bool> = prefs().lock().unwrap().get("ask.history");
        assert_eq!(kept, Some(true), "it is kept under another name now");
        assert!(outlasts_reset("ask.history"));
        assert!(!outlasts_reset("ask.left"), "the width of the sidebar is layout");
    }

    #[gpui::test]
    fn the_first_look_waits_without_taking_the_keys_and_goes_with_either_answer(cx: &mut TestAppContext) {
        // a hint that comes back, or that swallows what is typed, is an advert
        for (answer, opens) in [("Show", true), ("Close", false)] {
            let (shell, cx) = offered(cx);
            assert!(at("Show", cx).is_some());
            assert_eq!(
                crate::ui::widgets::nameless(&crate::ui::widgets::met(cx)),
                Vec::<String>::new()
            );
            let held = crate::ui::widgets::met(cx)
                .iter()
                .any(|e| matches!(e.label(), Some("Show" | "Close")) && e.focused() == Some(true));
            assert!(!held, "Enter must not answer it by accident");
            let button = at(answer, cx).expect("the button");
            cx.simulate_click(button, Modifiers::default());
            settle(cx);
            assert!(at("Show", cx).is_none(), "{answer}");
            assert_eq!(at("Access", cx).is_some(), opens, "{answer}");
            assert!(!first_start::offered(), "the next window must not have it either");
            shell.update(cx, |_, cx| cx.notify());
            settle(cx);
            assert!(at("Show", cx).is_none());
        }
    }

    #[gpui::test]
    fn an_ordinary_start_offers_no_first_look(cx: &mut TestAppContext) {
        let (_, cx) = test_window(cx);
        assert!(at("Show", cx).is_none());
    }

    #[gpui::test]
    fn no_letter_is_a_key_while_text_is_typed(cx: &mut TestAppContext) {
        let (shell, cx) = test_window(cx);
        shell.update(cx, |s, cx| s.show(Tab::Processes, View::Main, &Link::default(), cx));
        settle(cx);
        cx.simulate_keystrokes("ctrl-f");
        settle(cx);
        cx.simulate_input("t/?x");
        settle(cx);
        cx.update(|window, cx| assert!(!window.has_active_dialog(cx)));
        cx.simulate_keystrokes("ctrl-a ctrl-c");
        let typed = cx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(typed.as_deref(), Some("t/?x"), "all of it is in the field");
        let single = crate::ui::actions::bindings()
            .into_iter()
            .filter(|b| b.keys.chars().count() == 1);
        for b in single {
            assert_eq!(b.context, Some("!Input"), "{} would be eaten from every field", b.keys);
        }
    }

    #[gpui::test]
    fn slash_goes_to_the_search_and_escape_back_to_the_list(cx: &mut TestAppContext) {
        let (shell, cx) = test_window(cx);
        shell.update(cx, |s, cx| s.show(Tab::Processes, View::Main, &Link::default(), cx));
        settle(cx);
        let list = shell.read_with(cx, |s, _| s.active.keys.clone().unwrap());
        cx.update(|window, _| assert!(list.is_focused(window), "the list has the keys when a screen opens"));
        for keys in ["/", "ctrl-f"] {
            cx.simulate_keystrokes(keys);
            settle(cx);
            cx.update(|window, _| {
                assert!(window.context_stack().iter().any(|c| c.contains("Input")), "{keys}");
            });
            cx.simulate_keystrokes("escape");
            settle(cx);
            cx.update(|window, _| assert!(list.is_focused(window), "Escape after {keys}"));
        }
    }

    #[gpui::test]
    fn the_question_mark_lists_the_keys_and_a_screen_without_a_field_searches_everything(cx: &mut TestAppContext) {
        let (_, cx) = test_window(cx);
        for keys in ["?", "/"] {
            cx.simulate_keystrokes(keys);
            settle(cx);
            cx.update(|window, cx| assert!(window.has_active_dialog(cx), "{keys}"));
            cx.simulate_keystrokes("escape");
            settle(cx);
            cx.update(|window, cx| assert!(!window.has_active_dialog(cx), "{keys}"));
        }
    }

    #[test]
    fn unfocused_pauses_only_once_the_chosen_time_has_passed() {
        let t0 = Instant::now();
        let mut idle = Idle::new(Some(MINUTE));
        assert!(!idle.paused(t0));
        idle.focus(false, t0);
        assert!(
            !idle.paused(t0 + MINUTE - Duration::from_millis(1)),
            "a glance at another window is not idle"
        );
        assert!(idle.paused(t0 + MINUTE));
        idle.focus(true, t0 + 2 * MINUTE);
        assert!(!idle.paused(t0 + 2 * MINUTE), "focus resumes at once");
    }

    #[test]
    fn refocusing_before_the_timer_starts_it_again() {
        let t0 = Instant::now();
        let mut idle = Idle::new(Some(MINUTE));
        idle.focus(false, t0);
        idle.focus(true, t0 + MINUTE / 2);
        idle.focus(false, t0 + MINUTE - Duration::from_secs(1));
        assert!(
            !idle.paused(t0 + MINUTE + Duration::from_secs(10)),
            "counted from the last focus loss"
        );
        assert!(idle.paused(t0 + 2 * MINUTE));
    }

    #[test]
    fn a_repeated_unfocus_does_not_restart_the_timer() {
        // activation callbacks also fire for other changes; only the first loss of focus starts the clock
        let t0 = Instant::now();
        let mut idle = Idle::new(Some(MINUTE));
        idle.focus(false, t0);
        idle.focus(false, t0 + MINUTE / 2);
        assert!(idle.paused(t0 + MINUTE));
    }

    #[test]
    fn hidden_pauses_at_once_even_when_set_to_never() {
        // nobody can see a hidden window, so its redraws are pure cost whatever the focus setting says
        let t0 = Instant::now();
        let mut idle = Idle::new(None);
        idle.focus(false, t0);
        assert!(!idle.paused(t0 + 100 * MINUTE), "never pauses for focus alone");
        idle.visible = false;
        assert!(idle.paused(t0 + 100 * MINUTE));
        idle.visible = true;
        assert!(!idle.paused(t0 + 100 * MINUTE));
    }

    #[test]
    fn the_default_is_one_minute_and_never_is_last() {
        assert_eq!(PauseAfter::CHOICES[0], PauseAfter(Some(MINUTE)));
        assert_eq!(PauseAfter::CHOICES[0].label(), "After 1 min");
        assert_eq!(PauseAfter::CHOICES[4].label(), "Never");
    }

    const FLOATING: Decorations = Decorations::Client {
        tiling: gpui::Tiling {
            top: false,
            left: false,
            right: false,
            bottom: false,
        },
    };

    #[test]
    fn a_floating_window_moves_and_maximizes_from_the_title_bar() {
        assert_eq!(
            title_bar_press(TitlebarDrag::Auto, FLOATING, false, false, 1),
            Press::Move
        );
        assert_eq!(
            title_bar_press(TitlebarDrag::Auto, FLOATING, false, false, 2),
            Press::Maximize
        );
        assert_eq!(
            title_bar_press(TitlebarDrag::Auto, Decorations::Server, false, false, 1),
            Press::Move,
            "without tiling news the window is taken as floating"
        );
    }

    #[test]
    fn a_tiled_window_is_never_moved() {
        // a move request on a tiling compositor pops the window out of its tile or makes it jump
        let left_half = Decorations::Client {
            tiling: gpui::Tiling {
                left: true,
                top: true,
                bottom: true,
                right: false,
            },
        };
        for clicks in [1, 2] {
            assert_eq!(
                title_bar_press(TitlebarDrag::Auto, left_half, false, false, clicks),
                Press::Nothing
            );
            let one_edge = Decorations::Client {
                tiling: gpui::Tiling {
                    right: true,
                    ..Default::default()
                },
            };
            assert_eq!(
                title_bar_press(TitlebarDrag::Auto, one_edge, false, false, clicks),
                Press::Nothing
            );
        }
    }

    #[test]
    fn maximized_or_fullscreen_windows_are_never_moved() {
        // some compositors report these without tiled edges, or with server decorations that hide the tiling
        for decorations in [FLOATING, Decorations::Server] {
            assert_eq!(
                title_bar_press(TitlebarDrag::Auto, decorations, true, false, 1),
                Press::Nothing
            );
            assert_eq!(
                title_bar_press(TitlebarDrag::Auto, decorations, false, true, 1),
                Press::Nothing
            );
            assert_eq!(
                title_bar_press(TitlebarDrag::Auto, decorations, true, false, 2),
                Press::Nothing
            );
        }
    }

    #[test]
    fn never_turns_dragging_off_for_compositors_that_hide_their_tiling() {
        assert_eq!(
            title_bar_press(TitlebarDrag::Never, FLOATING, false, false, 1),
            Press::Nothing
        );
        assert_eq!(
            title_bar_press(TitlebarDrag::Never, Decorations::Server, false, false, 2),
            Press::Nothing
        );
        assert_eq!(TitlebarDrag::default(), TitlebarDrag::Auto);
    }

    #[test]
    fn the_refresh_interval_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.toml");
        crate::data::prefs::Prefs::load(path.clone()).set(Refresh::KEY, &10u64);
        let secs = crate::data::prefs::Prefs::load(path).get::<u64>(Refresh::KEY);
        assert_eq!(Refresh::stored(secs), Refresh::CHOICES[2]);
        assert_eq!(
            Refresh::stored(Some(7)),
            Refresh::CHOICES[0],
            "a value edited by hand to something not offered falls back"
        );
    }

    fn here(shell: &Entity<Shell>, cx: &VisualTestContext) -> (Tab, View) {
        cx.read(|cx| {
            let tab = shell.read(cx).tab;
            (tab, views::current(tab, cx))
        })
    }

    fn go(tab: Tab, view: View, cx: &mut VisualTestContext) {
        cx.update(|_, cx| navigate(tab, view, Link::default(), cx));
        settle(cx);
    }

    #[gpui::test]
    fn the_keys_and_the_side_buttons_walk_the_places(cx: &mut TestAppContext) {
        fake::install(vec![]);
        let (shell, cx) = test_window(cx);
        go(Tab::Processes, View::Main, cx);
        go(Tab::Processes, View::Groups, cx);
        go(Tab::Gpu, View::Main, cx);
        cx.simulate_keystrokes("alt-left");
        assert_eq!(
            here(&shell, cx),
            (Tab::Processes, View::Groups),
            "a view is a place too"
        );
        cx.simulate_keystrokes("alt-left alt-left alt-left");
        assert_eq!(
            here(&shell, cx),
            (Tab::Dashboard, View::Main),
            "and Back stops at the first"
        );
        cx.simulate_keystrokes("alt-right");
        assert_eq!(here(&shell, cx), (Tab::Processes, View::Main));

        let middle = point(px(400.), px(400.));
        let press = |direction, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(middle, None, Modifiers::default());
            cx.simulate_mouse_down(middle, MouseButton::Navigate(direction), Modifiers::default());
        };
        press(NavigationDirection::Forward, cx);
        assert_eq!(here(&shell, cx), (Tab::Processes, View::Groups));
        press(NavigationDirection::Back, cx);
        assert_eq!(here(&shell, cx), (Tab::Processes, View::Main));

        cx.simulate_click(point(px(30.), px(26.)), Modifiers::default());
        assert_eq!(here(&shell, cx), (Tab::Dashboard, View::Main));
        cx.simulate_click(point(px(30.), px(26.)), Modifiers::default());
        assert_eq!(
            here(&shell, cx),
            (Tab::Dashboard, View::Main),
            "there is nothing before it"
        );
        cx.simulate_click(point(px(68.), px(26.)), Modifiers::default());
        assert_eq!(here(&shell, cx), (Tab::Processes, View::Main));
    }

    #[gpui::test]
    fn staying_put_adds_no_place_and_going_elsewhere_clears_forward(cx: &mut TestAppContext) {
        let (shell, cx) = test_window(cx);
        go(Tab::Gpu, View::Main, cx);
        go(Tab::Energy, View::Main, cx);
        cx.simulate_keystrokes("alt-left");
        go(Tab::Gpu, View::Main, cx);
        cx.simulate_keystrokes("alt-right");
        assert_eq!(here(&shell, cx), (Tab::Energy, View::Main));
        cx.simulate_keystrokes("alt-left");
        go(Tab::Hardware, View::Main, cx);
        cx.simulate_keystrokes("alt-right");
        assert_eq!(here(&shell, cx), (Tab::Hardware, View::Main), "nothing is ahead");
        cx.simulate_keystrokes("alt-left alt-left");
        assert_eq!(here(&shell, cx), (Tab::Dashboard, View::Main));
    }

    struct Blank;

    impl Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[gpui::test]
    fn nothing_of_a_screen_lives_on_after_leaving_it(cx: &mut TestAppContext) {
        fake::install(vec![fake::entry(1, 6, "a", "x", &[])]);
        let (shell, cx) = test_window(cx);
        let empty = cx.new(|_| Blank);
        let blank = |cx: &mut VisualTestContext| {
            shell.update(cx, |shell, cx| {
                shell.place(cx);
                shell.active = Mounted::plain(empty.clone());
                // Disk is not mounted anew when it is already the open tab
                shell.tab = Tab::Dashboard;
                cx.notify();
            });
            // the component library holds on to the last field that had the focus until another gets it
            cx.update(gpui_component::WindowExt::close_all_dialogs);
            settle(cx);
        };
        let visit = |tab, view, cx: &mut VisualTestContext| {
            shell.update(cx, |shell, cx| {
                shell.open(Place { tab, view, kept: None }, &Link::default(), cx);
            });
            settle(cx);
        };
        for (&tab, &view) in Tab::ALL.iter().flat_map(|t| View::of(*t).iter().map(move |v| (t, v))) {
            // the first visit also makes entities the whole app shares
            visit(tab, view, cx);
            blank(cx);
            let before = cx.update(|_, cx| cx.leak_detector_snapshot());
            visit(tab, view, cx);
            let screen = shell.read_with(cx, |shell, _| shell.active.view.downgrade());
            blank(cx);
            assert!(screen.upgrade().is_none(), "{tab:?} {view:?} is still alive");
            cx.update(|_, cx| cx.assert_no_new_leaks(&before));
        }
        assert!(
            fake::scans().iter().all(|s| s.upgrade().is_none()),
            "a scan is still held"
        );
    }
}
