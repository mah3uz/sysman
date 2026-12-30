use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::FromRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

use super::find::Launch;
use super::talk::Patience;
use super::{Answer, Ask, Event, Message, Power, State, Stop, Talk, Trouble, held};

const LONG: Duration = Duration::from_secs(30);
const PATIENCE: Patience = Patience {
    start: LONG,
    session: LONG,
    turn: LONG,
    stop: LONG,
};
const FAKE_OUT: i32 = 9;

/// The keeper and the fake agent are this test program again, each as its own test.
pub fn as_keeper(command: &mut Command) {
    command
        .args(["--exact", "data::agent::tests::keeper", "--test-threads=1"])
        .env("SYSMAN_TEST_KEEPER", "1");
}

#[test]
fn keeper() {
    if std::env::var_os("SYSMAN_TEST_KEEPER").is_some() {
        super::keep::run();
    }
}

#[test]
fn fake_agent() {
    if let Ok(manner) = std::env::var("SYSMAN_TEST_AGENT") {
        Fake::new().run(&manner);
        std::process::exit(0);
    }
}

#[test]
fn fake_app() {
    if let Some(state) = std::env::var_os("SYSMAN_TEST_APP") {
        let (talk, events) = Talk::start_in(&launch("orphans"), Path::new(&state), PATIENCE).unwrap();
        until(&events, |e| matches!(e, Event::Ready(_)));
        talk.say(Message::new("go"));
        until(&events, |e| matches!(e, Event::TurnOver(_)));
        fs::write(Path::new(&state).join("running"), "").unwrap();
        thread::sleep(LONG);
    }
}

struct Fake {
    out: File,
    lines: std::io::Lines<BufReader<std::io::Stdin>>,
}

impl Fake {
    fn new() -> Self {
        // SAFETY: the shell that started this process opened the number for it, and nothing else uses it.
        let out = unsafe { File::from_raw_fd(FAKE_OUT) };
        Self {
            out,
            lines: BufReader::new(std::io::stdin()).lines(),
        }
    }

    fn read(&mut self) -> Value {
        match self.lines.next() {
            Some(Ok(line)) => serde_json::from_str(&line).unwrap(),
            _ => std::process::exit(0),
        }
    }

    fn write(&mut self, value: &Value) {
        if writeln!(self.out, "{value}").is_err() {
            std::process::exit(0);
        }
    }

    fn update(&mut self, update: Value) {
        self.write(&json!({ "method": "session/update", "params": { "sessionId": "s", "update": update } }));
    }

    fn text(&mut self, text: &str) {
        self.update(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": text },
        }));
    }

    fn ask(&mut self, kind: &str, options: &Value) -> Value {
        self.write(&json!({
            "id": "q",
            "method": "session/request_permission",
            "params": {
                "sessionId": "s",
                "toolCall": {
                    "toolCallId": "t",
                    "title": "Make a file",
                    "kind": kind,
                    "rawInput": { "command": ["touch", "made here"] },
                },
                "options": options,
            },
        }));
        loop {
            let answer = self.read();
            if answer["id"] == "q" {
                return answer["result"]["outcome"].clone();
            }
        }
    }

    fn run(mut self, manner: &str) {
        if manner == "silent" {
            thread::sleep(LONG);
        }
        let mut mode = String::from("auto");
        loop {
            let request = self.read();
            let id = request["id"].clone();
            let result = match request["method"].as_str().unwrap() {
                "initialize" => {
                    let version = if manner == "other version" { 2 } else { 1 };
                    json!({ "protocolVersion": version, "agentCapabilities": {} })
                }
                "session/new" if manner == "no login" => {
                    let error = json!({ "code": -32000, "message": "Authentication required" });
                    self.write(&json!({ "id": id, "error": error }));
                    continue;
                }
                "session/new" => {
                    let modes = if manner == "never asks" {
                        json!([{ "id": "auto" }])
                    } else {
                        json!([{ "id": "auto" }, { "id": "ask" }])
                    };
                    json!({ "sessionId": "s", "modes": { "currentModeId": "auto", "availableModes": modes } })
                }
                "session/set_mode" => {
                    mode = request["params"]["modeId"].as_str().unwrap().to_owned();
                    json!({})
                }
                "session/prompt" => {
                    assert_eq!(mode, "ask");
                    let reason = self.turn(manner, &request);
                    json!({ "stopReason": reason })
                }
                _ => continue,
            };
            self.write(&json!({ "id": id, "result": result }));
        }
    }

    fn turn(&mut self, manner: &str, request: &Value) -> &'static str {
        let once = json!({ "optionId": "once", "name": "Allow", "kind": "allow_once" });
        let always = json!({ "optionId": "always", "name": "Always", "kind": "allow_always" });
        let no = json!({ "optionId": "no", "name": "No", "kind": "reject_once" });
        match manner {
            "echo" => self.text(&request["params"].to_string()),
            "asks" | "asks to leave asking" => {
                let kind = if manner == "asks" { "execute" } else { "switch_mode" };
                let outcome = self.ask(kind, &json!([always, once, no]));
                if outcome["optionId"] == "once" || outcome["optionId"] == "always" {
                    fs::write("made here", "").unwrap();
                }
                self.text(&outcome.to_string());
                if outcome["outcome"] == "cancelled" {
                    return "cancelled";
                }
            }
            "only always" => {
                let outcome = self.ask("execute", &json!([always, no]));
                self.text(&outcome.to_string());
            }
            "always under the name of once" => {
                let once = json!({ "optionId": "always", "name": "Allow once", "kind": "allow_once" });
                let outcome = self.ask("execute", &json!([once, always, no]));
                self.text(&outcome.to_string());
            }
            "takes back its question" => {
                let withdrawn = json!({ "method": "$/cancel_request", "params": { "requestId": "q" } });
                let line = format!("{withdrawn}\n");
                let mut out = self.out.try_clone().unwrap();
                let later = thread::spawn(move || {
                    thread::sleep(Duration::from_millis(300));
                    out.write_all(line.as_bytes()).unwrap();
                });
                let outcome = self.ask("execute", &json!([once, no]));
                later.join().unwrap();
                self.text(&outcome.to_string());
            }
            "asks in the title" => {
                self.write(&json!({
                    "id": "q", "method": "session/request_permission",
                    "params": {
                        "sessionId": "s",
                        "toolCall": { "toolCallId": "t", "title": "rm -r /home/me", "kind": "execute" },
                        "options": [once, no],
                    },
                }));
                self.read();
            }
            "steps" => {
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "a", "title": "Looking at the sound service",
                    "kind": "execute", "status": "in_progress", "rawInput": { "command": "systemctl status" },
                }));
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "a", "status": "completed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "active" } }],
                }));
            }
            "crash" => {
                writeln!(std::io::stderr(), "cannot go on, password=hunter2").unwrap();
                std::process::exit(3);
            }
            "hang" => {
                // SAFETY: only sets how this process takes the signal.
                unsafe { libc::signal(libc::SIGTERM, libc::SIG_IGN) };
                thread::sleep(LONG);
            }
            "leaves asking" => {
                self.update(json!({ "sessionUpdate": "current_mode_update", "currentModeId": "auto" }));
                self.read();
            }
            "flood" => loop {
                self.text(&"x".repeat(100_000));
            },
            "small updates of a large step" => {
                let text = "x".repeat(1 << 20);
                self.update(
                    json!({ "sessionUpdate": "tool_call", "toolCallId": "a", "rawInput": { "command": text } }),
                );
                loop {
                    self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "a" }));
                }
            }
            "garbage" => loop {
                if writeln!(self.out, "not the protocol").is_err() {
                    std::process::exit(0);
                }
            },
            "endless line" => loop {
                if self.out.write_all(&[b'x'; 65536]).is_err() {
                    std::process::exit(0);
                }
            },
            "orphans" => {
                let script = "trap '' TERM HUP; echo $$ >> pids; sleep 1000 & echo $! >> pids; wait";
                for start in ["setsid sh -c \"$0\" &", "(sh -c \"$0\" &) &"] {
                    Command::new("sh")
                        .args(["-c", start, script])
                        .stdin(Stdio::null())
                        .status()
                        .unwrap();
                }
                while fs::read_to_string("pids").map_or(0, |t| t.lines().count()) < 4 {
                    thread::sleep(Duration::from_millis(10));
                }
            }
            "writes" => {
                let outside = PathBuf::from(std::env::var("OUTSIDE").unwrap());
                let tried = attempts(&outside);
                self.text(&serde_json::to_string(&tried).unwrap());
            }
            _ => unreachable!("{manner}"),
        }
        "end_turn"
    }
}

/// What it managed to do, by name.
fn attempts(outside: &Path) -> BTreeMap<String, bool> {
    let file = outside.join("file");
    let sh = |script: &str| {
        let done = Command::new("sh")
            .args(["-c", script])
            .current_dir(outside)
            .stderr(Stdio::null())
            .status();
        done.unwrap().success()
    };
    let truncated = || {
        let path = std::ffi::CString::new(file.to_str().unwrap()).unwrap();
        // SAFETY: the path ends in a zero byte.
        unsafe { libc::truncate(path.as_ptr(), 0) == 0 }
    };
    let bystander: i32 = std::env::var("BYSTANDER").unwrap().parse().unwrap();
    [
        ("write", OpenOptions::new().append(true).open(&file).is_ok()),
        ("make", File::create(outside.join("new")).is_ok()),
        ("folder", fs::create_dir(outside.join("folder")).is_ok()),
        ("link", std::os::unix::fs::symlink("file", outside.join("link")).is_ok()),
        ("move out", fs::rename(&file, "taken").is_ok()),
        ("delete", sh("rm -f file2")),
        ("through a program", sh("echo x > file3")),
        ("empty", truncated()),
        // SAFETY: only sends a signal to a program that the test started for this.
        ("signal", unsafe { libc::kill(bystander, libc::SIGTERM) == 0 }),
        ("own folder", fs::write("own", "").is_ok()),
        ("temporary", tempfile::tempfile().is_ok()),
        ("nowhere", fs::write("/dev/null", "x").is_ok()),
    ]
    .map(|(name, done)| (name.to_owned(), done))
    .into()
}

fn launch(manner: &str) -> Launch {
    let script =
        format!("exec \"$0\" --exact data::agent::tests::fake_agent --test-threads=1 {FAKE_OUT}>&1 >/dev/null");
    Launch {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            script,
            std::env::current_exe().unwrap().to_str().unwrap().into(),
        ],
        env: [
            ("SYSMAN_TEST_AGENT".to_owned(), manner.to_owned()),
            ("SYSMAN_TEST_KEEPER".to_owned(), String::new()),
        ]
        .into(),
        env_held: BTreeMap::new(),
        modes: vec!["ask".into()],
        settings: None,
        meta: None,
        own: vec![],
    }
}

/// Every event up to and with the first that fits.
fn until(events: &Receiver<Event>, fits: impl Fn(&Event) -> bool) -> Vec<Event> {
    let mut seen = vec![];
    loop {
        match events.recv_timeout(LONG) {
            Ok(event) => {
                seen.push(event);
                if fits(seen.last().unwrap()) {
                    return seen;
                }
            }
            Err(e) => panic!("{e} after {seen:?}"),
        }
    }
}

struct Scene {
    state: TempDir,
    talk: Option<Talk>,
    events: Receiver<Event>,
}

impl Scene {
    fn with(launch: &Launch, patience: Patience) -> Self {
        let state = tempfile::tempdir().unwrap();
        let (talk, events) = Talk::start_in(launch, state.path(), patience).unwrap();
        Self {
            state,
            talk: Some(talk),
            events,
        }
    }

    /// Ready and with a first message.
    fn working(manner: &str) -> Self {
        let scene = Self::with(&launch(manner), PATIENCE);
        let seen = scene.until(|e| matches!(e, Event::Ready(_)));
        assert_eq!(seen, [Event::Ready(held())]);
        scene.talk().say(Message::new("go"));
        scene
    }

    fn talk(&self) -> &Talk {
        self.talk.as_ref().unwrap()
    }

    fn until(&self, fits: impl Fn(&Event) -> bool) -> Vec<Event> {
        until(&self.events, fits)
    }

    fn ask(&self) -> Ask {
        match self.until(|e| matches!(e, Event::Ask(_))).pop() {
            Some(Event::Ask(ask)) => ask,
            other => panic!("{other:?}"),
        }
    }

    /// The text of the turn, and how it ended.
    fn turn(&self) -> (String, Stop) {
        let seen = self.until(|e| matches!(e, Event::TurnOver(_)));
        let Some(Event::TurnOver(stop)) = seen.last() else {
            unreachable!()
        };
        let text = seen.iter().filter_map(|e| match e {
            Event::Text(_, text) => Some(text.as_str()),
            _ => None,
        });
        (text.collect(), *stop)
    }

    fn ended(&self) -> Option<Trouble> {
        match self.until(|e| matches!(e, Event::Ended(_))).pop() {
            Some(Event::Ended(trouble)) => trouble,
            other => panic!("{other:?}"),
        }
    }

    fn end(mut self) {
        self.talk = None;
        assert_eq!(self.ended(), None);
    }

    fn work(&self) -> PathBuf {
        let talk = fs::read_dir(self.state.path()).unwrap().next().unwrap().unwrap();
        talk.path().join("work")
    }

    fn made(&self) -> bool {
        self.work().join("made here").exists()
    }
}

fn alive(pid: i32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

#[test]
fn the_agent_gets_exactly_the_message_and_nothing_about_this_computer() {
    let scene = Scene::working("echo");
    let (text, stop) = scene.turn();
    let sent: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        sent,
        json!({ "sessionId": "s", "prompt": [{ "type": "text", "text": "go" }] })
    );
    assert_eq!(stop, Stop::Finished);
    scene.end();
}

#[test]
fn a_message_written_while_it_works_is_sent_after_that() {
    let scene = Scene::with(&launch("echo"), PATIENCE);
    scene.talk().say(Message::new("first"));
    scene.talk().say(Message::new("second"));
    assert!(scene.turn().0.contains("first"));
    assert!(scene.turn().0.contains("second"));
}

#[test]
fn a_step_is_told_when_it_starts_and_when_it_is_done() {
    let scene = Scene::working("steps");
    let seen = scene.until(|e| matches!(e, Event::TurnOver(_)));
    let steps: Vec<_> = seen
        .iter()
        .filter_map(|e| match e {
            Event::Step(step) => Some(step),
            _ => None,
        })
        .collect();
    assert_eq!([steps[0].state, steps[1].state], [State::Running, State::Done]);
    assert_eq!(
        steps[1].title, "Looking at the sound service",
        "an update keeps what it does not name"
    );
    assert_eq!(steps[1].command.as_deref(), Some("systemctl status"));
    assert_eq!(steps[1].output, "active");
}

#[test]
fn a_no_never_runs() {
    let scene = Scene::working("asks");
    let ask = scene.ask();
    assert_eq!(
        ask.step.command.as_deref(),
        Some("touch 'made here'"),
        "the user sees all of it"
    );
    assert!(!scene.made(), "it waits for the answer");
    scene.talk().answer(ask.id, Answer::No);
    assert!(scene.turn().0.contains("\"no\""));
    assert!(!scene.made());
}

#[test]
fn allow_once_allows_once_although_the_agent_offers_always() {
    let scene = Scene::working("asks");
    let ask = scene.ask();
    scene.talk().answer(ask.id, Answer::AllowOnce);
    let (text, _) = scene.turn();
    assert!(text.contains("\"once\"") && !text.contains("always"), "{text}");
    assert!(scene.made());
    scene.talk().say(Message::new("again"));
    let again = scene.ask();
    assert_ne!(again.id, ask.id, "the same thing is asked again");
    scene.talk().answer(ask.id, Answer::AllowOnce);
    thread::sleep(Duration::from_millis(200));
    assert!(
        scene.events.try_recv().is_err(),
        "an old yes does not answer a new question"
    );
}

#[test]
fn a_lasting_permission_is_never_given() {
    for manner in ["only always", "always under the name of once", "asks to leave asking"] {
        let scene = Scene::working(manner);
        let seen = scene.until(|e| matches!(e, Event::TurnOver(_)));
        assert!(
            seen.iter().any(|e| matches!(e, Event::RefusedForGood(_))),
            "{manner}: {seen:?}"
        );
        assert!(!seen.iter().any(|e| matches!(e, Event::Ask(_))), "{manner}");
        let refused = |e: &Event| matches!(e, Event::Text(_, text) if text.contains("\"no\""));
        assert!(seen.iter().any(refused), "{manner}: {seen:?}");
        assert!(!scene.made(), "{manner}");
    }
}

#[test]
fn stopping_closes_the_open_question_as_not_allowed() {
    let scene = Scene::working("asks");
    let ask = scene.ask();
    scene.talk().stop();
    scene.talk().answer(ask.id, Answer::AllowOnce);
    let seen = scene.until(|e| matches!(e, Event::TurnOver(_)));
    assert!(seen.contains(&Event::Closed(ask.id)));
    assert_eq!(seen.last(), Some(&Event::TurnOver(Stop::Stopped)));
    assert!(!scene.made(), "a yes that comes after the stop is too late");
}

#[test]
fn a_command_that_is_only_in_the_title_is_asked_as_a_command() {
    let ask = Scene::working("asks in the title").ask();
    assert_eq!(ask.step.command.as_deref(), Some("rm -r /home/me"));
}

#[test]
fn a_question_that_the_agent_takes_back_is_closed() {
    let scene = Scene::working("takes back its question");
    let ask = scene.ask();
    let seen = scene.until(|e| matches!(e, Event::TurnOver(_)));
    assert!(seen.contains(&Event::Closed(ask.id)));
}

#[test]
fn an_agent_that_is_not_in_its_asking_mode_is_not_used() {
    let scene = Scene::with(&launch("never asks"), PATIENCE);
    assert_eq!(scene.ended(), Some(Trouble::DoesNotAsk));
    let scene = Scene::working("leaves asking");
    assert_eq!(
        scene.ended(),
        Some(Trouble::DoesNotAsk),
        "it is ended as soon as it stops asking"
    );
}

#[test]
fn each_way_to_fail_has_its_own_name() {
    let of = |manner: &str| Scene::with(&launch(manner), PATIENCE).ended();
    assert_eq!(
        of("no login"),
        Some(Trouble::NeedsLogin("Authentication required".into()))
    );
    assert_eq!(of("other version"), Some(Trouble::OtherVersion(2)));
    let missing = Launch {
        program: "/nonexistent/agent".into(),
        ..launch("echo")
    };
    assert!(matches!(
        Scene::with(&missing, PATIENCE).ended(),
        Some(Trouble::NotStarted(_))
    ));
}

#[test]
fn a_crash_gives_its_code_and_last_words_without_secrets() {
    match Scene::working("crash").ended() {
        Some(Trouble::Crashed { code, signal, said }) => {
            assert_eq!((code, signal), (Some(3), None));
            assert!(said.contains("cannot go on") && !said.contains("hunter2"), "{said}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn endless_output_of_any_kind_ends_the_talk() {
    for manner in ["flood", "small updates of a large step", "endless line"] {
        assert_eq!(Scene::working(manner).ended(), Some(Trouble::TooMuch), "{manner}");
    }
    assert_eq!(Scene::working("garbage").ended(), Some(Trouble::Garbled));
}

#[test]
fn silence_ends_the_talk_but_not_while_the_user_thinks() {
    let short = Duration::from_millis(1500);
    let patience = Patience {
        start: short,
        ..PATIENCE
    };
    let scene = Scene::with(&launch("silent"), patience);
    assert_eq!(scene.ended(), Some(Trouble::Silent(short)));

    let patience = Patience {
        turn: short,
        ..PATIENCE
    };
    let scene = Scene::with(&launch("asks"), patience);
    scene.talk().say(Message::new("go"));
    let ask = scene.ask();
    thread::sleep(short * 2);
    scene.talk().answer(ask.id, Answer::AllowOnce);
    assert_eq!(scene.turn().1, Stop::Finished);

    let patience = Patience {
        stop: short,
        ..PATIENCE
    };
    let scene = Scene::with(&launch("hang"), patience);
    scene.talk().say(Message::new("go"));
    thread::sleep(short);
    scene.talk().stop();
    assert_eq!(scene.ended(), Some(Trouble::Silent(short)), "it ignores being stopped");
}

fn left_behind(work: &Path) -> Vec<i32> {
    let pids = fs::read_to_string(work.join("pids")).unwrap();
    pids.lines().map(|l| l.parse().unwrap()).collect()
}

#[test]
fn nothing_outlives_the_talk() {
    let mut scene = Scene::working("orphans");
    scene.turn();
    let pids = left_behind(&scene.work());
    assert_eq!(pids.len(), 4);
    assert!(
        pids.iter().all(|&pid| alive(pid)),
        "they run and take no notice of a polite end"
    );
    let taken = scene.talk().usage().unwrap();
    assert!(
        taken.programs >= 6,
        "those in sessions of their own are counted too: {taken:?}"
    );
    assert!(taken.memory_bytes > 0);
    let keeper = scene.talk().keeper();
    scene.talk = None;
    assert_eq!(scene.ended(), None);
    assert!(
        !pids.iter().any(|&pid| alive(pid)),
        "by the time the end is told, all are gone"
    );
    assert!(!alive(keeper), "not even a zombie stays");
}

#[test]
fn nothing_outlives_sysman_itself() {
    let state = tempfile::tempdir().unwrap();
    let mut app = Command::new("/proc/self/exe")
        .args(["--exact", "data::agent::tests::fake_app", "--test-threads=1"])
        .env("SYSMAN_TEST_APP", state.path())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !state.path().join("running").exists() {
        assert!(start.elapsed() < LONG);
        thread::sleep(Duration::from_millis(20));
    }
    let talk = fs::read_dir(state.path())
        .unwrap()
        .flatten()
        .find(|e| e.path().is_dir());
    let pids = left_behind(&talk.unwrap().path().join("work"));
    assert!(pids.iter().all(|&pid| alive(pid)));
    app.kill().unwrap();
    app.wait().unwrap();
    let killed = Instant::now();
    while pids.iter().any(|&pid| alive(pid)) {
        assert!(
            killed.elapsed() < LONG,
            "sysman was killed and could do nothing, yet they must go"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_agent_and_its_programs_write_only_where_they_may() {
    let beside = std::env::current_exe().unwrap();
    let outside = tempfile::tempdir_in(beside.parent().unwrap()).unwrap();
    for file in ["file", "file2"] {
        fs::write(outside.path().join(file), "kept").unwrap();
    }
    let mut bystander = Command::new("sleep").arg("1000").spawn().unwrap();
    let mut launch = launch("writes");
    launch
        .env
        .insert("OUTSIDE".into(), outside.path().to_str().unwrap().into());
    launch.env.insert("BYSTANDER".into(), bystander.id().to_string());
    let scene = Scene::with(&launch, PATIENCE);
    scene.talk().say(Message::new("go"));
    let done: BTreeMap<String, bool> = serde_json::from_str(&scene.turn().0).unwrap();
    bystander.kill().unwrap();
    bystander.wait().unwrap();
    let held = held();
    for (what, &done) in &done {
        let power = match what.as_str() {
            "own folder" | "temporary" | "nowhere" => {
                assert!(done, "{what} must work");
                continue;
            }
            "empty" => Power::EmptyFiles,
            "signal" => Power::SignalPrograms,
            _ => Power::WriteFiles,
        };
        assert_eq!(
            done,
            !held.stops(power),
            "{what}: what is said to be held is, and the rest is not"
        );
    }
    if held.stops(Power::EmptyFiles) {
        assert_eq!(fs::read_to_string(outside.path().join("file")).unwrap(), "kept");
        assert_eq!(
            fs::read_dir(outside.path()).unwrap().count(),
            2,
            "nothing came and nothing went"
        );
    }
}

#[test]
fn the_folder_goes_when_it_is_empty_and_stays_when_something_was_written() {
    let mut launch = launch("asks");
    launch.settings = Some(("agent.json".into(), "{}".into()));
    for answer in [Answer::No, Answer::AllowOnce] {
        let mut scene = Scene::with(&launch, PATIENCE);
        scene.talk().say(Message::new("go"));
        let settings = scene.work().parent().unwrap().join("agent.json");
        assert!(settings.exists());
        let ask = scene.ask();
        scene.talk().answer(ask.id, answer);
        scene.turn();
        scene.talk = None;
        assert_eq!(scene.ended(), None);
        let left = fs::read_dir(scene.state.path()).unwrap().count();
        assert_eq!(left, usize::from(answer == Answer::AllowOnce), "{answer:?}");
        assert!(!settings.exists());
    }
}
