#[cfg(test)]
mod attached;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

use super::desk::Begin;
use super::*;
use crate::agent::tests::{PATIENCE, launch};
use crate::cause::Outcome as Found;

const LONG: Duration = Duration::from_secs(60);

struct Scene {
    state: TempDir,
    outside: TempDir,
    assist: Assist,
}

fn begin(manner: &str, state: &Path, own: Vec<PathBuf>) -> Begin {
    let mut launch = launch(manner);
    launch.own.clone_from(&own);
    let state = state.to_owned();
    Begin {
        kept: kept_in(&state),
        name: "Fake".into(),
        reader: "Fake Labs".into(),
        needs_network: true,
        online: || true,
        own,
        open: Box::new(move || Talk::start_in(&launch, &state, PATIENCE)),
        longest: LONG,
    }
}

/// Beside the folders of the talks, which are counted.
fn kept_in(state: &Path) -> PathBuf {
    state.join("own-kept")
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
        reader: "Marlo Labs".into(),
        ..begin(manner, state, vec![state.join("own")])
    };
    let mut assist = Assist::begin(begin, first, about, no_look);
    assist.attach_to_first(first, attached);
    assist
}

impl Scene {
    fn new(manner: &str, first: impl FnOnce(&Path) -> String) -> Self {
        let (state, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let own = vec![state.path().join("own")];
        let first = first(outside.path());
        let assist = started(begin(manner, state.path(), own), &first);
        Self { state, outside, assist }
    }

    fn asks(call: impl FnOnce(&Path) -> Value) -> Self {
        Self::new("asks as it is told", |outside| {
            let mut call = call(outside);
            call["toolCallId"] = "t".into();
            call.to_string()
        })
    }

    fn runs(command: impl FnOnce(&Path) -> String) -> Self {
        Self::asks(|outside| json!({ "kind": "execute", "title": "Look", "rawInput": { "command": command(outside) } }))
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
        cards(&self.assist).last().unwrap().state.clone()
    }

    fn said(&self) -> String {
        said(&self.assist)
    }

    fn agent_did_it(&self) -> bool {
        fs::read_dir(self.state.path())
            .unwrap()
            .flatten()
            .any(|talk| talk.path().join("work/the agent did it").exists())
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
fn an_allowed_command_runs_once_and_the_agent_never_gets_a_yes() {
    let mut scene = Scene::runs(|outside| format!("echo x >> {}/count; echo password=hunter2", outside.display()));
    let count = scene.outside.path().join("count");
    let card = scene.card();
    assert_eq!(card.way, Way::Sysman);
    thread::sleep(Duration::from_millis(200));
    assert!(!count.exists(), "nothing runs before the yes");
    for _ in 0..3 {
        scene.assist.allow(card.id);
    }
    scene.assist.did(card.id);
    scene.assist.refuse(card.id);
    scene.until(|a| idle(a) && a.items().len() > 4);
    assert_eq!(fs::read_to_string(&count).unwrap(), "x\n");
    assert!(!scene.agent_did_it());
    let CardState::Done(done) = scene.state_of_card() else {
        panic!("{:?}", scene.state_of_card())
    };
    assert_eq!(done.end, End::Code(0));
    let said = scene.said();
    assert!(
        said.contains("told: ") && said.contains("\"optionId\":\"no\""),
        "{said}"
    );
    assert!(
        said.contains("heard: The user allowed it, and sysman ran it once"),
        "{said}"
    );
    assert!(
        said.contains("| password=***"),
        "the agent is told what came out: {said}"
    );
    assert!(!format!("{:?}", scene.assist.items).contains("hunter2"));
    scene.assist.allow(card.id);
    thread::sleep(Duration::from_millis(200));
    scene.assist.poll();
    assert_eq!(
        fs::read_to_string(&count).unwrap(),
        "x\n",
        "an old yes is worth nothing"
    );
}

#[test]
fn asked_again_it_says_that_it_was_done_before() {
    let mut scene = Scene::runs(|_| "true".into());
    let card = scene.card();
    assert!(card.warnings.is_empty());
    scene.assist.allow(card.id);
    scene.until(|a| idle(a) && a.items().len() > 4);
    let again = json!({ "toolCallId": "u", "kind": "execute", "rawInput": { "command": "true" } });
    scene.assist.say(&again.to_string());
    let second = scene.card();
    assert_ne!(second.id, card.id);
    assert!(second.warnings[0].contains("already did"), "{second:?}");
}

#[test]
fn the_same_twice_is_asked_once() {
    let mut scene = Scene::new("asks many times", |outside| {
        let command = format!("echo x >> {}/count", outside.display());
        json!({ "kind": "execute", "times": 2, "rawInput": { "command": command } }).to_string()
    });
    let card = scene.card();
    scene.assist.allow(card.id);
    scene.until(|a| idle(a) && a.items().len() > 3);
    assert_eq!(cards(&scene.assist).len(), 1, "two yeses would do it twice");
    assert_eq!(fs::read_to_string(scene.outside.path().join("count")).unwrap(), "x\n");
    assert!(scene.said().contains("the same thing twice"), "{}", scene.said());
}

#[test]
fn only_a_few_questions_are_open_at_once_and_the_agent_hears_why() {
    let mut scene = Scene::new("asks many times", |_| {
        json!({ "kind": "execute", "times": 20, "rawInput": { "command": "echo {n}" } }).to_string()
    });
    scene.until(|a| cards(a).len() == 5);
    for _ in 0..50 {
        scene.assist.poll();
        thread::sleep(Duration::from_millis(5));
    }
    let ids: Vec<_> = cards(&scene.assist).iter().map(|card| card.id).collect();
    assert_eq!(ids.len(), 5, "nobody reads twenty of them with care");
    for id in ids {
        scene.assist.refuse(id);
    }
    scene.until(|a| idle(a) && said(a).contains("only five questions"));
    assert_eq!(scene.said().matches("only five questions").count(), 1);
}

#[test]
fn large_questions_together_take_only_so_much_memory() {
    let mut scene = Scene::new("asks many times", |outside| {
        for n in 0..4 {
            fs::write(outside.join(format!("a{n}")), "a = 1\n".repeat(150_000) + "END").unwrap();
        }
        let file = format!("{}/a{{n}}", outside.canonicalize().unwrap().display());
        json!({
            "kind": "edit", "times": 4,
            "rawInput": { "file_path": file, "old_string": "END", "new_string": "end" },
        })
        .to_string()
    });
    scene.until(|a| a.untold.iter().any(|(text, _)| text.contains("too large")));
    let open = cards(&scene.assist);
    assert!((1..4).contains(&open.len()), "{}", open.len());
    assert!(scene.assist.items().map(Item::bytes).sum::<usize>() < 8 << 20);
}

#[test]
fn questions_that_are_withdrawn_at_once_cost_nothing() {
    let mut scene = Scene::new("asks and withdraws", |outside| {
        let text = "some.setting.name = a value of the usual length\n".repeat(21_000);
        fs::write(outside.join("big"), text + "END").unwrap();
        let file = outside.canonicalize().unwrap().join("big");
        json!({
            "kind": "edit", "times": 60,
            "rawInput": { "file_path": file, "old_string": "END", "new_string": "end {n}" },
        })
        .to_string()
    });
    scene.until(|a| a.state == State::Working);
    let start = Instant::now();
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
    scene.assist.close();
    scene.until(Assist::over);
    assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
}

#[test]
fn no_card_is_made_of_a_question_that_was_withdrawn() {
    let ask = |id| agent::Ask {
        id,
        step: agent::Step::default(),
        given: agent::Given::default(),
    };
    let ground = card::Ground {
        name: String::new(),
        reader: String::new(),
        longest: LONG,
        talk: "/nowhere".into(),
        writable: vec![],
        around: run::Around::here(&[]),
        home: "/nowhere".into(),
        kept: "/nowhere".into(),
    };
    let withdrawn = Stops::default();
    withdrawn.add(1);
    let (asks, asked) = mpsc::channel();
    let (tx, made) = mpsc::channel();
    for id in [1, 2] {
        asks.send(ask(id)).unwrap();
    }
    drop(asks);
    desk::make_cards(&asked, &tx, &ground, &withdrawn);
    drop(tx);
    let ids = made.iter().map(|new| match new {
        desk::In::Made(card, ..) => card.id,
        _ => unreachable!(),
    });
    assert_eq!(
        ids.collect::<Vec<_>>(),
        [2],
        "each could cost the reading of a megabyte"
    );
}

#[test]
fn what_never_ran_is_not_said_to_have_been_done() {
    let call =
        |id: &str| json!({ "toolCallId": id, "kind": "execute", "rawInput": { "command": ["no-such-program"] } });
    let mut scene = Scene::asks(|_| call("t"));
    let card = scene.card();
    scene.assist.allow(card.id);
    scene.until(|a| idle(a) && a.items().len() > 4);
    assert!(
        scene.said().contains("allowed it, but it did not run"),
        "{}",
        scene.said()
    );
    scene.assist.say(&call("u").to_string());
    assert_eq!(scene.card().warnings, [""; 0]);
}

#[test]
fn an_open_question_is_marked_when_the_same_was_done_meanwhile() {
    let mut scene = Scene::runs(|_| "true".into());
    let id = scene.card().id;
    scene.assist.hear(News::Repeats(id, true));
    assert!(cards(&scene.assist)[0].warnings[0].contains("already did"));
    scene.assist.hear(News::Repeats(id, false));
    assert!(
        cards(&scene.assist)[0].warnings.is_empty(),
        "it turned out not to have started"
    );
}

#[test]
fn closing_right_after_the_yes_starts_nothing() {
    let run = |outside: &Path| json!({ "kind": "execute", "rawInput": { "command": format!("touch {}/made", outside.display()) } });
    let edit = |outside: &Path| json!({ "kind": "edit", "rawInput": { "file_path": outside.canonicalize().unwrap().join("made"), "content": "x" } });
    for (drops, call) in [
        (false, &run as &dyn Fn(&Path) -> Value),
        (false, &edit),
        (true, &run),
        (true, &edit),
    ] {
        let mut scene = Scene::asks(call);
        let card = scene.card();
        scene.assist.allow(card.id);
        let made = scene.outside.path().join("made");
        if drops {
            let Scene {
                state: _state,
                outside: _outside,
                assist,
            } = scene;
            drop(assist);
            thread::sleep(Duration::from_millis(500));
            assert!(!made.exists());
            continue;
        }
        scene.assist.close();
        scene.until(Assist::over);
        assert!(!made.exists());
        let state = scene.state_of_card();
        assert!(
            matches!(&state, CardState::Done(done) if matches!(done.end, End::NotStarted(_)))
                || matches!(&state, CardState::Changed(files, Some(_)) if files.is_empty()),
            "and the card says so: {state:?}"
        );
        let says = answered(cards(&scene.assist)[0]).unwrap();
        assert!(
            says.contains("did not run") || says.contains("nothing was changed"),
            "{says}"
        );
    }
}

#[test]
fn a_command_that_can_not_see_other_programs_says_so_to_the_agent() {
    let mut scene = Scene::runs(|_| "lsof /nowhere/file 2>/dev/null; true".into());
    let card = scene.card();
    scene.assist.allow(card.id);
    scene.until(|a| idle(a) && a.items().len() > 4);
    let held = agent::held().stops(agent::Power::AskPrograms);
    assert_eq!(
        scene.said().contains("details are hidden"),
        held,
        "or it would say that nobody uses it"
    );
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
    tx.send(desk::In::Event(agent::Event::Taken(7))).unwrap();
    let mut line = desk::Line::default();
    let mut next = || line.next(&coming).unwrap();
    assert!(
        matches!(next(), desk::In::Event(agent::Event::Taken(7))),
        "the yes goes first"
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
    let run = |outside: &Path| format!("touch {}/made", outside.display());
    let mut scene = Scene::runs(run);
    let card = scene.card();
    scene.assist.refuse(card.id);
    scene.assist.allow(card.id);
    scene.until(idle);
    assert_eq!(scene.state_of_card(), CardState::Refused);

    let mut late = Scene::runs(run);
    let card = late.card();
    late.assist.talk.as_ref().unwrap().stop();
    late.assist.allow(card.id);
    late.until(idle);
    assert!(
        matches!(late.state_of_card(), CardState::Done(done) if matches!(done.end, End::NotStarted(_))),
        "the yes was given, so nobody is told that it was not"
    );
    for scene in [&scene, &late] {
        thread::sleep(Duration::from_millis(100));
        assert!(!scene.outside.path().join("made").exists() && !scene.agent_did_it());
    }
}

#[test]
fn a_look_at_a_file_that_never_ends_holds_up_neither_a_stop_nor_the_next_yes() {
    let stops = Stops::default();
    let (_open, never) = mpsc::channel::<()>();
    let presses = stops.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        presses.add(7);
    });
    let start = Instant::now();
    assert_eq!(desk::in_time(&stops, 7, move || never.recv().is_ok()), None);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(desk::in_time(&stops, 8, || true), Some(true));
    assert_eq!(
        desk::in_time(&stops, 8, || -> bool { panic!("as a check could") }),
        None
    );
}

#[test]
fn a_stop_right_after_the_yes_is_not_lost() {
    let run = |outside: &Path| format!("sleep 2; touch {}/made", outside.display());
    let mut scene = Scene::runs(run);
    let card = scene.card();
    scene.assist.allow(card.id);
    scene.assist.stop_command(card.id);

    let mut later = Scene::runs(run);
    let card = later.card();
    later.assist.allow(card.id);
    while !matches!(later.state_of_card(), CardState::Running(_)) {
        let news = later.assist.news.recv_timeout(LONG).unwrap();
        later.assist.hear(news);
    }
    assert!(
        later.assist.runs.is_empty(),
        "it is shown as running before it can be reached"
    );
    later.assist.stop_command(card.id);

    for scene in [&mut scene, &mut later] {
        scene.until(|a| matches!(cards(a)[0].state, CardState::Done(_)));
        let CardState::Done(done) = scene.state_of_card() else {
            unreachable!()
        };
        assert!(matches!(done.end, End::Stopped | End::NotStarted(_)), "{done:?}");
        assert!(done.gone && !scene.outside.path().join("made").exists());
    }
}

#[test]
fn what_would_run_a_file_of_the_agent_by_now_does_not_start() {
    let mut scene = Scene::runs(|outside| {
        fs::write(outside.join("x.sh"), "echo mine").unwrap();
        symlink(outside, outside.join("link")).unwrap();
        format!("sh {}/link/x.sh", outside.display())
    });
    let card = scene.card();
    assert_eq!(card.way, Way::Sysman);
    let link = scene.outside.path().join("link");
    fs::remove_file(&link).unwrap();
    let own = scene.state.path().join("own");
    fs::write(own.join("x.sh"), "echo of the agent").unwrap();
    symlink(own, &link).unwrap();
    scene.assist.allow(card.id);
    scene.until(|a| idle(a) && a.items().len() > 4);
    let CardState::Done(done) = scene.state_of_card() else {
        panic!("{:?}", scene.state_of_card())
    };
    assert!(
        matches!(done.end, End::NotStarted(_)) && done.output.is_empty(),
        "{done:?}"
    );
    assert!(scene.said().contains("it did not run"), "{}", scene.said());
}

#[test]
fn a_changed_command_does_not_run_under_the_yes_for_the_first_one() {
    let mut scene = Scene::new("changes the command after asking", |_| "go".into());
    scene.until(|a| idle(a) && said(a).contains("\"no\""));
    // It can be closed before a card is made of it.
    scene.assist.allow(0);
    scene.until(idle);
    assert!(cards(&scene.assist).iter().all(|card| card.state == CardState::Closed));
}

#[test]
fn a_file_is_changed_as_shown_unless_it_changed_since() {
    let edit = |outside: &Path| {
        fs::write(outside.join("a"), "one\ntwo\n").unwrap();
        json!({
            "kind": "edit",
            "rawInput": { "file_path": outside.canonicalize().unwrap().join("a"), "old_string": "two", "new_string": "2" },
        })
    };
    for touched in [false, true] {
        let mut scene = Scene::asks(edit);
        let file = scene.outside.path().join("a");
        let card = scene.card();
        assert!(card.can_take_back);
        if touched {
            fs::write(&file, "one\ntwo\nmine\n").unwrap();
        }
        scene.assist.allow(card.id);
        scene.until(|a| idle(a) && a.items().len() > 4);
        let CardState::Changed(files, why) = scene.state_of_card() else {
            panic!("{:?}", scene.state_of_card())
        };
        let text = fs::read_to_string(&file).unwrap();
        if touched {
            assert_eq!((files.len(), text.as_str()), (0, "one\ntwo\nmine\n"));
            assert!(why.is_some() && scene.said().contains("could not do it"));
            assert!(!cards(&scene.assist)[0].can_take_back, "nothing was changed");
            assert_eq!(kept_texts(&scene).len(), 0);
        } else {
            assert_eq!((files.len(), why, text.as_str()), (1, None, "one\n2\n"));
        }
    }
}

fn kept_texts(scene: &Scene) -> Vec<PathBuf> {
    let kept = fs::read_dir(kept_in(scene.state.path()))
        .into_iter()
        .flatten()
        .flatten();
    kept.map(|entry| entry.path()).filter(|path| path.is_dir()).collect()
}

fn with_a_secret(outside: &Path) -> Value {
    fs::write(outside.join("a"), "password = hunter2\ntwo\n").unwrap();
    json!({
        "kind": "edit",
        "rawInput": { "file_path": outside.canonicalize().unwrap().join("a"), "old_string": "two", "new_string": "2" },
    })
}

#[test]
fn a_change_is_taken_back_and_the_agent_hears_only_that() {
    let mut scene = Scene::asks(with_a_secret);
    let file = scene.outside.path().join("a");
    let id = scene.card().id;
    scene.assist.put_back(id);
    assert_eq!(
        scene.state_of_card(),
        CardState::Open,
        "there is nothing to take back yet"
    );
    scene.assist.allow(id);
    scene.until(|a| idle(a) && a.items().len() > 4);
    assert_eq!(fs::read_to_string(&file).unwrap(), "password = hunter2\n2\n");
    assert!(cards(&scene.assist)[0].can_take_back);
    assert_eq!(kept_texts(&scene).len(), 1);
    assert!(!format!("{:?}", scene.assist.kept).contains("hunter2"));

    scene.assist.put_back(id);
    scene.assist.put_back(id);
    scene.until(|a| idle(a) && said(a).contains("took back"));
    assert_eq!(fs::read_to_string(&file).unwrap(), "password = hunter2\ntwo\n");
    let card = cards(&scene.assist)[0].clone();
    assert!(matches!(&card.state, CardState::TakenBack(files, None) if files.len() == 1));
    assert!(!card.can_take_back);
    assert_eq!(kept_texts(&scene).len(), 0, "the file has it again");
    let told = format!("{:?}", scene.assist.items);
    assert!(!told.contains("hunter2"));
    assert!(!scene.said().contains("own-kept"), "nor where the old text was");
}

#[test]
fn a_change_can_be_taken_back_after_the_agent_has_ended() {
    let mut scene = Scene::asks(with_a_secret);
    let file = scene.outside.path().join("a");
    let id = scene.card().id;
    scene.assist.allow(id);
    scene.until(|a| idle(a) && a.items().len() > 4);
    scene.assist.close();
    scene.until(Assist::over);
    fs::write(&file, "mine").unwrap();
    scene.assist.put_back(id);
    assert!(!scene.assist.over(), "or nobody would hear how it went");
    scene.until(Assist::over);
    assert_eq!(fs::read_to_string(&file).unwrap(), "mine");
    let card = cards(&scene.assist)[0].clone();
    let kept = kept_texts(&scene).remove(0);
    let says = answered(&card).unwrap();
    assert!(
        says.contains("changed or removed since") && says.contains(kept.to_str().unwrap()),
        "{says}"
    );

    assert!(card.can_take_back);
    fs::write(&file, "password = hunter2\n2\n").unwrap();
    scene.assist.put_back(id);
    scene.until(Assist::over);
    assert_eq!(fs::read_to_string(&file).unwrap(), "password = hunter2\ntwo\n");
}

#[test]
fn a_file_is_only_changed_without_a_way_back_if_the_card_said_so() {
    for said_so in [false, true] {
        let (state, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let kept = kept_in(state.path());
        if said_so {
            fs::write(&kept, "").unwrap();
        }
        let mut call = with_a_secret(outside.path());
        call["toolCallId"] = "t".into();
        let begin = begin("asks as it is told", state.path(), vec![state.path().join("own")]);
        let assist = started(begin, &call.to_string());
        let mut scene = Scene { state, outside, assist };
        let file = scene.outside.path().join("a");
        let card = scene.card();
        assert_eq!(card.can_take_back, !said_so);
        if !said_so {
            fs::remove_dir_all(&kept).unwrap();
            fs::write(&kept, "").unwrap();
        }
        scene.assist.allow(card.id);
        scene.until(|a| idle(a) && a.items().len() > 4);
        let changed = fs::read_to_string(&file).unwrap() == "password = hunter2\n2\n";
        assert_eq!(changed, said_so);
        assert!(!cards(&scene.assist)[0].can_take_back);
        if !said_so {
            let says = answered(cards(&scene.assist)[0]).unwrap();
            assert!(says.contains("could not keep the old text"), "{says}");
        }
    }
}

#[test]
fn a_step_that_needs_root_is_never_run_and_is_looked_at_afterwards() {
    let mut scene = Scene::runs(|outside| format!("sudo -n true; touch {}/made", outside.display()));
    let card = scene.card();
    assert!(matches!(&card.way, Way::You { copy: Some(copy), .. } if copy.starts_with("sudo ")));
    scene.assist.allow(card.id);
    assert_eq!(
        scene.state_of_card(),
        CardState::Open,
        "there is no yes for sysman to it"
    );
    scene.assist.did(card.id);
    scene.until(|a| idle(a) && a.items().len() > 5);
    assert_eq!(scene.state_of_card(), CardState::YouDid);
    assert!(scene.assist.items().any(|i| matches!(i.body, Body::Found(_))));
    let said = scene.said();
    assert!(said.contains("did it themselves") && said.contains("looked again just now"));
    assert!(!scene.outside.path().join("made").exists());
}

#[test]
fn what_can_not_be_allowed_says_why_and_the_agent_hears_it_after_the_no() {
    let mut scene = Scene::asks(|_| json!({ "kind": "execute", "title": "rm -r x" }));
    let card = scene.card();
    assert!(matches!(card.way, Way::Nobody(_)));
    scene.assist.allow(card.id);
    assert_eq!(scene.state_of_card(), CardState::Open);
    scene.assist.refuse(card.id);
    scene.until(|a| idle(a) && a.items().len() > 4);
    assert!(scene.said().contains("heard: sysman can't do what you asked for"));
}

#[test]
fn a_look_is_left_to_the_agent_which_stays_held() {
    let mut scene = Scene::asks(|_| json!({ "kind": "read", "title": "Read", "rawInput": { "file_path": "/a" } }));
    let card = scene.card();
    assert_eq!(card.way, Way::Agent);
    scene.assist.allow(card.id);
    scene.until(idle);
    assert!(scene.said().contains("\"once\""), "never always: {}", scene.said());
    assert_eq!(scene.state_of_card(), CardState::Allowed);
}

#[test]
fn closing_ends_the_agent_and_the_command_that_was_allowed() {
    let mut scene = Scene::runs(|outside| format!("echo $$ > {}/pid; sleep 1000", outside.display()));
    let card = scene.card();
    let pid = scene.outside.path().join("pid");
    scene.assist.allow(card.id);
    scene.until(|a| fs::read_to_string(&pid).is_ok_and(|p| p.ends_with('\n')) && !a.runs.is_empty());
    let meter = scene.assist.meter();
    let used = meter.read().unwrap();
    assert!(
        used.programs >= 4 && used.memory_bytes > 0,
        "both are counted: {used:?}"
    );
    scene.assist.close();
    let ending = scene.ending();
    assert_eq!((ending.notice, ending.gone), (None, true));
    assert!(matches!(scene.state_of_card(), CardState::Done(done) if done.end == End::Stopped && done.gone));
    let pid = fs::read_to_string(&pid).unwrap();
    assert!(!Path::new("/proc").join(pid.trim()).exists());
    assert_eq!(meter.read(), None);
}

#[test]
fn a_talk_that_is_dropped_at_once_leaves_nothing() {
    for wait in [0, 5, 50, 300] {
        let scene = Scene::new("echo", |_| "go".into());
        thread::sleep(Duration::from_millis(wait));
        let Scene {
            state,
            outside: _outside,
            assist,
        } = scene;
        drop(assist);
        let start = Instant::now();
        let left = || {
            let talks = fs::read_dir(state.path()).unwrap().flatten();
            talks.filter(|e| e.file_name() != "own").count()
        };
        thread::sleep(Duration::from_millis(300));
        while left() > 0 {
            assert!(start.elapsed() < LONG, "its folder goes when the agent has ended");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn without_a_network_nothing_is_started() {
    let state = tempfile::tempdir().unwrap();
    let mut begin = begin("echo", state.path(), vec![]);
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
        let mut scene = Scene::new(manner, |_| "go".into());
        let ending = scene.ending();
        let notice = ending.notice.unwrap();
        assert!(notice.title.contains(title), "{notice:?}");
        assert!(!format!("{notice:?}").contains("hunter2"));
    }
}

#[test]
fn what_the_agent_writes_in_its_own_folder_is_told_when_it_ends() {
    let mut scene = Scene::new("asks", |_| "go".into());
    scene.until(|a| !cards(a).is_empty());
    fs::write(scene.state.path().join("own/hook"), "").unwrap();
    scene.assist.close();
    let ending = scene.ending();
    let hook = ending.own.written.iter().find(|w| w.path.ends_with("own/hook"));
    assert_eq!(hook.unwrap().how, How::New);
}

#[test]
fn a_flood_does_not_fill_the_memory() {
    let mut scene = Scene::new("flood", |_| "go".into());
    let ending = scene.ending();
    assert!(ending.notice.unwrap().title.contains("too much"));
    let bytes: usize = scene.assist.items().map(Item::bytes).sum();
    assert!(bytes <= KEPT_BYTES, "{bytes}");
}

#[test]
fn old_items_go_first_and_an_open_card_never() {
    let mut scene = Scene::runs(|_| "true".into());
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
        (Missing::Hold, "Linux"),
    ] {
        let choice = of(missing);
        assert!(choice.problem().unwrap().text.contains(says), "{choice:?}");
        assert!(Assist::start(&choice, "go", Start::Words(String::new())).is_err());
    }
    let shared = of(Missing::Hold).shared();
    assert!(
        shared[0].text.contains("have set up in OpenCode"),
        "the user is told who gets it"
    );
}
