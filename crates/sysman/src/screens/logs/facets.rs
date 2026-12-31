use crate::ui::widgets::rows::menu_by_key;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, AppContext, ClickEvent, Context, Entity, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, Window, div,
};
use gpui_component::Sizable;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::ContextMenuExt;
use gpui_component::tooltip::Tooltip;

use super::menu::{Choice, Verb, choice_menu};
use super::model::{FACETS_KEY, FacetsPref, thousands};
use super::{Key, Logs, chips};
use crate::data::logs::{Count, Field, Part, Query, Scan, Search, Top, group_name, tokens, user_name};
use crate::data::prefs::prefs;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::sidebar_list::{fold, item_count, item_note, more, value_item};

const FACETS: [Field; 5] = [Field::Unit, Field::App, Field::User, Field::Group, Field::Exe];
const TOP: usize = 10;
const LISTED: usize = 50;
/// While entries keep arriving, the values are counted again only this often.
const AGAIN: Duration = Duration::from_secs(2);
pub(super) const COUNTING: &str = "counting…";

/// What clicking a value would show, under every other condition of the query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Value {
    pub value: String,
    pub count: u64,
}

pub(super) type Values = Arc<Vec<Value>>;

pub(super) fn key_of(field: Field) -> &'static str {
    match field {
        Field::Unit => "unit",
        Field::App => "app",
        Field::Exe => "exe",
        Field::User => "user",
        Field::Group => "group",
        Field::Source => "source",
        Field::Priority => "prio",
        Field::Category => "cat",
    }
}

pub(super) fn title(field: Field) -> &'static str {
    match field {
        Field::Unit => "Unit",
        Field::App => "App",
        Field::Exe => "Executable",
        Field::User => "User",
        Field::Group => "Group",
        Field::Source => "Source",
        Field::Priority => "Level",
        Field::Category => "Category",
    }
}

/// Counts every value of `field`. Reads the whole index, so call it from a background task.
pub(super) fn count(scan: &Scan, search: Option<&Search>, q: &Query, field: Field) -> Values {
    let top = top(scan, search, q, field);
    let value = |c: Count| Value {
        count: c.by_priority.total().into(),
        value: c.value,
    };
    Arc::new(top.values.into_iter().map(value).collect())
}

/// The query without what it asks of `field`, so a chosen value stays beside the others.
pub(super) fn beside(q: &Query, field: Field) -> Query {
    let mut q = q.clone();
    match field {
        Field::Unit => q.only.units.clear(),
        Field::App => q.only.apps.clear(),
        Field::Exe => q.only.exes.clear(),
        Field::User => q.only.users.clear(),
        Field::Group => q.only.groups.clear(),
        Field::Source => q.only.sources.clear(),
        Field::Priority => q.only.max_priority = None,
        Field::Category => q.only.categories.clear(),
    }
    q
}

/// Every value of `field` with its entries, by name.
pub(super) fn top(scan: &Scan, search: Option<&Search>, q: &Query, field: Field) -> Top {
    let hits = search.map(|s| s.hits().clone());
    let q = beside(q, field);
    let mut top = scan.index().top(field, &q, hits.as_deref(), usize::MAX);
    for c in &mut top.values {
        let name = match field {
            Field::User => c.value.parse().ok().and_then(user_name),
            Field::Group => c.value.parse().ok().and_then(group_name),
            _ => None,
        };
        if let Some(name) = name {
            c.value = name;
        }
    }
    top
}

struct Counted {
    key: Key,
    at: Instant,
    values: Values,
}

pub(super) struct Facets {
    open: HashSet<Field>,
    counted: HashMap<Field, Counted>,
    counting: bool,
    /// The group shown whole, with its search.
    whole: Option<(Field, Entity<InputState>)>,
}

impl Facets {
    pub fn load(pref: &FacetsPref) -> Facets {
        let open = FACETS.into_iter().filter(|f| pref.open.iter().any(|k| k == key_of(*f)));
        Facets {
            open: open.collect(),
            counted: HashMap::new(),
            counting: false,
            whole: None,
        }
    }

    pub fn search(&self) -> Option<&Entity<InputState>> {
        self.whole.as_ref().map(|(_, input)| input)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Row {
    value: String,
    /// Not given for a hidden value.
    count: Option<u64>,
    /// Set when the query names it: whether it hides it.
    named: Option<bool>,
}

/// What the query names first, then the most frequent of the rest; and how many are left out.
fn listed(
    values: &[Value],
    named: Vec<(bool, String)>,
    find: &str,
    most: usize,
    same: impl Fn(&str, &str) -> bool,
) -> (Vec<Row>, usize) {
    let find = find.trim().to_lowercase();
    let count = |v: &str| values.iter().find(|x| same(&x.value, v)).map(|x| x.count);
    let mut rows: Vec<Row> = named
        .into_iter()
        .map(|(not, value)| Row {
            count: (!not).then(|| count(&value).unwrap_or(0)),
            value,
            named: Some(not),
        })
        .collect();
    let first = rows.len();
    let other = |v: &&Value| !rows[..first].iter().any(|r| same(&r.value, &v.value));
    let found = values.iter().filter(other);
    let found: Vec<&Value> = found
        .filter(|v| find.is_empty() || v.value.to_lowercase().contains(&find))
        .collect();
    let shown = most.saturating_sub(first).min(found.len());
    let left = found.len() - shown;
    let row = |v: &&Value| Row {
        value: v.value.clone(),
        count: Some(v.count),
        named: None,
    };
    let more: Vec<Row> = found[..shown].iter().map(row).collect();
    rows.extend(more);
    (rows, left)
}

impl Logs {
    /// Counts the open groups again when what they counted has changed.
    pub(super) fn count_facets(&mut self, cx: &mut Context<Self>) {
        let key = self.view.key;
        if self.facets.counting || !key.settled || self.stale() || key.query != self.query_gen {
            return;
        }
        let asked = |k: &Key| (k.scan, k.query, k.dropped);
        let mut wait = None;
        let wanted: Vec<Field> = FACETS
            .into_iter()
            .filter(|f| self.facets.open.contains(f))
            .filter(|f| match self.facets.counted.get(f) {
                Some(c) if c.key == key => false,
                Some(c) if asked(&c.key) == asked(&key) && c.at.elapsed() < AGAIN => {
                    wait = Some(AGAIN - c.at.elapsed());
                    false
                }
                _ => true,
            })
            .collect();
        if wanted.is_empty() && wait.is_none() {
            return;
        }
        self.facets.counting = true;
        let (scan, search, query) = (self.scan.clone(), self.search.clone(), self.query.clone());
        let executor = cx.background_executor().clone();
        let task = cx.background_executor().spawn(async move {
            if let Some(wait) = wait.filter(|_| wanted.is_empty()) {
                executor.timer(wait).await;
            }
            let count = |f: Field| (f, count(&scan, search.as_deref(), &query, f));
            wanted.into_iter().map(count).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let counted = task.await;
            this.update(cx, |this, cx| {
                let at = Instant::now();
                let counted = counted.into_iter().map(|(f, values)| (f, Counted { key, at, values }));
                this.facets.counted.extend(counted);
                this.facets.counting = false;
                this.count_facets(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether counts on screen are of the scan and query asked for, or still to come.
    pub(super) fn counting(&self) -> bool {
        !self.view.key.settled || self.stale() || self.searching().is_some()
    }

    fn toggle_facet(&mut self, field: Field, cx: &mut Context<Self>) {
        if !self.facets.open.remove(&field) {
            self.facets.open.insert(field);
        }
        self.facets.whole.take_if(|(f, _)| *f == field);
        let open = FACETS.into_iter().filter(|f| self.facets.open.contains(f));
        let pref = FacetsPref {
            open: open.map(|f| key_of(f).to_string()).collect(),
        };
        prefs()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set(FACETS_KEY, &pref);
        self.count_facets(cx);
        cx.notify();
    }

    fn show_whole(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        let hint = format!("Find in {}", title(field).to_lowercase());
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        cx.subscribe(&input, |_, _, _: &InputEvent, cx| cx.notify()).detach();
        input.update(cx, |s, cx| s.focus(window, cx));
        self.facets.whole = Some((field, input));
        cx.notify();
    }

    /// A click on a value: only it, all but it with Alt, or its filter taken out where it is `named`.
    pub(super) fn pick(&mut self, choice: &Choice, named: bool, click: &ClickEvent, cx: &mut Context<Self>) {
        if named {
            let text = chips::dropped(&self.text, &choice.part, &choice.value);
            self.edit(text, cx);
        } else if click.modifiers().alt {
            self.choose(Verb::Hide, choice, cx);
        } else {
            self.choose(Verb::Only, choice, cx);
        }
    }

    pub(super) fn facets(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        FACETS.into_iter().map(|f| self.facet(f, cx)).collect()
    }

    fn facet(&self, field: Field, cx: &Context<Self>) -> AnyElement {
        let (key, part) = (key_of(field), Part::Key(key_of(field)));
        let open = self.facets.open.contains(&field);
        let counted = self.facets.counted.get(&field);
        let waiting = open && (self.counting() || counted.is_none());
        let head = fold(key, title(field), open, waiting.then_some(COUNTING), cx)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_facet(field, cx)));
        let group = div().flex().flex_col().child(head);
        let Some(counted) = counted.filter(|_| open) else {
            return group.into_any_element();
        };
        let whole = self.facets.whole.as_ref().filter(|(f, _)| *f == field).map(|(_, i)| i);
        let find = whole.map(|i| i.read(cx).value().to_string()).unwrap_or_default();
        let named: Vec<(bool, String)> = tokens(&self.text)
            .into_iter()
            .filter(|t| t.part == part && !t.value.is_empty())
            .map(|t| (t.not, t.value))
            .collect();
        let most = if whole.is_some() { LISTED } else { TOP };
        let same = |a: &str, b: &str| self.same(&part, a, b);
        let (rows, left) = listed(&counted.values, named, &find, most, same);
        let empty = rows.is_empty() && !waiting;
        let items: Vec<AnyElement> = rows
            .into_iter()
            .enumerate()
            .map(|(i, row)| {
                let choice = Choice::new(title(field), part.clone(), row.value);
                let named = row.named.is_some();
                let tip = if named {
                    format!("{} · click to take this filter out", choice.value)
                } else {
                    format!("{} · click to show only this, Alt+click to hide it", choice.value)
                };
                let logs = cx.entity().downgrade();
                let count = row.count.filter(|_| !waiting).map(|n| item_count(thousands(n), cx));
                let (picked, offered) = (choice.clone(), choice.clone());
                let hidden = row.named == Some(true);
                menu_by_key(value_item(
                    format!("logs-{key}-{i}"),
                    choice.shown,
                    named && !hidden,
                    hidden,
                    cx,
                ))
                .children(count)
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(cx.listener(move |this, e, _, cx| this.pick(&picked, named, e, cx)))
                .context_menu(move |menu, window, cx| choice_menu(menu, &logs, |_| vec![offered.clone()], window, cx))
                .into_any_element()
            })
            .collect();
        let t = theme(cx);
        let search = whole.map(|input| {
            div()
                .mx(rem_px(8.))
                .mb(rem_px(3.))
                .rounded(rem_px(6.))
                .border_1()
                .border_color(t.control_border)
                .child(Input::new(input).appearance(false).xsmall().cleanable(true))
        });
        let id = |what: &str| gpui::ElementId::Name(format!("logs-{key}-{what}").into());
        let foot = match (whole.is_some(), left) {
            (false, 0) => None,
            (false, _) => {
                let all = more(id("more"), format!("Show {} more", thousands(left as u64)), cx);
                Some(all.on_click(cx.listener(move |this, _, window, cx| this.show_whole(field, window, cx))))
            }
            (true, _) => Some(
                more(id("fewer"), "Show fewer", cx).on_click(cx.listener(|this, _, _, cx| {
                    this.facets.whole = None;
                    cx.notify();
                })),
            ),
        };
        let note = match (empty, whole.is_some(), left) {
            (true, true, _) => Some("Nothing matches".to_string()),
            (true, false, _) => Some("None in these entries".to_string()),
            (_, true, 1..) => Some(format!("{} more; type to narrow", thousands(left as u64))),
            _ => None,
        };
        group
            .children(search)
            .children(items)
            .children(note.map(|n| item_note(n, cx).pl(rem_px(24.))))
            .children(foot.map(|f| f.pl(rem_px(24.))))
            .into_any_element()
    }

    /// Whether two values name the same thing, a user's number and name included.
    pub(super) fn same(&self, part: &Part, a: &str, b: &str) -> bool {
        let name = |v: &str| match (part, v.parse()) {
            (Part::Key("user"), Ok(uid)) => self.person(uid),
            _ => v.to_string(),
        };
        crate::data::logs::same_value(part, &name(a), &name(b))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext};

    use super::super::testing::{entries, open, shown};
    use super::*;

    fn values(of: &[(&str, u64)]) -> Vec<Value> {
        let value = |(v, count): &(&str, u64)| Value {
            value: v.to_string(),
            count: *count,
        };
        of.iter().map(value).collect()
    }

    #[test]
    fn what_the_query_names_is_never_out_of_reach() {
        let all = values(&[("a", 9), ("b", 8), ("c", 7), ("d", 1)]);
        let same = |a: &str, b: &str| a == b;
        let named = vec![
            (false, "d".to_string()),
            (true, "b".to_string()),
            (false, "gone".to_string()),
        ];
        let (rows, left) = listed(&all, named.clone(), "", 4, same);
        let brief: Vec<_> = rows.iter().map(|r| (r.value.as_str(), r.count, r.named)).collect();
        assert_eq!(
            brief,
            [
                ("d", Some(1), Some(false)),
                ("b", None, Some(true)),
                ("gone", Some(0), Some(false)),
                ("a", Some(9), None),
            ],
            "a rare or hidden value can still be clicked away"
        );
        assert_eq!(left, 1, "and nothing is left out without saying so");
        let (rows, _) = listed(&all, named, "C", 50, same);
        assert_eq!(rows.last().map(|r| r.value.as_str()), Some("c"));
    }

    #[gpui::test]
    fn a_facet_count_is_what_its_click_shows(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        for field in FACETS {
            let counted = logs.update(cx, |l, _| count(&l.scan, None, &l.query, field));
            for v in counted.iter() {
                let choice = Choice::new("", Part::Key(key_of(field)), v.value.clone());
                let click = ClickEvent::default();
                logs.update(cx, |l, cx| l.pick(&choice, false, &click, cx));
                assert_eq!(shown(&logs, cx), v.count, "{field:?} {}", v.value);
                logs.update(cx, |l, cx| l.pick(&choice, true, &click, cx));
                logs.update(cx, |l, _| assert_eq!(l.text, "", "a second click takes it out"));
            }
        }
    }

    #[gpui::test]
    fn alt_click_hides_a_value(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        let all = shown(&logs, cx);
        let apps = logs.update(cx, |l, _| count(&l.scan, None, &l.query, Field::App));
        let click = ClickEvent::Mouse(gpui::MouseClickEvent {
            up: gpui::MouseUpEvent {
                modifiers: Modifiers::alt(),
                ..Default::default()
            },
            ..Default::default()
        });
        let choice = Choice::new("", Part::Key("app"), apps[0].value.clone());
        logs.update(cx, |l, cx| l.pick(&choice, false, &click, cx));
        assert_eq!(shown(&logs, cx), all - apps[0].count);
    }
}
