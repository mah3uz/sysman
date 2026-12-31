use std::sync::LazyLock;

use regex::Regex;

use super::facts::*;
use super::said::{Clue, read};
use super::signs::{Scope, Sign, Weight, ago, times};
use super::world::stem;
use super::{Beside, Evidence, Problem, Source, Start, Thing};
use crate::startup::clean;

const ASKING: &str = "what does this mean";
const DAY_US: u64 = 86_400_000_000;
const MINUTE_US: u64 = 60_000_000;
const OTHERS: usize = 3;

static PRINTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:[A-Z][a-z]{2} [ \d]\d \d\d:\d\d:\d\d(?:\.\d+)?|\d{4}-\d\d-\d\dT\S+) \S+ ([^\s\[:]+)(?:\[\d+\])?: (.+)$",
    )
    .expect("a fixed pattern")
});

/// The line a question is about, also one that was copied out of a terminal.
pub fn of(start: &Start) -> Option<AskedLine> {
    let text = match start {
        Start::Line(line) => return Some(line.clone()),
        Start::Words(text) => text.trim(),
        _ => return None,
    };
    let (asking, line) = text.split_at_checked(ASKING.len())?;
    let line = line.trim_start_matches([':', '?', ' ']).trim();
    if !asking.eq_ignore_ascii_case(ASKING) || line.is_empty() {
        return None;
    }
    let printed = PRINTED.captures(line);
    let part = |n: usize| printed.as_ref().map(|c| c[n].to_owned());
    Some(AskedLine {
        text: part(2).unwrap_or_else(|| line.trim_matches(['"', '“', '”']).to_owned()),
        source: part(1).unwrap_or_default(),
        ..AskedLine::default()
    })
}

pub fn clue(line: &AskedLine) -> Option<Clue> {
    let text = journal::redact::line(&clean(&line.text));
    read(&text)
}

impl Scope<'_> {
    fn writer(&self, line: &AskedLine) -> (usize, String) {
        let node = match &line.unit {
            Some((name, user)) => self.world.unit(name, *user),
            None if line.source == "kernel" => None,
            None => self
                .world
                .get(&Thing::Program(line.source.clone()))
                .or_else(|| self.world.unit(&format!("{}.service", line.source), false)),
        };
        let name = match line.source.as_str() {
            "" => "The line".into(),
            "kernel" => "The kernel".into(),
            other => clean(other),
        };
        (node.unwrap_or(0), name)
    }

    /// What the line itself says, where sysman knows such messages.
    pub fn line_sign(&self, line: &AskedLine) -> Option<Sign> {
        let text = journal::redact::line(&clean(&line.text));
        let (node, by) = self.writer(line);
        let evidence = Evidence {
            source: Source::Log,
            at_us: line.at_us,
            text: text.clone(),
        };
        if let Some(clue) = clue(line) {
            let weight = if clue.is_named() {
                Weight::Strong
            } else {
                Weight::Middle
            };
            let mut sign = self.sign(
                node,
                Problem::Message,
                weight,
                line.at_us,
                format!("{by} says that {}.", clue.words()),
            );
            let unit = line.unit.as_ref().and_then(|(name, user)| {
                let mut units = self
                    .facts
                    .details
                    .iter()
                    .filter(|(id, _)| id.name == *name && id.user == *user);
                units.next()?.1.as_ref().ok()
            });
            let checked = self.check(&clue, unit);
            sign.why.push("That is what the message says in itself.".into());
            sign.why.extend(checked.why);
            sign.tries = checked.tries;
            sign.evidence.push(evidence);
            return Some(sign);
        }
        let small = text.to_lowercase();
        let known = self.areas.all.iter().flat_map(|a| &a.message);
        let known = known
            .into_iter()
            .find(|m| line.at_us.is_some() && small.contains(&m.contains))?;
        let mut sign = self.sign(
            node,
            Problem::Message,
            Weight::Middle,
            line.at_us,
            format!("{by}: {}", known.means),
        );
        sign.why.push("sysman knows this message.".into());
        sign.tries.extend(known.r#try.clone().map(super::Try::Say));
        sign.evidence.push(evidence);
        Some(sign)
    }

    /// What is known of a line. `doubt`: causes stand beside it that do not explain it.
    pub fn line_told(&self, line: &AskedLine, doubt: bool) -> Vec<String> {
        let mut out = Vec::new();
        if doubt {
            out.push("sysman does not know what this message means. This is what it can tell about it.".into());
        }
        let unit = line
            .unit
            .as_ref()
            .map(|(name, _)| name)
            .filter(|n| stem(n) != line.source && **n != line.source);
        match (line.source.as_str(), unit) {
            ("", _) => {}
            ("kernel", _) => out.push("The kernel wrote it, which is the core of the system.".into()),
            (source, Some(unit)) => out.push(format!("{} wrote it, as part of {}.", clean(source), clean(unit))),
            (source, None) => out.push(format!("{} wrote it.", clean(source))),
        }
        let Some(Ok(common)) = &self.facts.common else {
            return out;
        };
        let now = self.facts.now_us;
        let days = now.saturating_sub(common.read_from_us) as f64 / DAY_US as f64;
        let span = match days {
            d if d >= 1.5 => format!("the last {d:.0} days"),
            d => format!("the last {:.0} hours", (d * 24.).max(1.)),
        };
        match common.count {
            0 => {}
            1 => out.push(format!("It is the only one of its kind in {span} of the log.")),
            n => out.push(format!(
                "Lines like it were written {} in {span}, the first {}.",
                times(n),
                ago(common.first_us, now)
            )),
        }
        out
    }

    /// The lines around it: of the same program, and warnings of others in the same minute.
    pub fn line_beside(&self, line: &AskedLine) -> Vec<Beside> {
        let Some(at) = line.at_us else {
            return Vec::new();
        };
        let own = self.facts.common.iter().flatten().flat_map(|c| &c.beside);
        let near = |l: &&Line| l.t_us.abs_diff(at) <= MINUTE_US;
        let mut lines: Vec<&Line> = own.filter(near).collect();
        let recent = self.facts.log.iter().flatten().flat_map(|l| &l.recent).filter(near);
        let others = recent.filter(|l| !lines.iter().any(|o| o.t_us == l.t_us && o.text == l.text));
        let mut others: Vec<&Line> = others
            .filter(|l| l.unit.is_none() || line.unit.as_ref().map(|u| &u.0) != l.unit.as_ref())
            .collect();
        others.sort_by_key(|l| l.t_us.abs_diff(at));
        lines.extend(others.into_iter().take(OTHERS));
        lines.sort_by_key(|l| l.t_us);
        lines
            .into_iter()
            .map(|l| Beside {
                at_us: l.t_us,
                by: if l.kernel { "kernel".into() } else { clean(&l.program) },
                text: clean(&journal::redact::line(&l.text)),
            })
            .collect()
    }
}
