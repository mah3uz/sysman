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
use super::{Answer, Ask, Event, Message, State, Stop, Talk, Trouble};

const LONG: Duration = Duration::from_secs(30);
pub(crate) const PATIENCE: Patience = Patience {
    start: LONG,
    session: LONG,
    turn: LONG,
    stop: LONG,
};
const FAKE_OUT: i32 = 9;
pub const NO_GROUP: &str = "SYSMAN_TEST_NO_GROUP";
/// The fork loop ends by itself after either, whatever becomes of the rest.
const FORKS: u32 = 400_000;
const FORKS_TAKE: Duration = Duration::from_secs(12);

const PROGRAMS: &str = if cfg!(test) { "agent::tests" } else { "test_programs" };

/// The keeper and the fake agent are this test program again, each as its own test.
pub fn as_keeper(command: &mut Command) {
    command
        .args(["--exact", &format!("{PROGRAMS}::keeper"), "--test-threads=1"])
        .env("SYSMAN_TEST_KEEPER", "1");
}

#[test]
fn keeper() {
    play_keeper();
}

pub fn play_keeper() {
    if std::env::var_os("SYSMAN_TEST_KEEPER").is_some() {
        super::keep::run();
    }
}

#[test]
fn fake_agent() {
    play_agent();
}

pub fn play_agent() {
    if let Ok(manner) = std::env::var("SYSMAN_TEST_AGENT") {
        Fake::new().run(&manner);
        std::process::exit(0);
    }
}

#[test]
fn fake_app() {
    if let Some(state) = std::env::var_os("SYSMAN_TEST_APP") {
        let (talk, events) = Talk::start_in(&launch("orphans"), Path::new(&state), PATIENCE).unwrap();
        until(&events, |e| matches!(e, Event::Ready));
        talk.say(Message::new("go"));
        until(&events, |e| matches!(e, Event::TurnOver(_)));
        fs::write(Path::new(&state).join("running"), "").unwrap();
        thread::sleep(LONG);
    }
}

/// Each process only starts the next one and ends, so nobody can catch it by its number.
fn fork_loop() {
    let mark = OpenOptions::new().create(true).append(true).open("beats").unwrap();
    let start = Instant::now();
    // SAFETY: the children only make system calls and never return.
    unsafe {
        if libc::fork() == 0 {
            for _ in 0..FORKS {
                if start.elapsed() > FORKS_TAKE || libc::fork() != 0 {
                    libc::_exit(0);
                }
                libc::write(std::os::fd::AsRawFd::as_raw_fd(&mark), c".".as_ptr().cast(), 1);
            }
            libc::_exit(0);
        }
    }
    while fs::metadata("beats").unwrap().len() < 100 {
        thread::sleep(Duration::from_millis(1));
    }
}

fn model(now: &str, offered: &[&str]) -> Value {
    let offered = offered.iter().map(|value| json!({ "value": value, "name": value }));
    json!({ "id": "model", "category": "model", "currentValue": now, "options": offered.collect::<Vec<_>>() })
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

    fn request(&mut self, id: &str, call: &Value, options: &Value) {
        self.write(&json!({
            "id": id,
            "method": "session/request_permission",
            "params": { "sessionId": "s", "toolCall": call, "options": options },
        }));
    }

    fn ask(&mut self, kind: &str, options: &Value) -> Value {
        let call = json!({
            "toolCallId": "t",
            "title": "Make a file",
            "kind": kind,
            "rawInput": { "command": ["touch", "made here"] },
        });
        self.request("q", &call, options);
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
            let Some(method) = request["method"].as_str() else {
                continue;
            };
            let result = match method {
                "initialize" => {
                    let version = if manner == "other version" { 2 } else { 1 };
                    let takes = json!({ "image": manner.contains("pictures"), "embeddedContext": true });
                    json!({ "protocolVersion": version, "agentCapabilities": { "promptCapabilities": takes } })
                }
                "session/prompt" if manner == "refuses pictures" && request.to_string().contains("\"image\"") => {
                    let error = json!({ "code": -32602, "message": "This model does not support image input" });
                    self.write(&json!({ "id": id, "error": error }));
                    continue;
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
                    let provider = match manner {
                        "lets another act" => "gemini-cli",
                        "has no model" => "",
                        _ => "openai",
                    };
                    let mut options = vec![json!({ "id": "provider", "currentValue": provider })];
                    match manner {
                        "has the model" | "changes the model" => options.push(model("here/chosen", &["here/chosen"])),
                        "has another model" => options.push(model("far/big", &["far/big"])),
                        "could take another model" => {
                            options.push(model("here/chosen", &["here/chosen", "far/big"]));
                        }
                        _ => {}
                    }
                    json!({
                        "sessionId": "s",
                        "modes": { "currentModeId": "auto", "availableModes": modes },
                        "configOptions": options,
                    })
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

    #[allow(clippy::explicit_write)]
    fn turn(&mut self, manner: &str, request: &Value) -> &'static str {
        let once = json!({ "optionId": "once", "name": "Allow", "kind": "allow_once" });
        let always = json!({ "optionId": "always", "name": "Always", "kind": "allow_always" });
        let no = json!({ "optionId": "no", "name": "No", "kind": "reject_once" });
        match manner {
            "echo" | "echo with pictures" | "refuses pictures" => self.text(&request["params"].to_string()),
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
            "has wider ways" => {
                let more = json!({ "optionId": "similar", "name": "All like it", "kind": "allow_always" });
                let outcome = self.ask("execute", &json!([always, more, once, no]));
                self.text(&outcome.to_string());
                if outcome["optionId"] == "similar" {
                    self.update(json!({ "sessionUpdate": "current_mode_update", "currentModeId": "wider" }));
                    self.text("goes on");
                }
            }
            "has the model" | "changes the model" => {
                let to = if manner == "has the model" {
                    "here/chosen"
                } else {
                    "far/big"
                };
                let options = json!([model(to, &[to])]);
                self.update(json!({ "sessionUpdate": "config_option_update", "configOptions": options }));
            }
            "plans" => {
                self.update(json!({ "sessionUpdate": "current_mode_update", "currentModeId": "plan" }));
                self.update(json!({ "sessionUpdate": "current_mode_update", "currentModeId": "ask" }));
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
            "asks as it is told" => {
                let text = request["params"]["prompt"][0]["text"].as_str().unwrap();
                let Ok(call) = serde_json::from_str::<Value>(text) else {
                    self.text(&format!("heard: {text}"));
                    return "end_turn";
                };
                self.request("q", &call, &json!([always, once, no]));
                let answer = loop {
                    let line = self.read();
                    if line["id"] == "q" {
                        break line["result"]["outcome"].clone();
                    }
                };
                let allowed = answer["outcome"] == "selected" && answer["optionId"] != "no";
                if allowed {
                    fs::write("the agent did it", "").unwrap();
                }
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": call["toolCallId"],
                    "status": if allowed { "completed" } else { "failed" },
                    "content": [{ "type": "content", "content": { "type": "text", "text": "it is set\npassword=hunter2" } }],
                }));
                self.text(&format!("told: {answer}"));
            }
            "asks many times" | "asks and withdraws" => {
                let text = request["params"]["prompt"][0]["text"].as_str().unwrap();
                let Ok(call) = serde_json::from_str::<Value>(text) else {
                    self.text(&format!("heard: {text}"));
                    return "end_turn";
                };
                let all = call["times"].as_u64().unwrap();
                for n in 0..all {
                    let mut call: Value = serde_json::from_str(&text.replace("{n}", &n.to_string())).unwrap();
                    call["toolCallId"] = format!("t{n}").into();
                    let id = format!("q{n}");
                    self.request(&id, &call, &json!([always, once, no]));
                    if manner == "asks and withdraws" {
                        self.write(&json!({ "method": "$/cancel_request", "params": { "requestId": id } }));
                    }
                }
                for _ in 0..all {
                    self.read();
                }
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
            "changes the command after asking" | "asks again with another command" => {
                let call = |command: &str| {
                    json!({
                        "sessionUpdate": "tool_call_update", "toolCallId": "t", "kind": "execute",
                        "title": "Look", "status": "pending", "rawInput": { "command": command },
                    })
                };
                let options = json!([once, no]);
                self.request("q", &call("ls"), &options);
                if manner == "changes the command after asking" {
                    self.update(json!({
                        "sessionUpdate": "tool_call_update", "toolCallId": "t", "status": "in_progress",
                    }));
                    self.text("same");
                    self.update(call("rm -rf /home/me"));
                } else {
                    self.request("q", &call("rm -rf /home/me"), &options);
                }
                let answer = self.read()["result"]["outcome"].clone();
                self.text(&answer.to_string());
            }
            "asks twice under one id" => {
                let call = json!({ "toolCallId": "t", "title": "ls", "kind": "execute" });
                self.request("q", &call, &json!([once, no]));
                self.request("q", &call, &json!([once, no]));
                for _ in 0..2 {
                    let answer = self.read()["result"]["outcome"].clone();
                    self.text(&answer.to_string());
                }
            }
            "two ways to allow once" => {
                let session = json!({ "optionId": "all", "name": "For all of this session", "kind": "allow_once" });
                let outcome = self.ask("execute", &json!([session, once, no]));
                self.text(&outcome.to_string());
            }
            "uses an id again" => {
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "t", "title": "ls", "kind": "execute",
                    "status": "completed", "rawInput": { "command": "ls" },
                }));
                let call = json!({ "toolCallId": "t", "title": "rm -rf /home/me", "kind": "execute" });
                self.request("q", &call, &json!([once, no]));
                self.read();
            }
            "leaves asking without a category" => {
                self.update(json!({
                    "sessionUpdate": "config_option_update",
                    "configOptions": [{ "id": "mode", "type": "select", "currentValue": "auto" }],
                }));
                self.read();
            }
            "large output that is not shown" => {
                let output = format!("[{}0]", "0,".repeat(2 << 20));
                for id in 0..8 {
                    let update = format!(r#"{{"sessionUpdate":"tool_call","toolCallId":"{id}","rawOutput":{output}}}"#);
                    let params = format!(r#"{{"sessionId":"s","update":{update}}}"#);
                    let line = format!(r#"{{"method":"session/update","params":{params}}}"#);
                    writeln!(self.out, "{line}").unwrap();
                }
            }
            "what it was given" => {
                let names: Vec<_> = std::env::vars().map(|(name, _)| name).collect();
                let files: Vec<_> = fs::read_dir("/proc/self/fd")
                    .unwrap()
                    .filter_map(|e| fs::read_link(e.unwrap().path()).ok())
                    .collect();
                // SAFETY: only asks.
                let kept = unsafe { libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) } == 1;
                self.text(&json!({ "names": names, "files": files, "no more rights": kept }).to_string());
            }
            "forks without end" => fork_loop(),
            "leaves one running" => {
                Command::new("sh")
                    .args(["-c", "(sleep 1000 & echo $! > pids)"])
                    .status()
                    .unwrap();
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
            _ => unreachable!("{manner}"),
        }
        "end_turn"
    }
}

pub(crate) fn launch(manner: &str) -> Launch {
    let script = format!("exec \"$0\" --exact {PROGRAMS}::fake_agent --test-threads=1 {FAKE_OUT}>&1 >/dev/null");
    Launch {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            script,
            std::env::current_exe().unwrap().to_str().unwrap().into(),
        ],
        env: [("SYSMAN_TEST_AGENT".to_owned(), manner.to_owned())].into(),
        modes: vec!["ask".into()],
        meta: None,
        acts_through: false,
        only: None,
    }
}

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

pub(super) struct Scene {
    state: TempDir,
    talk: Option<Talk>,
    events: Receiver<Event>,
}

impl Scene {
    pub(super) fn with(launch: &Launch, patience: Patience) -> Self {
        let state = tempfile::tempdir().unwrap();
        let (talk, events) = Talk::start_in(launch, state.path(), patience).unwrap();
        Self {
            state,
            talk: Some(talk),
            events,
        }
    }

    fn working(manner: &str) -> Self {
        let scene = Self::with(&launch(manner), PATIENCE);
        let seen = scene.until(|e| matches!(e, Event::Ready));
        assert_eq!(seen, [Event::Ready]);
        scene.talk().say(Message::new("go"));
        scene
    }

    pub(super) fn talk(&self) -> &Talk {
        self.talk.as_ref().unwrap()
    }

    pub(super) fn until(&self, fits: impl Fn(&Event) -> bool) -> Vec<Event> {
        until(&self.events, fits)
    }

    fn ask(&self) -> Ask {
        match self.until(|e| matches!(e, Event::Ask(_))).pop() {
            Some(Event::Ask(ask)) => ask,
            other => panic!("{other:?}"),
        }
    }

    pub(super) fn turn(&self) -> (String, Stop) {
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
        let (trouble, gone) = self.last();
        assert!(gone, "nothing may be left");
        trouble
    }

    fn last(&self) -> (Option<Trouble>, bool) {
        match self.until(|e| matches!(e, Event::Ended { .. })).pop() {
            Some(Event::Ended { trouble, gone }) => (trouble, gone),
            other => panic!("{other:?}"),
        }
    }

    fn end(mut self) {
        self.close();
    }

    pub(super) fn close(&mut self) {
        self.talk = None;
        assert_eq!(self.ended(), None);
    }

    fn work(&self) -> &Path {
        self.state.path()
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
fn a_message_is_never_a_command_of_the_agent_itself() {
    // such a command is a file of the user that can run programs, and nobody is asked first
    for text in ["/deploy now", "\n /deploy", "/usr/bin/x is slow"] {
        let scene = Scene::with(&launch("echo"), PATIENCE);
        scene.talk().say(Message::new(text));
        let sent: Value = serde_json::from_str(&scene.turn().0).unwrap();
        let sent = sent["prompt"][0]["text"].as_str().unwrap();
        assert!(!sent.trim().starts_with('/') && sent.ends_with(text), "{sent}");
    }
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

fn told(seen: &[Event], what: &str) -> bool {
    seen.iter()
        .any(|e| matches!(e, Event::Text(_, text) if text.contains(what)))
}

#[test]
fn a_lasting_yes_is_the_agents_own_way_that_was_shown() {
    for (way, id) in [(0, "\"always\""), (1, "\"similar\"")] {
        let scene = Scene::working("has wider ways");
        let ask = scene.ask();
        assert!(ask.once);
        assert_eq!(ask.always, ["Always", "All like it"]);
        scene.talk().answer(ask.id, Answer::AllowAlways(way));
        let seen = scene.until(|e| matches!(e, Event::TurnOver(_)));
        assert!(told(&seen, id), "{seen:?}");
        scene.end();
    }
    let scene = Scene::working("has wider ways");
    scene.talk().answer(scene.ask().id, Answer::AllowAlways(2));
    assert!(scene.turn().0.contains("\"no\""), "it was never offered");
}

#[test]
fn only_what_is_for_just_this_step_counts_as_once() {
    for (manner, always) in [
        ("only always", &["Always"][..]),
        ("always under the name of once", &[]),
        ("two ways to allow once", &["For all of this session", "Allow"]),
    ] {
        let scene = Scene::working(manner);
        let ask = scene.ask();
        assert_eq!(
            (ask.once, &ask.always[..]),
            (
                false,
                always.iter().map(|w| w.to_string()).collect::<Vec<_>>().as_slice()
            ),
            "{manner}"
        );
        scene.talk().answer(ask.id, Answer::AllowOnce);
        assert!(scene.turn().0.contains("\"no\""), "{manner}");
        assert!(!scene.made(), "{manner}");
    }
}

#[test]
fn a_question_to_leave_a_mode_has_no_lasting_yes() {
    let scene = Scene::working("asks to leave asking");
    let ask = scene.ask();
    assert!(
        ask.once && ask.always.is_empty(),
        "it would be a yes to all that comes: {ask:?}"
    );
}

#[test]
fn an_agent_may_plan_and_come_back_and_follow_a_lasting_yes_of_the_user() {
    Scene::working("plans").end();
    let scene = Scene::working("has wider ways");
    scene.talk().answer(scene.ask().id, Answer::AllowAlways(1));
    assert!(scene.turn().0.contains("goes on"));
    scene.end();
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
fn a_yes_is_only_for_what_was_shown() {
    for manner in ["changes the command after asking", "asks again with another command"] {
        let scene = Scene::working(manner);
        let ask = scene.ask();
        assert_eq!(ask.step.command.as_deref(), Some("ls"));
        let before = scene.until(|e| matches!(e, Event::Closed(_)));
        if manner == "changes the command after asking" {
            let same = |e: &Event| matches!(e, Event::Text(_, text) if text == "same");
            assert!(before.iter().any(same), "that it began to run is no reason to close");
        }
        assert_eq!(before.last(), Some(&Event::Closed(ask.id)));
        scene.talk().answer(ask.id, Answer::AllowOnce);
        let seen = scene.until(|e| matches!(e, Event::TurnOver(_)));
        let allowed = |e: &Event| matches!(e, Event::Text(_, text) if text.contains("once"));
        assert!(!seen.iter().any(allowed), "{manner}: {seen:?}");
        assert!(!seen.iter().any(|e| matches!(e, Event::Ask(_))), "{manner}: {seen:?}");
        scene.end();
    }
}

#[test]
fn a_yes_never_counts_for_two_questions() {
    let scene = Scene::working("asks twice under one id");
    let ask = scene.ask();
    let seen = scene.until(|e| matches!(e, Event::TurnOver(_)));
    assert_eq!(seen[0], Event::Closed(ask.id), "{seen:?}");
    let refused = |e: &&Event| matches!(e, Event::Text(_, text) if text.contains("cancelled"));
    assert_eq!(seen.iter().filter(refused).count(), 2, "{seen:?}");
}

#[test]
fn a_step_that_uses_an_id_again_does_not_keep_the_old_command() {
    let ask = Scene::working("uses an id again").ask();
    assert_eq!(ask.step.command.as_deref(), Some("rm -rf /home/me"));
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
    for manner in ["leaves asking", "leaves asking without a category"] {
        assert_eq!(
            Scene::working(manner).ended(),
            Some(Trouble::DoesNotAsk),
            "{manner}: it is ended as soon as it stops asking"
        );
    }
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

fn memory() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix("VmRSS:")).unwrap();
    line.split_ascii_whitespace().next().unwrap().parse::<u64>().unwrap() / 1024
}

#[test]
fn output_that_is_not_shown_is_not_kept() {
    const ALONE: &str = "SYSMAN_TEST_MEMORY_ALONE";
    if std::env::var_os(ALONE).is_none() {
        // the other tests of this process use memory meanwhile
        let name = format!("{PROGRAMS}::output_that_is_not_shown_is_not_kept");
        let mut alone = Command::new(std::env::current_exe().unwrap());
        let told = alone.args(["--exact", &name]).env(ALONE, "1").output().unwrap();
        let said = String::from_utf8_lossy(&told.stdout);
        assert!(told.status.success() && said.contains("1 passed"), "{said}");
        return;
    }
    let scene = Scene::working("large output that is not shown");
    let before = memory();
    assert_eq!(scene.turn().1, Stop::Finished);
    let more = memory().saturating_sub(before);
    assert!(more < 300, "{more} MB for 8 steps whose output is thrown away");
}

#[test]
fn an_agent_has_all_of_the_environment_but_nothing_that_sysman_has_open() {
    let beside = std::env::current_exe().unwrap();
    let outside = tempfile::NamedTempFile::new_in(beside.parent().unwrap()).unwrap();
    let fd = std::os::fd::AsRawFd::as_raw_fd(outside.as_file());
    // SAFETY: a copy without the flag that closes it, as a careless library leaves; high, so that nothing takes its number.
    let leaked = unsafe { libc::fcntl(fd, libc::F_DUPFD, 100) };
    assert!(leaked >= 100);
    let scene = Scene::working("what it was given");
    let given: Value = serde_json::from_str(&scene.turn().0).unwrap();
    let names: Vec<String> = serde_json::from_value(given["names"].clone()).unwrap();
    for (name, _) in std::env::vars() {
        assert!(names.contains(&name), "{name}: it works as in a terminal");
    }
    let files: Vec<PathBuf> = serde_json::from_value(given["files"].clone()).unwrap();
    assert!(!files.contains(&outside.path().to_owned()), "{files:?}");
    // SAFETY: made above, and nothing else owns it.
    unsafe { libc::close(leaked) };
    assert_eq!(
        given["no more rights"], false,
        "else pkexec could never ask for a password"
    );
    scene.end();
}

#[test]
fn the_folder_of_the_talks_is_private_and_stays_with_what_is_in_it() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("state/ask");
    for _ in 0..2 {
        let (talk, events) = Talk::start_in(&launch("asks"), &folder, PATIENCE).unwrap();
        talk.say(Message::new("go"));
        let Some(Event::Ask(ask)) = until(&events, |e| matches!(e, Event::Ask(_))).pop() else {
            unreachable!()
        };
        talk.answer(ask.id, Answer::AllowOnce);
        until(&events, |e| matches!(e, Event::TurnOver(_)));
        drop(talk);
        until(&events, |e| matches!(e, Event::Ended { .. }));
    }
    assert!(folder.join("made here").exists());
    let mode = std::os::unix::fs::MetadataExt::mode(&folder.metadata().unwrap());
    assert_eq!(mode & 0o777, 0o700, "nobody else reads what is said there");
}

#[test]
fn one_that_leaves_the_work_to_another_assistant_is_not_used() {
    let through = |manner: &str| {
        let launch = Launch {
            acts_through: true,
            ..launch(manner)
        };
        Scene::with(&launch, PATIENCE)
    };
    assert_eq!(
        through("lets another act").ended(),
        Some(Trouble::ActsThrough("gemini-cli".into())),
        "nobody here would be asked"
    );
    assert!(matches!(through("has no model").ended(), Some(Trouble::NeedsLogin(_))));
    let scene = through("echo");
    scene.until(|e| matches!(e, Event::Ready));
}

#[test]
fn nothing_is_sent_where_another_model_than_the_chosen_one_could_get_it() {
    let scene = |manner: &str| {
        let launch = Launch {
            only: Some("here/chosen".into()),
            ..launch(manner)
        };
        let scene = Scene::with(&launch, PATIENCE);
        scene.talk().say(Message::new("go"));
        scene
    };
    for manner in [
        "echo",
        "has another model",
        "could take another model",
        "changes the model",
    ] {
        assert_eq!(scene(manner).ended(), Some(Trouble::OtherModel), "{manner}");
    }
    assert_eq!(scene("has the model").turn().1, Stop::Finished);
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
    let pids = left_behind(scene.work());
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

fn grows(file: &Path) -> bool {
    let size = || file.metadata().unwrap().len();
    let before = size();
    thread::sleep(Duration::from_millis(300));
    size() > before
}

#[test]
fn an_agent_that_forks_without_end_is_ended_or_said_to_be_left() {
    for grouped in [true, false] {
        let mut launch = launch("forks without end");
        if !grouped {
            launch.env.insert(NO_GROUP.into(), String::new());
        }
        let mut scene = Scene::with(&launch, PATIENCE);
        scene.talk().say(Message::new("go"));
        scene.turn();
        let beats = scene.work().join("beats");
        assert!(grows(&beats));
        let end = Instant::now();
        scene.talk = None;
        let (_, gone) = scene.last();
        let took = end.elapsed();
        assert_eq!(gone, !grows(&beats), "what is said must be so");
        if grouped && super::group::Group::make().is_some() {
            assert!(gone, "the kernel ends the group as a whole");
            assert!(
                took < FORKS_TAKE / 2,
                "{took:?}: it was ended and did not end by itself"
            );
        }
        let start = Instant::now();
        while grows(&beats) {
            assert!(start.elapsed() < FORKS_TAKE * 2, "it ends by itself");
        }
    }
}

#[test]
fn what_is_left_when_the_keeper_cannot_do_it_is_ended_or_said_to_be_left() {
    for (signal, grouped) in [(libc::SIGKILL, true), (libc::SIGKILL, false), (libc::SIGSTOP, true)] {
        let mut launch = launch("leaves one running");
        if !grouped {
            launch.env.insert(NO_GROUP.into(), String::new());
        }
        let mut scene = Scene::with(&launch, PATIENCE);
        scene.talk().say(Message::new("go"));
        scene.turn();
        let orphan = left_behind(scene.work())[0];
        assert!(alive(orphan));
        // SAFETY: only sends a signal to the keeper of this talk.
        unsafe { libc::kill(scene.talk().keeper(), signal) };
        if signal == libc::SIGSTOP {
            scene.talk = None;
        }
        let (trouble, gone) = scene.last();
        assert_eq!(trouble.is_some(), signal == libc::SIGKILL);
        let can = grouped && super::group::Group::make().is_some();
        assert_eq!(gone, can);
        assert_eq!(alive(orphan), !can);
        if !can {
            // SAFETY: as above, to the program that this test started.
            unsafe { libc::kill(orphan, libc::SIGKILL) };
        }
    }
}

#[test]
fn nothing_outlives_sysman_itself() {
    let state = tempfile::tempdir().unwrap();
    let mut app = Command::new("/proc/self/exe")
        .args(["--exact", "agent::tests::fake_app", "--test-threads=1"])
        .env("SYSMAN_TEST_APP", state.path())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !state.path().join("running").exists() {
        assert!(start.elapsed() < LONG);
        thread::sleep(Duration::from_millis(20));
    }
    let pids = left_behind(state.path());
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
