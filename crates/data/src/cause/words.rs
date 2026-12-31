use std::collections::BTreeSet;

use super::areas::Areas;
use super::world::{Body, Node, World};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Symptom {
    Slow,
    Hot,
    Space,
    Traffic,
    StartUp,
    Changed,
    Ended,
    /// The computer itself went off.
    Off,
    About,
}

pub struct Group {
    pub kind: &'static str,
    pub said: &'static [&'static str],
    pub named: &'static [&'static str],
}

pub const GROUPS: &[Group] = &[
    Group {
        kind: "sound",
        said: &[
            "sound",
            "audio",
            "speaker",
            "speakers",
            "headphone",
            "headphones",
            "microphone",
            "mic",
            "music",
        ],
        named: &["sound", "audio", "multimedia"],
    },
    Group {
        kind: "bluetooth",
        said: &["bluetooth"],
        named: &["bluetooth"],
    },
    Group {
        kind: "wireless",
        said: &["wifi", "wireless", "wlan"],
        named: &["wifi", "wireless", "wlan"],
    },
    Group {
        kind: "network",
        said: &[
            "internet", "network", "ethernet", "lan", "website", "websites", "online", "dns",
        ],
        named: &["network", "ethernet"],
    },
    Group {
        kind: "display",
        said: &["screen", "display", "monitor", "picture"],
        named: &["display"],
    },
    Group {
        kind: "graphics",
        said: &["screen", "display", "graphics", "gpu"],
        named: &["graphics", "gpu"],
    },
    Group {
        kind: "camera",
        said: &["webcam", "camera"],
        named: &["webcam", "camera"],
    },
    Group {
        kind: "printer",
        said: &["printer", "printers", "print", "prints", "printing"],
        named: &["printer", "printing"],
    },
    Group {
        kind: "battery",
        said: &["battery"],
        named: &[],
    },
];

const SYMPTOMS: &[(Symptom, &[&str])] = &[
    (
        Symptom::Slow,
        &[
            "slow", "slowly", "lag", "lags", "laggy", "freezes", "frozen", "froze", "hangs", "stutters", "sluggish",
        ],
    ),
    (
        Symptom::Hot,
        &[
            "fan", "fans", "loud", "hot", "heat", "noisy", "warm", "battery", "drains", "draining",
        ],
    ),
    (Symptom::Space, &["full", "space", "fills", "filling", "filled"]),
    (Symptom::StartUp, &["boot", "boots", "booting", "startup"]),
    (Symptom::Changed, &["changed", "changes", "yesterday"]),
    (
        Symptom::Ended,
        &[
            "close",
            "closed",
            "closes",
            "crashed",
            "crashes",
            "crash",
            "die",
            "dies",
            "quit",
            "quits",
            "disappeared",
            "died",
            "shut",
            "shuts",
            "stop",
            "stops",
            "stopped",
            "open",
            "opens",
            "launch",
        ],
    ),
];

const COMPUTER: &[&str] = &["computer", "pc", "laptop", "machine", "server"];

/// With nothing else said, these ask about all of it.
const WHOLE: &[&str] = &[
    "computer",
    "pc",
    "laptop",
    "machine",
    "something",
    "anything",
    "everything",
    "wrong",
    "broken",
    "problem",
];

const FILLER: &[&str] = &[
    "the",
    "a",
    "an",
    "my",
    "is",
    "are",
    "was",
    "it",
    "its",
    "so",
    "no",
    "not",
    "does",
    "do",
    "did",
    "doesn",
    "don",
    "didn",
    "isn",
    "won",
    "t",
    "s",
    "i",
    "why",
    "what",
    "how",
    "there",
    "from",
    "to",
    "of",
    "on",
    "in",
    "and",
    "or",
    "with",
    "over",
    "by",
    "itself",
    "work",
    "works",
    "working",
    "worked",
    "broken",
    "wrong",
    "problem",
    "now",
    "since",
    "takes",
    "take",
    "took",
    "long",
    "fast",
    "very",
    "too",
    "much",
    "goes",
    "black",
    "connect",
    "connects",
    "connected",
    "computer",
    "pc",
    "laptop",
    "machine",
    "something",
    "anything",
    "everything",
    "ok",
    "okay",
    "fine",
    "need",
    "uses",
    "using",
    "use",
    "used",
    "up",
    "start",
    "starts",
    "this",
    "that",
    "has",
    "have",
    "keeps",
    "always",
    "anymore",
    "any",
    "more",
    "all",
    "up",
    "me",
    "for",
    "at",
    "service",
    "program",
    "app",
    "disk",
    "be",
    "can",
    "cannot",
    "just",
    "happened",
    "today",
    "turn",
    "turns",
    "off",
    "went",
    "switched",
    "switches",
    "powered",
    "powers",
    "power",
    "cut",
    "cuts",
    "lost",
    "loses",
    "loss",
    "outage",
    "reboot",
    "reboots",
    "rebooted",
    "restart",
    "restarts",
    "restarted",
    "turned",
    "down",
    "go",
];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Asked {
    pub things: Vec<usize>,
    pub kinds: Vec<&'static str>,
    pub symptoms: BTreeSet<Symptom>,
    pub areas: Vec<usize>,
    pub unknown: Vec<String>,
    pub whole: bool,
}

pub fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace("wi-fi", "wifi")
        .replace("start-up", "startup")
        .replace("start up", "startup")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn symptoms(text: &str) -> BTreeSet<Symptom> {
    let words = tokens(text);
    let has = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
    let mut found: BTreeSet<Symptom> = SYMPTOMS.iter().filter(|(_, list)| has(list)).map(|(s, _)| *s).collect();
    if has(&["uses", "using", "use", "eats", "takes"]) && has(&["internet", "network", "traffic", "bandwidth", "data"])
    {
        found.insert(Symptom::Traffic);
    }
    let reboots = has(&["reboot", "reboots", "rebooted", "restart", "restarts", "restarted"]);
    let goes = has(&[
        "turn", "turned", "turns", "switched", "switches", "went", "goes", "powered", "powers", "shut", "shuts",
    ]);
    let power = has(&["power"]) && has(&["cut", "cuts", "lost", "loses", "loss", "outage", "off", "went"]);
    let whole = has(COMPUTER) && found.contains(&Symptom::Ended);
    if reboots || power || whole || (goes && has(&["off", "down"])) {
        found.insert(Symptom::Off);
        if whole || !has(&["crash", "crashed", "crashes"]) {
            found.remove(&Symptom::Ended);
        }
    }
    let phrase = words.join(" ");
    if found.is_empty() && (phrase.starts_with("what is ") || phrase.contains("need")) {
        found.insert(Symptom::About);
    }
    found
}

/// Nothing but what changed is asked for, so the whole list answers it.
pub fn only_changes(text: &str) -> bool {
    let changed = SYMPTOMS.iter().filter(|(s, _)| *s == Symptom::Changed);
    let changed: Vec<&str> = changed.flat_map(|(_, words)| words.iter().copied()).collect();
    let words = tokens(text);
    let plain = |w: &String| changed.contains(&w.as_str()) || FILLER.contains(&w.as_str());
    words.iter().all(plain) && words.iter().any(|w| w.starts_with("change"))
}

pub fn understand(text: &str, world: &World, areas: &Areas) -> Asked {
    let mut asked = Asked {
        symptoms: symptoms(text),
        ..Asked::default()
    };
    // a name given in full means that one alone, not all that share a part of it
    let mut rest = String::new();
    for part in text.split_whitespace() {
        let full = part.trim_matches(|c: char| !c.is_alphanumeric() && c != '@');
        let is = |n: &Node| n.label.eq_ignore_ascii_case(full) && matches!(n.body, Body::Unit(_));
        match world.nodes.iter().position(|n| is(n) && answers_to_a_name(n)) {
            Some(i) => asked.things.push(i),
            None => rest = rest + " " + part,
        }
    }
    let words = tokens(&rest);
    let mut names: Vec<&String> = Vec::new();
    for word in &words {
        let w = word.as_str();
        let area: Vec<usize> = (0..areas.all.len())
            .filter(|i| areas.all[*i].words.contains(word))
            .collect();
        let groups: Vec<_> = GROUPS.iter().filter(|g| g.said.contains(&w)).map(|g| g.kind).collect();
        let known = !area.is_empty() || !groups.is_empty();
        asked.areas.extend(area);
        asked.kinds.extend(groups);
        let filler = FILLER.contains(&w) || SYMPTOMS.iter().any(|(_, list)| list.contains(&w));
        if !known && !filler && w.chars().count() >= 3 {
            names.push(word);
        }
    }
    if asked.symptoms.contains(&Symptom::Traffic) {
        asked.kinds.clear();
        asked.areas.clear();
    }
    asked.kinds.sort();
    asked.kinds.dedup();
    asked.areas.sort();
    asked.areas.dedup();
    let known = match names.is_empty() {
        true => Vec::new(),
        false => world.nodes.iter().map(Known::of).collect(),
    };
    let mut done = BTreeSet::new();
    for name in names.into_iter().filter(|n| done.insert(*n)) {
        let found = named(name, &known);
        if found.is_empty() {
            asked.unknown.push(name.clone());
        }
        asked.things.extend(found);
    }
    asked.things.sort();
    asked.things.dedup();
    let named = !(asked.things.is_empty() && asked.kinds.is_empty() && asked.areas.is_empty());
    let plain = asked.symptoms.iter().all(|s| *s == Symptom::About) && asked.unknown.is_empty();
    asked.whole = !named && plain && words.iter().any(|w| WHOLE.contains(&w.as_str()));
    if asked.whole {
        asked.symptoms.clear();
    }
    asked
}

// A target only groups services, and a unit that is not installed is only a name another unit mentions.
pub fn answers_to_a_name(node: &Node) -> bool {
    !matches!(&node.body, Body::Unit(u) if u.load == "not-found" || u.name.ends_with(".target") || u.name.ends_with(".slice"))
}

/// What a node is called, worked out once: the question may be a whole log.
struct Known {
    answers: bool,
    stem: String,
    words: Vec<String>,
    idle: bool,
}

impl Known {
    fn of(node: &Node) -> Self {
        Self {
            answers: answers_to_a_name(node),
            stem: node.stem().to_lowercase(),
            words: node.words(),
            idle: matches!(&node.body, Body::Unit(u) if u.active != "active" && u.active != "failed"),
        }
    }
}

fn named(word: &str, known: &[Known]) -> Vec<usize> {
    const MOST: usize = 12;
    let long = word.chars().count() >= 4;
    let scored = known.iter().enumerate().filter_map(|(i, n)| {
        if !n.answers {
            return None;
        }
        let whole = n.stem == word;
        let exact = n.words.iter().any(|w| w == word);
        let begins = long && n.words.iter().any(|w| w.starts_with(word));
        let rank = if whole {
            0
        } else if exact {
            1
        } else if begins {
            2
        } else {
            return None;
        };
        Some((rank, n.idle, i))
    });
    let mut found: Vec<_> = scored.collect();
    found.sort();
    let best = found.first().map(|f| f.0);
    found.retain(|f| Some(f.0) == best);
    found.into_iter().take(MOST).map(|f| f.2).collect()
}
