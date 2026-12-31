use gpui::{AnyElement, App, Context, Div, IntoElement, ParentElement, Styled, Window, div};
use gpui_component::{Disableable, Icon};
use gpui_kit_assets::IconName;

use super::super::frame::Framed;
use super::super::inspector::{FACT_LABEL, when};
use super::list::{Row, Show, colour, icon, noun};
use super::{Off, Startup};
use crate::data::diskmap::show_in_file_manager;
use crate::data::startup::{Item, Kind, Owner};
use crate::data::units::about::{self, CutsOff};
use crate::data::units::{ActError, Verb, offered};
use crate::ui::context::Subject;
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::app_icon::title_icon;
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::inspector::{
    Outcome, action, actions, copyable, fact, facts_card, outcome, section, sections, state_line, title,
};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::state::command;
use crate::ui::widgets::text::{caption_said, footnote_said, mono};

pub fn cause(item: &Item) -> String {
    let user = &item.user;
    match item.kind {
        Kind::Unit | Kind::Timer if !item.enabled => "It is turned off, so nothing starts it by itself.".into(),
        Kind::Unit if item.of_others() => format!("systemd starts it when {user} signs in."),
        Kind::Unit if item.user_manager => "systemd starts it when you sign in, or when something asks for it.".into(),
        Kind::Unit => "systemd starts it with the computer, or when something asks for it.".into(),
        Kind::Timer => "systemd starts it at set times.".into(),
        Kind::DropIn => {
            let unit = item.name.split_once(": ").map_or("a service", |(unit, _)| unit);
            format!("This file changes how {unit} is set up. It starts nothing of its own.")
        }
        Kind::Cron => "Cron runs it at set times.".into(),
        Kind::Autostart if !item.enabled => {
            "Your desktop does not start it: it is turned off, meant for another desktop, or its program is missing."
                .into()
        }
        Kind::Autostart if item.of_others() => format!("The desktop starts it when {user} signs in."),
        Kind::Autostart => "Your desktop starts it when you sign in.".into(),
        Kind::Shell if !item.enabled => "Only another kind of shell reads this file.".into(),
        Kind::Shell if user == "every user" => "The shell of every user reads this file at sign-in.".into(),
        Kind::Shell => "Your shell reads this file when it starts or ends.".into(),
        Kind::Preload => "Every program on this computer loads this library when it starts.".into(),
        Kind::Udev => "It runs when a device appears, changes or goes away.".into(),
        Kind::Modules => "The kernel loads this with the computer, usually to drive a device.".into(),
        Kind::SshKey => format!("Whoever holds this key can sign in as {user} over SSH. It starts nothing by itself."),
    }
}

pub fn origin(item: &Item) -> String {
    match &item.owner {
        _ if item.kind == Kind::SshKey => "Someone added it to the file below; keys do not come with packages.".into(),
        Owner::Package(name) if item.modified_since_install == Some(true) => {
            format!("It came with the package {name}, and its file was changed since it was installed.")
        }
        Owner::Package(name) => format!("It came with the package {name}."),
        Owner::Generator(Some(name)) => format!("systemd wrote it at start-up from other settings ({name})."),
        Owner::Generator(None) => "systemd wrote it at start-up from other settings.".into(),
        Owner::None => {
            "It is not from a package: you, an installer or someone else who uses this computer put it here. \
                        Your own scripts are listed like this too."
                .into()
        }
        Owner::Unknown(why) => format!("Which package it came from is not known: {why}."),
    }
}

pub fn can_turn_off(item: &Item) -> bool {
    item.enabled && !item.of_others() && matches!(item.kind, Kind::Unit | Kind::Timer | Kind::Autostart)
}

/// By name alone; whether it holds the session is asked when it is turned off.
fn holds_system(item: &Item) -> bool {
    item.unit().is_some_and(|id| !offered(Verb::Disable, &id.name))
}

pub fn explain(item: &Item, cuts_off: Option<CutsOff>) -> String {
    let mut out = vec![match item.kind {
        Kind::Autostart => {
            "Your desktop no longer starts it when you sign in. If it runs now, it keeps running. Only your own autostart \
             folder is changed, and nothing is deleted."
        }
        Kind::Timer => "It no longer starts at its times. Nothing is deleted.",
        _ if item.user_manager => "It keeps running for now but no longer starts when you sign in. Nothing is deleted.",
        _ => "It keeps running for now but no longer starts with the computer. Nothing is deleted.",
    }];
    out.extend(cuts_off.map(CutsOff::warning));
    if item.kind != Kind::Autostart && !item.user_manager {
        out.push("The system asks for your password first.");
    }
    out.join(" ")
}

fn instead(item: &Item) -> Option<&'static str> {
    Some(match item.kind {
        _ if item.of_others() => "sysman does not change what other users start.",
        _ if can_turn_off(item) && holds_system(item) => {
            "sysman does not offer to turn it off, because your session or the whole system rests on it."
        }
        Kind::Autostart if !item.enabled => {
            "If it was turned off, the file below has the line Hidden=true; without that line it starts again."
        }
        Kind::Unit | Kind::Timer | Kind::Autostart => return None,
        Kind::SshKey => "To stop it from signing in, remove its line from the file below.",
        Kind::Cron => "sysman can't turn it off. To stop it, remove its line or its file.",
        _ => "sysman can't turn it off. It ends when the file below is changed or removed.",
    })
}

pub(super) fn came_of(off: &Off, item: Option<&Item>) -> Option<Outcome> {
    let name = &off.name;
    let not = format!("{name} was not turned off");
    Some(match (&off.result, off.still_on) {
        (None, _) => Outcome::Running(format!("Turning off {name}…")),
        (Some(Ok(_)), None) => Outcome::Running(format!("Looking whether {name} is off…")),
        (Some(Ok(_)), Some(false)) => Outcome::Done(format!("{name} no longer starts by itself")),
        (Some(Ok(_)), Some(true)) => Outcome::Failed {
            title: format!("{name} is still on"),
            error: still_on(item?),
        },
        (Some(Err(ActError::NoAgent { command })), _) => Outcome::NoAgent {
            title: not,
            command: command.clone(),
        },
        (Some(Err(ActError::Protected)), _) => Outcome::Failed {
            title: not,
            error: "Your session or the whole system rests on it.".into(),
        },
        (Some(Err(ActError::Failed(error))), _) => Outcome::Failed {
            title: not,
            error: error.clone(),
        },
    })
}

fn still_on(item: &Item) -> String {
    match item.unit() {
        Some(id) if id.user => format!(
            "Your own setting was removed, but systemd still lists it as enabled. If it is turned on for every user of \
             this computer, an administrator can turn that off with: sudo systemctl --global disable {}",
            id.name
        ),
        Some(_) => "systemd accepted the change and still lists it as enabled. Something else turns it on.".into(),
        None => "The change was written, but the desktop's folders still say it starts.".into(),
    }
}

impl Startup {
    /// What the selected row's buttons would do now: the item, its name, whether it can be turned off and is expected.
    pub(super) fn selected_item(&self, cx: &App) -> Option<(Item, String, bool, bool)> {
        let rows = self.rows(cx);
        let row = rows.get(rows.selected.as_ref()?)?;
        let item = row.item()?;
        let busy = self.off.as_ref().is_some_and(|o| o.result.is_none());
        let off = can_turn_off(item) && !holds_system(item) && !busy;
        Some((item.clone(), row.name(), off, row.expected))
    }

    pub(super) fn ask_to_turn_off(&self, item: &Item, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let item = item.clone();
        let id = item.unit();
        let cuts_off = cx.background_executor().spawn(async move {
            let about = about::about(&id?).ok()?;
            about.cuts_off
        });
        cx.spawn_in(window, async move |this, cx| {
            let cuts_off = cuts_off.await;
            cx.update(|window, cx| {
                Confirm {
                    title: format!("Turn off {name}?").into(),
                    explain: explain(&item, cuts_off).into(),
                    action: "Turn off",
                    danger: cuts_off.is_some(),
                }
                .ask(
                    move |_, cx| {
                        this.update(cx, |this, cx| this.turn_off(item.clone(), name.clone(), cx))
                            .ok();
                    },
                    window,
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let body = sections();
        let Some(key) = &self.inspected else {
            return body.into_any_element();
        };
        let t = theme(cx);
        let close = move |_: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| this.select(None, cx)).ok();
        };
        let large = |icon| Icon::new(icon).size_6().text_color(t.text_secondary);
        let Some(row) = self.rows(cx).get(key).cloned() else {
            let off = self.off.as_ref().filter(|o| o.id == *key);
            let (name, said) = match (&self.found, off) {
                (None, _) => (String::new(), "Reading…"),
                (_, Some(off)) => (off.name.clone(), ""),
                _ => (String::new(), "It is no longer there."),
            };
            return body
                .child(title(large(IconName::CircleSlash), name, said, close, cx))
                .children(self.outcome(key, None, cx))
                .children(off.map(|_| footnote_said("To have it back, enable it under Services.", cx)))
                .into_any_element();
        };
        let Some(item) = row.item() else {
            return body
                .child(title(large(IconName::Lock), row.name(), "", close, cx))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(rem_px(8.))
                        .child(state_line(
                            Tone::Warning.colour(t),
                            "Not read",
                            "so what it starts is not known",
                            "",
                            cx,
                        ))
                        .child(footnote_said(format!("Why: {}", row.runs()), cx)),
                )
                .into_any_element();
        };
        let (tone, word) = row.word();
        let detail = match () {
            _ if !item.description.is_empty() => item.description.clone(),
            _ if item.name != row.name() => item.name.clone(),
            _ => row.path(),
        };
        let said = [cause(item), origin(item)].join(" ");
        body.child(title(
            title_icon(row.who(), icon(Some(item.kind)), cx),
            row.name(),
            detail,
            close,
            cx,
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(rem_px(8.))
                .child(state_line(colour(tone, t), word, noun(item.kind), String::new(), cx))
                .child(div().text_size(t.caption).child(said))
                .child(self.buttons(&row, item, cx))
                .children(instead(item).map(|text| caption_said(text, cx)))
                .children(self.outcome(key, Some(item), cx)),
        )
        .child(facts(&row, item, cx))
        .child(place(&row, item, cx))
        .into_any_element()
    }

    fn outcome(&self, key: &str, item: Option<&Item>, cx: &App) -> Option<Div> {
        let off = self.off.as_ref().filter(|o| o.id == key)?;
        Some(outcome(came_of(off, item)?, cx))
    }

    fn buttons(&self, row: &Row, item: &Item, cx: &mut Context<Self>) -> Div {
        let busy = self.off.as_ref().is_some_and(|o| o.result.is_none());
        let off = (can_turn_off(item) && !holds_system(item)).then(|| {
            let (item, name) = (item.clone(), row.name());
            action("startup-off", IconName::CircleSlash, "Turn off")
                .disabled(busy)
                .on_click(cx.listener(move |this, _, window, cx| this.ask_to_turn_off(&item, name.clone(), window, cx)))
        });
        let expect = item.enabled.then(|| {
            let (item, expected) = (item.clone(), row.expected);
            let (icon, label) = match expected {
                true => (IconName::X, "No longer expected"),
                false => (IconName::CircleCheck, "Mark as expected"),
            };
            action("startup-expect", icon, label)
                .on_click(cx.listener(move |this, _, _, cx| this.expect(&item, !expected, cx)))
        });
        let unit = item.unit().filter(|_| !item.of_others()).map(|id| {
            let (view, label) = match item.kind {
                Kind::Timer => (View::Scheduled, "Its times"),
                _ => (View::Main, "The service"),
            };
            action("startup-unit", icon(Some(item.kind)), label).on_click(move |_, _, cx| {
                let subject = Subject::Unit {
                    name: id.name.clone(),
                    user: id.user,
                };
                navigate(Tab::Services, view, subject.into(), cx)
            })
        });
        actions().children(off).children(expect).children(unit)
    }
}

fn facts(row: &Row, item: &Item, cx: &App) -> Div {
    let kv = |label: &'static str, value: String| fact(label, value, FACT_LABEL, cx);
    let label = match item.kind {
        Kind::Preload | Kind::Modules => "What it loads",
        Kind::SshKey => "The key",
        _ => "What it runs",
    };
    let from = match row.is(Show::Changed) {
        true => format!("{}, changed since", row.from()),
        false => row.from(),
    };
    let key = item.kind == Kind::SshKey;
    let told = item.kind != Kind::Shell && !item.runs.is_empty();
    facts_card(cx)
        .child(kv(if key { "Signs in as" } else { "Run by" }, item.user.clone()))
        .children((!key).then(|| kv("Package", from)))
        .children(item.changed.map(|s| kv("Changed", when(s * 1_000_000))))
        .children(told.then(|| copyable("startup-runs", label, Some(item.runs.clone()), "", cx)))
}

fn place(row: &Row, item: &Item, cx: &App) -> Div {
    let t = theme(cx);
    let place = section(IconName::FileText, "Where it is set", cx);
    if !item.path.is_absolute() {
        return place.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(6.))
                .child(footnote_said("In your own crontab. To change it:", cx))
                .children(command("crontab -e", cx)),
        );
    }
    let path = item.path.clone();
    let show = (!item.of_others()).then(|| {
        actions().child(
            action("startup-file", IconName::FolderOpen, "Show in file manager")
                .on_click(move |_, _, _| show_in_file_manager(&path)),
        )
    });
    place.child(
        div()
            .flex()
            .flex_col()
            .gap(rem_px(4.))
            .child(mono(row.path(), cx).text_size(t.small_caption))
            .children(show),
    )
}
