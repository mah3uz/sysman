use gpui::{AnyElement, ClipboardItem, Context, Div, IntoElement, ParentElement, Styled, div, prelude::FluentBuilder};
use gpui_component::Icon;
use gpui_kit_assets::IconName;

use super::Security;
use super::list::{
    Cond, Key, Line, details, exactly, field_label, network_label, open_logs, outcome_label, tone, when, worth_a_look,
};
use super::signins::{idle, place, plural, screen};
use crate::charts::format::duration;
use crate::data::activity::Subject as Whose;
use crate::data::connections::Network;
use crate::data::logs::{Part as Word, now_us, written};
use crate::data::security::sessions::Session;
use crate::data::security::{Field, Outcome, Part, Time, between};
use crate::ui::did;
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::button;
use crate::ui::widgets::inspector::{
    action, actions, copyable, fact, facts_card, section, sections, state_line, title,
};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::text::{caption, key_value};

const LABEL: f32 = 7. * BODY;
const TIMES: usize = 20;
const SOURCES: usize = 10;
const SECOND: u64 = 1_000_000;

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
}

fn caveat(line: &Line, part: Part) -> Option<&'static str> {
    let is = |field, text: &str| line.get(field).is_some_and(|v| v.contains(text));
    match part {
        Part::SignIns if is(Field::How, "Screen lock") => Some(
            "Reported by the lock screen, which runs as this user. Unlocking with the right password is not logged.",
        ),
        Part::SignIns if is(Field::User, "Unknown user") => {
            Some("The names tried are not shown here: a password typed in the wrong field would be among them.")
        }
        Part::Rights if is(Field::Through, "run0") => Some("run0 does not log who asked."),
        Part::Rights if line.get(Field::Command).is_some() => {
            Some("As logged, with passwords and keys taken out. Logs shows the line as it was written.")
        }
        _ => None,
    }
}

impl Security {
    pub(super) fn inspector(&self, cx: &Context<Self>) -> AnyElement {
        if self.on_checks {
            return self.check(cx);
        }
        let list = self.list.read(cx);
        if let Some(Key::Session(id)) = &list.selected {
            return match self.found_session(id) {
                Some(s) => self.session(s, cx).into_any_element(),
                None => sections()
                    .child(self.head(IconName::User, "Signed out".into(), "This session has ended".into(), cx))
                    .into_any_element(),
            };
        }
        match list.chosen() {
            Some(line) if list.part == Part::Blocked => self.blocked_line(line, cx).into_any_element(),
            Some(line) => self.line(line, list.part, cx).into_any_element(),
            None => div().into_any_element(),
        }
    }

    pub(super) fn head(&self, icon: IconName, name: String, detail: String, cx: &Context<Self>) -> Div {
        let this = cx.entity().downgrade();
        let icon = Icon::new(icon)
            .size_5()
            .flex_shrink_0()
            .text_color(theme(cx).text_secondary);
        let close = move |_: &mut _, cx: &mut gpui::App| {
            this.update(cx, |this, cx| this.select(None, cx)).ok();
        };
        title(icon, name, detail, close, cx)
    }

    fn session(&self, s: &Session, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let lasted = duration(now_us().saturating_sub(s.since_us) / SECOND);
        let facts = [
            ("From", place(s)),
            ("Since", exactly(s.since_us)),
            ("Lasts", lasted),
            ("Use", capital(&idle(s))),
            ("Screen", screen(s)),
            ("Seat", s.seat.clone()),
            ("Through", s.service.clone()),
            ("Session", s.id.clone()),
        ];
        let facts = facts.into_iter().filter(|(_, v)| !v.is_empty());
        let query = written(false, &Word::Key("session"), &s.id);
        // a session's own number comes back after a restart
        let query = between(&query, s.since_us, now_us(), &jiff::tz::TimeZone::system());
        let numbered = s.id.bytes().all(|b| b.is_ascii_digit());
        sections()
            .child(self.head(
                IconName::User,
                s.user.clone(),
                format!("Signed in from {}", lower_here(&place(s))),
                cx,
            ))
            .child(state_line(
                Tone::Good.colour(t),
                "Signed in",
                idle(s),
                when(s.since_us),
                cx,
            ))
            .child(facts_card(cx).children(facts.map(|(label, value)| fact(label, value, LABEL, cx))))
            .child(
                actions()
                    .child(did::action("security-session-did", Whose::Session(s.id.clone())))
                    .children(did::person("security-user-did", &s.user))
                    .when(numbered, |d| {
                        d.child(
                            action("security-session-logs", IconName::FileText, "Show in Logs")
                                .on_click(move |_, _, cx| open_logs(query.clone(), cx)),
                        )
                    }),
            )
    }

    fn line(&self, line: &Line, part: Part, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let list = self.list.read(cx);
        let icon = match (part, &line.key) {
            (_, Key::Internet) => IconName::Globe,
            (Part::Rights, _) => IconName::ShieldCheck,
            _ => IconName::User,
        };
        let name = line.get(Field::User).map_or("User not logged", |v| v).to_owned();
        let detail = match part {
            Part::SignIns => format!("From {}", lower_here(line.get(Field::From).map_or("", |v| v))),
            Part::Rights => "Administrator rights".to_owned(),
            Part::Accounts => "Account change".to_owned(),
            Part::Blocked => String::new(),
        };
        let times = plural(line.count, "time", "times");
        let network = line.groups.first().and_then(|&g| list.groups[g].network);
        let plain = |f: &Field| !matches!(f, Field::User | Field::Command | Field::Result);
        let facts = line
            .values
            .iter()
            .filter(|(f, _)| plain(f))
            .map(|(field, value)| fact(capital(field_label(*field, part)), value.to_string(), LABEL, cx));
        let span = [("First", line.first_us), ("Last", line.last_us)];
        let result = line.result();
        let command = line.get(Field::Command).map(|c| c.to_string());
        let query = list.logs_query(line);
        let copied = details(line, part);
        let person = line.get(Field::User).filter(|_| part != Part::Accounts);
        sections()
            .child(self.head(icon, name, detail, cx))
            .child(state_line(
                match worth_a_look(line) {
                    true => Tone::Warning.colour(t),
                    false => tone(line.outcome).colour(t),
                },
                outcome_label(line.outcome, part),
                times,
                when(line.last_us),
                cx,
            ))
            .children(command.map(|c| copyable("security-command", "Command", Some(c), "", cx)))
            .child(
                facts_card(cx)
                    .child(fact("Result", result, LABEL, cx))
                    .children(facts)
                    .children(
                        network
                            .filter(|n| *n != Network::Machine)
                            .map(|n| fact("Network", network_label(n), LABEL, cx)),
                    )
                    .children(span.map(|(label, us)| fact(label, exactly(us), LABEL, cx))),
            )
            .children(caveat(line, part).map(|c| caption(c, cx)))
            .child(
                actions()
                    .child(
                        action("security-logs", IconName::FileText, "Show in Logs")
                            .on_click(move |_, _, cx| open_logs(query.clone(), cx)),
                    )
                    .children(person.and_then(|name| did::person("security-did", name)))
                    .child(
                        action("security-copy", IconName::Copy, "Copy details").on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                        }),
                    ),
            )
            .children(self.only(line, part, cx))
            .child(match line.key {
                Key::Internet => self.sources(line, cx),
                _ => self.times(line, cx),
            })
    }

    pub(super) fn only(&self, line: &Line, part: Part, cx: &Context<Self>) -> Option<Div> {
        const FILTERS: [Field; 10] = [
            Field::Guard,
            Field::Program,
            Field::User,
            Field::From,
            Field::How,
            Field::As,
            Field::Command,
            Field::Change,
            Field::Group,
            Field::By,
        ];
        if line.key == Key::Internet {
            return None;
        }
        let values = line.values.iter().filter(|(f, _)| FILTERS.contains(f));
        let buttons = values.map(|(field, value)| {
            let cond = Cond::Value(*field, value.clone());
            let short: String = value.chars().take(28).collect();
            let more = if short.len() < value.len() { "…" } else { "" };
            let label = field_label(*field, part);
            button(format!("only-{label}"), format!("{label} {short}{more}"), cx)
                .on_click(cx.listener(move |this, _, _, cx| this.filter(|f| f.only(cond.clone()), cx)))
        });
        Some(
            section(IconName::ListFilter, "Show only", cx)
                .child(div().flex().flex_row().flex_wrap().gap(rem_px(6.)).children(buttons)),
        )
    }

    pub(super) fn times(&self, line: &Line, cx: &Context<Self>) -> Div {
        let list = self.list.read(cx);
        let mut times: Vec<Time> = line
            .groups
            .iter()
            .flat_map(|&g| list.groups[g].times.iter().copied())
            .collect();
        times.retain(|t| (line.first_us..=line.last_us).contains(&t.t_us));
        times.sort_unstable_by_key(|t| std::cmp::Reverse(t.t_us));
        let rest = times.len().saturating_sub(TIMES);
        let note = |t: &Time| match (t.n, t.wrong) {
            (_, n @ 1..) if line.outcome == Outcome::Allowed => {
                format!("after {}", plural(n.into(), "wrong password", "wrong passwords"))
            }
            (n @ 2.., _) => format!("{n} times"),
            _ => String::new(),
        };
        let colour = theme(cx).text_secondary;
        section(IconName::Clock, "Each time", cx)
            .child(
                div().flex().flex_col().gap(rem_px(4.)).children(
                    times
                        .iter()
                        .take(TIMES)
                        .map(|t| key_value(exactly(t.t_us), note(t), colour, cx)),
                ),
            )
            .when(rest > 0, |d| {
                d.child(caption(
                    format!("{} before these", plural(rest as u64, "time", "times")),
                    cx,
                ))
            })
    }

    fn sources(&self, line: &Line, cx: &Context<Self>) -> Div {
        let list = self.list.read(cx);
        let mut from: std::collections::HashMap<&str, u64> = Default::default();
        for g in line.groups.iter().map(|&g| &list.groups[g]) {
            let n: u64 = g.times.iter().map(|t| u64::from(t.n)).sum();
            *from.entry(g.get(Field::From).map_or("", |v| v)).or_default() += n;
        }
        let mut from: Vec<(&str, u64)> = from.into_iter().collect();
        from.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let colour = theme(cx).text_secondary;
        section(IconName::Globe, "Most often from", cx)
            .child(
                div().flex().flex_col().gap(rem_px(4.)).children(
                    from.iter()
                        .take(SOURCES)
                        .map(|(a, n)| key_value(a.to_string(), plural(*n, "time", "times"), colour, cx)),
                ),
            )
            .child(caption(
                "Every computer that can be reached from the internet is tried like this all day. None of these addresses signed in during this time.",
                cx,
            ))
    }
}

fn lower_here(place: &str) -> String {
    match place {
        "This computer" => "this computer".into(),
        "Another computer" => "another computer".into(),
        "Not logged" => "a place that was not logged".into(),
        p => p.to_owned(),
    }
}
