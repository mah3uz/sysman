use std::ops::Range;

use gpui::{
    AnyElement, Context, Focusable, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use jiff::tz::TimeZone;
use journal::categories::Category;

use super::model::{self, Level};
use super::{Logs, files};
use crate::data::logs::{JOURNAL, Part, Query, Token, now_us, same_value, time, tokens, written};
use crate::ui::theme::theme;
use crate::ui::widgets::chip::chip;
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;

const RUN_SHOWN: usize = 8;

fn kept(text: &str, keep: impl Fn(&Token) -> bool) -> String {
    let words = tokens(text).into_iter().filter(|t| keep(t));
    words.map(|t| &text[t.at]).collect::<Vec<_>>().join(" ")
}

pub(super) fn joined(chips: &str, draft: &str) -> String {
    match (chips.is_empty(), draft.is_empty()) {
        (true, _) => draft.to_string(),
        (_, true) => chips.to_string(),
        _ => format!("{chips} {draft}"),
    }
}

/// Narrows to this value in place of any other of its key. Texts and patterns all have to match, so they add up.
pub(super) fn only(text: &str, part: &Part, value: &str) -> String {
    let replaces = !matches!(part, Part::Text | Part::Pattern);
    let rest = kept(text, |t| {
        t.part != *part || !(same_value(part, &t.value, value) || (replaces && !t.not))
    });
    joined(&rest, &written(false, part, value))
}

pub(super) fn also(text: &str, part: &Part, value: &str) -> String {
    joined(&dropped(text, part, value), &written(false, part, value))
}

pub(super) fn hide(text: &str, part: &Part, value: &str) -> String {
    joined(&dropped(text, part, value), &written(true, part, value))
}

pub(super) fn dropped(text: &str, part: &Part, value: &str) -> String {
    kept(text, |t| t.part != *part || !same_value(part, &t.value, value))
}

pub(super) fn without_only(text: &str, part: &Part) -> String {
    kept(text, |t| t.part != *part || t.not)
}

pub(super) fn has(text: &str, part: &Part, same: impl Fn(&str) -> bool) -> bool {
    tokens(text).iter().any(|t| !t.not && t.part == *part && same(&t.value))
}

pub(super) fn has_other(text: &str, part: &Part, value: &str) -> bool {
    tokens(text)
        .iter()
        .any(|t| !t.not && t.part == *part && !same_value(part, &t.value, value))
}

/// The text as finished conditions, shown as chips, and the plain words and problems left in the field.
pub(super) fn parted(text: &str, tz: &TimeZone) -> (String, String) {
    let (chips, rest) = part(text, true, tz);
    (chips.join(" "), rest)
}

fn part(text: &str, all: bool, tz: &TimeZone) -> (Vec<String>, String) {
    let problems = Query::parse(text, now_us(), tz).problems;
    let done = |t: &Token| {
        let word = t.part == Part::Text && !t.not && !t.quoted;
        !word && (all || t.at.end < text.len()) && !problems.iter().any(|p| p.at == t.at)
    };
    let (chips, rest): (Vec<Token>, Vec<Token>) = tokens(text).into_iter().partition(done);
    let mut left = rest.into_iter().map(|t| &text[t.at]).collect::<Vec<_>>().join(" ");
    if !all && !left.is_empty() && text.ends_with(char::is_whitespace) {
        left.push(' ');
    }
    let chips = chips.iter().filter(|t| !t.value.is_empty() || t.part != Part::Text);
    let write = |t: &Token| match t.part {
        Part::Text if !t.quoted => text[t.at.clone()].to_string(),
        _ => written(t.not, &t.part, &t.value),
    };
    (chips.map(write).collect(), left)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Label {
    pub key: String,
    pub value: String,
}

pub(super) fn label(t: &Token, tz: &TimeZone) -> Label {
    let v = t.value.as_str();
    let (key, value) = match &t.part {
        Part::Text => ("", format!("“{}”", model::plain(v))),
        Part::Pattern => ("", model::pattern_words(v)),
        Part::Field(name) => (name.as_str(), v.to_string()),
        Part::Key(key @ ("app" | "unit")) => (if t.not { "" } else { key }, v.to_string()),
        Part::Key("exe") => ("program", v.to_string()),
        Part::Key("file") if v == JOURNAL => ("", "with the journal".to_string()),
        Part::Key("file") => ("file", files::name(v)),
        Part::Key("pid") => ("process", v.to_string()),
        Part::Key("run") => ("run", v.chars().take(RUN_SHOWN).collect()),
        Part::Key("cat") => {
            let known = Category::from_key(&v.to_ascii_lowercase());
            (
                "",
                known.map_or_else(|| v.to_string(), |c| model::category_label(c).to_string()),
            )
        }
        Part::Key("prio") => ("level", level_words(v)),
        Part::Key("boot") => match v.trim_start_matches('-') {
            "0" => ("", "this boot".to_string()),
            n if n.len() < v.len() => ("boot", format!("−{n}")),
            id => ("boot", id.chars().take(RUN_SHOWN).collect()),
        },
        Part::Key("since") => ("from", time_words(v, tz)),
        Part::Key("around") => match v.rsplit_once('~') {
            Some((at, within)) => ("around", format!("{} ± {within}", time_words(at, tz))),
            None => ("around", format!("{} ± 5m", time_words(v, tz))),
        },
        Part::Key("until") => ("until", time_words(v, tz)),
        Part::Key(key) => (*key, v.to_string()),
    };
    Label {
        key: key.to_string(),
        value,
    }
}

fn level_words(value: &str) -> String {
    let q = Query::parse(&written(false, &Part::Key("prio"), value), 0, &TimeZone::UTC);
    match q.only.max_priority {
        Some(0) => "emergency".into(),
        Some(p) => format!("{} and worse", super::list::priority_label(p).to_lowercase()),
        None => value.to_string(),
    }
}

fn time_words(value: &str, tz: &TimeZone) -> String {
    match time::read(value, now_us(), tz) {
        Some(r) if r.at.ago_us.is_some() => format!("{} ago", value.trim()),
        Some(r) => model::clock(r.at.us, "%-d %b %H:%M:%S", tz),
        None => value.to_string(),
    }
}

impl Logs {
    /// Every control writes its change here, so the field always says what is filtered.
    pub(super) fn edit(&mut self, text: String, cx: &mut Context<Self>) {
        if text != self.text {
            self.text = text;
            self.apply_text(cx);
        }
        cx.notify();
    }

    pub(super) fn level(&self) -> Level {
        Level::of(self.parsed.only.max_priority)
    }

    pub(super) fn set_level(&mut self, level: Level, cx: &mut Context<Self>) {
        let part = Part::Key("prio");
        let text = match level.key() {
            Some(name) => only(&self.text, &part, name),
            None => without_only(&self.text, &part),
        };
        self.edit(text, cx);
    }

    pub(super) fn set_category(&mut self, category: Option<Category>, cx: &mut Context<Self>) {
        let part = Part::Key("cat");
        let text = match category {
            Some(c) => only(&self.text, &part, c.key()),
            None => without_only(&without_only(&self.text, &part), &files::PART),
        };
        self.edit(text, cx);
    }

    /// Takes over a text that was not typed: its conditions become chips and the field gets the rest.
    pub(super) fn adopt_text(&mut self) {
        if joined(&self.chips, &self.draft) != self.text {
            (self.chips, self.draft) = parted(&self.text, &self.tz);
            self.text = joined(&self.chips, &self.draft);
            self.fill_input = true;
        }
    }

    pub(super) fn typed(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        self.draft = value;
        self.finish(false, window, cx);
        self.open_suggestions(true, cx);
        self.debounce(cx);
    }

    /// Turns the finished conditions of the field into chips; `all` includes the one being typed.
    pub(super) fn finish(&mut self, all: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (done, rest) = part(&self.draft, all, &self.tz);
        if !done.is_empty() {
            self.chips = joined(&self.chips, &done.join(" "));
            self.set_draft(rest, window, cx);
        }
        self.text = joined(&self.chips, &self.draft);
    }

    pub(super) fn set_draft(&mut self, draft: String, window: &mut Window, cx: &mut Context<Self>) {
        self.draft = draft;
        self.text = joined(&self.chips, &self.draft);
        if let Some(input) = &self.input {
            let draft = self.draft.clone();
            input.update(cx, |s, cx| s.set_value(draft, window, cx));
        }
        cx.notify();
    }

    /// Puts a chip back in the field as text, ready to change.
    pub(super) fn edit_chip(&mut self, at: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let word = self.chips[at.clone()].to_string();
        self.finish(true, window, cx);
        self.chips = kept(&self.chips, |t| t.at != at);
        self.set_draft(joined(self.draft.trim_end(), &word), window, cx);
        if let Some(input) = &self.input {
            input.read(cx).focus_handle(cx).focus(window, cx);
        }
        self.apply_text(cx);
    }

    pub(super) fn edit_last_chip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(last) = tokens(&self.chips).pop() {
            self.edit_chip(last.at, window, cx);
        }
    }

    pub(super) fn chips(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let unknown = |token: &Token| {
            let account = matches!(token.part, Part::Key("user" | "group"));
            account && self.view.unknown.iter().any(|p| p.text == token.value)
        };
        let chips = tokens(&self.chips).into_iter().enumerate().map(|(i, token)| {
            let Label { key, value } = label(&token, &self.tz);
            let (at, drop) = (token.at.clone(), token.at.clone());
            let bad = unknown(&token);
            let quiet = |text: SharedString| div().flex_shrink_0().text_color(t.text_secondary).child(text);
            let content = div()
                .flex()
                .flex_row()
                .gap_1()
                .when(token.not, |d| d.child(quiet("not".into())))
                .when(!key.is_empty(), |d| d.child(quiet(key.into())))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(t.weight_medium)
                        .when(token.not, |d| d.line_through().text_color(t.text_secondary))
                        .when(bad, |d| {
                            d.underline()
                                .text_decoration_wavy()
                                .text_decoration_color(Tone::Bad.colour(t))
                        })
                        .child(SharedString::from(value)),
                );
            let full = SharedString::from(format!("{} · click to change", &self.chips[token.at.clone()]));
            chip(
                ("logs-chip", i),
                t.selection,
                content,
                "Remove this filter",
                cx.listener(move |this, _, _, cx| {
                    let chips = kept(&this.chips, |t| t.at != drop);
                    this.edit(joined(&chips, &this.draft), cx);
                }),
                cx,
            )
            .cursor_pointer()
            .hover(|d| d.bg(t.card_hover))
            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(full.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| this.edit_chip(at.clone(), window, cx)))
            .into_any_element()
        });
        chips.collect()
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::super::testing::{entries, open, shown};
    use super::*;

    const APP: Part = Part::Key("app");
    const UTC: TimeZone = TimeZone::UTC;

    fn words(text: &str) -> Vec<String> {
        let label = |t: &Token| label(t, &UTC);
        let shown = tokens(text).iter().map(|t| (t.not, label(t))).collect::<Vec<_>>();
        let text = |(not, l): (bool, Label)| format!("{}{} {}", if not { "not " } else { "" }, l.key, l.value);
        shown
            .into_iter()
            .map(|l| text(l).split_whitespace().collect::<Vec<_>>().join(" "))
            .collect()
    }

    #[test]
    fn a_click_replaces_adds_or_excludes_exactly_the_value_it_names() {
        let text = "app:a app:b disk -app:c user:x";
        assert_eq!(only(text, &APP, "d"), "disk -app:c user:x app:d", "in place of a and b");
        assert_eq!(
            only(text, &APP, "c"),
            "disk user:x app:c",
            "what is shown is not hidden too"
        );
        assert_eq!(also(text, &APP, "d"), "app:a app:b disk -app:c user:x app:d");
        assert_eq!(also(text, &APP, "a"), "app:b disk -app:c user:x app:a", "never twice");
        assert_eq!(hide(text, &APP, "a"), "app:b disk -app:c user:x -app:a");
        assert_eq!(dropped(text, &APP, "c"), "app:a app:b disk user:x");
        assert_eq!(
            only("disk", &Part::Text, "a b"),
            "disk \"a b\"",
            "every text has to match, so none is replaced"
        );
        assert_eq!(
            hide("unit:sshd", &Part::Key("unit"), "sshd.service"),
            "-unit:sshd.service",
            "both name the same unit, and showing and hiding it leaves nothing"
        );
        assert!(has_other(text, &APP, "a") && !has_other("app:a -app:b", &APP, "a"));
    }

    #[test]
    fn finished_conditions_are_chips_and_words_and_mistakes_stay_in_the_field() {
        let parted = |text: &str| parted(text, &UTC);
        let both = |chips: &str, draft: &str| (chips.to_string(), draft.to_string());
        assert_eq!(
            parted("disk UNIT:a full -noise usr:x /a b/ \"two words\""),
            both("unit:a -noise /a b/ \"two words\"", "disk full usr:x")
        );
        assert_eq!(
            parted("prio:9 app:"),
            both("", "prio:9 app:"),
            "a mistake must stay where it can be mended"
        );
        assert_eq!(
            part("app:fire", false, &UTC),
            (vec![], "app:fire".into()),
            "still typing"
        );
        assert_eq!(part("app:fire ", false, &UTC), (vec!["app:fire".into()], String::new()));
        assert_eq!(
            part("big app:a disk ", false, &UTC).1,
            "big disk ",
            "the next word is not glued on"
        );
    }

    #[test]
    fn chips_read_as_words_not_as_the_filter_language() {
        assert_eq!(
            words("user:alice -app:nordvpnd -user:bob prio:warning cat:kernel boot:0 boot:-2 exe:/bin/a"),
            [
                "user alice",
                "not nordvpnd",
                "not user bob",
                "level warning and worse",
                "Kernel",
                "this boot",
                "boot −2",
                "program /bin/a"
            ]
        );
        assert_eq!(
            words("since:2026-12-29T22:00 until:2h around:2026-12-29T22:00~1m \"no space\" run:0123456789abcdef"),
            [
                "from 29 Dec 22:00:00",
                "until 2h ago",
                "around 29 Dec 22:00:00 ± 1m",
                "“no space”",
                "run 01234567"
            ]
        );
    }

    #[gpui::test]
    fn the_controls_and_the_text_agree_both_ways(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        logs.update(cx, |logs, cx| {
            logs.set_level(Level::Errors, cx);
            logs.set_category(Some(Category::Kernel), cx);
            assert_eq!(
                logs.text, "prio:err cat:kernel",
                "the field must say what the controls filter"
            );
            logs.edit("prio:warning cat:apps".into(), cx);
            assert_eq!(logs.level(), Level::Warning, "and the controls what was typed");
            assert_eq!(logs.parsed.only.categories, [Category::Apps]);
            logs.edit("prio:crit".into(), cx);
            assert_eq!(
                logs.level(),
                Level::Typed,
                "no segment claims a level it does not stand for"
            );
            logs.set_level(Level::All, cx);
            assert_eq!(logs.text, "");
        });
    }

    #[gpui::test]
    fn removing_a_chip_gives_the_entries_back(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        let all = shown(&logs, cx);
        logs.update(cx, |logs, cx| logs.edit("app:web -user:0".into(), cx));
        assert!(shown(&logs, cx) < all);
        logs.update(cx, |logs, cx| {
            let chips = tokens(&logs.chips);
            assert_eq!(chips.len(), 2);
            logs.edit(kept(&logs.chips, |t| t.not), cx);
        });
        logs.update(cx, |logs, cx| logs.edit(kept(&logs.chips, |t| !t.not), cx));
        assert_eq!(
            shown(&logs, cx),
            all,
            "nothing may stay filtered once every chip is gone"
        );
    }

    #[gpui::test]
    fn typing_makes_a_chip_once_and_backspace_takes_it_back_as_text(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        cx.update(|window, cx| {
            let input = logs.read(cx).input.clone().unwrap();
            input.read(cx).focus_handle(cx).focus(window, cx);
        });
        cx.simulate_input("app:web disk");
        logs.read_with(cx, |logs, cx| {
            assert_eq!((logs.chips.as_str(), logs.draft.as_str()), ("app:web", "disk"));
            assert_eq!(logs.input.as_ref().unwrap().read(cx).value(), "disk");
            assert_eq!(logs.text, "app:web disk");
        });
        cx.simulate_keystrokes("backspace backspace backspace backspace backspace");
        logs.read_with(cx, |logs, _| {
            assert_eq!((logs.chips.as_str(), logs.draft.as_str()), ("", "app:web"));
        });
        cx.simulate_keystrokes("enter");
        logs.read_with(cx, |logs, _| {
            assert_eq!((logs.chips.as_str(), logs.draft.as_str()), ("app:web", ""))
        });
    }

    #[gpui::test]
    fn a_time_chip_taken_out_goes_back_to_the_picked_range(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        logs.update(cx, |logs, cx| {
            logs.edit("since:3d app:web".into(), cx);
            assert!(matches!(logs.span, model::Span::Exact { .. }));
            logs.edit(kept(&logs.chips, |t| t.part != Part::Key("since")), cx);
            assert_eq!((logs.text.as_str(), &logs.span), ("app:web", &model::Span::ThisBoot));
        });
    }
}
