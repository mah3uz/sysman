use std::sync::Arc;
use std::time::Duration;

use gpui::ElementId;
use gpui::Role;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, Global, Hsla, InteractiveElement, IntoElement, ParentElement,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, div,
    prelude::FluentBuilder, px,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::spinner::Spinner;
use gpui_component::switch::Switch;
use gpui_component::{Disableable, Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use crate::charts::format::TempUnit;
use crate::data::helper::{self, State};
use crate::data::live::{self, Conn, Live};
use crate::data::prefs::prefs;
use crate::data::systemd::{self, COLLECTOR, HELPER, Runner, Service, Unit};
use crate::ui::shell::{PauseAfter, Refresh, Shell, TitlebarDrag};
use crate::ui::theme::sizes::{CAPTION, line};
use crate::ui::theme::{self, Appearance, TextSize, rem_px, theme};
use crate::ui::widgets::button::named;
use crate::ui::widgets::hairline;
use crate::ui::widgets::segmented::segmented_full;
use crate::ui::widgets::sheet::sheet;
use crate::ui::widgets::state;
use crate::ui::windows;

mod assistants;
mod can_see;
mod collector;
mod owners;
mod storage;

use assistants::Page as AssistantsPage;
use can_see::CanSee;
use collector::CollectorForm;
pub use owners::NetworkOwners;
use storage::{Eraser, Storage};

const WIDTH: f32 = 720.;
const HEIGHT: f32 = 800.;
/// systemd's view is re-read this often while Settings is open, to follow changes made elsewhere.
const POLL: Duration = Duration::from_secs(5);
/// Both settings files are checked this often for edits made by hand.
const FILE_POLL: Duration = Duration::from_secs(2);
const PRIVILEGED_NOTE: &str = "Drive health needs raw drive commands, CPU package power is readable only by root, \
                               other users' disk I/O and open files need root, and per-app traffic needs an eBPF \
                               program in the kernel. What starts by itself for other users is in their home \
                               folders and crontabs. On openSUSE only root may read zypper's package history. \
                               The optional sysman-helper reads only these and changes \
                               nothing. It runs as a confined system service, is off by default, and only \
                               administrators can read its data. Turning it on or off asks for authentication.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    General,
    CanSee,
    Assistants,
    Collector,
    Storage,
    Modules,
    Alerts,
    Advanced,
}

impl Tab {
    const ALL: [Tab; 8] = [
        Self::General,
        Self::CanSee,
        Self::Assistants,
        Self::Collector,
        Self::Storage,
        Self::Modules,
        Self::Alerts,
        Self::Advanced,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::CanSee => "Access",
            Self::Assistants => "Assistants",
            Self::Collector => "Collector",
            Self::Storage => "Storage",
            Self::Modules => "Modules",
            Self::Alerts => "Alerts",
            Self::Advanced => "Advanced",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::General => IconName::Settings,
            Self::CanSee => IconName::Eye,
            Self::Assistants => IconName::Bot,
            Self::Collector => IconName::Database,
            Self::Storage => IconName::HardDrive,
            Self::Modules => IconName::Blocks,
            Self::Alerts => IconName::Bell,
            Self::Advanced => IconName::SlidersHorizontal,
        }
    }
}

/// What the palette finds: a row or a group of rows by its label, other words for it, and its page.
const PLACES: [(&str, &str, Tab); 23] = [
    ("Appearance", "dark light theme colours", Tab::General),
    ("Text size", "font bold bigger zoom", Tab::General),
    ("Temperature", "celsius fahrenheit units", Tab::General),
    ("Refresh interval", "redraw speed update", Tab::General),
    ("Pause when not focused", "idle background battery", Tab::General),
    ("Drag window from title bar", "move tiled", Tab::General),
    ("Reset layout", "sidebar widths columns defaults", Tab::General),
    ("Ask from anywhere", "keyboard shortcut hotkey sysman ask", Tab::General),
    (
        "What sysman can see",
        "access permission rights privacy recorded kept helper journal missing",
        Tab::CanSee,
    ),
    (
        "Assistants",
        "assistant Claude Codex Gemini OpenCode goose AI connect command install sign in account Ask",
        Tab::Assistants,
    ),
    ("Start at login", "collector sysmand autostart", Tab::Collector),
    ("Sampling", "collector interval seconds", Tab::Collector),
    (
        "History",
        "storage size limit keep days retention disk space",
        Tab::Storage,
    ),
    (
        "Delete recorded history",
        "storage clear erase remove privacy",
        Tab::Storage,
    ),
    (
        "Conversations in Ask",
        "storage history keep clear erase remove privacy",
        Tab::Storage,
    ),
    (
        "Delete closed cases",
        "storage clear erase remove privacy Ask",
        Tab::Storage,
    ),
    ("System log size", "storage journal journalctl vacuum", Tab::Storage),
    (
        "Programs that start",
        "collector record short processes command lines passwords privacy",
        Tab::Collector,
    ),
    ("Connection history", "collector network record", Tab::Collector),
    (
        "Network owners",
        "connections company asn provider file",
        Tab::Collector,
    ),
    ("Modules", "collector what is read", Tab::Modules),
    ("Alerts", "rules notifications limits", Tab::Alerts),
    ("Read privileged data", "helper root administrator", Tab::Advanced),
];

/// The label, other words for it and the page of each place `open_place` goes to.
pub fn places() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    PLACES.iter().map(|(name, also, page)| (*name, *also, page.label()))
}

pub fn open_place(place: usize, cx: &mut App) {
    open_at(PLACES.get(place).map(|(_, _, page)| Target::Page(*page)), cx);
}

/// What opening Settings needs from anywhere in the app, and the dialog once open.
struct Host {
    live: Entity<Live>,
    shell: WeakEntity<Shell>,
    runner: Arc<dyn Runner>,
    eraser: Entity<Eraser>,
    open: Option<WeakEntity<Settings>>,
}

impl Global for Host {}

pub fn install(live: Entity<Live>, shell: WeakEntity<Shell>, runner: Arc<dyn Runner>, cx: &mut App) {
    let eraser = cx.new(|cx| Eraser::new(live::socket_path(), live.clone(), shell.clone(), cx));
    cx.set_global(Host {
        live,
        shell,
        runner,
        eraser,
        open: None,
    });
}

/// A place in Settings to go to once it is open.
enum Target {
    Page(Tab),
    Helper,
    Connections,
    NewAlert(String),
}

/// Opens Settings as a modal dialog over the main window, unless it is already open.
pub fn open(cx: &mut App) {
    open_at(None, cx);
}

/// Opens Settings at the privileged helper's switch.
pub fn open_helper(cx: &mut App) {
    open_at(Some(Target::Helper), cx);
}

/// Opens Settings at what sysman can read here and what it keeps.
pub fn open_can_see(cx: &mut App) {
    open_at(Some(Target::Page(Tab::CanSee)), cx);
}

pub fn open_assistants(cx: &mut App) {
    open_at(Some(Target::Page(Tab::Assistants)), cx);
}

/// Opens Settings at how much is kept, and for how long.
pub fn open_storage(cx: &mut App) {
    open_at(Some(Target::Page(Tab::Storage)), cx);
}

/// Opens Settings at what is recorded of connections and the names of their networks.
pub fn open_connections(cx: &mut App) {
    open_at(Some(Target::Connections), cx);
}

/// Asks what to delete of the recorded history, beginning with the time `from` until before `to`.
pub fn ask_delete(from: i64, to: i64, window: &mut Window, cx: &mut App) {
    if let Some(eraser) = cx.try_global::<Host>().map(|host| host.eraser.clone()) {
        storage::ask(eraser, Some((from, to)), window, cx);
    }
}

/// Opens Settings on a new alert rule for `series`, a path such as `/cpu/temp_c`.
pub fn open_new_alert(series: impl Into<String>, cx: &mut App) {
    open_at(Some(Target::NewAlert(series.into())), cx);
}

fn open_at(target: Option<Target>, cx: &mut App) {
    // A click handler runs while its window is borrowed, so the window is updated once it returns.
    cx.defer(move |cx| {
        let handle = windows::main_in_front(cx).or_else(|| cx.active_window());
        let Some(handle) = handle.or_else(|| cx.windows().first().copied()) else {
            return;
        };
        let Some(host) = cx.try_global::<Host>() else {
            return;
        };
        let (live, shell, runner) = (host.live.clone(), host.shell.clone(), host.runner.clone());
        let opened = handle.update(cx, |_, window, cx| {
            let shown = cx.global::<Host>().open.as_ref().and_then(WeakEntity::upgrade);
            let view = shown.unwrap_or_else(|| show(live, shell, runner, window, cx));
            // after the dialog has taken the focus, so a field can have it
            if let Some(target) = target {
                view.update(cx, |view, cx| view.go_to(target, window, cx));
            }
        });
        if let Err(e) = opened {
            eprintln!("sysman: could not open Settings: {e:#}");
        }
    });
}

fn show(
    live: Entity<Live>,
    shell: WeakEntity<Shell>,
    runner: Arc<dyn Runner>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Settings> {
    let view = cx.new(|cx| Settings::new(live, shell, runner, cx));
    cx.global_mut::<Host>().open = Some(view.downgrade());
    let content = view.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        sheet(dialog, content.clone(), (WIDTH, HEIGHT), window, cx)
    });
    view
}

/// A unit behind a switch: what systemd last said, and a change in flight.
struct Toggle {
    service: Service,
    unit: Option<Unit>,
    /// The position the switch was asked to take, while systemctl runs.
    pending: Option<bool>,
    error: Option<SharedString>,
}

impl Toggle {
    fn new(service: Service) -> Self {
        Self {
            service,
            unit: None,
            pending: None,
            error: None,
        }
    }

    fn checked(&self) -> bool {
        self.pending
            .unwrap_or_else(|| self.unit.as_ref().is_some_and(|u| self.service.switched_on(u)))
    }

    fn usable(&self) -> bool {
        self.pending.is_none() && self.unit.as_ref().is_some_and(|u| u.installed)
    }

    /// Shown left of the switch when its position alone does not say enough.
    fn note(&self) -> Option<&'static str> {
        match (&self.unit, self.pending) {
            (_, Some(true)) => Some("Turning on…"),
            (_, Some(false)) => Some("Turning off…"),
            (None, None) => Some("Checking…"),
            (Some(u), None) if !u.installed => Some("Not installed"),
            _ => None,
        }
    }
}

pub struct Settings {
    live: Entity<Live>,
    shell: WeakEntity<Shell>,
    runner: Arc<dyn Runner>,
    tab: Tab,
    helper: Toggle,
    collector: Toggle,
    form: Entity<CollectorForm>,
    storage: Entity<Storage>,
    owners: owners::OwnerTable,
    can_see: CanSee,
    assistants: AssistantsPage,
    /// Of the Collector page, whose last groups are about connections.
    scroll: ScrollHandle,
    /// "Reset layout" was pressed and waits for its confirmation.
    confirm_reset: bool,
}

impl Settings {
    fn new(live: Entity<Live>, shell: WeakEntity<Shell>, runner: Arc<dyn Runner>, cx: &mut Context<Self>) -> Self {
        cx.observe(&live, |_, _, cx| cx.notify()).detach();
        if let Some(shell) = shell.upgrade() {
            cx.observe(&shell, |_, _, cx| cx.notify()).detach();
        }
        cx.spawn(async move |this, cx| {
            loop {
                let alive = this.update(cx, |this, cx| {
                    this.query(HELPER, cx);
                    this.query(COLLECTOR, cx);
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(POLL).await;
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |this, cx| this.poll_files(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(FILE_POLL).await;
            }
        })
        .detach();
        let config = if cfg!(test) {
            "/nonexistent/config.toml".into()
        } else {
            sysman_config::config_path()
        };
        let form = cx.new(|cx| CollectorForm::new(config, live.clone(), runner.clone(), cx));
        cx.observe(&form, |_, _, cx| cx.notify()).detach();
        let eraser = cx.global::<Host>().eraser.clone();
        let mut done = eraser.read(cx).done();
        cx.observe(&eraser, move |this: &mut Self, eraser, cx| {
            let now = eraser.read(cx).done();
            if std::mem::replace(&mut done, now) != now {
                this.form.update(cx, |form, cx| form.read_stored(cx));
            }
        })
        .detach();
        let storage = cx.new(|cx| Storage::new(eraser, cx));
        cx.observe(&storage, |_, _, cx| cx.notify()).detach();
        #[cfg(debug_assertions)]
        let tab = std::env::var("SYSMAN_DEV_SETTINGS")
            .ok()
            .and_then(|name| Tab::ALL.into_iter().find(|t| t.label().eq_ignore_ascii_case(&name)))
            .unwrap_or(Tab::General);
        #[cfg(not(debug_assertions))]
        let tab = Tab::General;
        let mut this = Self {
            live,
            shell,
            runner,
            tab,
            helper: Toggle::new(HELPER),
            collector: Toggle::new(COLLECTOR),
            form,
            storage,
            owners: Default::default(),
            can_see: Default::default(),
            assistants: AssistantsPage::new(cx),
            scroll: ScrollHandle::new(),
            confirm_reset: false,
        };
        this.check_owners(cx);
        this
    }

    fn go_to(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            Target::Page(tab) => self.tab = tab,
            Target::Helper => self.tab = Tab::Advanced,
            Target::Connections => {
                self.tab = Tab::Collector;
                self.scroll.scroll_to_bottom();
                self.owners.reveal = true;
            }
            Target::NewAlert(series) => {
                self.tab = Tab::Alerts;
                self.form
                    .update(cx, |form, cx| form.edit_rule(None, &series, window, cx));
            }
        }
        cx.notify();
    }

    /// Takes in edits made by hand to `ui.toml` and the collector's `config.toml`.
    fn poll_files(&mut self, cx: &mut Context<Self>) {
        let changed = prefs().lock().is_ok_and(|mut p| {
            let changed = p.changed_on_disk();
            if changed {
                p.reload();
            }
            changed
        });
        if changed && let Some(shell) = self.shell.upgrade() {
            shell.update(cx, |shell, cx| shell.prefs_changed(cx));
        }
        self.form.update(cx, |form, cx| form.poll(cx));
    }

    fn toggle(&mut self, service: Service) -> &mut Toggle {
        if service == HELPER {
            &mut self.helper
        } else {
            &mut self.collector
        }
    }

    fn query(&mut self, service: Service, cx: &mut Context<Self>) {
        if self.toggle(service).pending.is_some() {
            return;
        }
        let runner = self.runner.clone();
        let task = cx
            .background_executor()
            .spawn(async move { systemd::query(runner.as_ref(), service) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let toggle = this.toggle(service);
                match result {
                    Ok(unit) => toggle.unit = Some(unit),
                    Err(e) => toggle.error = Some(e.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set(&mut self, service: Service, on: bool, cx: &mut Context<Self>) {
        let toggle = self.toggle(service);
        if toggle.pending.is_some() {
            return;
        }
        toggle.pending = Some(on);
        toggle.error = None;
        cx.notify();
        let runner = self.runner.clone();
        // Blocks until polkit's dialog is answered, so it must not run on the UI thread.
        let task = cx
            .background_executor()
            .spawn(async move { systemd::set(runner.as_ref(), service, on) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let toggle = this.toggle(service);
                toggle.pending = None;
                if let Err(e) = result {
                    toggle.error = Some(e.into());
                }
                this.query(service, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let tabs = div()
            .flex()
            .flex_row()
            .gap(rem_px(4.))
            .children(Tab::ALL.iter().map(|&tab| {
                let selected = tab == self.tab;
                let t_focus = t.selection;
                div()
                    .id(tab.label())
                    .role(Role::Tab)
                    .aria_label(tab.label())
                    .aria_selected(selected)
                    .tab_index(0)
                    .focus_visible(|d| d.bg(t_focus))
                    .w(rem_px(6. * CAPTION))
                    .py(rem_px(5.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(rem_px(3.))
                    .rounded(rem_px(7.))
                    .text_size(t.caption)
                    .when(selected, |d| d.bg(t.card_hover).text_color(t.text))
                    .when(!selected, |d| {
                        d.text_color(t.text_secondary).hover(|d| d.text_color(t.text))
                    })
                    .child(Icon::new(tab.icon()).size(rem_px(20.)))
                    .child(tab.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab = tab;
                        cx.notify();
                    }))
                    .test_support()
            }));
        div()
            .relative()
            .flex_shrink_0()
            .h(rem_px(68.))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .child(tabs)
            .child(
                named(Button::new("settings-close"), "Close")
                    .absolute()
                    .top(rem_px(8.))
                    .right(rem_px(8.))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::X))
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
    }

    fn switch_row(&self, label: &'static str, service: Service, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let toggle = if service == HELPER {
            &self.helper
        } else {
            &self.collector
        };
        let control = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(8.))
            .when(toggle.pending.is_some(), |d| d.child(Spinner::new().small()))
            .when_some(toggle.note(), |d, note| {
                d.child(div().text_size(t.caption).text_color(t.text_secondary).child(note))
            })
            .child(
                Switch::new(label)
                    .accessibility_label(label)
                    .color(t.blue)
                    .checked(toggle.checked())
                    .disabled(!toggle.usable())
                    .on_click(cx.listener(move |this, on: &bool, _, cx| this.set(service, *on, cx))),
            );
        row(label, control, cx)
    }

    fn general(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let current = self.shell.upgrade().map(|s| s.read(cx).refresh());
        let shell = self.shell.clone();
        let interval = Button::new("refresh-interval")
            .ghost()
            .small()
            .label(current.map_or("–".into(), Refresh::label))
            .child(Icon::new(IconName::ChevronDown).xsmall())
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |mut menu, _, _| {
                for choice in Refresh::CHOICES {
                    let shell = shell.clone();
                    menu = menu.item(
                        PopupMenuItem::new(choice.label())
                            .checked(Some(choice) == current)
                            .on_click(move |_, _, cx| {
                                shell.update(cx, |shell, cx| shell.set_refresh(choice, cx)).ok();
                            }),
                    );
                }
                menu
            });
        let pause_after = self.shell.upgrade().map(|s| s.read(cx).pause_after());
        let shell = self.shell.clone();
        let pause = Button::new("pause-after")
            .ghost()
            .small()
            .label(pause_after.map_or("–".into(), PauseAfter::label))
            .child(Icon::new(IconName::ChevronDown).xsmall())
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |mut menu, _, _| {
                for choice in PauseAfter::CHOICES {
                    let shell = shell.clone();
                    menu = menu.item(
                        PopupMenuItem::new(choice.label())
                            .checked(Some(choice) == pause_after)
                            .on_click(move |_, _, cx| {
                                shell.update(cx, |shell, cx| shell.set_pause_after(choice, cx)).ok();
                            }),
                    );
                }
                menu
            });
        let t = theme(cx);
        let appearance = segmented_full(
            "appearance",
            Appearance::ALL.map(|a| (a, a.label())),
            &theme::appearance(cx),
            |appearance, _, cx| theme::set_appearance(appearance, cx),
            cx,
        );
        let text_size = segmented_full(
            "text-size",
            TextSize::ALL.map(|s| (s, s.label())),
            &t.text_size,
            |size, _, cx| theme::set_text_size(size, cx),
            cx,
        );
        let unit = segmented_full(
            "temperature-unit",
            TempUnit::ALL.map(|u| (u, u.label())),
            &TempUnit::current(),
            |unit, _, cx| {
                unit.choose();
                cx.refresh_windows();
            },
            cx,
        );
        let shell = self.shell.clone();
        let drag = segmented_full(
            "titlebar-drag",
            TitlebarDrag::ALL.map(|d| (d, d.label())),
            &self
                .shell
                .upgrade()
                .map_or(TitlebarDrag::Auto, |s| s.read(cx).titlebar_drag()),
            move |choice, _, cx| {
                shell.update(cx, |shell, cx| shell.set_titlebar_drag(choice, cx)).ok();
            },
            cx,
        );
        let reset = if self.confirm_reset {
            div()
                .flex()
                .flex_row()
                .gap(rem_px(4.))
                .child(
                    Button::new("reset-cancel")
                        .ghost()
                        .small()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_reset = false;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("reset-confirm")
                        .danger()
                        .small()
                        .label("Reset")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_reset = false;
                            if let Some(shell) = this.shell.upgrade() {
                                shell.update(cx, |shell, cx| shell.reset_layout(cx));
                            }
                            cx.notify();
                        })),
                )
        } else {
            div().child(
                Button::new("reset-layout")
                    .ghost()
                    .small()
                    .label("Reset…")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirm_reset = true;
                        cx.notify();
                    })),
            )
        };
        vec![
            group(
                vec![
                    row("Appearance", div().w(rem_px(210.)).child(appearance), cx),
                    row("Text size", div().w(rem_px(210.)).child(text_size), cx),
                    row("Temperature", div().w(rem_px(110.)).child(unit), cx),
                ],
                cx,
            )
            .into_any_element(),
            footnote(
                "System follows the desktop's light or dark style as it changes. Bold draws text a little larger \
                 and heavier. Bigger scales the whole layout by about 15%.",
                cx,
            )
            .into_any_element(),
            group_title("Refresh", cx).into_any_element(),
            group(
                vec![
                    row("Refresh interval", interval, cx),
                    row("Pause when not focused", pause, cx),
                ],
                cx,
            )
            .into_any_element(),
            footnote(
                "How often charts redraw, and when they stop while you work elsewhere. Collection keeps its own \
                 interval, and history is recorded either way.",
                cx,
            )
            .into_any_element(),
            group_title("Window", cx).into_any_element(),
            group(
                vec![
                    row("Drag window from title bar", div().w(rem_px(130.)).child(drag), cx),
                    row(
                        if self.confirm_reset {
                            "Reset sidebar widths and column choices?"
                        } else {
                            "Reset layout"
                        },
                        reset,
                        cx,
                    ),
                ],
                cx,
            )
            .into_any_element(),
            footnote(
                "Auto moves the window from empty title-bar space only while it floats, never while it is tiled, \
                 maximised or fullscreen. Choose Never if your compositor still moves tiled windows.",
                cx,
            )
            .into_any_element(),
            group_title("Ask Sysman", cx).into_any_element(),
            group(
                vec![row(
                    "Ask from anywhere",
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem_px(4.))
                        .children(state::command("sysman ask", cx)),
                    cx,
                )],
                cx,
            )
            .into_any_element(),
            footnote(
                "Add this command as a shortcut in the keyboard settings of your desktop.",
                cx,
            )
            .into_any_element(),
        ]
    }

    fn collector(&self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let connected = self.live.read(cx).conn == Conn::Connected;
        let status = status_value(
            if connected { "Running" } else { "Stopped" }.into(),
            if connected { t.green } else { t.orange },
            cx,
        );
        let mut service = vec![
            row("Status", status, cx),
            self.switch_row("Start at login", COLLECTOR, cx),
        ];
        if let Some(e) = self.collector.error.clone() {
            service.push(error_row(e, cx));
        }
        let mut out = vec![
            group(service, cx).into_any_element(),
            footnote(
                "sysmand runs as your user service and records history while the app is closed.",
                cx,
            )
            .into_any_element(),
        ];
        out.extend(self.form.update(cx, |form, cx| form.collector_tab(window, cx)));
        out.extend(self.owners_group(cx));
        out
    }

    fn advanced(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let module = self.live.read(cx).latest.as_ref().and_then(|s| s.helper.clone());
        let state = helper::state(module.as_ref(), self.helper.unit.as_ref());
        let tint = match &state {
            State::Running => t.green,
            State::Starting => t.orange,
            State::Error(_) => t.red,
            State::Off | State::NotInstalled => t.text_tertiary,
        };
        let (green, dim) = (t.ink(t.green), t.text_tertiary);
        let label = match (&state, module.as_ref().and_then(|m| m.version.as_deref())) {
            (State::Running, Some(v)) => format!("Running · {v}"),
            _ => state.label().to_owned(),
        };
        let mut rows = vec![self.switch_row("Read privileged data", HELPER, cx)];
        if let Some(e) = self.helper.error.clone() {
            rows.push(error_row(e, cx));
        }
        rows.push(row("Status", status_value(label.into(), tint, cx), cx));
        match &state {
            State::Error(e) => rows.push(error_row(e.clone().into(), cx)),
            State::Starting => rows.push(note_row("The service is active; sysmand looks for it every 10 s.", cx)),
            _ => {}
        }
        for (feature, works) in helper::features(module.as_ref()) {
            let mark = Icon::new(if works { IconName::Check } else { IconName::X })
                .small()
                .text_color(if works { green } else { dim });
            rows.push(row(feature, mark, cx));
        }
        vec![
            group_title("Privileged data", cx).into_any_element(),
            group(rows, cx).into_any_element(),
            footnote(PRIVILEGED_NOTE, cx).into_any_element(),
        ]
    }
}

/// An inset group: rows stacked with hairlines between them.
fn group(rows: Vec<AnyElement>, cx: &App) -> Div {
    let t = theme(cx);
    let count = rows.len();
    let rule_colour = t.hairline;
    hairline(
        div()
            .flex()
            .flex_col()
            .rounded(t.card_radius)
            .bg(t.panel)
            .border_color(t.hairline),
        t.hairline_width,
    )
    .children(rows.into_iter().enumerate().flat_map(move |(i, row)| {
        let rule = (i + 1 < count).then(|| div().mx(rem_px(12.)).h(px(1.)).bg(rule_colour).into_any_element());
        std::iter::once(row).chain(rule)
    }))
}

/// Label at the left, control at the right.
/// Where the open page is scrolled to, so a row that takes the keys below the fold can be brought up.
struct Scrolled(ScrollHandle);

impl gpui::Global for Scrolled {}

#[derive(IntoElement)]
struct Revealed {
    id: SharedString,
    content: gpui::Div,
}

impl gpui::RenderOnce for Revealed {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(ElementId::Name(self.id), cx, |_, cx| {
            (cx.focus_handle(), None::<gpui::FocusHandle>)
        });
        let handle = state.read(cx).0.clone();
        let within = handle.clone();
        let seen = gpui::canvas(
            move |bounds, window, cx| {
                let focused = window.focused(cx).filter(|_| within.contains_focused(window, cx));
                // brought up once, so that the wheel can still move away from it
                if state.read(cx).1 == focused {
                    return;
                }
                state.update(cx, |state, _| state.1 = focused.clone());
                let Some(Scrolled(scroll)) = cx.try_global::<Scrolled>() else {
                    return;
                };
                let (view, mut offset) = (scroll.bounds(), scroll.offset());
                if focused.is_none() || !window.last_input_was_keyboard() {
                    return;
                }
                if bounds.bottom() > view.bottom() {
                    offset.y -= bounds.bottom() - view.bottom();
                } else if bounds.top() < view.top() {
                    offset.y += view.top() - bounds.top();
                } else {
                    return;
                }
                scroll.set_offset(offset);
                window.refresh();
            },
            |_, _, _, _| {},
        );
        self.content
            .track_focus(&handle)
            .child(seen.absolute().top_0().left_0().size_full())
    }
}

fn row(label: impl Into<SharedString>, control: impl IntoElement, cx: &App) -> AnyElement {
    let t = theme(cx);
    let label: SharedString = label.into();
    let content = div()
        .min_h(rem_px(38.))
        .px(rem_px(12.))
        .py(rem_px(6.))
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(12.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(t.body)
                .text_color(t.text)
                .child(label.clone()),
        )
        .child(control);
    Revealed { id: label, content }.into_any_element()
}

/// For a block with controls that is not a [`row`], so it too comes into sight when one of them takes the keys.
fn revealed(id: impl Into<SharedString>, block: impl IntoElement) -> AnyElement {
    let content = div().child(block);
    Revealed { id: id.into(), content }.into_any_element()
}

fn error_row(text: SharedString, cx: &App) -> AnyElement {
    let t = theme(cx);
    div()
        .px(rem_px(12.))
        .py(rem_px(7.))
        .flex()
        .flex_row()
        .gap(rem_px(7.))
        .text_size(t.caption)
        .text_color(t.ink(t.red))
        .child(Icon::new(IconName::TriangleAlert).small().flex_shrink_0())
        .child(div().min_w_0().child(text))
        .into_any_element()
}

fn note_row(text: &'static str, cx: &App) -> AnyElement {
    let t = theme(cx);
    div()
        .px(rem_px(12.))
        .py(rem_px(7.))
        .text_size(t.caption)
        .text_color(t.text_secondary)
        .child(text)
        .into_any_element()
}

fn status_value(label: SharedString, tint: Hsla, cx: &App) -> impl IntoElement + use<> {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(6.))
        .text_size(t.body)
        .text_color(t.text_secondary)
        .child(div().size(rem_px(7.)).rounded_full().bg(tint))
        .child(label)
}

fn group_title(text: &'static str, cx: &App) -> impl IntoElement + use<> {
    let t = theme(cx);
    div()
        .px(rem_px(4.))
        .pt(rem_px(6.))
        .text_size(t.caption)
        .font_weight(t.weight_semibold)
        .text_color(t.text_secondary)
        .child(text)
}

fn footnote(text: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .px(rem_px(4.))
        .text_size(t.caption)
        .line_height(rem_px(line(CAPTION)))
        .text_color(t.text_secondary)
        .child(text.into())
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.tab != Tab::Assistants {
            self.assistants.leave();
        }
        let body = match self.tab {
            Tab::General => self.general(cx),
            Tab::CanSee => self.can_see_page(cx),
            Tab::Assistants => self.assistants_page(window, cx),
            Tab::Collector => self.collector(window, cx),
            Tab::Storage => {
                let keeping = self.form.update(cx, |form, cx| form.keeping(window, cx));
                self.storage.update(cx, |storage, cx| storage.page(keeping, cx))
            }
            Tab::Modules => self.form.update(cx, |form, cx| form.modules_tab(window, cx)),
            Tab::Alerts => self.form.update(cx, |form, cx| form.alerts_tab(window, cx)),
            Tab::Advanced => self.advanced(cx),
        };
        let footer = matches!(self.tab, Tab::Collector | Tab::Storage | Tab::Modules | Tab::Alerts)
            .then(|| self.form.update(cx, |form, cx| form.footer(cx)));
        let toolbar = self.toolbar(cx).into_any_element();
        let scroll = match self.tab {
            Tab::Alerts => Some(self.form.read(cx).scroll.clone()),
            Tab::Collector => Some(self.scroll.clone()),
            tab => {
                let id = SharedString::from(format!("settings-scroll-{}", tab.label()));
                let held = window.use_keyed_state(ElementId::Name(id), cx, |_, _| ScrollHandle::new());
                Some(held.read(cx).clone())
            }
        };
        if let Some(scroll) = &scroll {
            cx.set_global(Scrolled(scroll.clone()));
        }
        let t = theme(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_color(t.text)
            .font_family(t.font.clone())
            .font_weight(t.weight_body)
            .child(toolbar)
            .child(
                div()
                    .id(SharedString::from(format!("settings-content-{}", self.tab.label())))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when_some(scroll, |d, scroll| d.track_scroll(&scroll))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(rem_px(8.))
                            .px(t.page_padding)
                            .pt(rem_px(4.))
                            .pb(t.page_padding)
                            .children(body),
                    ),
            )
            .children(footer)
    }
}

#[cfg(test)]
mod reach_tests {
    use gpui::{TestAppContext, px, size};

    use super::*;
    use crate::ui::shell::{settle, test_window};
    use crate::ui::widgets::{met, nameless};

    #[gpui::test]
    fn a_setting_below_the_fold_comes_into_sight_when_tab_reaches_it(cx: &mut TestAppContext) {
        let (_, cx) = test_window(cx);
        cx.simulate_resize(size(px(860.), px(360.)));
        cx.update(|_, cx| open(cx));
        settle(cx);
        assert_eq!(nameless(&met(cx)), Vec::<String>::new());
        let moved = (0..40).any(|_| {
            cx.simulate_keystrokes("tab");
            settle(cx);
            cx.update(|_, cx| cx.global::<Scrolled>().0.offset().y < px(0.))
        });
        assert!(moved, "a control that has the keys out of sight helps nobody");
    }

    #[gpui::test]
    fn what_is_not_a_plain_row_comes_into_sight_too(cx: &mut TestAppContext) {
        let (_, cx) = test_window(cx);
        cx.simulate_resize(size(px(860.), px(360.)));
        cx.update(|_, cx| open(cx));
        settle(cx);
        let tab = met(cx)
            .into_iter()
            .find(|e| e.label() == Some("Alerts"))
            .expect("the tab");
        cx.simulate_click(tab.bounds().center(), gpui::Modifiers::default());
        settle(cx);
        for name in ["The computer went off without shutting down", "Add a rule"] {
            let view = |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| cx.global::<Scrolled>().0.bounds());
            let seen = (0..80).find_map(|_| {
                cx.simulate_keystrokes("tab");
                settle(cx);
                let all = met(cx);
                let held = all
                    .iter()
                    .find(|e| e.label() == Some(name) && e.focused() == Some(true));
                held.map(|e| e.bounds())
            });
            let (seen, view) = (seen.unwrap_or_else(|| panic!("Tab never reaches {name}")), view(cx));
            assert!(
                seen.top() >= view.top() && seen.bottom() <= view.bottom(),
                "{name} has the keys out of sight: {seen:?} in {view:?}"
            );
        }
    }

    #[gpui::test]
    fn rows_of_the_same_name_do_not_pull_the_page_to_each_other(cx: &mut TestAppContext) {
        let (_, cx) = test_window(cx);
        cx.simulate_resize(size(px(860.), px(360.)));
        cx.update(|_, cx| open(cx));
        settle(cx);
        let tab = met(cx)
            .into_iter()
            .find(|e| e.label() == Some("Modules"))
            .expect("the tab");
        cx.simulate_click(tab.bounds().center(), gpui::Modifiers::default());
        settle(cx);
        let mut met_switches = 0;
        for _ in 0..80 {
            cx.simulate_keystrokes("tab");
            settle(cx);
            let view = cx.update(|_, cx| cx.global::<Scrolled>().0.bounds());
            let all = met(cx);
            let mut switches = all.iter().filter(|e| e.label() == Some("Enabled"));
            if let Some(held) = switches.find(|e| e.focused() == Some(true)) {
                met_switches += 1;
                let seen = held.bounds();
                assert!(
                    seen.top() >= view.top() && seen.bottom() <= view.bottom(),
                    "a module's switch has the keys out of sight: {seen:?} in {view:?}"
                );
            }
        }
        assert!(met_switches > 1, "{met_switches}");
    }
}
