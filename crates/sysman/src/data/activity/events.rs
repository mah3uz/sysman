use serde_json::Value;

use super::subject::Who;
use super::{Ask, Gather, Lane, LaneKind, Leads, Mark, Problem, Span, SpanKind, Subject, US, Why, base, called, has};
use crate::data::history::{History, bucket_width};

/// The journal's line and the collector's record of one account change come within this.
const SAME_US: i64 = 60 * US;
/// Finer steps than the collector's own would read as holes.
const GAP_STEP_S: i64 = 120;
const GAP_STEPS_MOST: i64 = 600;
const WITNESS: &str = "/cpu/total_pct";

struct Event {
    t: i64,
    kind: String,
    summary: String,
    data: Value,
}

impl Event {
    fn text(&self, name: &str) -> Option<&str> {
        self.data[name].as_str().filter(|v| !v.is_empty())
    }
}

fn events(history: &History, kinds: &str, before: i64) -> Result<Vec<Event>, Problem> {
    if !has(history, "events")? {
        return Ok(Vec::new());
    }
    let sql = format!("SELECT t, kind, summary, data FROM events WHERE kind IN ({kinds}) AND t < ?1 ORDER BY t");
    let mut stmt = history.conn().prepare(&sql)?;
    let rows = stmt.query_map([before], |r| {
        let data: String = r.get(3)?;
        Ok(Event {
            t: r.get(0)?,
            kind: r.get(1)?,
            summary: r.get(2)?,
            data: serde_json::from_str(&data).unwrap_or_default(),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn since(history: &History) -> Result<Option<i64>, Problem> {
    if !has(history, "events")? {
        return Ok(None);
    }
    Ok(history
        .conn()
        .query_row("SELECT min(t) FROM events", [], |r| r.get(0))?)
}

/// Says from when this lane has records, and keeps a reason already given.
fn say(history: &History, ask: &Ask, lane: &mut Lane) -> Result<(), Problem> {
    lane.since = since(history)?;
    match lane.since {
        None => {
            lane.limit.get_or_insert(Why::NeverRecorded);
        }
        Some(since) if ask.to <= since => lane.limit = Some(Why::NotKept(since)),
        Some(_) => {}
    }
    Ok(())
}

/// The collector's own record of accounts and keys, beside what the journal said.
pub(super) fn add_accounts(history: &History, who: &Who, ask: &Ask, lane: &mut Lane) -> Result<(), Problem> {
    let name = who.user.as_deref();
    let mut found = Vec::new();
    for e in events(history, "'account'", ask.to)? {
        let is = match who.subject {
            Subject::Everything => true,
            Subject::User(_) => e.text("account") == name || e.text("by") == name,
            _ => false,
        };
        if !is || e.t < ask.from {
            continue;
        }
        let listed = !matches!(e.text("change"), Some("uid0" | "key_added" | "key_removed"));
        let account = e.text("account").unwrap_or_default();
        let said = lane
            .marks
            .iter()
            .any(|m| (m.t_us - e.t * US).abs() <= SAME_US && m.detail.split(" · ").next() == Some(account));
        if listed && said {
            continue;
        }
        let detail = [
            e.text("by").map(|by| format!("by {by}")),
            e.text("fingerprint").map(str::to_owned),
        ];
        let detail = detail.into_iter().flatten().collect::<Vec<_>>().join(" · ");
        found.push(Mark::new(e.t * US, &e.summary, detail));
    }
    lane.total += found.len() as u64;
    let room = ask.limits.marks.saturating_sub(lane.marks.len());
    if found.len() > room || lane.folded.is_some() {
        let mut gather = Gather::new(ask.from, ask.to, &ask.limits, 1);
        for m in std::mem::take(&mut lane.marks).into_iter().chain(found) {
            gather.counted(m.t_us, m.count, 0);
        }
        for s in lane.folded.iter().flat_map(|f| &f.slices) {
            gather.counted(s.t_us, s.count, s.failed);
        }
        let folded = gather.lane(LaneKind::Accounts);
        lane.folded = folded.folded;
    } else {
        lane.marks.extend(found);
        lane.marks.sort_by_key(|m| m.t_us);
    }
    if !matches!(who.subject, Subject::Everything | Subject::User(_)) {
        lane.limit.get_or_insert(Why::SubjectPartly);
    }
    if lane.since.is_none() {
        lane.since = since(history)?;
    }
    Ok(())
}

pub(super) fn crashes(history: &History, who: &Who, ask: &Ask) -> Result<Lane, Problem> {
    let mut gather = Gather::new(ask.from, ask.to, &ask.limits, 1);
    for e in events(history, "'crash', 'oom'", ask.to)? {
        // a program's crashes in one boot share a row, from the first to the last
        let last = e.data["last_us"].as_i64().unwrap_or(e.t * US);
        if last < ask.from * US {
            continue;
        }
        let pid = e.data["pid"].as_u64().and_then(|p| u32::try_from(p).ok());
        let unit = e.text("unit");
        let is = match &who.subject {
            Subject::Everything => true,
            Subject::User(uid) => unit == Some(&format!("user@{uid}.service")),
            Subject::Program(program) => {
                let names = [e.text("comm"), e.text("program"), e.text("exe").map(base)];
                names.contains(&Some(base(program))) || e.text("exe") == Some(program)
            }
            Subject::Process { pid: wanted, .. } => {
                pid == Some(*wanted) && last >= who.window.0 && e.t * US < who.window.1
            }
            Subject::Unit(_) | Subject::Session(_) => unit == who.unit.as_deref(),
        };
        if !is {
            continue;
        }
        let count = e.data["count"].as_u64().unwrap_or(1);
        gather.add(e.t * US, count, count, || Mark {
            end_us: (count > 1).then_some(last),
            count,
            ended: Some(super::Ended::Failed),
            leads: Leads {
                process: pid.map(|pid| (pid, e.t)),
                program: match (e.text("comm"), e.text("exe").unwrap_or_default()) {
                    (None, "") => None,
                    (comm, exe) => Some((called(comm.unwrap_or_default(), exe).to_owned(), exe.to_owned())),
                },
                unit: unit.map(str::to_owned),
                ..Leads::default()
            },
            ..Mark::new(e.t * US, &e.summary, e.text("app").or(unit).unwrap_or_default())
        });
    }
    let mut lane = gather.lane(LaneKind::Crashes);
    if matches!(who.subject, Subject::User(_)) {
        lane.limit = Some(Why::SubjectPartly);
    }
    say(history, ask, &mut lane)?;
    Ok(lane)
}

pub(super) fn packages(history: &History, who: &Who, ask: &Ask) -> Result<Lane, Problem> {
    let mut gather = Gather::new(ask.from, ask.to, &ask.limits, 1);
    let for_subject = matches!(
        who.subject,
        Subject::Everything | Subject::User(_) | Subject::Program(_)
    );
    for e in events(history, "'packages'", ask.to)? {
        if e.t < ask.from {
            continue;
        }
        let changed = || {
            e.data["changes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["name"].as_str())
        };
        let is = match &who.subject {
            Subject::Everything => true,
            // written as "name (1000)"
            Subject::User(uid) => e
                .text("requested_by")
                .is_some_and(|by| by.ends_with(&format!("({uid})"))),
            Subject::Program(program) => changed().any(|name| name == base(program)),
            _ => false,
        };
        if !is {
            continue;
        }
        gather.add(e.t * US, 1, 0, || {
            let detail = match e.text("command") {
                Some(command) => journal::redact::line(command),
                None => changed().take(8).collect::<Vec<_>>().join(", "),
            };
            Mark::new(e.t * US, &e.summary, detail)
        });
    }
    let mut lane = gather.lane(LaneKind::Packages);
    if !for_subject {
        lane.limit = Some(Why::NotForSubject);
    }
    say(history, ask, &mut lane)?;
    Ok(lane)
}

/// When the computer was off or asleep, and when nothing was recorded otherwise.
pub(super) fn spans(history: &History, ask: &Ask) -> Result<Vec<Span>, Problem> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let (from, to) = (ask.from, ask.to.min(now));
    let mut known: Vec<(SpanKind, i64, i64)> = Vec::new();
    let (mut off, mut asleep) = (None, None);
    for e in events(history, "'boot', 'boot_end', 'suspend', 'resume'", to)? {
        match e.kind.as_str() {
            "boot_end" => {
                off = Some(e.t);
                // it ended asleep, so it was off from there on
                asleep = asleep.inspect(|&a| known.push((SpanKind::Asleep, a, e.t))).and(None);
            }
            "suspend" => asleep = Some(e.t),
            "resume" => {
                known.extend(asleep.take().map(|a| (SpanKind::Asleep, a, e.t)));
            }
            _ => {
                known.extend(off.take().map(|o| (SpanKind::Off, o, e.t)));
                asleep = None;
            }
        }
    }
    known.extend(off.map(|o| (SpanKind::Off, o, to)));
    known.extend(asleep.map(|a| (SpanKind::Asleep, a, to)));
    known.retain_mut(|(_, a, b)| {
        (*a, *b) = ((*a).max(from), (*b).min(to));
        a < b
    });
    known.sort_by_key(|s| s.1);

    let mut gaps = Vec::new();
    if from < to {
        let buckets = ((to - from) / GAP_STEP_S).clamp(1, GAP_STEPS_MOST) as u32;
        let seen = history.series(WITNESS, from, to, buckets).map_err(super::failed)?;
        // old time may be kept only in wider steps than the span asks for
        let step = seen.windows(2).map(|w| w[1].t - w[0].t).min().unwrap_or(0);
        let width = bucket_width(from, to, buckets).max(step).max(GAP_STEP_S);
        let mut covered = from;
        for bucket in seen {
            if bucket.t - covered >= width {
                gaps.push((covered, bucket.t));
            }
            covered = covered.max(bucket.t + width);
        }
        if to - covered >= width {
            gaps.push((covered, to));
        }
    }
    // what is already explained is not said a second time
    let mut unrecorded = Vec::new();
    for (mut a, b) in gaps {
        for &(_, from, to) in &known {
            if to <= a || from >= b {
                continue;
            }
            if from - a >= GAP_STEP_S {
                unrecorded.push((SpanKind::NotRecorded, a, from));
            }
            a = to;
        }
        if b - a >= GAP_STEP_S {
            unrecorded.push((SpanKind::NotRecorded, a, b));
        }
    }
    known.extend(unrecorded);
    known.sort_by_key(|s| s.1);
    Ok(known
        .into_iter()
        .map(|(kind, a, b)| Span {
            kind,
            from_us: a * US,
            to_us: b * US,
        })
        .collect())
}
