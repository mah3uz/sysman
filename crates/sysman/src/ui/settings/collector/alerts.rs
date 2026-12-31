use std::collections::HashMap;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::spinner::Spinner;
use gpui_component::switch::Switch;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;
use schema::storage::StorageMeta;
use sysman_config::Rule;
use sysman_config::edit::Draft;
use toml_edit::{Item, TableLike, Value};

use super::super::{footnote, group, group_title, note_row, revealed};
use super::quiet::QuietList;
use super::{Chips, CollectorForm, text_field, with_error};
use crate::charts::format::bytes;
use crate::data::hardware::module;
use crate::data::helper;
use crate::data::live::{self, Conn, Live};
use crate::data::test_alert::{TIMEOUT, test_alert};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::named;
use crate::ui::widgets::hint::helper_hint;
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::text::said;

const CUSTOM: [&str; 2] = ["alerts", "custom"];

const DRIVE_HEALTH: &str = "drive_health";
/// Each built-in rule's key, what it says, and when.
const NEW_PORT: &str = "new_port";
const APP_CRASH: &str = "app_crash";
const BUILT_IN: [(&str, &str, &str); 8] = [
    (
        "disk_space",
        "A disk is almost full",
        "90% used and under 20 GiB left. Removable drives are left out.",
    ),
    (
        "memory",
        "Memory is running out",
        "20% of the time lost waiting, or under 5% left with swap used up, for 30 s.",
    ),
    (
        "oom",
        "An app was ended to free memory",
        "The kernel ran out of memory and killed a process.",
    ),
    (
        DRIVE_HEALTH,
        "A drive is failing",
        "SMART reports a fault, the error count rises, or a btrfs device is missing.",
    ),
    (
        "drive_temp",
        "A drive is too hot",
        "At or above the drive's own temperature limit for 60 s.",
    ),
    (
        NEW_PORT,
        "A program opens a port to the network",
        "Once for each program and port: others can then reach that program, unless a firewall stops them.",
    ),
    (
        APP_CRASH,
        "An app crashed",
        "A program of yours stopped working and the system recorded it.",
    ),
    (
        "power_loss",
        "The computer went off without shutting down",
        "Told after the next start, whether it was a power cut, a freeze or a held power button.",
    ),
];

#[derive(Debug, Clone, PartialEq)]
pub enum Test {
    Idle,
    Asking,
    Sent,
    Failed(SharedString),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Field {
    Name,
    Series,
    Limit,
    Hold,
}

/// A custom rule as typed.
#[derive(Debug, Clone, Default, PartialEq)]
struct RuleText {
    name: String,
    series: String,
    below: bool,
    limit: String,
    hold: String,
}

impl RuleText {
    /// Reads a rule leniently: one the daemon would refuse is still listed, to be fixed or removed.
    fn read(name: &str, rule: &dyn TableLike) -> Self {
        let text = |key| {
            rule.get(key)
                .and_then(Item::as_value)
                .map(super::bare)
                .unwrap_or_default()
        };
        let below = rule.get("below").is_some() && rule.get("above").is_none();
        Self {
            name: name.to_owned(),
            series: rule.get("series").and_then(Item::as_str).unwrap_or_default().to_owned(),
            below,
            limit: text(if below { "below" } else { "above" }),
            hold: text("for"),
        }
    }

    fn limit(&self) -> Option<f64> {
        self.limit.trim().parse().ok()
    }

    /// `Above 92 °C for 60 s`.
    fn condition(&self) -> String {
        let side = if self.below { "Below" } else { "Above" };
        let limit = self
            .limit()
            .map_or_else(|| self.limit.clone(), |v| reading(&self.series, v));
        format!("{side} {limit} for {} s", self.hold)
    }

    /// Writes the rule into the draft in place of `old`, or changes nothing and says what is wrong with each field.
    fn store(&self, draft: &mut Draft, old: Option<&str>) -> Result<(), HashMap<Field, SharedString>> {
        let mut errors: HashMap<Field, SharedString> = HashMap::new();
        let (name, series) = (self.name.trim(), self.series.trim());
        if name.is_empty() {
            errors.insert(Field::Name, "Give the rule a name; the notification shows it.".into());
        } else if old != Some(name) && draft.get(&[CUSTOM[0], CUSTOM[1], name]).is_some() {
            errors.insert(Field::Name, "Another rule has this name.".into());
        }
        let limit = self.limit().unwrap_or_else(|| {
            errors.insert(Field::Limit, "The value must be a number, such as 90 or 0.5.".into());
            0.
        });
        let hold = self.hold.trim().parse().unwrap_or_else(|_| {
            errors.insert(Field::Hold, "The time must be a whole number of seconds.".into());
            1
        });
        let rule = Rule {
            series: series.to_owned(),
            above: (!self.below).then_some(limit),
            below: self.below.then_some(limit),
            hold,
        };
        if let Err((key, problem)) = rule.check() {
            let (field, label) = match key {
                "series" => (Field::Series, "The series"),
                "for" => (Field::Hold, "The time"),
                _ => (Field::Limit, "The value"),
            };
            errors.insert(field, format!("{label} {problem}.").into());
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        if let Some(old) = old.filter(|old| *old != name) {
            draft.rename(&[CUSTOM[0], CUSTOM[1], old], name);
        }
        let at = |key| [CUSTOM[0], CUSTOM[1], name, key];
        let (side, other) = if self.below {
            ("below", "above")
        } else {
            ("above", "below")
        };
        // a whole limit stays whole in the file
        let limit = self
            .limit
            .trim()
            .parse::<i64>()
            .map_or_else(|_| Value::from(limit), Value::from);
        draft.set(&at("series"), series);
        draft.remove(&at(other));
        draft.set(&at(side), limit);
        draft.set(&at("for"), hold as i64);
        Ok(())
    }
}

pub(super) fn switched_on(draft: Option<&Draft>, key: &str) -> bool {
    let item = draft.and_then(|d| d.get(&["alerts", key]));
    // the one rule that is off until asked for
    item.and_then(Item::as_bool).unwrap_or(key != NEW_PORT)
}

fn rules(draft: &Draft) -> Vec<RuleText> {
    let table = draft.get(&CUSTOM).and_then(Item::as_table_like);
    table
        .into_iter()
        .flat_map(|t| t.iter())
        .filter_map(|(name, rule)| Some(RuleText::read(name, rule.as_table_like()?)))
        .collect()
}

/// The rule being added or changed, kept out of the draft until all of it is valid.
pub struct RuleEditor {
    /// Its name in the draft; `None` for a new rule.
    old: Option<String>,
    name: Entity<InputState>,
    series: Entity<InputState>,
    below: bool,
    limit: Entity<InputState>,
    hold: Entity<InputState>,
    errors: HashMap<Field, SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl RuleEditor {
    fn text(&self, cx: &App) -> RuleText {
        let read = |state: &Entity<InputState>| state.read(cx).value().to_string();
        RuleText {
            name: read(&self.name),
            series: read(&self.series),
            below: self.below,
            limit: read(&self.limit),
            hold: read(&self.hold),
        }
    }
}

impl CollectorForm {
    /// Whether the draft has alerts on at all; the rest of the tab is inactive without it.
    pub fn alerts_on(&self) -> bool {
        self.alert_switch("enabled")
    }

    fn alert_switch(&self, key: &str) -> bool {
        switched_on(self.draft(), key)
    }

    pub fn alerts_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if let Some(broken) = self.broken(cx) {
            return broken;
        }
        let off = !self.alerts_on();
        let main = vec![
            self.alert_row(
                "enabled",
                "Send alerts",
                "Desktop notifications from the collector, with this window open or closed.",
                false,
                None,
                cx,
            ),
            div()
                .when(off, |d| d.opacity(0.5))
                .child(self.test_row(off, cx))
                .into_any_element(),
        ];
        let sample = self.live.read(cx).latest.clone();
        let no_helper = sample.is_some() && !helper::running(sample.as_deref());
        let live = self.live.clone();
        let quiet = window.use_keyed_state("alerts-quiet", cx, |_, cx| QuietList::new(&live, cx));
        let built_in = BUILT_IN
            .map(|(key, title, when)| {
                let state = (key == APP_CRASH).then(|| self.crash_state(&quiet, off, cx)).flatten();
                let hint = (key == DRIVE_HEALTH && no_helper && !off).then(|| {
                    helper_hint(
                        "alerts-helper",
                        "SMART checks need the privileged helper, which is not running.",
                        cx,
                    )
                    .into_any_element()
                });
                self.alert_row(key, title, when, off, hint.or(state), cx)
            })
            .into();
        let mute = self.chips(
            "Never alert about",
            vec!["alerts".into(), "mute".into()],
            Chips::Muted,
            toml::Value::Array(Vec::new()),
            window,
            cx,
        );
        let silenced = self.quiet_rows(&quiet, cx);
        let custom = self.rule_rows(off, cx);
        let dim = |d: gpui::Div| d.when(off, |d| d.opacity(0.5)).into_any_element();
        vec![
            group(main, cx).into_any_element(),
            group_title("Built-in rules", cx).into_any_element(),
            dim(group(built_in, cx)),
            group_title("Muted disks", cx).into_any_element(),
            dim(group(vec![mute], cx)),
            footnote(
                "A muted mount point gets no space alerts; a muted drive gets no health or temperature alerts.",
                cx,
            )
            .into_any_element(),
            group_title("What you don't want to be told of", cx).into_any_element(),
            group(silenced, cx).into_any_element(),
            group_title("Custom rules", cx).into_any_element(),
            dim(group(custom, cx)),
            footnote(
                "A rule alerts once its value has stayed past the limit for the whole time.",
                cx,
            )
            .into_any_element(),
        ]
    }

    /// A switch with its condition in words under its name.
    fn alert_row(
        &self,
        key: &'static str,
        title: &'static str,
        detail: &'static str,
        off: bool,
        extra: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let control = Switch::new(key)
            .accessibility_label(title)
            .color(theme(cx).blue)
            .checked(self.alert_switch(key))
            .disabled(off)
            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                this.edit(&["alerts".into(), key.into()], Some((*on).into()), cx);
            }));
        detail_row(title, detail, extra, control, cx)
    }

    fn test_row(&self, off: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let status = match &self.test {
            Test::Asking => Some(
                div()
                    .id("alerts-sending")
                    .role(Role::Status)
                    .aria_label("Sending…")
                    .child(Spinner::new().small())
                    .into_any_element(),
            ),
            Test::Sent => Some(
                div()
                    .text_size(t.caption)
                    .text_color(t.ink(t.green))
                    .child(said("Sent"))
                    .into_any_element(),
            ),
            Test::Idle | Test::Failed(_) => None,
        };
        let control = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(8.))
            .children(status)
            .child(
                Button::new("alerts-test")
                    .ghost()
                    .small()
                    .label("Send a test")
                    .disabled(off || self.test == Test::Asking)
                    .on_click(cx.listener(|this, _, _, cx| this.send_test(cx))),
            );
        let row = super::row("Check that notifications arrive", control, cx);
        let error = match &self.test {
            Test::Failed(e) => Some(e.clone()),
            _ => None,
        };
        with_error(row, error, cx)
    }

    fn send_test(&mut self, cx: &mut Context<Self>) {
        self.test = Test::Asking;
        cx.notify();
        let task = cx.background_executor().spawn(async {
            let path = live::socket_path().ok_or("XDG_RUNTIME_DIR is not set, so the collector cannot be reached.")?;
            test_alert(&path, TIMEOUT)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.test = match result {
                    Ok(()) => Test::Sent,
                    Err(e) => Test::Failed(e.into()),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A menu of the mount points and drives there are now, beside the field for any other.
    pub fn known_mutes(&self, off: bool, cx: &mut Context<Self>) -> AnyElement {
        let form = cx.entity().downgrade();
        let live = self.live.clone();
        Button::new("mute-known")
            .ghost()
            .small()
            .label("Choose")
            .child(Icon::new(IconName::ChevronDown).xsmall())
            .disabled(off)
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, cx| {
                let mut menu = menu.scrollable(true).max_h(px(260.));
                let muted = form.upgrade().map_or_else(Vec::new, |f| f.read(cx).muted());
                let known = known(live.read(cx));
                for (path, label) in known.into_iter().filter(|(path, _)| !muted.contains(path)) {
                    let form = form.clone();
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        form.update(cx, |form, cx| {
                            let mut entries: Vec<_> = form.muted().into_iter().map(|m| (m, None)).collect();
                            entries.push((path.clone(), None));
                            form.store(&["alerts".into(), "mute".into()], Chips::Muted, &entries, cx);
                        })
                        .ok();
                    }));
                }
                if menu.is_empty() {
                    menu = menu.label("No other disks found");
                }
                menu
            })
            .into_any_element()
    }

    fn muted(&self) -> Vec<String> {
        let list = self
            .draft()
            .and_then(|d| d.get(&["alerts", "mute"]))
            .and_then(Item::as_array);
        list.into_iter()
            .flatten()
            .filter_map(|v| Some(v.as_str()?.to_owned()))
            .collect()
    }

    /// Opens the editor on the rule called `name`, or on a new one for `series`.
    pub fn edit_rule(&mut self, name: Option<&str>, series: &str, window: &mut Window, cx: &mut Context<Self>) {
        let rule = name.and_then(|n| rules(self.draft()?).into_iter().find(|r| r.name == n));
        let rule = rule.unwrap_or_else(|| RuleText {
            series: series.to_owned(),
            hold: "60".to_owned(),
            ..RuleText::default()
        });
        let mut subscriptions = Vec::new();
        let mut input = |field, placeholder: &'static str, value: String| {
            let state = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            });
            subscriptions.push(
                cx.subscribe_in(&state, window, move |this, _, event, _, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        this.apply_rule(cx);
                    }
                    InputEvent::Change => {
                        this.save_error = None;
                        if let Some(editor) = &mut this.rule {
                            editor.errors.remove(&field);
                        }
                        cx.notify();
                    }
                    _ => {}
                }),
            );
            state
        };
        let editor = RuleEditor {
            old: name.map(str::to_owned),
            name: input(Field::Name, "Shown in the notification", rule.name),
            series: input(Field::Series, "A path from Explorer, such as /cpu/temp_c", rule.series),
            below: rule.below,
            limit: input(Field::Limit, "", rule.limit),
            hold: input(Field::Hold, "", rule.hold),
            errors: HashMap::new(),
            _subscriptions: subscriptions,
        };
        editor.name.update(cx, |state, cx| state.focus(window, cx));
        if name.is_none() && self.alerts_on() {
            self.scroll.scroll_to_bottom();
        }
        self.rule = Some(editor);
        cx.notify();
    }

    /// Moves the edited rule into the draft and closes the editor; false when it is not valid yet.
    pub fn apply_rule(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(editor), Ok(draft)) = (&mut self.rule, &mut self.file.draft) else {
            return true;
        };
        cx.notify();
        match editor.text(cx).store(draft, editor.old.as_deref()) {
            Ok(()) => {
                self.rule = None;
                self.save_error = None;
                true
            }
            Err(errors) => {
                editor.errors = errors;
                false
            }
        }
    }

    fn rule_rows(&self, off: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let rules = self.draft().map(rules).unwrap_or_default();
        let edited = self.rule.as_ref().map(|e| e.old.as_deref());
        let listed = rules.iter().any(|r| edited == Some(Some(r.name.as_str())));
        let mut rows = Vec::new();
        for (i, rule) in rules.iter().enumerate() {
            rows.push(if edited == Some(Some(rule.name.as_str())) {
                self.rule_editor(off, cx)
            } else {
                revealed(format!("rule-{i}"), self.rule_row(i, rule, off || edited.is_some(), cx))
            });
        }
        if edited.is_some() && !listed {
            rows.push(self.rule_editor(off, cx));
        } else if edited.is_none() {
            if rules.is_empty() {
                rows.push(note_row(
                    "None yet. A rule watches any value Explorer shows, such as a CPU temperature.",
                    cx,
                ));
            }
            rows.push(revealed(
                "rule-add",
                div().px(rem_px(6.)).py(rem_px(5.)).flex().child(
                    Button::new("rule-add")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::Plus))
                        .label("Add a rule")
                        .disabled(off)
                        .on_click(cx.listener(|this, _, window, cx| this.edit_rule(None, "", window, cx))),
                ),
            ));
        }
        rows
    }

    fn rule_row(&self, i: usize, rule: &RuleText, busy: bool, cx: &mut Context<Self>) -> AnyElement {
        let (now, present) = now_text(self.live.read(cx), &rule.series);
        let (edit, remove, path) = (rule.name.clone(), rule.name.clone(), SharedString::from(&rule.series));
        let t = theme(cx);
        div()
            .id(("rule", i))
            .role(Role::Group)
            .aria_label(SharedString::from(&rule.name))
            .pl(rem_px(12.))
            .pr(rem_px(6.))
            .py(rem_px(7.))
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(t.panel_title)
                            .child(said(SharedString::from(&rule.name))),
                    )
                    .child(
                        div()
                            .id(("rule-series", i))
                            .truncate()
                            .text_ellipsis_middle()
                            .text_size(t.caption)
                            .text_color(t.text_secondary)
                            .child(said(path.clone()))
                            .tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx)),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(2.))
                    .font_features(t.numbers.clone())
                    .child(div().text_size(t.panel_title).child(said(rule.condition())))
                    .child(
                        div()
                            .text_size(t.caption)
                            .text_color(if present { t.text_secondary } else { t.text_tertiary })
                            .child(said(now)),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .child(
                        named(Button::new(("rule-edit", i)), "Edit")
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::Pencil))
                            .disabled(busy)
                            .on_click(
                                cx.listener(move |this, _, window, cx| this.edit_rule(Some(&edit), "", window, cx)),
                            ),
                    )
                    .child(
                        named(Button::new(("rule-remove", i)), "Remove")
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::Trash))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.edit(&[CUSTOM[0].into(), CUSTOM[1].into(), remove.clone()], None, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn rule_editor(&self, off: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(editor) = &self.rule else {
            return div().into_any_element();
        };
        let error = |fields: &[Field]| fields.iter().find_map(|f| editor.errors.get(f).cloned());
        let text = editor.text(cx);
        let series = text.series.trim();
        let live = self.live.read(cx);
        let now = match live.current(series) {
            _ if series.is_empty() => None,
            // typed as the raw number, so that is what it is compared with
            Some(v) if is_bytes(series) => Some(format!("Now {} ({})", number(v), reading(series, v))),
            _ => Some(now_text(live, series).0.into()),
        };
        let form = cx.entity().downgrade();
        let t = theme(cx);
        let label = |text: &'static str| {
            div()
                .w(rem_px(70.))
                .flex_shrink_0()
                .text_size(t.panel_title)
                .child(text)
        };
        let line = || {
            div()
                .px(rem_px(12.))
                .py(rem_px(4.))
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(8.))
        };
        let field = |state, width, name| text_field(state, width, off, name, cx);
        let side = segmented(
            "rule-side",
            [(false, "Above"), (true, "Below")],
            &editor.below,
            move |below, _, cx| {
                form.update(cx, |form, cx| {
                    if let Some(editor) = form.rule.as_mut().filter(|_| !off) {
                        editor.below = below;
                        cx.notify();
                    }
                })
                .ok();
            },
            cx,
        );
        let condition = line()
            .child(label("Alert when"))
            .child(side)
            .child(field(&editor.limit, 110., "Limit"))
            .child(div().text_size(t.panel_title).child("for"))
            .child(field(&editor.hold, 64., "Seconds"))
            .child(div().text_size(t.panel_title).child("seconds"))
            .into_any_element();
        let name = line().child(label("Name")).child(field(&editor.name, 404., "Name"));
        let path = line()
            .child(label("Series"))
            .child(field(&editor.series, 404., "Series"));
        let buttons = line()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(t.caption)
                    .text_color(t.text_secondary)
                    .font_features(t.numbers.clone())
                    .children(now),
            )
            .child(
                Button::new("rule-cancel")
                    .small()
                    .ghost()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.rule = None;
                        this.save_error = None;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("rule-apply")
                    .ghost()
                    .small()
                    .label(if editor.old.is_some() { "Done" } else { "Add rule" })
                    .disabled(off)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.apply_rule(cx);
                    })),
            );
        div()
            .py(rem_px(4.))
            .flex()
            .flex_col()
            .child(revealed(
                "rule-name",
                with_error(name.into_any_element(), error(&[Field::Name]), cx),
            ))
            .child(revealed(
                "rule-path",
                with_error(path.into_any_element(), error(&[Field::Series]), cx),
            ))
            .child(revealed(
                "rule-when",
                with_error(condition, error(&[Field::Limit, Field::Hold]), cx),
            ))
            .child(revealed("rule-done", buttons))
            .into_any_element()
    }
}

fn detail_row(
    title: &'static str,
    detail: &'static str,
    extra: Option<AnyElement>,
    control: impl IntoElement,
    cx: &App,
) -> AnyElement {
    let t = theme(cx);
    let block = div()
        .px(rem_px(12.))
        .py(rem_px(7.))
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(12.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(div().text_size(t.panel_title).child(said(title)))
                .child(
                    div()
                        .text_size(t.caption)
                        .text_color(t.text_secondary)
                        .child(said(detail)),
                )
                .children(extra),
        )
        .child(control);
    revealed(title, block)
}

/// The path to mute and its label: every mount point, then every drive.
fn known(live: &Live) -> Vec<(String, String)> {
    let Some(sample) = &live.latest else {
        return Vec::new();
    };
    let mounts = sample
        .fs
        .iter()
        .flatten()
        .map(|(mount, _)| (mount.clone(), mount.clone()));
    let models: Option<StorageMeta> = module(live.meta.as_ref(), "storage");
    let drives = sample.storage.iter().flat_map(|s| s.devices.keys()).map(|dev| {
        let path = format!("/dev/{dev}");
        let model = models.as_ref().and_then(|m| m.devices.get(dev)?.model.clone());
        let label = model.map_or_else(|| path.clone(), |m| format!("{path} · {m}"));
        (path, label)
    });
    mounts.chain(drives).collect()
}

/// A mount point or block device as the daemon compares them: absolute, with no slash at the end.
pub fn parse_mute(text: &str) -> Result<String, String> {
    if !text.starts_with('/') {
        return Err("Enter a mount point or a device, such as /mnt/archive or /dev/sda.".into());
    }
    match text.trim_end_matches('/') {
        "" => Ok("/".into()),
        path => Ok(path.to_owned()),
    }
}

/// What the series reads now, and whether it is being read at all.
fn now_text(live: &Live, series: &str) -> (SharedString, bool) {
    if live.conn != Conn::Connected {
        return ("The collector is not running".into(), false);
    }
    match live.current(series) {
        Some(v) => (format!("Now {}", reading(series, v)).into(), true),
        None if live.latest.is_none() => ("Waiting for a sample".into(), false),
        None => ("Not in the latest sample".into(), false),
    }
}

fn is_bytes(series: &str) -> bool {
    series.ends_with("_bytes") || series.ends_with("_bps")
}

/// A value with its unit where the path tells it. Always °C, since that is what a rule's limit is compared in.
fn reading(series: &str, v: f64) -> String {
    let leaf = series.rsplit('/').next().unwrap_or_default();
    if series.ends_with("_bps") {
        format!("{}/s", bytes(v))
    } else if is_bytes(series) {
        bytes(v)
    } else if leaf.ends_with("_pct") {
        format!("{}%", number(v))
    } else if leaf.ends_with("temp_c") || series.starts_with("/hwmon/") && series.contains("/temp/") {
        format!("{} °C", number(v))
    } else {
        number(v)
    }
}

fn number(v: f64) -> String {
    ((v * 1000.).round() / 1000.).to_string()
}

#[cfg(test)]
mod tests {
    use sysman_config::Config;

    use super::*;

    const FILE: &str = "# mine\n[alerts]\n# builds swap a lot\nmemory = false\n\n[alerts.custom.cpu-hot]\n\
                        # Tctl\nseries = \"/cpu/temp_c\"\nabove = 92 # throttles at 95\nfor = 60\n\n\
                        [general]\ninterval = 2\n";

    fn rule(name: &str) -> RuleText {
        RuleText {
            name: name.into(),
            series: "/memory/available_bytes".into(),
            below: true,
            limit: "1.5".into(),
            hold: "30".into(),
        }
    }

    fn custom(draft: &Draft) -> std::collections::BTreeMap<String, Rule> {
        Config::validate(&draft.text()).unwrap().alerts.custom
    }

    #[test]
    fn every_switch_shown_is_a_rule_the_daemon_knows() {
        // a misspelt key would write a file that stops the daemon at start
        for (key, ..) in BUILT_IN {
            let mut draft = Draft::parse("").unwrap();
            draft.set(&["alerts", key], false);
            draft.check().unwrap_or_else(|e| panic!("{key}: {e:#}"));
        }
    }

    #[test]
    fn a_file_that_says_nothing_shows_the_port_rule_off_and_the_others_on() {
        // a switch shown on while the daemon has the rule off would promise notifications that never come
        let draft = Draft::parse("[alerts]\n").unwrap();
        let defaults = sysman_config::Config::parse("").unwrap().alerts;
        assert_eq!(switched_on(Some(&draft), NEW_PORT), defaults.new_port);
        assert!(!switched_on(Some(&draft), NEW_PORT));
        assert!(switched_on(Some(&draft), "oom"));
    }

    #[test]
    fn a_rule_opened_and_stored_unchanged_leaves_the_file_as_it_was() {
        let mut draft = Draft::parse(FILE).unwrap();
        let shown = rules(&draft);
        assert_eq!(shown[0].condition(), "Above 92 °C for 60 s");
        shown[0].store(&mut draft, Some("cpu-hot")).unwrap();
        assert_eq!(draft.text(), FILE);
    }

    #[test]
    fn a_changed_and_renamed_rule_keeps_the_users_comments() {
        let mut draft = Draft::parse(FILE).unwrap();
        let mut edited = rules(&draft).remove(0);
        (edited.name, edited.limit) = ("CPU too hot".into(), "88.5".into());
        edited.store(&mut draft, Some("cpu-hot")).unwrap();
        let text = draft.text();
        for kept in [
            "# mine",
            "# builds swap a lot",
            "# Tctl",
            "above = 88.5 # throttles at 95",
        ] {
            assert!(text.contains(kept), "{kept}: {text}");
        }
        assert_eq!(custom(&draft).keys().collect::<Vec<_>>(), ["CPU too hot"]);
    }

    #[test]
    fn turning_a_rule_around_never_leaves_both_limits() {
        // the daemon refuses a rule with above and below, and would not start
        let mut draft = Draft::parse(FILE).unwrap();
        let mut edited = rules(&draft).remove(0);
        edited.below = true;
        edited.store(&mut draft, Some("cpu-hot")).unwrap();
        let rule = &custom(&draft)["cpu-hot"];
        assert_eq!((rule.above, rule.below), (None, Some(92.)));
    }

    #[test]
    fn odd_names_and_the_last_rule_removed_leave_a_valid_file() {
        for name in [
            "GPU v1.5 hot",
            "a.b",
            "say \"hi\"",
            "back\\slash",
            "température",
            "[x]",
            "#",
        ] {
            let mut draft = Draft::parse("").unwrap();
            rule(name).store(&mut draft, None).unwrap();
            let reopened = Draft::parse(&draft.text()).unwrap();
            assert_eq!(rules(&reopened), [rule(name)], "{}", draft.text());
            assert_eq!(custom(&draft)[name].below, Some(1.5));
            draft.remove(&[CUSTOM[0], CUSTOM[1], name]);
            assert!(
                custom(&draft).is_empty() && rules(&draft).is_empty(),
                "{}",
                draft.text()
            );
        }
    }

    #[test]
    fn a_rule_the_daemon_would_refuse_changes_nothing_and_marks_its_field() {
        let wrong = |change: fn(&mut RuleText)| {
            let mut draft = Draft::parse(FILE).unwrap();
            let mut text = rule("low");
            change(&mut text);
            let errors = text.store(&mut draft, None).unwrap_err();
            assert_eq!(draft.text(), FILE);
            errors.into_keys().collect::<Vec<_>>()
        };
        assert_eq!(wrong(|r| r.name = "  ".into()), [Field::Name]);
        assert_eq!(wrong(|r| r.name = "cpu-hot".into()), [Field::Name], "would replace it");
        assert_eq!(wrong(|r| r.series = "cpu/temp_c".into()), [Field::Series]);
        for limit in ["", "9x", "nan", "inf", "92,5"] {
            let mut draft = Draft::parse("").unwrap();
            let text = RuleText {
                limit: limit.into(),
                ..rule("low")
            };
            let errors = text.store(&mut draft, None).unwrap_err();
            assert!(errors.contains_key(&Field::Limit) && !draft.dirty(), "{limit}");
        }
        assert_eq!(wrong(|r| r.hold = "0".into()), [Field::Hold]);
        assert_eq!(wrong(|r| r.hold = "1.5".into()), [Field::Hold]);
        assert_eq!(wrong(|r| r.hold = "99999999999999999999".into()), [Field::Hold]);
        assert_eq!(
            wrong(|r| *r = RuleText::default()).len(),
            4,
            "all at once, not one by one"
        );
    }

    #[test]
    fn a_muted_path_is_stored_as_the_daemon_compares_it() {
        // the daemon matches whole strings, so a trailing slash or a relative path would never mute anything
        assert_eq!(parse_mute("/mnt/my disk/"), Ok("/mnt/my disk".into()));
        assert_eq!(parse_mute("/"), Ok("/".into()));
        assert!(parse_mute("mnt/archive").is_err());
    }

    #[test]
    fn readings_carry_the_unit_their_limit_is_compared_in() {
        assert_eq!(reading("/hwmon/nvme~1nvme0/temp/Composite", 41.85), "41.85 °C");
        assert_eq!(reading("/memory/available_bytes", 4294967296.), "4.0 GB");
        assert_eq!(reading("/cpu/total_pct", 0.1 + 0.2), "0.3%");
        assert_eq!(reading("/cpu/avg_mhz", 4200.), "4200");
    }
}
