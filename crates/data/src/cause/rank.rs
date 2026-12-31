use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use super::signs::{Scope, Sign, Weight};
use super::world::Body;
use super::{Cause, Sure, looked};
use crate::startup::clean;

const MOST: usize = 3;
const MOST_WEAK: usize = 1;
const SLACK_US: u64 = 60_000_000;
const CLOSE_US: u64 = 3 * 60_000_000;

fn sure(scope: &Scope, sign: &Sign, links: Option<u8>) -> Option<Sure> {
    let near = links.unwrap_or(1) <= 1;
    let standing = match sign.weight {
        Weight::Strong if near => Sure::Likely,
        Weight::Strong => Sure::Possible,
        Weight::Middle if near => Sure::Possible,
        Weight::Middle | Weight::Weak => Sure::Weak,
    };
    // what went wrong elsewhere at that time may be mere coincidence
    let elsewhere = match scope.line {
        Some(_) => links != Some(0) || (sign.node == 0 && !sign.of_line),
        None => scope.moment.is_some() && !scope.broad && links.is_none(),
    };
    let standing = if elsewhere {
        standing.max(Sure::Possible)
    } else {
        standing
    };
    let Some(moment) = scope.moment else {
        return Some(standing);
    };
    match sign.at_us {
        Some(at) if !scope.near_moment(at) => None,
        Some(at) if at.abs_diff(moment) > CLOSE_US => Some(standing.max(Sure::Possible)),
        Some(_) => Some(standing),
        // what is so now need not have been so then
        None => match scope.world.nodes[sign.node].body {
            Body::Program(_) | Body::Computer | Body::Volume(_) => Some(standing.max(Sure::Possible)),
            _ => None,
        },
    }
}

fn before(a: &Sign, b: &Sign) -> bool {
    match (a.at_us, b.at_us) {
        (Some(a), Some(b)) => a <= b + SLACK_US,
        _ => true,
    }
}

// Two services that fail over one thing write the same line, with at most its name exchanged.
fn same_message(a: &Sign, b: &Sign) -> bool {
    let same = |x: &String, y: &String| {
        let (x, y): (Vec<_>, Vec<_>) = (x.split_whitespace().collect(), y.split_whitespace().collect());
        x.len() >= 4 && x.len() == y.len() && x.iter().zip(&y).filter(|(x, y)| x != y).count() <= 1
    };
    a.said.iter().any(|x| b.said.iter().any(|y| same(x, y)))
}

pub fn causes(scope: &Scope, signs: Vec<Sign>, reached: &BTreeMap<usize, u8>) -> (Vec<Cause>, bool) {
    let links = |s: &Sign| reached.get(&s.node).copied().unwrap_or(1);
    let mut judged: Vec<(Sure, Sign)> = signs
        .into_iter()
        .filter_map(|s| Some((sure(scope, &s, reached.get(&s.node).copied())?, s)))
        .collect();
    judged.sort_by_key(|(sure, s)| (!s.of_line, *sure, Reverse(s.weight), links(s), Reverse(s.at_us)));

    let mut merged: Vec<(Sure, Sign)> = Vec::new();
    for (sure, s) in judged {
        match merged
            .iter_mut()
            .find(|(_, m)| m.node == s.node && !(m.of_line && m.node == 0))
        {
            Some((_, m)) if s.weight > Weight::Weak => {
                let known: Vec<String> = m.evidence.iter().map(|e| e.text.clone()).collect();
                m.why.push(s.says);
                m.evidence
                    .extend(s.evidence.into_iter().filter(|e| !known.contains(&e.text)));
            }
            Some(_) => {}
            None => merged.push((sure, s)),
        }
    }

    let above: Vec<BTreeSet<usize>> = merged.iter().map(|(_, s)| scope.world.above(s.node)).collect();
    let root = |b: usize| {
        let over = (0..merged.len()).filter(|&a| {
            let (x, y) = (&merged[a].1, &merged[b].1);
            // two that need each other are both roots, or neither would be shown
            above[b].contains(&x.node) && !above[a].contains(&y.node) && x.weight == Weight::Strong && before(x, y)
        });
        over.min_by_key(|&a| above[a].len())
    };
    let mut roots: Vec<Option<usize>> = (0..merged.len()).map(root).collect();
    for b in 0..merged.len() {
        // one fault seen by several services is one cause, not three
        let first = (0..b).find(|&a| roots[a].is_none() && same_message(&merged[a].1, &merged[b].1));
        roots[b] = roots[b].or(first);
    }
    let mut results: BTreeMap<usize, (Vec<String>, Vec<usize>)> = BTreeMap::new();
    for (b, of) in roots.iter().enumerate() {
        if let Some(a) = of {
            let of = results.entry(*a).or_default();
            of.0.push(merged[b].1.says.clone());
            of.1.push(merged[b].1.node);
        }
    }

    let firm = merged
        .iter()
        .zip(&roots)
        .any(|((sure, _), r)| r.is_none() && *sure < Sure::Weak);
    let mut outside = !merged.iter().any(|(sure, _)| *sure == Sure::Likely);
    let mut out = Vec::new();
    for (i, (sure, s)) in merged.into_iter().enumerate() {
        let most = if firm { MOST } else { MOST_WEAK };
        if roots[i].is_some() || (firm && sure == Sure::Weak) || out.len() == most {
            continue;
        }
        outside |= s.outside;
        let node = &scope.world.nodes[s.node];
        let (results, felt) = results.remove(&i).unwrap_or_default();
        let from = if scope.broad || scope.asked.contains(&s.node) {
            &felt[..]
        } else {
            scope.asked
        };
        let chain = scope.world.path(from, s.node).into_iter();
        out.push(Cause {
            thing: node.thing.clone(),
            problem: s.problem,
            label: clean(&node.label),
            sentence: s.says,
            sure,
            why: s.why,
            evidence: s.evidence,
            results,
            chain: chain
                .map(|i| looked(&scope.world.nodes[i], 0, scope.facts.now_us))
                .collect(),
            tries: s.tries,
        });
    }
    (out, outside)
}
