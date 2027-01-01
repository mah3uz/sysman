use std::cmp::Ordering;

use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use schema::helper::Request;
use schema::zypper::{Answer, What};

use super::{Action, Change, Manager, Transaction, order};

const GAP_US: u64 = 600_000_000;
/// The helper knows no time zone, and a transaction is wanted whole that began before the time asked for.
const MARGIN_US: u64 = 86_400_000_000;

pub enum Zypp {
    Command(String),
    Change(Change),
}

/// The history's commands and changes with their times, and the time of its first line.
pub fn zypp_entries(answer: Answer, tz: &TimeZone) -> (Vec<(u64, Zypp)>, Option<u64>) {
    let us = |at: &str| {
        let t = tz.to_timestamp(at.parse::<DateTime>().ok()?).ok()?;
        u64::try_from(t.as_microsecond()).ok()
    };
    let change = |action, name, old, new| Zypp::Change(Change { action, name, old, new });
    let entry = |what| match what {
        What::Command { line } => Zypp::Command(line),
        What::Install { name, version, old } => {
            let what = match old.as_deref().map(|old| order(&version, old)) {
                Some(Ordering::Less) => Action::Downgraded,
                Some(Ordering::Equal) => Action::Reinstalled,
                Some(Ordering::Greater) => Action::Upgraded,
                None => Action::Installed,
            };
            change(what, name, old, Some(version))
        }
        What::Remove { name, version } => change(Action::Removed, name, Some(version), None),
    };
    let first = answer.first.as_deref().and_then(us);
    let entries = answer.entries.into_iter();
    (
        entries.filter_map(|e| Some((us(&e.at)?, entry(e.what)))).collect(),
        first,
    )
}

pub fn zypp_request(since_us: u64, tz: &TimeZone) -> Request {
    let from = i64::try_from(since_us.saturating_sub(MARGIN_US)).ok();
    let from = from.and_then(|us| jiff::Timestamp::from_microsecond(us).ok());
    Request::Zypper {
        since: from.map(|t| t.to_zoned(tz.clone()).strftime("%Y-%m-%d %H:%M:%S").to_string()),
    }
}

pub(super) fn parse_zypp(texts: &[String], tz: &TimeZone) -> Vec<Transaction> {
    transactions(zypp_entries(Answer::of(texts.iter().flat_map(|t| t.lines())), tz).0)
}

pub(super) fn transactions(entries: Vec<(u64, Zypp)>) -> Vec<Transaction> {
    let mut out = Vec::new();
    let mut current: Option<Transaction> = None;
    for (us, line) in entries {
        match line {
            Zypp::Command(command) => {
                out.extend(current.take());
                let mut tx = Transaction::new(Manager::Zypp, us);
                tx.command = Some(command);
                current = Some(tx);
            }
            Zypp::Change(change) => {
                // installs by other programs write no command line, so a long pause starts a new one
                if current
                    .as_ref()
                    .is_some_and(|c| !c.changes.is_empty() && us.saturating_sub(c.end_us) > GAP_US)
                {
                    out.extend(current.take());
                }
                let tx = current.get_or_insert_with(|| Transaction::new(Manager::Zypp, us));
                tx.end_us = tx.end_us.max(us);
                tx.changes.push(change);
            }
        }
    }
    out.extend(current);
    out.retain(|t| !t.changes.is_empty());
    out
}
