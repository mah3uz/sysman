use jiff::tz::TimeZone;

use super::{Case, State, date, list, signs_of};
use crate::cause::{Answer, Problem};

const SAME: u32 = 10;
const OTHER_THING: u32 = 1;
// Of another thing these say nothing about what was wrong: any two programs write errors.
const ONLY_OF_ITS_THING: [Problem; 3] = [Problem::LogErrors, Problem::Message, Problem::Changed];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub id: String,
    pub title: String,
    pub state: State,
    pub opened_us: u64,
    /// The same trouble with the same thing; else the same kind of trouble with another one.
    pub same_thing: bool,
    /// The thing of the old case that matched.
    pub label: String,
    pub helped: Option<String>,
    /// One sentence to show. It quotes words that a person or an assistant wrote.
    pub said: String,
    score: u32,
}

fn told(case: Case, score: u32, same_thing: bool, label: String, tz: &TimeZone) -> Match {
    let start = if same_thing {
        "Looked like this".into()
    } else {
        format!("The same kind of trouble was with {label}")
    };
    let helped = case.helped().map(str::to_owned);
    let what = match (&helped, case.state) {
        (Some(what), _) => format!("\"{}\" helped", what.replace('"', "'")),
        (None, State::DidNotHelp) => "what was tried then did not help".into(),
        (None, _) => "it is not noted what helped".into(),
    };
    Match {
        said: format!("{start} on {}; {what}.", date(case.opened_us, tz)),
        helped,
        id: case.id,
        title: case.title,
        state: case.state,
        opened_us: case.opened_us,
        same_thing,
        label,
        score,
    }
}

pub(super) fn among(answer: &Answer, cases: Vec<Case>, tz: &TimeZone) -> Vec<Match> {
    let signs = signs_of(answer);
    let mut all: Vec<Match> = cases
        .into_iter()
        .filter_map(|case| {
            let mut score = 0;
            let mut best: Option<(u32, String)> = None;
            for new in &signs {
                let found = case.signs.iter().filter(|old| old.kind == new.kind).filter_map(|old| {
                    let same = old.thing == new.thing;
                    let other = !ONLY_OF_ITS_THING.iter().any(|p| p.name() == new.kind);
                    let worth = if same { SAME } else { OTHER_THING };
                    (same || other).then(|| (worth, old.label.clone()))
                });
                if let Some((worth, label)) = found.max_by_key(|f| f.0) {
                    score += worth;
                    if best.as_ref().is_none_or(|b| worth > b.0) {
                        best = Some((worth, label));
                    }
                }
            }
            let (worth, label) = best?;
            Some(told(case, score, worth == SAME, label, tz))
        })
        .collect();
    all.sort_by_key(|m| std::cmp::Reverse((m.score, m.helped.is_some(), m.opened_us)));
    all
}

/// The old cases whose signs overlap with these, best first. Words are never compared.
pub fn like(answer: &Answer) -> Vec<Match> {
    let cases = list().map(|all| all.cases).unwrap_or_default();
    among(answer, cases, &TimeZone::system())
}
