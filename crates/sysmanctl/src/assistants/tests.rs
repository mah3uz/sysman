use std::cell::{Cell, RefCell};

use sysman_data::agent::setup::{Installed, Part};

use super::*;
use crate::common::Format;

fn offer(name: &'static str, step: Step) -> Offer {
    let download = matches!(step, Step::Connect | Step::Install | Step::Update).then(|| Download {
        parts: vec![Part {
            what: "the connector",
            from: "example.org",
            bytes: 5 << 20,
        }],
        installed_bytes: 9 << 20,
        into: "/data/assistants/x/1".into(),
    });
    Offer {
        name,
        maker: "Maker",
        step,
        program: None,
        download,
        installed: None,
    }
}

fn installed(mut offer: Offer) -> Offer {
    offer.installed = Some(Installed {
        version: "1.2.3".into(),
        folder: "/data/assistants/x/1.2.3".into(),
        connector_only: true,
    });
    offer
}

fn offers() -> Vec<Offer> {
    vec![
        installed(offer("Claude", Step::Ready)),
        offer("Codex", Step::Connect),
        offer("goose", Step::Install),
    ]
}

struct Did {
    said: String,
    answered: bool,
    asked: String,
    /// What was started or removed.
    done: Vec<String>,
}

struct Given {
    offers: Vec<Offer>,
    answer: Option<&'static str>,
    root: bool,
    prefs: PathBuf,
    json: bool,
}

impl Default for Given {
    fn default() -> Self {
        Self {
            offers: offers(),
            answer: None,
            root: false,
            prefs: "/dev/null/ui.toml".into(),
            json: false,
        }
    }
}

fn run(given: Given, line: &str) -> Result<Did, String> {
    let mut options = Options {
        format: if given.json { Format::Json } else { Format::Text },
        ..Options::default()
    };
    for word in line.split_whitespace() {
        match word {
            "--yes" => options.yes = true,
            word => options.words.push(word.into()),
        }
    }
    let done = RefCell::new(Vec::new());
    let listed = given.offers.clone();
    static CALM: AtomicBool = AtomicBool::new(false);
    let world = World {
        offers: &move || listed.clone(),
        start: &|name| {
            done.borrow_mut().push(format!("start {name}"));
            let progress = Progress {
                phase: Phase::Finishing,
                done: 0,
                of: 0,
            };
            Ok(Box::new(Work::made_up("x", progress, Some(Outcome::Done))) as Box<dyn Going>)
        },
        check: &|_| Ok(()),
        remove: &|name| {
            done.borrow_mut().push(format!("remove {name}"));
            Ok(())
        },
        interrupts: &|| &CALM,
        prefs: given.prefs,
        root: given.root,
    };
    let mut answers = given.answer.map(|a| a.as_bytes());
    let mut asked = Vec::new();
    let mut terminal = Terminal {
        answers: answers.as_mut().map(|a| a as &mut dyn BufRead),
        out: &mut asked,
        live: false,
    };
    let report = run_with(&options, &world, &mut terminal)?;
    Ok(Did {
        said: report.text,
        answered: report.answered,
        asked: String::from_utf8(asked).unwrap(),
        done: done.into_inner(),
    })
}

fn answering(answer: &'static str) -> Given {
    Given {
        answer: Some(answer),
        ..Given::default()
    }
}

#[test]
fn nothing_is_fetched_or_removed_before_a_yes_which_is_asked_after_saying_what_happens() {
    let did = run(answering("\n"), "connect CODEX").unwrap();
    assert_eq!(did.done, Vec::<String>::new());
    for told in [
        "the connector from example.org",
        "5.0 MB",
        "9.0 MB",
        "/data/assistants/x/1",
        "Go on?",
    ] {
        assert!(did.asked.contains(told), "{told}: {}", did.asked);
    }
    assert!(run(answering("n\n"), "remove claude").unwrap().done.is_empty());

    let did = run(answering("y\n"), "install codex").unwrap();
    assert_eq!(did.done, ["start Codex"]);
    assert_eq!(did.said, "Ready. Open Ask in sysman and choose Continue with Codex.");
    assert_eq!(
        run(Given::default(), "connect goose --yes").unwrap().done,
        ["start goose"]
    );
}

#[test]
fn without_a_terminal_nothing_that_changes_runs_unless_yes_was_given() {
    for line in ["connect codex", "remove claude"] {
        let Err(why) = run(Given::default(), line) else {
            panic!("{line}");
        };
        assert!(why.contains("--yes"), "{why}");
    }
    let mut old = offers();
    old[0].step = Step::Update;
    let given = || Given {
        offers: old.clone(),
        ..Given::default()
    };
    assert!(run(given(), "update").is_err());
    assert_eq!(run(given(), "update --yes").unwrap().done, ["start Claude"]);
}

#[test]
fn a_wrong_name_is_answered_with_the_right_ones() {
    let Err(why) = run(Given::default(), "check gemini") else {
        panic!();
    };
    assert!(why.ends_with("there are Claude, Codex, goose."), "{why}");
}

#[test]
fn remove_says_that_the_users_own_program_and_login_stay() {
    let did = run(answering("y\n"), "remove claude").unwrap();
    assert_eq!(did.done, ["remove Claude"]);
    assert!(did.asked.contains("your login stay"), "{}", did.asked);
    assert!(did.said.contains("your login stay"), "{}", did.said);
    let did = run(Given::default(), "remove codex").unwrap();
    assert!(
        did.done.is_empty() && did.said.contains("installed nothing"),
        "{}",
        did.said
    );
}

#[test]
fn root_changes_nothing_for_the_user() {
    for line in [
        "connect codex --yes",
        "update --yes",
        "remove claude --yes",
        "first claude",
    ] {
        let given = Given {
            root: true,
            ..Given::default()
        };
        let did = run(given, line).unwrap();
        assert!(
            !did.answered && did.done.is_empty() && did.said.contains("without sudo"),
            "{line}"
        );
    }
}

#[test]
fn choosing_the_first_one_keeps_the_other_settings_and_leaves_a_broken_file_alone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("ui.toml");
    std::fs::write(&file, "\"app.refresh\" = 7\n").unwrap();
    let given = || Given {
        prefs: file.clone(),
        ..Given::default()
    };
    assert!(run(given(), "first claude").unwrap().answered);
    let saved = Prefs::load(file.clone());
    assert_eq!(saved.get::<String>(FIRST).as_deref(), Some("Claude"));
    assert_eq!(saved.get::<u64>("app.refresh"), Some(7));
    assert!(run(given(), "list").unwrap().said.contains("Claude: Ready, goes first"));

    std::fs::write(&file, "\"app.refresh\" = 7\n[[[").unwrap();
    assert!(!run(given(), "first claude").unwrap().answered);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "\"app.refresh\" = 7\n[[[");
}

#[test]
fn json_has_every_state_and_a_problem_by_a_stable_name() {
    let mut all = offers();
    all.push(offer("OpenCode", Step::Update));
    all.push(offer("Gemini", Step::Problem(Problem::Hold("Gemini"))));
    let given = Given {
        offers: all,
        json: true,
        ..Given::default()
    };
    let json: serde_json::Value = serde_json::from_str(&run(given, "list").unwrap().said).unwrap();
    let states: Vec<&str> = json["assistants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["ready", "not_connected", "not_installed", "update", "problem"]);
    assert_eq!(json["assistants"][4]["problem"]["kind"], "cannot_be_held_back");
    assert_eq!(json["next"], "sysmanctl assistants update");

    let given = Given {
        json: true,
        ..Given::default()
    };
    let json: serde_json::Value = serde_json::from_str(&run(given, "connect codex --yes").unwrap().said).unwrap();
    assert_eq!(
        (&json["action"], &json["results"][0]["outcome"]),
        (&"connect".into(), &"done".into())
    );
}

struct Slow {
    stopped: Cell<bool>,
}

impl Going for Slow {
    fn progress(&self) -> Progress {
        Progress {
            phase: Phase::Fetching("Codex"),
            done: 1,
            of: 2,
        }
    }

    fn outcome(&self) -> Option<Outcome> {
        self.stopped.get().then_some(Outcome::Stopped)
    }

    fn stop(&self) {
        self.stopped.set(true);
    }
}

#[test]
fn ctrl_c_stops_the_work_waits_for_it_and_says_so() {
    let interrupted = AtomicBool::new(true);
    let work = Slow {
        stopped: Cell::new(false),
    };
    let mut said = Vec::new();
    let mut terminal = Terminal {
        answers: None,
        out: &mut said,
        live: false,
    };
    assert_eq!(follow(&work, &interrupted, &mut terminal), Outcome::Stopped);
    assert!(work.stopped.get());
    assert_eq!(String::from_utf8(said).unwrap(), "Stopping...\n");
}
