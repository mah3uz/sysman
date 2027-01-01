use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::spinner::Spinner;
use gpui_component::switch::Switch;
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;
use sysman_config::edit::{Draft, Polled, Watched};
use sysman_config::modules::{MODULES, Module};
use sysman_config::{Connections, General, Retention};
use toml_edit::{Item, Value};

use super::{ROW_LABEL, error_row, footnote, group, group_title, revealed, row};
use crate::charts::format::bytes;
use crate::data::history::{History, db_path};
use crate::data::live::Live;
use crate::data::systemd::{self, COLLECTOR, Runner};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::ring;

mod alerts;
mod programs;
mod quiet;

use alerts::{RuleEditor, Test};
use programs::Told;

#[derive(Debug, Clone, PartialEq)]
enum Restart {
    Idle,
    Running,
    Done,
    Failed(SharedString),
}

/// What a chip list holds: name prefixes, seconds by name prefix, or what alerts leave out.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Chips {
    Prefixes,
    Seconds,
    Muted,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stored {
    Reading,
    Bytes(i64),
    Unknown,
}

type Entries = Vec<(String, Option<i64>)>;

/// The collector's `config.toml`, edited in place: comments and order kept, checked by the daemon's own parser
/// before every write, and following edits made to it by hand.
pub struct CollectorForm {
    file: Watched,
    live: Entity<Live>,
    runner: Arc<dyn Runner>,
    inputs: HashMap<String, Entity<InputState>>,
    /// Text in a field that is not a valid value for it; the draft keeps its last valid value meanwhile.
    invalid: HashMap<String, SharedString>,
    subscriptions: Vec<Subscription>,
    save_error: Option<SharedString>,
    /// A save happened since Settings opened, so the running collector may be out of date.
    saved: bool,
    restart: Restart,
    connections_stored: Stored,
    programs: Told,
    rule: Option<RuleEditor>,
    test: Test,
    /// The Alerts tab's position, so an editor opened below the fold is brought into view.
    pub scroll: ScrollHandle,
}

impl CollectorForm {
    pub fn new(path: PathBuf, live: Entity<Live>, runner: Arc<dyn Runner>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            file: Watched::open(path),
            live,
            runner,
            inputs: HashMap::new(),
            invalid: HashMap::new(),
            subscriptions: Vec::new(),
            save_error: None,
            saved: false,
            restart: Restart::Idle,
            connections_stored: Stored::Reading,
            programs: Told::Reading,
            rule: None,
            test: Test::Idle,
            scroll: ScrollHandle::new(),
        };
        this.read_stored(cx);
        this
    }

    pub fn read_stored(&mut self, cx: &mut Context<Self>) {
        self.ask_programs(cx);
        let stored = cx
            .background_executor()
            .spawn(async { History::open(&db_path())?.connections_stored() });
        cx.spawn(async move |this, cx| {
            let stored = stored.await;
            this.update(cx, |this, cx| {
                this.connections_stored = stored.map_or(Stored::Unknown, Stored::Bytes);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn poll(&mut self, cx: &mut Context<Self>) {
        match self.file.poll() {
            Polled::Unchanged => {}
            Polled::Reloaded => self.forget_fields(cx),
            Polled::Conflict => cx.notify(),
        }
    }

    /// The fields are rebuilt from the draft on the next render.
    fn forget_fields(&mut self, cx: &mut Context<Self>) {
        self.inputs.clear();
        self.invalid.clear();
        self.subscriptions.clear();
        self.save_error = None;
        cx.notify();
    }

    fn draft(&self) -> Option<&Draft> {
        self.file.draft.as_ref().ok()
    }

    fn explicit(&self, path: &[String]) -> Option<&Item> {
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        self.draft()?.get(&path)
    }

    fn edit(&mut self, path: &[String], value: Option<Value>, cx: &mut Context<Self>) {
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        if let Ok(draft) = &mut self.file.draft {
            match value {
                Some(v) => draft.set(&path, v),
                None => draft.remove(&path),
            }
            self.save_error = None;
            cx.notify();
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if !self.apply_rule(cx) {
            self.save_error =
                Some("The alert rule being edited has a mistake. Fix or cancel it on the Alerts tab.".into());
            return;
        }
        if !self.file.dirty() {
            return;
        }
        match self.file.save() {
            Ok(()) => {
                self.saved = true;
                self.restart = Restart::Idle;
                self.save_error = None;
            }
            Err(e) => self.save_error = Some(format!("{e:#}").into()),
        }
        cx.notify();
    }

    fn revert(&mut self, cx: &mut Context<Self>) {
        self.file.reload();
        self.rule = None;
        self.forget_fields(cx);
    }

    fn restart_collector(&mut self, cx: &mut Context<Self>) {
        self.restart = Restart::Running;
        cx.notify();
        let runner = self.runner.clone();
        let task = cx
            .background_executor()
            .spawn(async move { systemd::restart(runner.as_ref(), COLLECTOR) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.restart = match result {
                    Ok(()) => Restart::Done,
                    Err(e) => Restart::Failed(e.into()),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn input(
        &mut self,
        key: String,
        placeholder: String,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_event: impl Fn(&mut Self, &Entity<InputState>, &InputEvent, &mut Window, &mut Context<Self>) + 'static,
    ) -> Entity<InputState> {
        if let Some(state) = self.inputs.get(&key) {
            return state.clone();
        }
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(value)
        });
        self.subscriptions
            .push(cx.subscribe_in(&state, window, move |this, state, event, window, cx| {
                on_event(this, state, event, window, cx)
            }));
        self.inputs.insert(key, state.clone());
        state
    }

    /// A whole number; left empty, the key is removed so the daemon's default applies.
    fn number(
        &mut self,
        label: &'static str,
        path: Vec<String>,
        default: impl ToString,
        min: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = path.join(".");
        let value = self
            .explicit(&path)
            .and_then(Item::as_value)
            .map(bare)
            .unwrap_or_default();
        let field = key.clone();
        let state = self.input(
            key.clone(),
            default.to_string(),
            value,
            window,
            cx,
            move |this, state, event, _, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                match parse_number(&state.read(cx).value(), min) {
                    Ok(n) => {
                        this.invalid.remove(&field);
                        this.edit(&path, n.map(Value::from), cx);
                    }
                    Err(e) => {
                        this.invalid.insert(field.clone(), e.into());
                        cx.notify();
                    }
                }
            },
        );
        let control = text_field(&state, 96., false, label, cx);
        with_error(row(label, control, cx), self.invalid.get(&key).cloned(), cx)
    }

    fn toggle(&mut self, label: &'static str, path: Vec<String>, default: bool, cx: &mut Context<Self>) -> AnyElement {
        let on = self.explicit(&path).and_then(Item::as_bool).unwrap_or(default);
        let control = Switch::new(SharedString::from(path.join(".")))
            .accessibility_label(label)
            .color(theme(cx).blue)
            .checked(on)
            .on_click(cx.listener(move |this, on: &bool, _, cx| this.edit(&path, Some((*on).into()), cx)));
        row(label, control, cx)
    }

    fn entries(&self, path: &[String], kind: Chips, default: &toml::Value) -> Entries {
        match (kind, self.explicit(path)) {
            (Chips::Prefixes | Chips::Muted, Some(item)) => item
                .as_array()
                .map(|a| a.iter().filter_map(|v| Some((v.as_str()?.to_owned(), None))).collect())
                .unwrap_or_default(),
            (Chips::Seconds, Some(item)) => item
                .as_table_like()
                .map(|t| t.iter().map(|(k, v)| (k.to_owned(), v.as_integer())).collect())
                .unwrap_or_default(),
            (Chips::Prefixes | Chips::Muted, None) => default
                .as_array()
                .map(|a| a.iter().filter_map(|v| Some((v.as_str()?.to_owned(), None))).collect())
                .unwrap_or_default(),
            (Chips::Seconds, None) => default
                .as_table()
                .map(|t| t.iter().map(|(k, v)| (k.clone(), v.as_integer())).collect())
                .unwrap_or_default(),
        }
    }

    fn store(&mut self, path: &[String], kind: Chips, entries: &Entries, cx: &mut Context<Self>) {
        if kind == Chips::Seconds {
            let table = entries
                .iter()
                .map(|(k, s)| (k.as_str(), Value::from(s.unwrap_or(1))))
                .collect();
            self.edit(path, Some(Value::InlineTable(table)), cx);
        } else if let Ok(draft) = &mut self.file.draft {
            let path: Vec<&str> = path.iter().map(String::as_str).collect();
            let items: Vec<String> = entries.iter().map(|(k, _)| k.clone()).collect();
            draft.set_list(&path, &items);
            self.save_error = None;
            cx.notify();
        }
    }

    /// Removable chips, and a field that adds one on Enter.
    fn chips(
        &mut self,
        label: &'static str,
        path: Vec<String>,
        kind: Chips,
        default: toml::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = format!("{}+", path.join("."));
        let entries = self.entries(&path, kind, &default);
        let (field, at, fallback) = (key.clone(), path.clone(), default.clone());
        let state = self.input(
            key.clone(),
            match kind {
                Chips::Prefixes => "Add a prefix".into(),
                Chips::Seconds => "prefix=seconds".into(),
                Chips::Muted => "/mnt/… or /dev/…".into(),
            },
            String::new(),
            window,
            cx,
            move |this, state, event, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let text = state.read(cx).value().trim().to_owned();
                    if text.is_empty() {
                        return;
                    }
                    let entry = match kind {
                        Chips::Prefixes => parse_prefix(&text).map(|p| (p, None)),
                        Chips::Seconds => parse_pair(&text).map(|(p, s)| (p, Some(s))),
                        Chips::Muted => alerts::parse_mute(&text).map(|p| (p, None)),
                    };
                    match entry {
                        Ok(entry) => {
                            let mut entries = this.entries(&at, kind, &fallback);
                            entries.retain(|(k, _)| *k != entry.0);
                            entries.push(entry);
                            this.invalid.remove(&field);
                            this.store(&at, kind, &entries, cx);
                            state.update(cx, |s, cx| s.set_value("", window, cx));
                        }
                        Err(e) => {
                            this.invalid.insert(field.clone(), e.into());
                            cx.notify();
                        }
                    }
                }
                InputEvent::Change if this.invalid.remove(&field).is_some() => cx.notify(),
                _ => {}
            },
        );
        let off = kind == Chips::Muted && !self.alerts_on();
        let known = (kind == Chips::Muted).then(|| self.known_mutes(off, cx));
        let t = theme(cx);
        let chips = entries.iter().enumerate().map(|(i, (name, secs))| {
            let (path, fallback, name) = (path.clone(), default.clone(), name.clone());
            let text = match secs {
                Some(s) => format!("{name} · {s} s"),
                None => name.clone(),
            };
            div()
                .id(SharedString::from(format!("{key}{i}")))
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(3.))
                .h(rem_px(22.))
                .pl(rem_px(8.))
                .pr(rem_px(4.))
                .rounded(rem_px(5.))
                .bg(t.card_hover)
                .text_size(t.caption)
                .max_w_full()
                .child(div().min_w_0().truncate().child(text))
                .child(
                    ring::press(
                        div().id(SharedString::from(format!("{key}{i}x"))),
                        format!("Remove {name}"),
                        t.blue,
                    )
                    // a margin below zero makes the chip too narrow for its words
                    .m_0()
                    .flex_shrink_0()
                    .rounded(rem_px(3.))
                    .text_color(t.text_secondary)
                    .child(Icon::new(IconName::X).xsmall())
                    .when(!off, |d| {
                        d.hover(|d| d.text_color(t.text))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let mut entries = this.entries(&path, kind, &fallback);
                                entries.retain(|(k, _)| *k != name);
                                this.store(&path, kind, &entries, cx);
                            }))
                    }),
                )
        });
        let body = div()
            .px(rem_px(12.))
            .py(rem_px(8.))
            .flex()
            .flex_col()
            .gap(rem_px(6.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(div().flex_1().text_size(t.panel_title).child(label))
                    .children(known),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(rem_px(4.))
                    .children(chips)
                    .child(text_field(&state, 150., off, label, cx)),
            )
            .into_any_element();
        let body = with_error(body, self.invalid.get(&key).cloned(), cx);
        revealed(key, body)
    }

    /// The Storage tab's editable part: how long each kind is kept, and the limit of them all.
    pub fn keeping(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if let Some(broken) = self.broken(cx) {
            return broken;
        }
        let (r, c) = (Retention::default(), Connections::default());
        let rows = [
            (
                "Size limit (MB)",
                "retention",
                "max_mb",
                "Automatic".into(),
                Retention::LEAST_MB,
            ),
            (
                "Details of the last days (hours)",
                "retention",
                "raw_hours",
                r.raw_hours.to_string(),
                1,
            ),
            (
                "Minutes (days)",
                "retention",
                "rollup_1m_days",
                r.rollup_1m_days.to_string(),
                1,
            ),
            (
                "Quarter hours (days)",
                "retention",
                "rollup_15m_days",
                r.rollup_15m_days.to_string(),
                1,
            ),
            (
                "Processes (days)",
                "retention",
                "proc_rollup_days",
                r.proc_rollup_days.to_string(),
                1,
            ),
            ("Connections (days)", "connections", "days", c.days.to_string(), 1),
            (
                "Events (days)",
                "retention",
                "events_days",
                r.events_days.to_string(),
                1,
            ),
            ("Crash log (days)", "retention", "log_days", r.log_days.to_string(), 1),
        ];
        let rows = rows
            .into_iter()
            .map(|(label, table, key, default, min)| {
                self.number(label, vec![table.into(), key.into()], default, min.into(), window, cx)
            })
            .collect();
        vec![
            group_title("How long it is kept", cx).into_any_element(),
            group(rows, cx).into_any_element(),
            footnote(
                "An empty field uses the value shown. An automatic limit is a fiftieth of the disk, and at most 500 MB. \
                 At the limit the oldest details go first, so a kind can reach less far back than set here. A crash \
                 log of another size keeps the newest readings that fit.",
                cx,
            )
            .into_any_element(),
        ]
    }

    /// The Collector tab's editable part: sampling, and whether connections and programs are recorded.
    pub fn collector_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if let Some(broken) = self.broken(cx) {
            return broken;
        }
        let (g, c) = (General::default(), Connections::default());
        let p = |a: &str, b: &str| vec![a.to_owned(), b.to_owned()];
        let sampling = vec![
            self.number(
                "Interval (seconds)",
                p("general", "interval"),
                g.interval,
                1,
                window,
                cx,
            ),
            self.toggle("Force the crash log to disk", p("general", "fsync"), g.fsync, cx),
            self.toggle(
                "Force every sample (to hunt a crash)",
                p("general", "fsync_every_sample"),
                g.fsync_every_sample,
                cx,
            ),
        ];
        let limit = self
            .explicit(&p("connections", "max_mb"))
            .and_then(Item::as_integer)
            .unwrap_or(c.max_mb.into());
        let stored = div()
            .text_size(rem_px(ROW_LABEL))
            .text_color(theme(cx).text_secondary)
            .child(stored_label(self.connections_stored, limit));
        let connections = vec![
            self.toggle("Record connections", p("connections", "enabled"), c.enabled, cx),
            row("Stored", stored, cx),
        ];
        let on_battery = self.live.read(cx).battery_interval_s().map_or(String::new(), |n| {
            format!(" On battery, while sysman is closed and all is calm, it is {n} seconds.")
        });
        let mut out = vec![
            group_title("Sampling", cx).into_any_element(),
            group(sampling, cx).into_any_element(),
            footnote(
                format!(
                    "Every module samples on a multiple of this interval.{on_battery} The crash log is forced to disk \
                     every 30 seconds, and at every reading while something looks risky, so a power cut loses \
                     little. An empty field uses the default shown."
                ),
                cx,
            )
            .into_any_element(),
        ];
        out.extend(self.programs_group(window, cx));
        out.extend([
            group_title("Connection history", cx).into_any_element(),
            group(connections, cx).into_any_element(),
            footnote(
                "Records which addresses each program on this machine connected to, when, and how much it sent and \
                 received. It never holds what was sent, and it stays on this machine. The oldest is removed first \
                 when the size limit is reached. Turned off, nothing new is recorded, and what is stored still expires.",
                cx,
            )
            .into_any_element(),
        ]);
        out
    }

    pub fn modules_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if let Some(broken) = self.broken(cx) {
            return broken;
        }
        let mut out = vec![
            footnote(
                "Each module reads one part of the system. Its interval is rounded to a multiple of the collector's.",
                cx,
            )
            .into_any_element(),
        ];
        for module in MODULES {
            out.push(group_title(module_label(module.name), cx).into_any_element());
            // every module has an "Enabled" row, and rows are told apart by their parent's id
            let rows = group(self.module_rows(module, window, cx), cx);
            out.push(div().id(module.name).child(rows).into_any_element());
        }
        out
    }

    fn module_rows(&mut self, module: &Module, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let at = |key: &str| vec!["modules".to_owned(), module.name.to_owned(), key.to_owned()];
        let enabled = self.explicit(&at("enabled")).and_then(Item::as_bool).unwrap_or(true);
        let mut rows = vec![self.toggle("Enabled", at("enabled"), true, cx)];
        if !enabled {
            return rows;
        }
        rows.push(self.number(
            "Interval (seconds)",
            at("interval"),
            module.default_interval,
            1,
            window,
            cx,
        ));
        for (key, default) in module.defaults() {
            let label = option_label(&key);
            let path = at(&key);
            rows.push(match &default {
                toml::Value::Boolean(b) => self.toggle(label, path, *b, cx),
                toml::Value::Integer(n) => self.number(label, path, *n as u64, 0, window, cx),
                toml::Value::Array(_) => self.chips(label, path, Chips::Prefixes, default.clone(), window, cx),
                toml::Value::Table(_) => self.chips(label, path, Chips::Seconds, default.clone(), window, cx),
                _ => continue,
            });
        }
        rows
    }

    /// The file on disk is not TOML: nothing to edit until it is fixed or removed.
    fn broken(&self, cx: &mut Context<Self>) -> Option<Vec<AnyElement>> {
        let error = self.file.draft.as_ref().err()?;
        Some(vec![
            group(
                vec![error_row(
                    format!("{} cannot be read: {error}", self.file.path().display()).into(),
                    cx,
                )],
                cx,
            )
            .into_any_element(),
            footnote(
                "Fix the file by hand; Settings reads it again as soon as it changes.",
                cx,
            )
            .into_any_element(),
        ])
    }

    /// Pinned under the Collector, Storage, Modules and Alerts tabs: the outside-change notice, the save bar and the restart offer.
    pub fn footer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let dirty = self.file.dirty() || self.rule.is_some();
        let check = self.draft().map(Draft::check);
        let invalid = self
            .save_error
            .clone()
            .or_else(|| match &check {
                Some(Err(e)) => Some(format!("{e:#}").into()),
                _ => None,
            })
            .or_else(|| (!self.invalid.is_empty()).then(|| "Fix the fields marked above before saving.".into()));
        let can_save = dirty && invalid.is_none() && !self.file.conflict;
        let mut bar = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(rem_px(6.))
            .px(t.page_padding)
            .py(rem_px(10.))
            .border_t_1()
            .border_color(t.hairline)
            .text_size(t.caption);
        if self.file.conflict {
            bar = bar.child(
                notice(t.orange, "config.toml changed on disk while you were editing it.", cx)
                    .child(
                        Button::new("config-reload")
                            .small()
                            .ghost()
                            .label("Reload")
                            .on_click(cx.listener(|this, _, _, cx| this.revert(cx))),
                    )
                    .child(
                        Button::new("config-keep")
                            .small()
                            .ghost()
                            .label("Keep mine")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.file.keep_mine();
                                cx.notify();
                            })),
                    ),
            );
        }
        if let Some(e) = invalid {
            bar = bar.child(error_row(e, cx));
        }
        if self.saved && !dirty {
            let restart = match &self.restart {
                Restart::Idle => None,
                Restart::Running => Some(Spinner::new().small().into_any_element()),
                Restart::Done => Some(div().text_color(t.ink(t.green)).child("Restarted").into_any_element()),
                Restart::Failed(e) => Some(div().text_color(t.ink(t.red)).child(e.clone()).into_any_element()),
            };
            bar = bar.child(
                notice(t.blue, "Saved. Changes apply after the collector restarts.", cx)
                    .children(restart)
                    .child(
                        Button::new("collector-restart")
                            .small()
                            .ghost()
                            .label("Restart collector")
                            .disabled(self.restart == Restart::Running)
                            .on_click(cx.listener(|this, _, _, cx| this.restart_collector(cx))),
                    ),
            );
        }
        bar.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(t.text_tertiary)
                        .child(tilde(self.file.path())),
                )
                .child(
                    Button::new("config-revert")
                        .small()
                        .ghost()
                        .label("Revert")
                        .disabled(!dirty)
                        .on_click(cx.listener(|this, _, _, cx| this.revert(cx))),
                )
                .child(
                    Button::new("config-save")
                        .small()
                        .primary()
                        .label("Save")
                        .disabled(!can_save)
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                ),
        )
        .into_any_element()
    }
}

fn notice(tint: gpui::Hsla, text: &'static str, cx: &App) -> gpui::Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(8.))
        .px(rem_px(10.))
        .py(rem_px(4.))
        .rounded(t.sub_radius)
        .bg(tint.opacity(0.12))
        .child(div().flex_1().min_w_0().text_color(t.text).child(text))
}

/// A text field drawn like the title bar's controls, so it reads as editable on the grouped rows.
fn text_field(state: &Entity<InputState>, width: f32, disabled: bool, name: &'static str, cx: &App) -> gpui::Div {
    let t = theme(cx);
    crate::ui::widgets::hairline(
        div()
            .relative()
            .w(rem_px(width))
            .px(rem_px(4.))
            .rounded(rem_px(6.))
            .bg(t.control)
            .border_color(t.control_border),
        t.hairline_width,
    )
    .child(
        Input::new(state)
            .aria_label(name)
            .small()
            .appearance(false)
            .disabled(disabled),
    )
    .child(crate::ui::widgets::ring::field_ring(state, rem_px(6.)))
}

fn stored_label(stored: Stored, limit_mb: i64) -> String {
    match stored {
        Stored::Reading => "Reading…".into(),
        Stored::Bytes(n) => format!("{} of at most {limit_mb} MB", bytes(n as f64)),
        Stored::Unknown => "Unknown".into(),
    }
}

fn tilde(path: &std::path::Path) -> String {
    match std::env::home_dir().and_then(|home| path.strip_prefix(home).ok().map(|p| p.display().to_string())) {
        Some(rest) => format!("~/{rest}"),
        None => path.display().to_string(),
    }
}

/// A row with its field's error under it.
fn with_error(row: AnyElement, error: Option<SharedString>, cx: &App) -> AnyElement {
    match error {
        None => row,
        Some(e) => div()
            .flex()
            .flex_col()
            .child(row)
            .child(div().mt(rem_px(-6.)).child(error_row(e, cx)))
            .into_any_element(),
    }
}

/// A value as written, without the comment that may follow it on its line.
fn bare(value: &Value) -> String {
    let mut value = value.clone();
    value.decor_mut().clear();
    value.to_string()
}

/// Empty means the default; anything else must be a whole number of at least `min`.
fn parse_number(text: &str, min: i64) -> Result<Option<i64>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<i64>() {
        Ok(n) if n >= min => Ok(Some(n)),
        _ => Err(format!("Enter a whole number of at least {min}.")),
    }
}

fn parse_prefix(text: &str) -> Result<String, String> {
    if text.contains(char::is_whitespace) || text.contains(['=', '"']) {
        return Err("A prefix is one word, such as loop or veth.".into());
    }
    Ok(text.to_owned())
}

/// `nct67=10` or `nct67 = 10`.
fn parse_pair(text: &str) -> Result<(String, i64), String> {
    let error = || "Enter a chip prefix and seconds, such as nct67=10.".to_owned();
    let (prefix, secs) = text.split_once('=').ok_or_else(error)?;
    let prefix = parse_prefix(prefix.trim()).map_err(|_| error())?;
    match secs.trim().parse::<i64>() {
        Ok(s) if s >= 1 && !prefix.is_empty() => Ok((prefix, s)),
        _ => Err(error()),
    }
}

fn module_label(name: &str) -> &'static str {
    match name {
        "cgroups" => "Control groups",
        "cpu" => "CPU",
        "disk" => "Disk I/O",
        "fs" => "File systems",
        "gpu" => "GPU",
        "helper" => "Privileged helper",
        "hwmon" => "Sensors",
        "memory" => "Memory",
        "net" => "Network traffic",
        "netinfo" => "Network interfaces",
        "display" => "Screen",
        "platform" => "Whole computer",
        "power" => "Power",
        "pressure" => "Pressure",
        "processes" => "Processes",
        "storage" => "Drives",
        "system" => "System",
        _ => "Module",
    }
}

fn option_label(key: &str) -> &'static str {
    match key {
        "top_n" => "Top entries kept",
        "per_core" => "Per-core usage",
        "frequency" => "Frequency",
        "partitions" => "Partitions",
        "exclude" => "Skip names starting with",
        "exclude_fstypes" => "Skip file system types",
        "processes" => "Per-process usage",
        "chip_intervals" => "Slower reads by chip",
        "io" => "Per-process I/O",
        "groups" => "App groups",
        "cmdline_max" => "Command line length",
        _ => "Option",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_number_field_means_the_default() {
        assert_eq!(parse_number("", 1), Ok(None));
        assert_eq!(parse_number("  ", 1), Ok(None));
        assert_eq!(parse_number(" 15 ", 1), Ok(Some(15)));
    }

    #[test]
    fn a_comment_beside_a_value_is_not_part_of_it() {
        let draft = Draft::parse("[general]\ninterval = 5 # slow disk\n").unwrap();
        let value = draft.get(&["general", "interval"]).and_then(Item::as_value).unwrap();
        assert_eq!(bare(value), "5");
    }

    #[test]
    fn number_fields_refuse_what_the_daemon_would() {
        // zero intervals and fractional seconds are rejected by the daemon's parser too
        assert!(parse_number("0", 1).is_err());
        assert!(parse_number("1.5", 1).is_err());
        assert!(parse_number("-3", 0).is_err());
        assert_eq!(parse_number("0", 0), Ok(Some(0)), "a count may be zero");
    }

    #[test]
    fn stored_size_is_never_shown_as_zero_when_it_could_not_be_read() {
        assert_eq!(stored_label(Stored::Bytes(3 << 20), 100), "3.0 MB of at most 100 MB");
        assert_eq!(stored_label(Stored::Unknown, 100), "Unknown");
    }

    #[test]
    fn chip_entries_are_single_words() {
        assert_eq!(parse_prefix("zram"), Ok("zram".into()));
        assert!(parse_prefix("two words").is_err());
        assert_eq!(parse_pair("nct67=10"), Ok(("nct67".into(), 10)));
        assert_eq!(parse_pair(" it87 = 5 "), Ok(("it87".into(), 5)));
        assert!(parse_pair("nct67").is_err());
        assert!(parse_pair("nct67=0").is_err());
        assert!(parse_pair("=5").is_err());
    }

    #[test]
    fn every_module_and_option_has_a_label() {
        // a new option or module must not show up as a bare "Option" in the form
        for module in MODULES {
            assert_ne!(module_label(module.name), "Module", "{}", module.name);
            for key in module.defaults().keys() {
                assert_ne!(option_label(key), "Option", "{}.{key}", module.name);
            }
        }
    }
}
