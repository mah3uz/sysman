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
use crate::data::agent::tests::{PATIENCE, launch};
use crate::data::cause::Outcome as Found;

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
        name: "Fake".into(),
        needs_network: true,
        online: || true,
        own,
        open: Box::new(move || Talk::start_in(&launch, &state, PATIENCE)),
        longest: LONG,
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
        let words = self.assist.items().filter_map(|item| match &item.body {
            Body::Words(words) => Some(words.text.as_str()),
            _ => None,
        });
        words.collect::<Vec<_>>().join("\n")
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

fn cards(assist: &Assist) -> Vec<&Card> {
    let cards = assist.items().filter_map(|item| match &item.body {
        Body::Card(card) => Some(card),
        _ => None,
    });
    cards.collect()
}

fn idle(assist: &Assist) -> bool {
    assist.state == State::Idle && assist.untold.is_empty()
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
        said.contains("heard: The user allowed it, and sysman did it once"),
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
    late.until(|a| cards(a)[0].state == CardState::Closed);
    late.until(idle);
    for scene in [&scene, &late] {
        thread::sleep(Duration::from_millis(100));
        assert!(!scene.outside.path().join("made").exists() && !scene.agent_did_it());
    }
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
    while later.state_of_card() != CardState::Running {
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
    scene.until(|a| !cards(a).is_empty());
    let id = cards(&scene.assist)[0].id;
    scene.until(|a| cards(a)[0].state == CardState::Closed);
    scene.assist.allow(id);
    scene.until(idle);
    assert_eq!(scene.state_of_card(), CardState::Closed);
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
        } else {
            assert_eq!((files.len(), why, text.as_str()), (1, None, "one\n2\n"));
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
            name: "Claude",
            program: "/usr/bin/claude".into(),
            version: None,
            hosting: Err(missing),
        })
    };
    for (missing, says) in [
        (Missing::Adapter("claude-agent-acp"), "claude-agent-acp"),
        (Missing::Newer(2), "version 2"),
        (Missing::Hold, "Linux"),
        (Missing::NotTried, "terminal"),
    ] {
        let choice = of(missing);
        assert!(choice.problem().unwrap().text.contains(says), "{choice:?}");
        assert!(Assist::start(&choice, "go", Start::Words(String::new())).is_err());
    }
    let shared = of(Missing::NotTried).shared();
    assert!(shared[0].text.starts_with("Anthropic"), "the user is told who gets it");
}
