use std::sync::atomic::AtomicBool;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use super::{Case, LINE_MAX, Line, State, change, clean, date, lines_of, list, tidy_lines};
use crate::cause::{Again, Thing, again, can_look};
use crate::logs::now_us;

const HOUR_US: u64 = 3_600_000_000;
const WEEK_US: u64 = 7 * 24 * HOUR_US;
const EVERY_US: u64 = HOUR_US;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Watch {
    /// What happened before does not count.
    pub from_us: u64,
    pub until_us: u64,
    /// Up to then sysman has looked.
    pub looked_us: u64,
    /// How much of the time could not be looked at, and why, the last time.
    pub missed_us: u64,
    pub missed_why: Option<String>,
    /// `None` while it is watched.
    pub ended: Option<Ended>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Ended {
    CameBack {
        at_us: u64,
        lines: Vec<Line>,
    },
    StayedAway,
    /// Too little of the time could be looked at to say.
    NotKnown,
}

impl Watch {
    pub fn word(&self) -> &'static str {
        match self.ended {
            None => "watched",
            Some(Ended::CameBack { .. }) => "came back",
            Some(Ended::StayedAway) => "did not come back",
            Some(Ended::NotKnown) => "not known",
        }
    }

    fn is_due(&self, now_us: u64) -> bool {
        // a clock that was set back gives no age
        now_us < self.looked_us || now_us - self.looked_us >= EVERY_US || now_us >= self.until_us
    }

    pub(super) fn tidy(&mut self) {
        self.missed_why = self.missed_why.as_deref().map(|why| clean(why, LINE_MAX));
        if let Some(Ended::CameBack { lines, .. }) = &mut self.ended {
            tidy_lines(lines);
        }
    }

    fn missed(&self) -> String {
        let hours = (self.missed_us + HOUR_US / 2) / HOUR_US;
        let time = match hours {
            0 => return String::new(),
            1 => "An hour".to_owned(),
            2..48 => format!("{hours} hours"),
            _ => format!("{} days", (hours + 12) / 24),
        };
        let why = self
            .missed_why
            .as_ref()
            .map_or_else(String::new, |why| format!(": {why}"));
        format!("{time} of it could not be looked at{why}.")
    }
}

impl Case {
    pub fn can_be_watched(&self) -> bool {
        self.signs.iter().any(|s| can_look(&s.kind, &s.thing))
    }

    /// While sysman still looks for it.
    pub fn watched(&self) -> Option<&Watch> {
        self.watch.as_ref().filter(|w| w.ended.is_none())
    }

    pub fn came_back(&self) -> Option<(u64, &[Line])> {
        match self.watch.as_ref()?.ended.as_ref()? {
            Ended::CameBack { at_us, lines } => Some((*at_us, lines)),
            _ => None,
        }
    }

    /// Whether to tell of it unasked. Whoever wrote since that it did not help knows.
    pub fn came_back_lately(&self, now_us: u64) -> bool {
        let lately = self.came_back().is_some_and(|(at, _)| now_us.abs_diff(at) < WEEK_US);
        lately && self.state != State::DidNotHelp
    }

    pub fn watch_for_a_week(&mut self, now_us: u64) {
        if self.can_be_watched() {
            self.watch = Some(Watch {
                from_us: now_us,
                until_us: now_us.saturating_add(WEEK_US),
                looked_us: now_us,
                ..Watch::default()
            });
        }
    }

    /// What was found before stays.
    pub fn stop_watching(&mut self) {
        self.watch.take_if(|w| w.ended.is_none());
    }

    /// How the watching stands, in a few words, and what else there is to say of it.
    pub fn watch_says(&self, tz: &TimeZone) -> Option<(String, String)> {
        let watch = self.watch.as_ref()?;
        let title = match &watch.ended {
            None => format!("Watched until {}", date(watch.until_us, tz)),
            Some(Ended::CameBack { at_us, .. }) => {
                return Some((format!("Came back on {}", moment(*at_us, tz)), "".into()));
            }
            Some(Ended::StayedAway) => "Did not come back in a week".into(),
            Some(Ended::NotKnown) => "Not known if it came back".into(),
        };
        let mut says = Vec::new();
        if watch.ended.is_none() {
            says.push("sysman looks about once an hour while its window is open.".to_owned());
            if watch.looked_us > watch.from_us {
                says.push(format!("It last looked on {}.", moment(watch.looked_us, tz)));
            }
        }
        says.push(watch.missed());
        let blind = self.signs.iter().filter(|s| !can_look(&s.kind, &s.thing));
        let blind: Vec<&str> = blind.map(|s| s.label.as_str()).collect();
        if !blind.is_empty() {
            says.push(format!("It cannot look for the trouble with {}.", blind.join(", ")));
        }
        says.retain(|s| !s.is_empty());
        Some((title, says.join(" ")))
    }

    fn look(&self, watch: &Watch, cancel: &AtomicBool) -> Watch {
        let signs: Vec<(&str, &Thing)> = self
            .signs
            .iter()
            .filter(|s| can_look(&s.kind, &s.thing))
            .map(|s| (s.kind.as_str(), &s.thing))
            .collect();
        let after_us = self.closed_us.map_or(watch.from_us, |t| t.max(watch.from_us));
        let (now_us, found) = again(&signs, after_us, watch.looked_us, cancel);
        watch.after(now_us, found)
    }
}

impl Watch {
    pub(super) fn after(&self, now_us: u64, found: Vec<Again>) -> Self {
        let mut next = Self {
            looked_us: now_us,
            ..self.clone()
        };
        let from = self.looked_us;
        let whole = now_us.min(self.until_us).saturating_sub(from);
        let (mut back, mut missed) = (None, (0, None));
        for one in found {
            let (us, why) = match one {
                Again::Back { at_us, says, evidence } => {
                    if back.as_ref().is_none_or(|(at, _)| at_us < *at) {
                        back = Some((at_us, lines_of(says.as_deref(), &evidence).collect()));
                    }
                    continue;
                }
                Again::Not { from_us, before } => (from_us.saturating_sub(from).min(whole), before.to_owned()),
                Again::Unseen(why) => (whole, why),
            };
            if us > missed.0 {
                missed = (us, Some(why));
            }
        }
        if let Some((at_us, lines)) = back {
            next.ended = Some(Ended::CameBack { at_us, lines });
            return next;
        }
        next.missed_us = next.missed_us.saturating_add(missed.0);
        next.missed_why = missed.1.or(next.missed_why);
        if now_us >= self.until_us {
            let most = self.until_us.saturating_sub(self.from_us) / 2;
            next.ended = Some(if next.missed_us > most {
                Ended::NotKnown
            } else {
                Ended::StayedAway
            });
        }
        next
    }
}

fn moment(us: u64, tz: &TimeZone) -> String {
    let at = i64::try_from(us)
        .ok()
        .and_then(|us| Timestamp::from_microsecond(us).ok())
        .unwrap_or_default();
    format!("{} at {}", date(us, tz), at.to_zoned(tz.clone()).strftime("%H:%M"))
}

/// Looks at every watched case whose turn it is, one after the other, and says whether any was written. Blocks for
/// up to a minute for each: call it off the UI thread.
pub fn look_due(cancel: &AtomicBool) -> Result<bool, String> {
    let mut written = Ok(false);
    for case in list()?.cases {
        if !case.watched().is_some_and(|w| w.is_due(now_us())) {
            continue;
        }
        written = match look_at(&case, cancel) {
            Ok(_) => written.map(|_| true),
            Err(why) => Err(why),
        };
    }
    written
}

pub(super) fn look_at(case: &Case, cancel: &AtomicBool) -> Result<(), String> {
    let Some(watch) = case.watched() else { return Ok(()) };
    let next = case.look(watch, cancel);
    let put = |now: &mut Case| {
        // stopped, or looked at by someone else, meanwhile
        if now.watched() == Some(watch) {
            now.watch = Some(next);
        }
    };
    change(&case.id, put).map(drop)
}
