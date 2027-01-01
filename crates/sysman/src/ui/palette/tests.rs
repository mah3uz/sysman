use std::cell::RefCell;

use gpui::{TestAppContext, VisualTestContext};
use schema::processes::Process;

use super::*;
use crate::data::logs::fake;
use crate::data::prefs::Prefs;
use crate::data::units::{Unit, fake::unit};
use crate::screens::logs::Logs;
use crate::screens::processes::Processes;
use crate::screens::services::Services;
use crate::ui::actions::{Find, OpenTab};
use crate::ui::shell::{Shell, settle, test_window};

type Answer = Result<Vec<Entry>, String>;

thread_local! {
    static ANSWERS: RefCell<Vec<(Source, Answer)>> = RefCell::default();
}

pub(super) fn answer(source: Source) -> Answer {
    ANSWERS.with_borrow(|all| {
        let answer = all.iter().find(|(s, _)| *s == source);
        answer.map_or(Ok(vec![]), |(_, a)| a.clone())
    })
}

fn answers(all: Vec<(Source, Answer)>) {
    ANSWERS.set(all);
}

fn process(pid: u32, comm: &str, user: &str) -> Process {
    serde_json::from_value(serde_json::json!({
        "pid": pid, "ppid": 1, "comm": comm, "state": "S", "threads": 1, "rss_bytes": 1, "cpu_pct": 0.0,
        "user": user, "cmdline": comm, "start_time": 1000 + u64::from(pid),
    }))
    .unwrap()
}

fn listener(port: u16, protocol: &str, comm: &str, pid: u32) -> serde_json::Value {
    serde_json::json!({
        "protocol": protocol, "address": "0.0.0.0", "port": port, "uid": 0, "inode": port,
        "holders": [{ "pid": pid, "start_time": 1, "comm": comm }],
    })
}

fn connection(remote: &str, port: u16, comm: &str) -> serde_json::Value {
    serde_json::json!({
        "proto": "tcp", "state": "established", "direction": "out", "local": { "addr": "10.0.0.2", "port": 50000 },
        "remote": { "addr": remote, "port": port }, "uid": 1000, "comm": comm, "cookie": port, "since": 1,
    })
}

fn service(name: &str, description: &str, user: bool) -> Unit {
    Unit {
        kind: name.rsplit_once('.').unwrap().1.into(),
        description: description.into(),
        user,
        ..unit(name, "active", "running")
    }
}

fn machine() -> Vec<(Source, Answer)> {
    let table = [
        process(10, "firefox", "ann"),
        process(11, "firefox", "ann"),
        process(12, "bluetoothd", "root"),
        process(13, "node", "ann"),
        process(80, "postgres", "ann"),
    ];
    let units = [
        service("bluetooth.service", "Bluetooth service", false),
        service("bluetooth.target", "Bluetooth Support", false),
        service("sshd.service", "OpenSSH Daemon", false),
        service("sys-devices-blue.device", "Blue", false),
    ];
    let mut processes = sources::processes(&table);
    processes.extend(sources::users(&table, |pid| Some(if pid == 12 { 0 } else { 1000 })));
    processes.extend(sources::pids(&table));
    let listeners = serde_json::from_value(serde_json::json!({ "listeners": [
        listener(8080, "tcp", "node", 13),
        listener(5432, "tcp", "postgres", 80),
        listener(5432, "tcp6", "postgres", 80),
        listener(80, "tcp", "nginx", 14),
    ]}))
    .unwrap();
    let talking = serde_json::from_value(serde_json::json!({ "t": 1.0, "total": 2, "connections": [
        connection("192.168.1.20", 443, "firefox"),
        connection("192.168.1.20", 22, "ssh"),
    ]}))
    .unwrap();
    let mut network = sources::ports(&listeners);
    network.extend(sources::remotes(&talking));
    let logged = sources::log_sources(&["cups.service".into(), "session-1.scope".into()], &["pipewire".into()]);
    vec![
        (Source::Network, Ok(network)),
        (Source::Journal, Ok(logged)),
        (Source::Processes, Ok(processes)),
        (Source::System, Ok(sources::units(&units))),
        (Source::User, Err("no session bus".into())),
    ]
}

fn everything() -> Vec<Entry> {
    let mut all = sources::own(&commands(), |_| true, &Prefs::load("/dev/null/ui.toml".into()));
    all.extend(machine().into_iter().filter_map(|(_, a)| a.ok()).flatten());
    all
}

fn palette(entries: Vec<Entry>, cx: &mut VisualTestContext) -> Entity<Palette> {
    answers(vec![]);
    cx.update(|window, cx| cx.new(|cx| Palette::new(entries, false, window, cx)))
}

fn search(palette: &Entity<Palette>, text: &str, cx: &mut VisualTestContext) -> Vec<String> {
    palette.update_in(cx, |this, window, cx| {
        this.input.update(cx, |s, cx| {
            s.set_value(text.to_owned(), window, cx);
            cx.emit(InputEvent::Change);
        });
    });
    listed(palette, cx)
}

fn listed(palette: &Entity<Palette>, cx: &VisualTestContext) -> Vec<String> {
    palette.read_with(cx, |this, _| {
        this.found.iter().map(|&i| this.entries[i].name.to_string()).collect()
    })
}

fn choose(text: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input(text);
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
}

#[test]
fn every_action_is_reachable_from_the_palette() {
    let commands = commands();
    let all = everything();
    let others = commands.iter().filter(|c| !c.action.as_any().is::<Find>());
    for command in others {
        let open = command.action.as_any().downcast_ref::<OpenTab>();
        let reached = all.iter().any(|e| match (&e.go, open) {
            (Go::Run(at), None) => commands[*at].action.partial_eq(command.action.as_ref()),
            (Go::Screen(tab, View::Main), Some(OpenTab(wanted))) => tab == wanted && e.keys == command.keys,
            _ => false,
        });
        assert!(reached, "{} is only for who knows its key", command.label);
    }
}

#[test]
fn a_screen_is_offered_only_what_it_can_do_now() {
    let commands = commands();
    let own = sources::own(&commands, |c| !c.on_screen, &Prefs::load("/dev/null/ui.toml".into()));
    assert!(
        own.iter().all(|e| !e.name.contains("selected process")),
        "nothing is selected"
    );
}

#[test]
fn ids_are_unique_or_a_choice_would_bring_back_another_thing() {
    let mut ids: Vec<String> = everything().into_iter().map(|e| e.id).collect();
    let all = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), all);
}

#[test]
fn a_name_from_another_program_cannot_draw_outside_its_row() {
    let hostile = sources::processes(&[process(1, "a\n\u{202e}b\u{1b}[31m", "ann")]);
    assert!(
        !hostile[0].name.contains(['\n', '\u{202e}', '\u{1b}']),
        "{:?}",
        hostile[0].name
    );
}

#[gpui::test]
fn a_few_letters_put_what_was_meant_first(cx: &mut TestAppContext) {
    let (_, cx) = test_window(cx);
    let palette = palette(everything(), cx);
    for (typed, wanted) in [
        ("blue", "bluetooth.service"),
        ("bluetooth", "bluetooth.service"),
        ("firefox", "firefox"),
        ("disk", "Disk"),
        ("disk map", "Disk Map"),
        ("dark", "Appearance"),
        ("ann", "ann"),
        ("ssh", "sshd.service"),
        ("daemon", "sshd.service"),
    ] {
        let found = search(&palette, typed, cx);
        assert_eq!(found.first().map(String::as_str), Some(wanted), "{typed}: {found:?}");
    }
    assert_eq!(search(&palette, "help", cx)[0], "Ask", "its old name still finds it");
    let found = search(&palette, "sett", cx);
    assert_eq!(found[0], "Settings");
    assert!(
        !found.contains(&"Text size".to_owned()),
        "a setting is not named by being in Settings"
    );
    assert!(!search(&palette, "blue", cx).contains(&"sys-devices-blue.device".to_owned()));
}

#[gpui::test]
fn what_was_chosen_before_wins_a_tie_and_nothing_more(cx: &mut TestAppContext) {
    let (_, cx) = test_window(cx);
    let palette = palette(everything(), cx);
    palette.update(cx, |this, _| {
        this.recent = serde_recent(&["unit:bluetooth.target", "Process:node"]);
    });
    assert_eq!(search(&palette, "blue", cx)[0], "bluetooth.target");
    let found = search(&palette, "no", cx);
    assert_eq!(found[0], "node");
    let found = search(&palette, "disk", cx);
    assert_eq!(found[0], "Disk", "a better match stays first");
    assert_eq!(
        search(&palette, "", cx)[..2],
        ["bluetooth.target", "node"],
        "and is there before typing"
    );
}

fn serde_recent(ids: &[&str]) -> Recent {
    let mut recent = Recent::default();
    ids.iter().rev().for_each(|id| recent.add(id));
    recent
}

#[gpui::test]
fn a_late_source_fills_in_below_and_moves_nothing_under_the_reader(cx: &mut TestAppContext) {
    let (_, cx) = test_window(cx);
    let own = sources::own(&commands(), |_| true, &Prefs::load("/dev/null/ui.toml".into()));
    let palette = palette(own, cx);
    let before = search(&palette, "se", cx);
    palette.update(cx, |this, cx| {
        this.step(2, cx);
        this.waiting = vec![Source::System];
        this.answered(Source::System, machine().remove(1).1);
    });
    let after = listed(&palette, cx);
    assert_eq!(after[..before.len()], before);
    assert!(after.len() > before.len());
    palette.read_with(cx, |this, _| assert_eq!((this.selected, this.waiting.len()), (2, 0)));
}

#[gpui::test]
fn the_log_is_offered_only_once_everything_was_asked(cx: &mut TestAppContext) {
    let (_, cx) = test_window(cx);
    let palette = palette(everything(), cx);
    search(&palette, "qqxx", cx);
    palette.update(cx, |this, _| {
        this.waiting = vec![Source::System];
        assert!(!this.offers_logs(), "a service may still have that name");
        this.answered(Source::System, Err("no systemd".into()));
        assert!(this.offers_logs());
        assert_eq!(this.unread.len(), 1, "and what could not be read is said");
    });
}

#[gpui::test]
fn typing_and_enter_land_on_the_thing(cx: &mut TestAppContext) {
    fake::install(vec![]);
    let (shell, cx) = test_window(cx);
    answers(machine());
    let on = |shell: &Entity<Shell>, cx: &VisualTestContext| {
        shell.read_with(cx, |s, _| {
            (
                s.screen::<Services>().is_some(),
                s.screen::<Processes>().is_some(),
                s.screen::<Logs>().is_some(),
            )
        })
    };
    choose("blue", cx);
    assert_eq!(
        on(&shell, cx),
        (true, false, false),
        "one source failed and the others still answer"
    );
    choose("firefox", cx);
    assert_eq!(on(&shell, cx), (false, true, false));
    choose("no such thing", cx);
    assert_eq!(on(&shell, cx), (false, false, true));
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input("disk");
    cx.simulate_keystrokes("down up escape");
    settle(cx);
    cx.update(|window, cx| assert!(!window.has_active_dialog(cx), "Escape closes it"));
    assert_eq!(on(&shell, cx), (false, false, true), "and goes nowhere");
}

#[gpui::test]
fn ending_a_process_from_the_palette_still_asks(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    let mut child = std::process::Command::new("sleep").arg("60").spawn().unwrap();
    let me = crate::data::logs::user_name(unsafe { libc::getuid() }).unwrap();
    let sleeper = process(child.id(), "sleep", &me);
    answers(vec![(
        Source::Processes,
        Ok(sources::processes(std::slice::from_ref(&sleeper))),
    )]);
    shell.update(cx, |shell, cx| shell.feed_table(vec![sleeper.clone()], cx));
    choose("sleep", cx);
    shell.update(cx, |shell, cx| shell.feed_table(vec![sleeper], cx));
    settle(cx);
    choose("end the selected", cx);
    let asked = cx.update(|window, cx| window.has_active_dialog(cx));
    let running = child.try_wait().unwrap().is_none();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(asked, "the question of the End button");
    assert!(running, "nothing is ended by Enter alone");
}

#[gpui::test]
fn nothing_of_it_runs_once_it_is_closed(cx: &mut TestAppContext) {
    let (_, cx) = test_window(cx);
    answers(machine());
    let palette = palette(vec![], cx).downgrade();
    settle(cx);
    cx.update(|_, _| {});
    assert!(palette.upgrade().is_none());
}

fn take(typed: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input(typed);
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
}

#[gpui::test]
fn a_units_verb_is_taken_from_the_palette_and_still_asks(cx: &mut TestAppContext) {
    use crate::data::units::{Id, Verb, fake as systemd};

    let (_shell, cx) = test_window(cx);
    cx.update(|_, cx| navigate(Tab::Services, View::Main, Default::default(), cx));
    settle(cx);
    systemd::send(systemd::listed(vec![unit("z.service", "active", "running")]));
    settle(cx);
    cx.simulate_keystrokes("down");
    settle(cx);
    take("stop the selected", cx);
    assert!(systemd::asked().is_empty(), "the question comes first");
    cx.simulate_keystrokes("enter");
    settle(cx);
    let id = Id {
        name: "z.service".into(),
        user: false,
    };
    assert_eq!(systemd::asked(), [(Verb::Stop, id)]);
}

#[gpui::test]
fn a_process_is_paused_or_given_less_from_the_palette(cx: &mut TestAppContext) {
    use crate::data::calm::tests as desk;

    desk::on_screen();
    let (shell, cx) = test_window(cx);
    let me = crate::screens::processes::current_user().unwrap();
    let mut firefox = process(10, "firefox", &me);
    firefox.start_time = 10;
    shell.update(cx, |shell, cx| shell.feed_table(vec![firefox], cx));
    settle(cx);
    cx.update(|_, cx| navigate(Tab::Processes, View::Main, Default::default(), cx));
    settle(cx);
    cx.simulate_keystrokes("down");
    settle(cx);

    take("pause the selected", cx);
    assert!(desk::done().is_empty(), "nothing is done before the yes");
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(desk::done().is_empty(), "and nothing after a no");
    take("pause the selected", cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    let done = desk::done();
    assert!(done.len() == 1 && done[0].starts_with("freeze "), "{done:?}");

    // as its button does, with no question
    take("less of the processor", cx);
    let done = desk::done();
    assert!(done.len() == 2 && done[1].starts_with("weigh "), "{done:?}");
}

#[gpui::test]
fn a_search_is_run_and_copied_from_the_palette(cx: &mut TestAppContext) {
    use crate::ui::actions::{ChooseFindFolder, OpenFound, RunFind, StopFind};
    use crate::ui::context::Subject;

    fn until_offered(action: &dyn gpui::Action, key: Option<&str>, cx: &mut VisualTestContext) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            key.into_iter().for_each(|key| cx.simulate_keystrokes(key));
            settle(cx);
            if cx.update(|window, cx| window.is_action_available(action, cx)) {
                return;
            }
            assert!(std::time::Instant::now() < end, "{} is never offered", action.name());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("apple.txt"), "").unwrap();
    let (_shell, cx) = test_window(cx);
    let link = Subject::Folder(folder.path().into()).into();
    cx.update(|_, cx| navigate(Tab::Disk, View::Find, link, cx));
    settle(cx);
    cx.simulate_input("apple");
    cx.simulate_keystrokes("escape");
    settle(cx);

    take("copy the search", cx);
    let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
    assert!(copied.contains("apple"), "{copied}");
    // what was typed is searched for by itself, and only after that can it be asked for again
    until_offered(&RunFind, None, cx);
    take("find files now", cx);
    // Home selects the first hit once there is one
    until_offered(&OpenFound, Some("home"), cx);
    // these two would start a program or a file chooser, and a finished search cannot be stopped
    cx.update(|window, cx| {
        assert!(window.is_action_available(&ChooseFindFolder, cx));
        assert!(!window.is_action_available(&StopFind, cx));
    });
}

fn found(text: &str, cx: &mut VisualTestContext) -> Vec<(&'static str, String, Go)> {
    let palette = palette(everything(), cx);
    search(&palette, text, cx);
    palette.read_with(cx, |this, _| {
        let entry = |&i: &usize| &this.entries[i];
        let row = |e: &Entry| (e.word, e.name.to_string(), e.go.clone());
        this.found.iter().map(entry).map(row).collect()
    })
}

fn link(tab: Tab, view: View, subject: Subject) -> Go {
    Go::Link(tab, view, subject)
}

// someone holding a number from an error message means that port or that process, not any number containing it
#[gpui::test]
fn a_number_finds_the_port_and_the_process_that_are_it(cx: &mut TestAppContext) {
    let (_shell, cx) = test_window(cx);
    let port = |n| link(Tab::Network, View::Connections, Subject::Port(n));
    let names = |found: &[(&str, String, Go)]| found.iter().map(|f| f.1.clone()).collect::<Vec<_>>();

    let both = found("80", cx);
    assert_eq!(names(&both), ["Port 80", "PID 80 · postgres"]);
    assert_eq!(both[0].2, port(80));
    let process = Subject::Process {
        comm: "postgres".into(),
        instance: Some((80, 1080)),
    };
    assert_eq!(both[1].2, link(Tab::Processes, View::Main, process));

    assert_eq!(names(&found(":80", cx)), ["Port 80"], ":80 is a port and never PID 80");
    assert_eq!(found(":8080", cx)[0].2, port(8080));
    assert!(found(":99999", cx).is_empty() && found("4242", cx).is_empty());
}

// a server is remembered by its program's name long before by its port
#[gpui::test]
fn a_program_an_address_and_a_log_source_each_lead_to_their_screen(cx: &mut TestAppContext) {
    let (_shell, cx) = test_window(cx);
    let postgres = found("postgres", cx);
    let words: Vec<_> = postgres.iter().map(|f| (f.0, f.1.as_str())).collect();
    assert_eq!(words, [("Process", "postgres"), ("Port", "Port 5432")]);

    let remote = found("192.168", cx);
    let address = Subject::Remote("192.168.1.20".parse().unwrap());
    assert_eq!(remote[0].2, link(Tab::Network, View::Connections, address));
    assert!(
        found("20", cx).iter().all(|f| f.0 != "Address"),
        "a number is no address"
    );

    let cups = found("cups.service", cx);
    let query = Subject::LogQuery("unit:cups.service".into());
    assert_eq!(cups[0].2, link(Tab::Logs, View::Main, query));
    assert_eq!(found("pipewire", cx)[0].0, "Log source");
    assert!(found("session-1", cx).is_empty(), "a session scope is no source");
}

// a path pasted from a terminal keeps its capitals, or it names another folder
#[gpui::test]
fn a_path_is_offered_to_the_screens_that_take_a_folder(cx: &mut TestAppContext) {
    let (_shell, cx) = test_window(cx);
    let folder = |view| link(Tab::Disk, view, Subject::Folder("/var/Log".into()));
    let gone = found("/var/Log", cx);
    assert_eq!(gone[0].2, folder(View::Find));
    assert_eq!(gone[1].2, folder(View::DiskMap));
    let home = sources::paths("~/Projects", Some("/home/ann".into()));
    let to = Subject::Folder("/home/ann/Projects".into());
    assert_eq!(home[0].go, link(Tab::Disk, View::Find, to));
    assert!(sources::paths("~ann/x", Some("/home/ann".into())).is_empty());
    assert!(sources::paths("var/log", None).is_empty());
}

#[gpui::test]
fn a_busy_machine_lists_a_handful_of_each_kind_and_nothing_found_stays_calm(cx: &mut TestAppContext) {
    let (_shell, cx) = test_window(cx);
    let many: Vec<String> = (0..40).map(|n| format!("worker{n}")).collect();
    let palette = palette(sources::log_sources(&[], &many), cx);
    cx.run_until_parked();
    assert_eq!(search(&palette, "worker", cx).len(), sources::FEW);
    assert_eq!(search(&palette, "nothing-has-this", cx), Vec::<String>::new());
    assert!(palette.read_with(cx, |this, _| this.offers_logs()));
}

// ranking runs on the UI thread on every key, so a slow one is felt as lag while typing
#[gpui::test]
fn typing_stays_quick_with_a_busy_machine_listed(cx: &mut TestAppContext) {
    let (_shell, cx) = test_window(cx);
    let table: Vec<Process> = (0..700)
        .map(|n| process(n + 100, &format!("program-{n}"), "ann"))
        .collect();
    let units: Vec<Unit> = (0..600)
        .map(|n| service(&format!("unit-{n}.service"), "Some daemon", false))
        .collect();
    let open: Vec<_> = (0..300)
        .map(|n| listener(1000 + n, "tcp", "server", u32::from(n)))
        .collect();
    let open = serde_json::from_value(serde_json::json!({ "listeners": open })).unwrap();
    let logged: Vec<String> = (0..1500).map(|n| format!("unit-{n}.service")).collect();
    let mut entries = everything();
    entries.extend(sources::processes(&table));
    entries.extend(sources::pids(&table));
    entries.extend(sources::units(&units));
    entries.extend(sources::ports(&open));
    entries.extend(sources::log_sources(&logged, &[]));
    let palette = palette(entries, cx);
    let mut worst = std::time::Duration::ZERO;
    for query in ["s", "un", "server", "1100", "daemon unit"] {
        let quickest = palette.update(cx, |this, _| {
            this.query = query.into();
            let timed = |_| {
                let start = std::time::Instant::now();
                std::hint::black_box(this.ranked(0));
                start.elapsed()
            };
            (0..7).map(timed).min().unwrap()
        });
        eprintln!("palette {query:?}: {quickest:?}");
        worst = worst.max(quickest);
    }
    let limit = if cfg!(debug_assertions) { 25 } else { 5 };
    assert!(worst.as_millis() < limit, "{worst:?}");
}
