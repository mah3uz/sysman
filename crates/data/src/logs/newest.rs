use anyhow::Result;
use journal::Entry;
use journal::categories::INDEX_FIELDS;
use journal::reader::{Boot, Filter};

use super::files::{self, FileRead, Files};
use super::index::{Coverage, Index};
use super::query::{BootRef, Query};
use super::scan::{Builder, UNIT_FIELDS};

const CHUNK: usize = 512;
const LATE_EVERY: usize = 64;

/// The boots `boot:` asks for, of those the journal holds.
pub fn boots_asked<'a>(query: &Query, boots: &'a [Boot]) -> Vec<&'a Boot> {
    let asked = |b: &BootRef| match b {
        BootRef::Back(n) => boots.len().checked_sub(*n as usize + 1).map(|i| &boots[i]),
        BootRef::Id(id) => boots.iter().find(|b| b.id == *id),
    };
    query.only.boots.iter().filter_map(asked).collect()
}

/// What the journal may leave unread. It lets through more than the query shows, never less.
pub fn narrowed(query: &Query, boots: &[Boot]) -> Filter {
    let c = &query.only;
    let mut f = Filter::default().any(
        boots_asked(query, boots)
            .into_iter()
            .map(|b| ("_BOOT_ID", b.id.clone())),
    );
    let units: Vec<&str> = c
        .units
        .iter()
        .map(|u| u.strip_suffix(".service").unwrap_or(u))
        .collect();
    if !units.contains(&"unknown") {
        let fields = UNIT_FIELDS.iter().copied().chain(["SYSLOG_IDENTIFIER", "_COMM"]);
        let mut terms: Vec<(&str, String)> = fields
            .flat_map(|field| {
                units
                    .iter()
                    .flat_map(move |u| [(field, format!("{u}.service")), (field, u.to_string())])
            })
            .collect();
        if units.contains(&"kernel") {
            terms.push(("_TRANSPORT", "kernel".into()));
        }
        f = f.any(terms);
    }
    f = f.any(c.sources.iter().map(|s| ("SYSLOG_IDENTIFIER", s.clone())));
    if let Some(p) = c.max_priority.filter(|p| *p < 6) {
        f = f.any((0..=p).map(|n| ("PRIORITY", n.to_string())));
    }
    for (name, _) in &c.fields {
        f = f.any(c.fields.iter().filter(|(n, _)| n == name).cloned());
    }
    f
}

/// The fields an entry needs for the query to be asked of it and for a line to be told.
pub fn fields(query: &Query) -> Vec<&str> {
    let mut out: Vec<&str> = INDEX_FIELDS.iter().copied().chain(["__CURSOR"]).collect();
    let named = query.only.fields.iter().chain(&query.not.fields);
    out.extend(named.map(|(n, _)| n.as_str()));
    out.sort_unstable();
    out.dedup();
    out
}

/// The lines of the files the query names with `file:`.
pub fn file_lines(query: &Query, from_us: u64, to_us: u64) -> (Vec<Entry>, Vec<FileRead>) {
    let asked = Files::asked(&query.only.files, 1);
    let (held, _, reads) = files::read(&asked, (from_us, to_us), || false);
    (held.iter().map(|h| h.entry()).collect(), reads)
}

/// Which of `entries` the query shows, by the rules of the list.
fn matching(query: &Query, boots: &[Boot], entries: &[Entry]) -> Vec<u32> {
    let mut builder = Builder::default();
    entries.iter().for_each(|e| builder.add_entry(e));
    let mut index = Index::default();
    index.begin(boots.to_vec(), String::new(), Coverage::default());
    index.append(builder.take());
    let wanted = &query.only.fields;
    let has = |e: &Entry| {
        wanted
            .iter()
            .all(|(name, _)| wanted.iter().any(|(n, v)| n == name && e.get(n) == Some(v)))
    };
    let hits: Option<Vec<u32>> = query.search().map(|spec| {
        let found = (0..).zip(entries).filter(|(_, e)| spec.matches(e) && has(e));
        found.map(|(i, _)| i).collect()
    });
    index.chosen(query, hits.as_deref(), 0..entries.len() as u32)
}

/// Gives `each` what the query shows from `from_us` to `to_us`, the newest first. `next` steps the journal back
/// from `to_us`. Returns how far back it got when `late` ended it before `from_us`.
pub fn newest_first(
    query: &Query,
    boots: &[Boot],
    (from_us, to_us): (u64, u64),
    mut next: impl FnMut() -> Result<Option<Entry>>,
    mut lines: Vec<Entry>,
    late: impl Fn() -> bool,
    mut each: impl FnMut(&Entry),
) -> Result<Option<u64>> {
    lines.sort_by_key(|e| e.t_us);
    let mut in_journal = Files::asked(&query.only.files, 1).journal;
    let mut ahead: Option<Entry> = None;
    let mut read_to = to_us;
    loop {
        let mut chunk = Vec::with_capacity(CHUNK);
        while chunk.len() < CHUNK {
            while in_journal && ahead.is_none() {
                match next()? {
                    Some(e) if e.t_us > to_us => {}
                    Some(e) if e.t_us >= from_us => ahead = Some(e),
                    _ => in_journal = false,
                }
                if late() {
                    break;
                }
            }
            let line_next = lines
                .last()
                .is_some_and(|l| ahead.as_ref().is_none_or(|a| l.t_us > a.t_us));
            let Some(e) = (if line_next { lines.pop() } else { ahead.take() }) else {
                break;
            };
            chunk.push(e);
            if chunk.len().is_multiple_of(LATE_EVERY) && late() {
                break;
            }
        }
        let Some(oldest) = chunk.last() else {
            return Ok((in_journal && late()).then_some(read_to));
        };
        read_to = oldest.t_us;
        for i in matching(query, boots, &chunk) {
            each(&chunk[i as usize]);
        }
        if late() && (in_journal || ahead.is_some() || !lines.is_empty()) {
            return Ok(Some(read_to));
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::tz::TimeZone;

    use super::*;
    use crate::logs::scan::fake::entry;

    fn lets_through(filter: &Filter, e: &Entry) -> bool {
        let group = |g: &Vec<(String, String)>| g.is_empty() || g.iter().any(|(f, v)| e.get(f) == Some(v));
        filter.0.iter().all(group)
    }

    #[test]
    fn the_journal_is_never_told_to_leave_out_what_the_query_shows() {
        let entries = [
            entry(1, 3, "kernel", "a", &[("_TRANSPORT", "kernel")]),
            entry(2, 3, "sshd", "b", &[("_SYSTEMD_UNIT", "sshd.service")]),
            entry(3, 3, "other", "c", &[("_COMM", "sshd")]),
            entry(
                4,
                3,
                "systemd",
                "d",
                &[("_PID", "1"), ("_UID", "0"), ("UNIT", "sshd.service")],
            ),
        ];
        for text in [
            "unit:kernel",
            "unit:sshd",
            "unit:sshd.service prio:err",
            "source:sshd",
            "_COMM=sshd",
        ] {
            let query = Query::parse(text, 0, &TimeZone::UTC);
            let shown = matching(&query, &[], &entries);
            assert!(!shown.is_empty(), "{text}");
            let filter = narrowed(&query, &[]);
            for i in shown {
                assert!(lets_through(&filter, &entries[i as usize]), "{text}: entry {i}");
            }
        }
    }
}
