use gpui::{App, Context, IntoElement, ParentElement, SharedString, Styled, WeakEntity, Window, div};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::{Logs, chips, line_key, model};
use crate::data::logs::Part;
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};

const NAME_WIDTH: f32 = 6.75 * BODY;
const VALUE_WIDTH: f32 = 300.;
const NO_SESSION: &str = "4294967295";

/// A value of an entry that can be shown alone or hidden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Choice {
    pub name: SharedString,
    pub shown: SharedString,
    pub part: Part,
    pub value: String,
}

impl Choice {
    pub fn new(name: impl Into<SharedString>, part: Part, value: impl Into<String>) -> Choice {
        let value = value.into();
        Choice {
            name: name.into(),
            shown: model::plain(&value).into(),
            part,
            value,
        }
    }

    fn shown_as(self, shown: impl Into<SharedString>) -> Choice {
        Choice {
            shown: shown.into(),
            ..self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verb {
    Only,
    Hide,
    Also,
}

impl Verb {
    const ALL: [Verb; 3] = [Verb::Only, Verb::Hide, Verb::Also];

    fn label(self) -> &'static str {
        match self {
            Verb::Only => "Only this",
            Verb::Hide => "Hide this",
            Verb::Also => "Add to filter",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Verb::Only => IconName::ListFilter,
            Verb::Hide => IconName::CircleSlash,
            Verb::Also => IconName::Plus,
        }
    }
}

impl Logs {
    pub(super) fn choose(&mut self, verb: Verb, choice: &Choice, cx: &mut Context<Self>) {
        let Choice { part, value, .. } = choice;
        let text = match verb {
            Verb::Only => chips::only(&self.text, part, value),
            Verb::Hide => chips::hide(&self.text, part, value),
            Verb::Also => chips::also(&self.text, part, value),
        };
        self.edit(text, cx);
    }

    pub(super) fn only_these(&mut self, choices: &[Choice], cx: &mut Context<Self>) {
        let only = |text: String, c: &Choice| chips::only(&text, &c.part, &c.value);
        self.edit(choices.iter().fold(self.text.clone(), only), cx);
    }

    /// Adding to a filter means something only where another value of the same key is asked for.
    fn offers(&self, verb: Verb, choice: &Choice) -> bool {
        let adds_up = matches!(choice.part, Part::Text | Part::Pattern);
        verb != Verb::Also || (!adds_up && chips::has_other(&self.text, &choice.part, &choice.value))
    }

    pub(super) fn person(&self, uid: u32) -> String {
        self.view.people.get(&uid).cloned().unwrap_or_else(|| uid.to_string())
    }

    pub(super) fn row_choices(&self, row: u32) -> Vec<Choice> {
        let index = self.scan.index();
        let Some(r) = index.row(row) else { return vec![] };
        if r.package {
            return vec![Choice::new("Source", Part::Key("cat"), "packages").shown_as("Packages")];
        }
        let origin = *index.origin(r);
        let mut out = vec![];
        match index.name(origin.comm) {
            "" => out.push(Choice::new("Source", Part::Key("source"), index.identifier(r))),
            app => out.push(Choice::new("App", Part::Key("app"), app)),
        }
        let unit = index.name(origin.unit);
        if !unit.is_empty() {
            out.push(Choice::new("Unit", Part::Key("unit"), unit));
        }
        if let Some(uid) = origin.uid() {
            out.push(Choice::new("User", Part::Key("user"), self.person(uid)));
        }
        if let Some(run) = origin.run() {
            let run = Choice::new("This run", Part::Key("run"), format!("{run:032x}"));
            out.push(run.shown_as(format!("of {unit}")));
        }
        if let Some(session) = origin.session() {
            out.push(Choice::new("Session", Part::Key("session"), session.to_string()));
        }
        let line = self.lines.get(&line_key(r));
        if let Some(pattern) = line.and_then(|text| model::alike(&text.line)) {
            let shown = model::pattern_words(&pattern);
            out.push(Choice::new("Similar text", Part::Pattern, pattern).shown_as(shown));
        }
        out.retain(|c| !c.value.is_empty());
        out
    }

    /// The quickest filter for a field of the entry: one the index answers where there is one, else the field itself.
    pub(super) fn field_choice(&self, row: u32, field: &str, value: &str) -> Choice {
        let index = self.scan.index();
        let origin = index.row(row).map(|r| *index.origin(r));
        let unit = origin.map_or("", |o| index.name(o.unit));
        let run = origin.and_then(|o| o.run()).map(|r| format!("{r:032x}"));
        let part = match field {
            "_COMM" => Part::Key("app"),
            "_EXE" => Part::Key("exe"),
            "_PID" => Part::Key("pid"),
            "_UID" => Part::Key("user"),
            "SYSLOG_IDENTIFIER" => Part::Key("source"),
            "_BOOT_ID" => Part::Key("boot"),
            "_AUDIT_SESSION" if value != NO_SESSION => Part::Key("session"),
            _ if !unit.is_empty() && value == unit && field.ends_with("UNIT") => Part::Key("unit"),
            _ if run.as_deref() == Some(value) && field.ends_with("INVOCATION_ID") => Part::Key("run"),
            _ => Part::Field(field.to_string()),
        };
        let value = match (field, value.parse()) {
            ("_UID", Ok(uid)) => self.person(uid),
            _ => value.to_string(),
        };
        Choice::new(field.to_string(), part, value)
    }

    /// The two buttons at the end of a field of the inspector.
    pub(super) fn choice_buttons(&self, id: usize, choice: &Choice, cx: &Context<Self>) -> impl IntoElement + use<> {
        let button = |verb: Verb| {
            let choice = choice.clone();
            Button::new((verb.label(), id))
                .ghost()
                .xsmall()
                .icon(Icon::new(verb.icon()))
                .tooltip(verb.label())
                .on_click(cx.listener(move |this, _, _, cx| this.choose(verb, &choice, cx)))
        };
        div()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .child(button(Verb::Only))
            .child(button(Verb::Hide))
    }
}

/// One value gets its actions at once; several get them in a submenu each.
pub(super) fn choice_menu(
    menu: PopupMenu,
    logs: &WeakEntity<Logs>,
    choices: impl Fn(&Logs) -> Vec<Choice>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some((choices, open)) = logs.upgrade().map(|l| {
        let l = l.read(cx);
        let choices = choices(l);
        let open = Verb::ALL.map(|v| {
            let kept = choices.iter().filter(|c| l.offers(v, c)).cloned();
            (v, kept.collect::<Vec<_>>())
        });
        (choices, open)
    }) else {
        return menu;
    };
    let offered = open.into_iter().filter(|(_, c)| !c.is_empty());
    if let [_] = choices[..] {
        return offered.fold(menu, |menu, (verb, mut c)| {
            let (logs, choice) = (logs.clone(), c.remove(0));
            let label = PopupMenuItem::new(verb.label()).icon(Icon::new(verb.icon()));
            menu.item(label.on_click(move |_, _, cx| {
                logs.update(cx, |l, cx| l.choose(verb, &choice, cx)).ok();
            }))
        });
    }
    offered.fold(menu, |menu, (verb, choices)| {
        let logs = logs.clone();
        menu.submenu_with_icon(
            Some(Icon::new(verb.icon())),
            verb.label(),
            window,
            cx,
            move |menu, _, _| {
                choices.iter().fold(menu, |menu, c| {
                    let (logs, choice, shown) = (logs.clone(), c.clone(), c.clone());
                    let item = PopupMenuItem::element(move |_, cx| named_value(&shown, cx));
                    menu.item(item.on_click(move |_, _, cx| {
                        logs.update(cx, |l, cx| l.choose(verb, &choice, cx)).ok();
                    }))
                })
            },
        )
    })
}

fn named_value(c: &Choice, cx: &App) -> impl IntoElement + use<> {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .text_size(t.body)
        .child(
            div()
                .flex_shrink_0()
                .w(rem_px(NAME_WIDTH))
                .text_color(t.text_secondary)
                .child(c.name.clone()),
        )
        .child(div().max_w(rem_px(VALUE_WIDTH)).truncate().child(c.shown.clone()))
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::super::testing::{entries, open, shown};
    use super::*;
    use crate::data::logs::tokens;
    use crate::ui::shell::settle;

    #[gpui::test]
    fn one_click_makes_one_chip_and_shows_or_hides_exactly_its_entries(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        let all = shown(&logs, cx);
        let choices = logs.read_with(cx, |logs, _| logs.row_choices(0));
        let names: Vec<&str> = choices.iter().map(|c| c.name.as_ref()).collect();
        assert_eq!(names[..3], ["App", "Unit", "User"]);
        // the fake journal keeps no messages to search
        for choice in choices.iter().filter(|c| c.part != Part::Pattern) {
            logs.update(cx, |logs, cx| logs.choose(Verb::Only, choice, cx));
            let only = shown(&logs, cx);
            logs.read_with(cx, |logs, _| {
                assert_eq!(tokens(&logs.chips).len(), 1, "{}", logs.text);
                let row = logs
                    .view
                    .items
                    .iter()
                    .any(|i| matches!(i, model::Item::Entry(v) if v.row == 0));
                assert!(row, "the entry clicked on has to stay: {}", logs.text);
            });
            assert_eq!(only, 7, "all seven are from the same app: {}", choice.name);
            logs.update(cx, |logs, cx| logs.choose(Verb::Hide, choice, cx));
            assert_eq!(
                only + shown(&logs, cx),
                all,
                "hiding is the other half: {}",
                choice.name
            );
            logs.read_with(cx, |logs, _| assert_eq!(tokens(&logs.chips).len(), 1, "{}", logs.text));
            logs.update(cx, |logs, cx| logs.clear_filters(cx));
        }
    }

    #[gpui::test]
    fn adding_is_offered_only_where_it_shows_more(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        let (web, db) = logs.read_with(cx, |logs, _| {
            (logs.row_choices(0).remove(0), logs.row_choices(8).remove(0))
        });
        assert!(
            logs.read_with(cx, |logs, _| !logs.offers(Verb::Also, &db)),
            "nothing to add to"
        );
        logs.update(cx, |logs, cx| logs.choose(Verb::Only, &web, cx));
        assert!(logs.read_with(cx, |logs, _| logs.offers(Verb::Also, &db)
            && !logs.offers(Verb::Also, &web)));
        logs.update(cx, |logs, cx| logs.choose(Verb::Also, &db, cx));
        assert_eq!(shown(&logs, cx), 11, "both apps, without the kernel's entry");
    }

    #[gpui::test]
    fn every_field_of_the_inspector_filters_to_its_own_entry(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        for (field, value, count) in [
            ("_COMM", "web", 7),
            ("_EXE", "/usr/bin/web", 7),
            ("_SYSTEMD_UNIT", "web.service", 7),
            ("SYSLOG_IDENTIFIER", "web", 7),
        ] {
            let choice = logs.read_with(cx, |logs, _| logs.field_choice(0, field, value));
            logs.update(cx, |logs, cx| logs.choose(Verb::Only, &choice, cx));
            assert_eq!(shown(&logs, cx), count, "{field}");
            logs.update(cx, |logs, cx| logs.clear_filters(cx));
            settle(cx);
        }
        logs.read_with(cx, |logs, _| {
            let other = logs.field_choice(0, "_SYSTEMD_UNIT", "user@1000.service");
            assert_eq!(
                other.part,
                Part::Field("_SYSTEMD_UNIT".into()),
                "unit: names the unit inside the user manager, so it would miss this very entry"
            );
        });
    }
}
