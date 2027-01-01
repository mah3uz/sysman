#[cfg(test)]
mod attached;

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

use super::desk::Begin;
use super::*;
use crate::agent::Trouble;
use crate::agent::tests::{PATIENCE, launch};
use crate::cause::Outcome as Found;

const LONG: Duration = Duration::from_secs(60);

struct Scene {
    state: TempDir,
    assist: Assist,
}

fn begin(manner: &str, state: &Path) -> Begin {
    let (launch, folder) = (launch(manner), state.to_owned());
    Begin {
        name: "Fake".into(),
        needs_network: true,
        online: || true,
        home: folder.clone(),
        open: Box::new(move || Talk::start_in(&launch, &folder, PATIENCE)),
    }
}

fn no_look(_: &Start, _: &AtomicBool) -> Answer {
    Answer {
        outcome: Found::NothingUnusual,
        outside: vec!["looked".into()],
        ..Answer::default()
    }
}

fn started(begin: Begin, first: &str) -> Assist {
    Assist::begin(begin, first, Start::Words("sound".into()), no_look)
}

/// For the tests of the screen: `state` holds all that it writes.
pub fn fake(manner: &str, first: &str, attached: Attachments, about: Start, state: &Path) -> Assist {
    let begin = Begin {
        name: "Marlo".into(),
        ..begin(manner, state)
    };
    let mut assist = Assist::begin(begin, first, about, no_look);
    assist.attach_to_first(first, attached);
    assist
}

impl Scene {
    fn new(manner: &str, first: &str) -> Self {
        let state = tempfile::tempdir().unwrap();
        let assist = started(begin(manner, state.path()), first);
        Self { state, assist }
    }

    fn asks(mut call: Value) -> Self {
        call["toolCallId"] = "t".into();
        Self::new("asks as it is told", &call.to_string())
    }

    fn runs(command: &str) -> Self {
        Self::asks(json!({ "kind": "execute", "title": "Look", "rawInput": { "command": command } }))
    }

    fn until(&mut self, fits: impl Fn(&Assist) -> bool) {
        let start = Instant::now();
        while !fits(&self.assist) {
            assert!(
                start.elapsed() < LONG,
                "{:?} {:?}",
                self.assist.state,
                self.assist.items
            );
            self.assist.poll();
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn card(&mut self) -> Card {
        self.until(|a| cards(a).last().is_some_and(|c| c.state == CardState::Open));
        (*cards(&self.assist).last().unwrap()).clone()
    }

    fn state_of_card(&self) -> CardState {
        cards(&self.assist).last().unwrap().state
    }

    fn said(&self) -> String {
        said(&self.assist)
    }

    fn agent_did_it(&self) -> bool {
        self.state.path().join("the agent did it").exists()
    }

    fn step(&self) -> Option<&StepItem> {
        steps(&self.assist).pop()
    }

    fn ending(&mut self) -> Ending {
        self.until(Assist::over);
        match self.assist.state() {
            State::Ended(ending) => ending.clone(),
            _ => unreachable!(),
        }
    }
}

fn said(assist: &Assist) -> String {
    let words = assist.items().filter_map(|item| match &item.body {
        Body::Words(words) => Some(words.text.as_str()),
        _ => None,
    });
    words.collect::<Vec<_>>().join("\n")
}

fn steps(assist: &Assist) -> Vec<&StepItem> {
    let steps = assist.items().filter_map(|item| match &item.body {
        Body::Step(step) => Some(step),
        _ => None,
    });
    steps.collect()
}

fn cards(assist: &Assist) -> Vec<&Card> {
    let cards = assist.items().filter_map(|item| match &item.body {
        Body::Card(card) => Some(card),
        _ => None,
    });
    cards.collect()
}

fn idle(assist: &Assist) -> bool {
    assist.state == State::Idle
        && assist.untold.is_empty()
        && !cards(assist).iter().any(|card| card.mask == Mask::OnItsWay)
}

#[test]
fn what_only_reads_is_done_without_a_card_and_still_shown() {
    for call in [
        json!({ "kind": "execute", "title": "Look", "rawInput": { "command": "journalctl -b | tail" } }),
        json!({ "kind": "read", "title": "Read", "rawInput": { "file_path": "/etc/fstab" } }),
    ] {
        let mut scene = Scene::asks(call);
        scene.until(|a| idle(a) && !steps(a).is_empty());
        assert!(cards(&scene.assist).is_empty());
        assert!(scene.agent_did_it());
        assert!(
            scene.said().contains("\"once\""),
            "never a lasting yes that nobody gave: {}",
            scene.said()
        );
        let step = scene.step().unwrap();
        assert_eq!(step.state, agent::State::Done);
        assert!(
            step.output.contains("it is set") && !step.output.contains("hunter2"),
            "{step:?}"
        );
    }
}

#[test]
fn a_change_waits_for_the_yes_and_is_then_done_in_the_same_turn() {
    let mut scene = Scene::runs("touch made; echo password=hunter2");
    let card = scene.card();
    assert_eq!((&card.why, card.critical), (&None, None));
    thread::sleep(Duration::from_millis(200));
    scene.assist.poll();
    assert!(!scene.agent_did_it(), "nothing is done before the yes");
    assert!(scene.step().is_none(), "the card tells it");
    scene.assist.allow(card.id);
    scene.assist.refuse(card.id);
    scene.until(|a| idle(a) && !steps(a).is_empty());
    assert!(scene.agent_did_it());
    assert_eq!(scene.state_of_card(), CardState::Allowed);
    assert!(scene.said().contains("\"once\""), "{}", scene.said());
    let step = scene.step().unwrap();
    assert!(step.output.contains("it is set"), "what came of it is shown: {step:?}");
    let sent = scene
        .assist
        .items()
        .filter(|item| matches!(item.body, Body::Sent { .. }));
    assert_eq!(sent.count(), 1, "nothing has to be told to the agent");
    assert!(!format!("{:?}", scene.assist.items).contains("hunter2"));
}

#[test]
fn a_lasting_yes_is_given_only_where_it_is_offered() {
    let mut scene = Scene::runs("touch made");
    let card = scene.card();
    assert_eq!(card.always, ["Always"]);
    scene.assist.allow_always(card.id, 1);
    assert_eq!(scene.state_of_card(), CardState::Open, "there is no such way");
    scene.assist.allow_always(card.id, 0);
    scene.until(idle);
    assert_eq!(scene.state_of_card(), CardState::AllowedAlways);
    assert!(scene.said().contains("\"always\""), "{}", scene.said());
}

#[test]
fn what_can_not_be_undone_is_never_allowed_for_good() {
    let mut scene = Scene::runs("systemctl reboot");
    let card = scene.card();
    assert!(card.critical.is_some() && card.always.is_empty());
    for item in &mut scene.assist.items {
        if let Body::Card(card) = &mut item.body {
            card.always = vec!["Always".into()];
        }
    }
    scene.assist.allow_always(card.id, 0);
    assert_eq!(
        scene.state_of_card(),
        CardState::Open,
        "even if a button for it were there"
    );
    thread::sleep(Duration::from_millis(100));
    assert!(!scene.agent_did_it());
    scene.assist.allow(card.id);
    scene.until(idle);
    assert!(scene.said().contains("\"once\""), "{}", scene.said());
}

#[test]
fn a_file_with_keys_is_read_only_after_a_yes() {
    for call in [
        json!({ "kind": "read", "title": "Read", "rawInput": { "file_path": "~/.ssh/id_ed25519" } }),
        json!({ "kind": "execute", "title": "Look", "rawInput": { "command": "cat ~/.ssh/id_ed25519" } }),
    ] {
        let mut scene = Scene::asks(call);
        let card = scene.card();
        let why = card.why.unwrap();
        assert!(
            why.starts_with("This reads ") && why.ends_with("which can hold passwords or keys."),
            "{why}"
        );
        assert!(!scene.agent_did_it());
        scene.assist.refuse(card.id);
        scene.until(idle);
        assert!(!scene.agent_did_it());
    }
}

#[test]
fn no_card_is_made_of_a_question_that_was_withdrawn() {
    let call = json!({ "kind": "execute", "times": 30, "rawInput": { "command": "touch {n}" } });
    let mut scene = Scene::new("asks and withdraws", &call.to_string());
    scene.until(|a| a.state == State::Working);
    scene.until(|a| a.state == State::Idle);
    for _ in 0..50 {
        scene.assist.poll();
        thread::sleep(Duration::from_millis(5));
    }
    let open = cards(&scene.assist)
        .iter()
        .filter(|card| card.state == CardState::Open)
        .count();
    assert_eq!(open, 0, "nobody waits for an answer to them");
}

#[test]
fn the_end_of_a_question_that_was_not_looked_at_takes_it_away() {
    let (tx, coming) = mpsc::channel();
    for id in [1, 2] {
        let ask = agent::Ask {
            id,
            step: agent::Step::default(),
            given: agent::Given::default(),
            once: true,
            always: vec![],
        };
        tx.send(desk::In::Event(agent::Event::Ask(ask))).unwrap();
    }
    tx.send(desk::In::Event(agent::Event::Closed(1))).unwrap();
    drop(tx);
    let mut line = desk::Line::default();
    assert!(matches!(
        line.next(&coming),
        Some(desk::In::Event(agent::Event::Closed(1)))
    ));
    assert!(matches!(line.next(&coming), Some(desk::In::Event(agent::Event::Ask(ask))) if ask.id == 2));
    assert!(line.next(&coming).is_none());
}

#[test]
fn a_card_waits_for_nothing_that_is_told_beside_it() {
    let (tx, coming) = mpsc::channel();
    for text in ["a", "b"] {
        tx.send(desk::In::Event(agent::Event::Text(1, text.into()))).unwrap();
    }
    for id in 0..200u64 {
        let step = agent::Step {
            id: "s".into(),
            title: id.to_string(),
            ..Default::default()
        };
        tx.send(desk::In::Event(agent::Event::Step(step))).unwrap();
    }
    for state in [agent::State::Done, agent::State::Waiting] {
        let step = agent::Step {
            id: "s".into(),
            state,
            ..Default::default()
        };
        tx.send(desk::In::Event(agent::Event::Step(step))).unwrap();
    }
    tx.send(desk::In::Event(agent::Event::Closed(7))).unwrap();
    let mut line = desk::Line::default();
    let mut next = || line.next(&coming).unwrap();
    assert!(
        matches!(next(), desk::In::Event(agent::Event::Closed(7))),
        "the end of a question goes first"
    );
    assert!(matches!(next(), desk::In::Event(agent::Event::Text(1, text)) if text == "ab"));
    for state in [agent::State::Done, agent::State::Waiting] {
        assert!(
            matches!(next(), desk::In::Event(agent::Event::Step(step)) if step.state == state),
            "only as it is now, but what it did is never lost to another step under its name"
        );
    }
}

#[test]
fn a_no_and_a_yes_that_comes_too_late_do_nothing() {
    let mut scene = Scene::runs("touch made");
    let card = scene.card();
    scene.assist.refuse(card.id);
    scene.assist.allow(card.id);
    scene.assist.allow_always(card.id, 0);
    scene.until(|a| idle(a) && said(a).contains("told"));
    assert_eq!(scene.state_of_card(), CardState::Refused);
    assert!(scene.step().is_none(), "the card says that it was not done");

    let mut late = Scene::runs("touch made");
    let card = late.card();
    late.assist.talk.as_ref().unwrap().stop();
    late.until(|a| cards(a)[0].state == CardState::Closed);
    late.assist.allow(card.id);
    late.until(idle);
    assert_eq!(late.state_of_card(), CardState::Closed);
    for scene in [&scene, &late] {
        thread::sleep(Duration::from_millis(100));
        assert!(!scene.agent_did_it());
    }
}

#[test]
fn a_changed_command_does_not_run_under_the_yes_for_the_first_one() {
    let mut scene = Scene::new("changes the command after asking", "go");
    scene.until(|a| idle(a) && said(a).contains("optionId"));
    // It can be closed before a card is made of it.
    scene.assist.allow(0);
    scene.until(idle);
    assert!(cards(&scene.assist).iter().all(|card| card.state == CardState::Closed));
}

#[test]
fn sysman_looks_again_and_tells_it_once_the_agent_has_finished() {
    let mut scene = Scene::runs("touch made");
    let card = scene.card();
    scene.assist.look_again();
    scene.until(|a| a.items().any(|item| matches!(item.body, Body::Found(_))));
    assert!(
        !scene.assist.untold.is_empty(),
        "it does not talk into an open question"
    );
    scene.assist.refuse(card.id);
    scene.until(|a| idle(a) && said(a).contains("looked again just now"));
}

#[test]
fn closing_ends_the_agent_and_what_waits_for_an_answer() {
    let mut scene = Scene::runs("touch made");
    scene.card();
    let meter = scene.assist.meter();
    let used = meter.read().unwrap();
    assert!(used.programs >= 2 && used.memory_bytes > 0, "{used:?}");
    scene.assist.close();
    let ending = scene.ending();
    assert_eq!((ending.notice, ending.gone), (None, true));
    assert_eq!(scene.state_of_card(), CardState::Closed);
    assert_eq!(meter.read(), None);
    assert!(!scene.agent_did_it());
}

#[test]
fn a_talk_that_is_dropped_at_once_starts_nothing_more() {
    for wait in [0, 5, 50, 300] {
        let scene = Scene::runs("journalctl -b");
        thread::sleep(Duration::from_millis(wait));
        let Scene { state, assist } = scene;
        drop(assist);
        thread::sleep(Duration::from_millis(300));
        let did = state.path().join("the agent did it");
        fs::remove_file(&did).ok();
        thread::sleep(Duration::from_millis(200));
        assert!(!did.exists());
    }
}

#[test]
fn without_a_network_nothing_is_started() {
    let state = tempfile::tempdir().unwrap();
    let mut begin = begin("echo", state.path());
    begin.online = || false;
    begin.open = Box::new(|| panic!("it was started"));
    let mut assist = started(begin, "go");
    let start = Instant::now();
    while !assist.over() {
        assert!(start.elapsed() < LONG);
        assist.poll();
        thread::sleep(Duration::from_millis(5));
    }
    let State::Ended(ending) = assist.state() else {
        unreachable!()
    };
    assert!(ending.gone && ending.notice.as_ref().unwrap().title.contains("not connected"));
}

#[test]
fn each_way_to_end_is_said_in_words_without_secrets() {
    for (manner, title) in [
        ("no login", "not signed in"),
        ("other version", "does not work with sysman"),
        ("crash", "ended unexpectedly"),
    ] {
        let mut scene = Scene::new(manner, "go");
        let ending = scene.ending();
        let notice = ending.notice.unwrap();
        assert!(notice.title.contains(title), "{notice:?}");
        assert!(!format!("{notice:?}").contains("hunter2"));
    }
}

#[test]
fn a_flood_does_not_fill_the_memory() {
    let mut scene = Scene::new("flood", "go");
    let ending = scene.ending();
    assert!(ending.notice.unwrap().title.contains("too much"));
    let bytes: usize = scene.assist.items().map(Item::bytes).sum();
    assert!(bytes <= KEPT_BYTES, "{bytes}");
}

#[test]
fn old_items_go_first_and_an_open_card_never() {
    let mut scene = Scene::runs("touch made");
    let card = scene.card();
    for n in 0..KEPT_ITEMS + 10 {
        scene.assist.push(Body::Notice(Notice::new(n.to_string(), "")));
    }
    scene.assist.forget();
    assert_eq!(scene.assist.items().len(), KEPT_ITEMS);
    assert!(scene.assist.left_out());
    assert_eq!(cards(&scene.assist)[0].id, card.id);
    let last = scene.assist.items().next_back().unwrap();
    assert!(matches!(&last.body, Body::Notice(n) if n.title == (KEPT_ITEMS + 9).to_string()));
}

#[test]
fn an_assistant_that_can_not_be_used_says_why_and_is_never_started() {
    let of = |missing| {
        Choice::of(agent::Agent {
            name: "OpenCode",
            program: "/usr/bin/opencode".into(),
            version: None,
            hosting: Err(missing),
        })
    };
    for (missing, says) in [
        (Missing::Adapter("claude-agent-acp"), "Settings"),
        (Missing::Node, "Node.js"),
        (Missing::Newer("2.5"), "2.5 and newer"),
        (Missing::Unasked, "once you use it"),
        (Missing::Model(local::Lack::Gone), "choose another model"),
    ] {
        let choice = of(missing);
        assert!(choice.problem().unwrap().text.contains(says), "{choice:?}");
        assert!(Assist::start(&choice, "go", Start::Words(String::new())).is_err());
    }
    let shared = of(Missing::Node).shared();
    assert!(
        shared[0].text.contains("have set up in OpenCode"),
        "the user is told who gets it"
    );
}

#[test]
fn before_something_is_sent_it_is_said_what_is_known_against_an_assistant() {
    let of = |name, hosting| {
        Choice::of(agent::Agent {
            name,
            program: "/usr/bin/x".into(),
            version: None,
            hosting,
        })
    };
    let said = |name| {
        let shared = of(name, Ok(Launch::nowhere())).shared();
        shared.into_iter().map(|s| s.text).collect::<Vec<_>>()
    };
    let antigravity = said("Antigravity");
    assert!(antigravity[0].contains("Google"));
    assert!(antigravity[2].contains("changed files without asking first"));
    assert!(!said("Gemini")[2].contains("without asking first"));

    let local = said(local::NAME);
    assert!(local[0].starts_with("Nobody.") && local[2].contains("can still reach the internet"));
    assert!(!local.concat().contains("account"), "{local:?}");
    let old = of(local::NAME, Err(Missing::Newer("2.5")));
    let problem = old.problem().unwrap();
    assert!(
        problem.title.contains("OpenCode") && problem.text.contains("Update OpenCode"),
        "{problem:?}"
    );
}

#[test]
fn a_model_on_this_computer_is_never_told_to_sign_in_or_to_go_online() {
    for trouble in [
        Trouble::NeedsLogin("no".into()),
        Trouble::NoNetwork("no".into()),
        Trouble::Failed("no".into()),
    ] {
        let notice = words::notice(&trouble, local::NAME);
        assert!(notice.text.contains("server still runs"), "{notice:?}");
        assert_ne!(notice, words::notice(&trouble, "OpenCode"));
    }
}
