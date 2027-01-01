use std::collections::HashMap;
use std::ops::Range;

use gpui::{
    AnyElement, Context, Focusable, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, deferred, div, prelude::FluentBuilder, relative,
};
use jiff::tz::TimeZone;
use journal::categories::Category;

use super::Logs;
use super::chips::joined;
use super::facets::{COUNTING, Value, Values, count};
use super::list::priority_label;
use super::model::{self, thousands};
use crate::data::logs::{Field, JOURNAL, Part, Query, level_name, now_us, time, tokens, written};
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::popover::{dropdown, option};
use crate::ui::widgets::text::caption;

const MOST: usize = 10;
const NAME_WIDTH: f32 = 6. * BODY;
/// The keys a plain word is looked for in.
const LOOKED_IN: [Field; 3] = [Field::App, Field::Unit, Field::User];

const KEYS: [(&str, &str, &str); 16] = [
    ("app", "Entries of one program", "app:firefox"),
    ("unit", "A service or other unit", "unit:sshd"),
    ("user", "Who it ran as, or who signed in", "user:root"),
    ("prio", "A level and everything worse", "prio:warning"),
    ("cat", "A kind of source", "cat:kernel"),
    ("since", "From a time on", "since:2h"),
    ("around", "Close to a moment", "around:03:00~5m"),
    ("file", "A log file, in place of the journal", "file:/var/log/boot.log"),
    ("boot", "One start of the computer", "boot:-1"),
    ("exe", "A program by its file", "exe:/usr/bin/sudo"),
    ("group", "Members of a group", "group:wheel"),
    ("until", "Up to a time", "until:08:00"),
    ("source", "The name it logs under", "source:kernel"),
    ("pid", "One process", "pid:1"),
    ("session", "One sign-in", "session:3"),
    ("run", "One run of a unit", "run:0123abcd"),
];
const TIMES: [&str; 5] = ["15m", "1h", "6h", "1d", "7d"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Offer {
    insert: String,
    /// The key of a value, empty for a key itself.
    key: &'static str,
    name: String,
    detail: String,
    count: Option<u64>,
}

impl Offer {
    fn is_key(&self) -> bool {
        self.key.is_empty()
    }
}

#[derive(Default)]
pub(super) struct Suggest {
    open: bool,
    at: Option<usize>,
    /// The query without the word being typed, which the counts are of.
    of: Option<(u64, Query)>,
    counts: HashMap<Field, Values>,
    /// Set when the counts leave out a text that is still to be searched for.
    rough: bool,
    counting: bool,
}

/// What the offers are drawn from besides the counts.
struct Known<'a> {
    counts: &'a HashMap<Field, Values>,
    rough: bool,
    categories: Vec<(Category, u64)>,
    /// Newest first: how far back, and when it was.
    boots: Vec<(usize, String)>,
    /// Every log file found, with its program.
    files: Vec<(String, String)>,
    tz: &'a TimeZone,
}

fn field_of(key: &str) -> Option<Field> {
    Some(match key {
        "unit" => Field::Unit,
        "app" => Field::App,
        "exe" => Field::Exe,
        "user" => Field::User,
        "group" => Field::Group,
        "source" => Field::Source,
        "prio" => Field::Priority,
        _ => return None,
    })
}

/// The part of the word before the cursor that says what is asked for.
fn asked(word: &str) -> (bool, Option<&'static str>, String) {
    let Some(t) = tokens(word).into_iter().next() else {
        return (word == "-", None, String::new());
    };
    match t.part {
        Part::Key(key) => (t.not, Some(key), t.value),
        _ => (t.not, None, t.value),
    }
}

fn wanted(word: &str) -> Vec<Field> {
    match asked(word) {
        (_, Some(key), _) => field_of(key).into_iter().collect(),
        _ => LOOKED_IN.to_vec(),
    }
}

/// Keys, then values with their counts, for the word being typed.
fn offers(word: &str, known: &Known) -> Vec<Offer> {
    let (not, key, typed) = asked(word);
    let find = typed.to_lowercase();
    let value = |key: &'static str, value: &str, name: String, detail: String, count: Option<u64>| Offer {
        insert: written(not, &Part::Key(key), value),
        key,
        name,
        detail,
        count,
    };
    let counted = |key: &'static str, field: Field, find: &str| -> Vec<Offer> {
        let values = known.counts.get(&field).map(|v| v.as_slice()).unwrap_or_default();
        let has = |v: &&Value| v.value.to_lowercase().contains(find);
        let mut found: Vec<&Value> = values.iter().filter(has).take(MOST * 4).collect();
        found.sort_by_key(|v| !v.value.to_lowercase().starts_with(find));
        let count = |v: &Value| (!known.rough).then_some(v.count);
        found
            .into_iter()
            .map(|v| value(key, &v.value, v.value.clone(), String::new(), count(v)))
            .collect()
    };
    let mut out: Vec<Offer> = match key {
        Some("prio") => levels(known.counts.get(&Field::Priority).map_or(&[], |v| v.as_slice()))
            .into_iter()
            .filter(|(name, ..)| name.starts_with(&find))
            .map(|(name, words, n)| {
                let n = (!known.rough && known.counts.contains_key(&Field::Priority)).then_some(n);
                value("prio", name, name.to_string(), words, n)
            })
            .collect(),
        Some("cat") => known
            .categories
            .iter()
            .filter(|(c, _)| c.key().contains(&find) || model::category_label(*c).to_lowercase().contains(&find))
            .map(|(c, n)| {
                value(
                    "cat",
                    c.key(),
                    model::category_label(*c).to_string(),
                    String::new(),
                    Some(*n),
                )
            })
            .collect(),
        Some("boot") => known
            .boots
            .iter()
            .map(|(back, when)| match back {
                0 => ("0".to_string(), "This boot".to_string(), when),
                n => (format!("-{n}"), format!("Boot −{n}"), when),
            })
            .filter(|(v, ..)| v.starts_with(&find))
            .map(|(v, name, when)| value("boot", &v, name, when.clone(), None))
            .collect(),
        Some("file") if !not => known
            .files
            .iter()
            .map(|(path, program)| (path.as_str(), super::files::name(path), program.clone()))
            .chain([(JOURNAL, JOURNAL.to_string(), "together with the files".to_string())])
            .filter(|(path, _, program)| path.to_lowercase().contains(&find) || program.to_lowercase().contains(&find))
            .map(|(path, name, program)| value("file", path, name, program, None))
            .collect(),
        Some(key @ ("since" | "until" | "around")) if !not => TIMES
            .into_iter()
            .filter(|v| v.starts_with(&find))
            .filter_map(|v| {
                let at = time::read(v, now_us(), known.tz)?.at.us;
                let when = model::clock(at, "%-d %b %H:%M", known.tz);
                Some(value(key, v, format!("{v} ago"), when, None))
            })
            .collect(),
        Some(key) => field_of(key).map(|f| counted(key, f, &find)).unwrap_or_default(),
        None => {
            let sign = if not { "-" } else { "" };
            let keys = KEYS.into_iter().filter(|(k, ..)| k.starts_with(&find));
            let mut out: Vec<Offer> = keys
                .map(|(key, what, example)| Offer {
                    insert: format!("{sign}{key}:"),
                    key: "",
                    name: format!("{sign}{key}:"),
                    detail: format!("{what}, as in {sign}{example}"),
                    count: None,
                })
                .collect();
            if find.len() >= 2 {
                let mut values: Vec<Offer> = LOOKED_IN
                    .into_iter()
                    .flat_map(|f| counted(super::facets::key_of(f), f, &find))
                    .collect();
                values.sort_by_key(|o| std::cmp::Reverse(o.count));
                out.extend(values);
            }
            out
        }
    };
    out.truncate(MOST);
    out
}

/// Each level with what it stands for and how many entries are that bad or worse.
fn levels(values: &[Value]) -> Vec<(&'static str, String, u64)> {
    let of = |name: &str| values.iter().find(|v| v.value == name).map_or(0, |v| v.count);
    let mut total = 0;
    (0..=7)
        .map(|p| {
            let name = level_name(p);
            total += of(name);
            (name, format!("{} and worse", priority_label(p)), total)
        })
        .collect()
}

impl Logs {
    /// The word at the cursor, as its place in the field's text.
    fn word(&self, cx: &gpui::App) -> Range<usize> {
        let cursor = self
            .input
            .as_ref()
            .map_or(0, |i| i.read(cx).cursor())
            .min(self.draft.len());
        let words = tokens(&self.draft).into_iter().map(|t| t.at);
        words
            .into_iter()
            .find(|at| at.start < cursor && cursor <= at.end)
            .unwrap_or(cursor..cursor)
    }

    fn offered(&self, cx: &gpui::App) -> Vec<Offer> {
        let boots = &self.view.boots;
        let newest = boots
            .iter()
            .rposition(|b| b.current)
            .unwrap_or(boots.len().saturating_sub(1));
        let when = |i: usize| {
            let clock = |us| model::clock(us, "%-d %b %H:%M", &self.tz);
            format!("from {}", clock(boots[i].first_us))
        };
        let known = Known {
            counts: &self.suggest.counts,
            rough: self.suggest.rough,
            categories: Category::ALL.map(|c| (c, self.view.counts.get(c))).to_vec(),
            boots: (0..boots.len().min(newest + 1))
                .rev()
                .map(|i| (newest - i, when(i)))
                .collect(),
            files: self.files.known(),
            tz: &self.tz,
        };
        offers(&self.draft[self.word(cx)], &known)
    }

    /// Whether the word at the cursor is a value that is not all there yet, which would only empty the list.
    pub(super) fn half_typed(&self, cx: &gpui::App) -> bool {
        let (_, key, typed) = asked(&self.draft[self.word(cx)]);
        let part = key.map(Part::Key);
        self.suggest.open
            && part.is_some_and(|part| {
                let offers = self.offered(cx);
                let whole = |o: &Offer| {
                    let value = tokens(&o.insert).pop().map(|t| t.value);
                    value.is_some_and(|v| crate::data::logs::same_value(&part, &v, &typed))
                };
                !offers.is_empty() && !offers.iter().any(whole)
            })
    }

    pub(super) fn suggesting(&self) -> bool {
        self.suggest.open
    }

    pub(super) fn open_suggestions(&mut self, open: bool, cx: &mut Context<Self>) {
        self.suggest.open = open;
        self.suggest.at = None;
        self.count_suggestions(cx);
        cx.notify();
    }

    /// Counts what the word being typed could become. Once per word, as the rest of the query does not change with it.
    pub(super) fn count_suggestions(&mut self, cx: &mut Context<Self>) {
        if !self.suggest.open || self.suggest.counting || self.counting() || self.view.key.query != self.query_gen {
            return;
        }
        let word = self.word(cx);
        let rest = format!("{}{}", &self.draft[..word.start], &self.draft[word.end..]);
        let rest = Query::parse(&joined(&self.chips, &rest), now_us(), &self.tz);
        let of = (self.scan_gen, self.controls.apply(rest));
        if self.suggest.of.as_ref() != Some(&of) {
            self.suggest.counts.clear();
        }
        let missing: Vec<Field> = wanted(&self.draft[word])
            .into_iter()
            .filter(|f| !self.suggest.counts.contains_key(f))
            .collect();
        if missing.is_empty() {
            return;
        }
        let texts = of.1.search();
        let searched = texts == self.query.search();
        self.suggest.rough = texts.is_some() && !searched;
        let search = self.search.clone().filter(|_| texts.is_some() && searched);
        self.suggest.counting = true;
        let (scan, query) = (self.scan.clone(), of.1.clone());
        self.suggest.of = Some(of.clone());
        let task = cx.background_executor().spawn(async move {
            let count = |f: Field| (f, count(&scan, search.as_deref(), &query, f));
            missing.into_iter().map(count).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let counts = task.await;
            this.update(cx, |this, cx| {
                this.suggest.counting = false;
                if this.suggest.of.as_ref() == Some(&of) {
                    this.suggest.counts.extend(counts);
                }
                this.count_suggestions(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Moves through the list; past either end nothing is chosen, so Enter searches for what was typed.
    pub(super) fn step_suggestion(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        let n = self.offered(cx).len();
        if !self.suggest.open || n == 0 {
            return false;
        }
        let at = self.suggest.at.map_or(0, |i| i + 1) as isize + by;
        self.suggest.at = (at.rem_euclid(n as isize + 1) as usize).checked_sub(1);
        cx.notify();
        true
    }

    /// Takes the chosen suggestion, or with `first` the top one.
    pub(super) fn take_suggestion(&mut self, first: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let at = self.suggest.at.or(first.then_some(0)).filter(|_| self.suggest.open);
        let Some(offer) = at.and_then(|i| self.offered(cx).into_iter().nth(i)) else {
            return false;
        };
        self.accept(offer, window, cx);
        true
    }

    fn accept(&mut self, offer: Offer, window: &mut Window, cx: &mut Context<Self>) {
        let word = self.word(cx);
        let (before, after) = (self.draft[..word.start].to_string(), self.draft[word.end..].to_string());
        // a key is written last, where the field puts the cursor
        let rest = joined(before.trim_end(), after.trim_start());
        self.set_draft(joined(&rest, &offer.insert), window, cx);
        if !offer.is_key() {
            self.finish(true, window, cx);
            self.apply_text(cx);
        }
        self.open_suggestions(offer.is_key(), cx);
    }

    pub(super) fn suggestions(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let focused = self.input.as_ref()?.read(cx).focus_handle(cx).is_focused(window);
        if !self.suggest.open || !focused {
            return None;
        }
        let t = theme(cx);
        let word = &self.draft[self.word(cx)];
        let offers = self.offered(cx);
        let (_, key, typed) = asked(word);
        let looks = key.is_some_and(|k| field_of(k).is_some()) || typed.len() >= 2;
        let missing = wanted(word).iter().any(|f| !self.suggest.counts.contains_key(f));
        let waiting = looks && missing;
        if offers.is_empty() && !waiting {
            return None;
        }
        let keys = offers.first().is_some_and(Offer::is_key);
        let rows = offers.into_iter().enumerate().map(|(i, offer)| {
            let picked = offer.clone();
            option(("logs-suggestion", i), self.suggest.at == Some(i), cx)
                .child(
                    div()
                        .flex_shrink_0()
                        .w(rem_px(NAME_WIDTH))
                        .when(offer.is_key(), |d| {
                            d.font_weight(t.weight_medium).child(offer.name.clone())
                        })
                        .when(!offer.is_key(), |d| d.text_color(t.text_secondary).child(offer.key)),
                )
                .when(!offer.is_key(), |d| {
                    d.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(SharedString::from(model::plain(&offer.name))),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(t.text_secondary)
                        .child(offer.detail),
                )
                .children(offer.count.map(|n| {
                    div()
                        .flex_shrink_0()
                        .text_color(t.text_secondary)
                        .font_features(t.numbers.clone())
                        .child(thousands(n))
                }))
                .on_click(cx.listener(move |this, _, window, cx| this.accept(picked.clone(), window, cx)))
        });
        let foot = match (waiting, keys) {
            (true, _) => Some(COUNTING),
            (_, true) => Some("Put - in front to hide what matches"),
            _ => None,
        };
        let list = dropdown(t)
            // a press here must not take the focus from the field
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .children(rows)
            .children(foot.map(|text| caption(text, cx).px(rem_px(8.)).py(rem_px(4.))));
        let under = div().absolute().top(relative(1.)).left_0().right_0().pt(rem_px(4.));
        Some(under.child(deferred(list).with_priority(1)).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::super::testing::{entries, open, shown};
    use super::*;

    fn offered(word: &str, rough: bool) -> Vec<Offer> {
        let of = |values: &[(&str, u64)]| -> Values {
            let value = |(v, count): &(&str, u64)| Value {
                value: v.to_string(),
                count: *count,
            };
            values.iter().map(value).collect::<Vec<_>>().into()
        };
        let counts = HashMap::from([
            (Field::App, of(&[("my-ssh-agent", 90), ("sshd", 40), ("web app", 2)])),
            (Field::Unit, of(&[("sshd.service", 50)])),
            (Field::User, of(&[("root", 7)])),
            (Field::Priority, of(&[("info", 100), ("err", 3), ("crit", 2)])),
        ]);
        let tz = TimeZone::UTC;
        let known = Known {
            counts: &counts,
            rough,
            categories: vec![(Category::Kernel, 5)],
            boots: vec![(0, "today".into()), (1, "yesterday".into())],
            files: vec![
                ("/var/log/nginx/access.log".into(), "nginx".into()),
                ("/var/log/pacman.log".into(), "pacman".into()),
            ],
            tz: &tz,
        };
        offers(word, &known)
    }

    fn inserts(word: &str) -> Vec<String> {
        offered(word, false).into_iter().map(|o| o.insert).collect()
    }

    #[test]
    fn a_word_is_met_with_keys_then_with_values() {
        assert_eq!(offered("", false).len(), MOST, "an empty field shows what can be asked");
        assert_eq!(inserts("us"), ["user:"]);
        assert_eq!(inserts("-us"), ["-user:"], "hiding is offered the same way");
        assert_eq!(
            inserts("app:ssh"),
            ["app:sshd", "app:my-ssh-agent"],
            "what begins with it comes first"
        );
        assert_eq!(
            inserts("-app:web"),
            ["-app:\"web app\""],
            "a value with a space stays one value"
        );
        assert_eq!(inserts("ssh")[0], "app:my-ssh-agent", "a plain word finds values too");
        assert_eq!(inserts("cat:ker"), ["cat:kernel"]);
        assert_eq!(inserts("boot:-"), ["boot:-1"]);
        assert!(
            inserts("pid:").is_empty(),
            "nothing is made up for a key without a list"
        );
    }

    #[test]
    fn a_log_file_is_found_by_its_program_and_never_offered_for_hiding() {
        assert_eq!(inserts("file:ngi"), ["file:/var/log/nginx/access.log"]);
        assert_eq!(inserts("file:jour"), ["file:journal"], "to have the journal beside it");
        assert!(inserts("-file:").is_empty());
    }

    #[test]
    fn a_level_counts_everything_worse_as_its_filter_does() {
        let levels = offered("prio:", false);
        let of = |name: &str| levels.iter().find(|o| o.name == name).and_then(|o| o.count);
        assert_eq!((of("crit"), of("err"), of("info")), (Some(2), Some(5), Some(105)));
    }

    #[test]
    fn a_count_that_would_be_wrong_is_not_shown() {
        assert!(offered("app:", true).iter().all(|o| o.count.is_none()));
    }

    #[gpui::test]
    fn a_taken_suggestion_is_a_chip_that_shows_its_count(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        logs.update_in(cx, |l, window, cx| {
            let input = l.input.clone().unwrap();
            input.update(cx, |i, cx| i.focus(window, cx));
            l.set_draft("app:".into(), window, cx);
            l.open_suggestions(true, cx);
        });
        cx.run_until_parked();
        let first = logs.update(cx, |l, cx| l.offered(cx)[0].clone());
        logs.update_in(cx, |l, window, cx| {
            assert!(
                !l.take_suggestion(false, window, cx),
                "Enter alone keeps what was typed"
            );
            assert!(l.take_suggestion(true, window, cx));
            assert_eq!((l.chips.as_str(), l.draft.as_str()), (first.insert.as_str(), ""));
        });
        assert_eq!(Some(shown(&logs, cx)), first.count);
    }
}
