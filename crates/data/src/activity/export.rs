use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use super::{Activity, Ended, Lane, LaneKind, SpanKind, Why};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text,
    JsonLines,
}

impl LaneKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::SignIns => "sign-ins",
            Self::Rights => "administrator rights",
            Self::Programs => "programs",
            Self::Connections => "connections",
            Self::Accounts => "accounts",
            Self::Crashes => "crashes",
            Self::Packages => "packages",
        }
    }
}

impl SpanKind {
    fn name(self) -> &'static str {
        match self {
            Self::Off => "computer off",
            Self::Asleep => "computer asleep",
            Self::NotRecorded => "nothing recorded",
        }
    }
}

fn how(ended: Ended) -> String {
    match ended {
        Ended::Ok => "exited 0".into(),
        Ended::Code(code) => format!("exited {code}"),
        Ended::Signal(signal) => format!("ended by signal {signal}"),
        Ended::Failed => "failed".into(),
        Ended::Refused => "refused".into(),
    }
}

fn why(why: &Why, at: &impl Fn(i64) -> String) -> String {
    match why {
        Why::Off => "recording is off".into(),
        Why::Starting => "recording is starting".into(),
        Why::Paused => "recording is paused, the disk is nearly full".into(),
        Why::Unsupported(reason) => format!("this kernel does not report programs starting: {reason}"),
        Why::Failed(reason) => format!("recording failed: {reason}"),
        Why::CollectorSilent => "the collector did not answer and nothing is stored".into(),
        Why::TooOld => "the collector is too old to record this".into(),
        Why::NeverRecorded => "nothing of this kind was ever recorded".into(),
        Why::NotKept(since) => format!("not kept that long, the records begin {}", at(*since)),
        Why::OwnJournalOnly => "only your own journal may be read".into(),
        Why::ReadOnlyFrom(from) => format!("too many lines, read from {} only", at(*from)),
        Why::Unreadable(reason) => format!("could not be read: {reason}"),
        Why::NotForSubject => "not recorded for this kind of subject".into(),
        Why::SubjectPartly => "only partly recorded for this subject".into(),
    }
}

fn state(lane: &Lane, at: &impl Fn(i64) -> String) -> String {
    let mut parts = vec![format!("{} recorded", lane.total)];
    parts.extend(lane.since.map(|since| format!("records since {}", at(since))));
    parts.extend(lane.limit.as_ref().map(|l| why(l, at)));
    if lane.hourly_only {
        parts.push("for some of this time only hourly counts".into());
    }
    if let Some(l) = lane.missed {
        parts.push(format!(
            "missed since the collector started: {} reports, {} records, {} without a name, {} hidden",
            l.events, l.records, l.nameless, l.hidden
        ));
    }
    parts.join(", ")
}

/// The whole of what was read, as text for a person or as one JSON object a line.
pub fn export(activity: &Activity, format: Format, tz: &TimeZone) -> String {
    let time = |us: i64, pattern: &str| {
        Timestamp::from_microsecond(us).map_or_else(
            |_| us.to_string(),
            |t| t.to_zoned(tz.clone()).strftime(pattern).to_string(),
        )
    };
    let at = |us: i64| time(us, "%Y-%m-%d %H:%M:%S%.3f %:z");
    let second = |s: i64| time(s * super::US, "%Y-%m-%d %H:%M:%S %:z");
    let mut lines: Vec<(i64, String)> = Vec::new();
    let mut head = Vec::new();
    let text = format == Format::Text;
    let line = |value: Value, plain: String| if text { plain } else { value.to_string() };
    head.push(line(
        json!({"from": second(activity.from), "to": second(activity.to)}),
        format!("Activity from {} to {}", second(activity.from), second(activity.to)),
    ));
    for lane in &activity.lanes {
        let name = lane.kind.name();
        let said = state(lane, &second);
        head.push(line(json!({"lane": name, "state": said}), format!("{name}: {said}")));
        for m in &lane.marks {
            let ended = m.ended.map(how);
            let mut plain = format!("{}  {name}  {}", at(m.t_us), m.title);
            if !m.detail.is_empty() {
                plain = format!("{plain}: {}", m.detail);
            }
            plain.extend(ended.iter().map(|e| format!(" [{e}]")));
            plain.extend(m.end_us.iter().map(|&end| format!(" until {}", at(end))));
            let value = json!({
                "lane": name, "time": at(m.t_us), "end": m.end_us.map(at), "title": m.title,
                "detail": m.detail, "ended": ended, "count": m.count, "unit": m.leads.unit,
                "pid": m.leads.process.map(|p| p.0),
            });
            lines.push((m.t_us, line(value, plain)));
        }
        for s in lane
            .folded
            .iter()
            .flat_map(|f| f.slices.iter().map(move |s| (f.slice_s, s)))
        {
            let (width, s) = s;
            let value =
                json!({"lane": name, "time": at(s.t_us), "seconds": width, "count": s.count, "failed": s.failed});
            let plain = format!(
                "{}  {name}  {} counted in {width} s, {} of them failed",
                at(s.t_us),
                s.count,
                s.failed
            );
            lines.push((s.t_us, line(value, plain)));
        }
    }
    for span in &activity.spans {
        let value = json!({"time": at(span.from_us), "end": at(span.to_us), "span": span.kind.name()});
        let plain = format!("{}  {} until {}", at(span.from_us), span.kind.name(), at(span.to_us));
        lines.push((span.from_us, line(value, plain)));
    }
    lines.sort_by_key(|l| l.0);
    let mut out = String::new();
    for l in head.into_iter().chain(lines.into_iter().map(|l| l.1)) {
        out.push_str(&l);
        out.push('\n');
    }
    out
}
