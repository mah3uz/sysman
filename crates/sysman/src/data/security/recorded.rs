//! The account and key changes `sysmand` recorded, put beside what the journal says.

use serde_json::Value;

use super::{Book, Field, Group, Outcome, Part, SECOND, Scope, Span, Text, Time};
use crate::data::events::account_changes;
use crate::data::history::{History, db_path};
use crate::data::logs::{Part as Word, booted_us, now_us, written};

pub const SECOND_ROOT: &str = "Second account with UID 0";
pub const KEY_ADDED: &str = "SSH key added";
const ADDED: &str = "Account added";
const REMOVED: &str = "Account removed";
const JOINED: &str = "Added to a group";
const LEFT: &str = "Removed from a group";
const SAME_US: u64 = 60 * SECOND;

/// Without a history there is nothing to add; the journal's lines stand as they are.
pub fn add(book: &mut Book, scope: &Scope) {
    let (from, to) = match scope.span {
        Span::Range { from_us, to_us } => (from_us, to_us.unwrap_or_else(now_us)),
        Span::Boot(_) => (booted_us(), now_us()),
    };
    let seconds = |us: u64| (us / SECOND) as i64;
    let read = History::open(&db_path()).and_then(|h| account_changes(&h, seconds(from), seconds(to) + 1));
    if let Ok(changes) = read {
        merge(book, &changes);
    }
}

fn merge(book: &mut Book, changes: &[(i64, Value)]) {
    let query = written(false, &Word::Key("cat"), "signins");
    let mut recorded: Vec<Group> = Vec::new();
    for (t, data) in changes {
        let text = |name: &str| data[name].as_str().filter(|v| !v.is_empty());
        let groups: Vec<&str> = data["groups"]
            .as_array()
            .map(|g| g.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let change = match text("change") {
            Some("added") => ADDED.to_string(),
            Some("removed") => REMOVED.to_string(),
            Some("uid0") => SECOND_ROOT.to_string(),
            Some("joined") => JOINED.to_string(),
            Some("left") => LEFT.to_string(),
            Some("key_added") => KEY_ADDED.to_string(),
            Some("key_removed") => "SSH key removed".to_string(),
            _ => match text("what") {
                Some(what) => what.replacen("login", "Login", 1),
                None => continue,
            },
        };
        let Some(account) = text("account") else { continue };
        let t_us = (*t).max(0) as u64 * SECOND;
        let in_groups = match change.as_str() {
            ADDED => Some(JOINED),
            REMOVED => Some(LEFT),
            JOINED => Some(JOINED),
            LEFT => Some(LEFT),
            _ => None,
        };
        // the journal's own line for the same change would list it twice
        for g in book.groups.iter_mut().filter(|g| g.part == Part::Accounts) {
            let is = |field, value: &str| g.get(field).is_some_and(|v| &**v == value);
            let same = is(Field::User, account)
                && ((is(Field::Change, &change) && g.get(Field::Group).is_none())
                    || in_groups.is_some_and(|c| is(Field::Change, c) && groups.iter().any(|n| is(Field::Group, n))));
            if same {
                g.times.retain(|time| time.t_us.abs_diff(t_us) > SAME_US);
            }
        }
        let key = text("fingerprint").map(|f| match text("comment") {
            Some(comment) => format!("{comment} · {f}"),
            None => f.to_string(),
        });
        let group = (!groups.is_empty()).then(|| groups.join(", "));
        let fields = [
            (Field::User, Some(account.to_string())),
            (Field::Change, Some(change)),
            (Field::Group, group),
            (Field::By, text("by").map(str::to_string)),
            (Field::Key, key),
        ];
        let values: Vec<(Field, Text)> = fields
            .into_iter()
            .filter_map(|(f, v)| Some((f, Text::from(v?))))
            .collect();
        let time = Time { t_us, n: 1, wrong: 0 };
        match recorded.iter_mut().find(|g| g.values == values) {
            Some(g) => g.times.push(time),
            None => recorded.push(Group {
                part: Part::Accounts,
                outcome: Outcome::Changed,
                network: None,
                values,
                times: vec![time],
                query: query.clone(),
            }),
        }
    }
    book.groups.retain(|g| !g.times.is_empty());
    book.groups.extend(recorded);
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_change_the_journal_also_tells_is_listed_once_with_the_groups() {
        let journal = |change: &str, group: Option<&str>, t: u64| {
            let mut values = vec![(Field::User, Text::from("bo")), (Field::Change, Text::from(change))];
            values.extend(group.map(|g| (Field::Group, Text::from(g))));
            Group {
                part: Part::Accounts,
                outcome: Outcome::Changed,
                network: None,
                values,
                times: vec![Time {
                    t_us: t * SECOND,
                    n: 1,
                    wrong: 0,
                }],
                query: String::new(),
            }
        };
        let mut book = Book {
            groups: vec![
                journal(ADDED, None, 1000),
                journal(JOINED, Some("wheel"), 1001),
                journal(JOINED, Some("video"), 1001),
                journal("Password changed", None, 1002),
                journal(ADDED, None, 5000),
            ],
            ..Book::default()
        };
        let added = json!({"change": "added", "account": "bo", "groups": ["wheel"], "by": "ana"});
        merge(&mut book, &[(1000, added)]);
        let told: Vec<_> = book
            .groups
            .iter()
            .map(|g| {
                let change = g.get(Field::Change).unwrap().to_string();
                let group = g.get(Field::Group).map(|v| v.to_string());
                (change, group, g.times[0].t_us / SECOND)
            })
            .collect();
        let row = |c: &str, g: Option<&str>, t| (c.to_string(), g.map(str::to_string), t);
        assert_eq!(
            told,
            [
                row(JOINED, Some("video"), 1001),
                row("Password changed", None, 1002),
                row(ADDED, None, 5000),
                row(ADDED, Some("wheel"), 1000),
            ]
        );
    }
}
