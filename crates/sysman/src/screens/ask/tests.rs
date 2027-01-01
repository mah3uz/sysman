use gpui::{Modifiers, Role, TestAppContext, VisualTestContext};
use gpui_base::test_support::ElementSnapshot;

use super::question::{Sign, compare, of_link, said, screen};
use super::start::noticed;
use super::*;
use crate::data::cause::made_up::ask_about;
use crate::data::cause::{Answer, AskedLine, Evidence, Outcome, Problem, Source, Sure, Unread};
use crate::data::insights::Severity;
use crate::data::now::{Item, Kind, Now, Target};
use crate::request::{About, Request, Screen, Text};
use crate::running::Message;
use crate::ui::ask;
use crate::ui::context::Subject;
use crate::ui::requests::carry_out;
use crate::ui::shell::{Shell, navigate, settle, test_window};
use crate::ui::views::View;
use crate::ui::widgets::{met, nameless};
use crate::ui::windows::{self, Which};

mod two_windows;
mod with_assistant;

mod with_cases;
mod with_files;
mod with_history;
mod with_local;
mod with_none;

macro_rules! machine {
    ($name:literal) => {
        include_str!(concat!("../../../../data/src/cause/cases/", $name, ".toml"))
    };
}

const SOUND: &str = machine!("no_sound_because_the_sound_service_stopped_with_an_error");
const WELL: &str = machine!("no_sound_and_nothing_is_wrong_on_the_computer");
const CHANGED: &str = machine!("what_changed_since_yesterday");

fn wait(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.executor().advance_clock(POLL);
        settle(cx);
    }
}

fn open(link: Link, cx: &mut VisualTestContext) {
    cx.update(|_, cx| navigate(Tab::Ask, View::Main, link, cx));
    wait(cx);
}

fn ask_screen(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Entity<AskScreen> {
    shell
        .read_with(cx, |shell, _| shell.screen::<AskScreen>())
        .expect("the tab is open")
}

fn asked(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<Asked> {
    ask_screen(shell, cx).read_with(cx, |screen, cx| screen.assistant.read(cx).talk.asked.clone())
}

fn question(text: &str) -> Link {
    Subject::Question(text.into()).into()
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is drawn"));
    cx.simulate_click(at.center(), Modifiers::default());
    wait(cx);
}

fn cause(thing: Thing, source: Source, at_us: Option<u64>) -> Cause {
    Cause {
        label: "x".into(),
        sentence: "x failed.".into(),
        sure: Sure::Likely,
        problem: Problem::Failed,
        why: vec![],
        evidence: vec![Evidence {
            source,
            at_us,
            text: "x".into(),
        }],
        results: vec![],
        chain: vec![],
        tries: vec![],
        thing,
    }
}

fn unit(name: &str) -> Thing {
    Thing::Unit {
        name: name.into(),
        user: true,
    }
}

#[gpui::test]
fn check_again_says_the_sign_is_gone_once_it_is(cx: &mut TestAppContext) {
    ask_about(&[SOUND, SOUND, WELL]);
    let (shell, cx) = test_window(cx);
    open(question("there is no sound"), cx);
    let first = asked(&shell, cx);
    assert!(first[0].done);
    assert_eq!(first[0].causes()[0].thing, unit("pipewire.service"));

    click("ask-check-again", cx);
    let second = asked(&shell, cx);
    let before = second[1].before.as_ref().expect("it knows what was wrong before");
    assert_eq!(second[1].question, second[0].question, "the same is asked");
    let Some(Reply::Cause(answer)) = second[1].reply.as_deref() else {
        panic!("{second:?}")
    };
    assert_eq!(compare(&before.causes[0], before.at_us, answer), Sign::Still);

    click("ask-check-again", cx);
    let third = asked(&shell, cx);
    let before = third[2].before.as_ref().unwrap();
    let Some(Reply::Cause(answer)) = third[2].reply.as_deref() else {
        panic!("{third:?}")
    };
    assert_eq!(compare(&before.causes[0], before.at_us, answer), Sign::Gone);
}

#[gpui::test]
fn nothing_is_restarted_before_the_user_agrees(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    open(question("there is no sound"), cx);
    click("ask-try-0", cx);
    assert_eq!(asked(&shell, cx)[0].tried, None);
    assert!(cx.update(gpui_component::WindowExt::has_active_dialog));
}

#[gpui::test]
fn an_answer_is_still_there_after_a_look_at_another_screen(cx: &mut TestAppContext) {
    ask_about(&[SOUND, WELL]);
    let (shell, cx) = test_window(cx);
    open(question("there is no sound"), cx);
    let before = asked(&shell, cx);
    cx.update(|_, cx| navigate(Tab::Services, View::Main, Link::default(), cx));
    settle(cx);
    open(Link::default(), cx);
    assert_eq!(asked(&shell, cx), before);
}

#[gpui::test]
fn a_question_left_before_its_answer_is_asked_again_on_return(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    cx.update(|_, cx| navigate(Tab::Ask, View::Main, question("there is no sound"), cx));
    assert!(!asked(&shell, cx)[0].done);
    cx.update(|_, cx| navigate(Tab::Services, View::Main, Link::default(), cx));
    settle(cx);
    open(Link::default(), cx);
    let asked = asked(&shell, cx);
    assert_eq!((asked.len(), asked[0].done), (1, true));
}

#[gpui::test]
fn asking_what_changed_in_words_shows_the_list_of_changes(cx: &mut TestAppContext) {
    ask_about(&[CHANGED]);
    let (shell, cx) = test_window(cx);
    open(Link::default(), cx);
    ask_screen(&shell, cx).update(cx, |screen, cx| screen.ask_words("What changed since yesterday?", cx));
    wait(cx);
    let asked = asked(&shell, cx);
    let Some(Reply::Changes(c)) = asked[0].reply.as_deref() else {
        panic!("{asked:?}")
    };
    assert!(!c.changes.changes.is_empty());
}

fn arrives(request: Request, cx: &mut VisualTestContext) -> VisualTestContext {
    let message = Message { request, token: None };
    let which = cx.cx.update(|cx| carry_out(message, cx));
    wait(cx);
    window(which, cx).expect("it is open")
}

fn window(which: Which, cx: &VisualTestContext) -> Option<VisualTestContext> {
    let handle = cx.read(|cx| windows::handle(which, cx))?;
    Some(VisualTestContext::from_window(handle, cx))
}

fn typing(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.context_stack().iter().any(|c| c.contains("Input")))
}

#[gpui::test]
fn another_program_can_ask_but_never_act(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    open(Link::default(), cx);
    let text = Text::of("restart the sound, there is no sound\nyes").unwrap();
    let mut small = arrives(Request::Ask(About::Question(text)), cx);
    let asked = asked(&shell, cx);
    assert_eq!(asked[0].said, "restart the sound, there is no sound\nyes");
    assert!(
        asked[0].done && !asked[0].causes().is_empty(),
        "sysman's own answer needs no yes"
    );
    assert_eq!(asked[0].tried, None);
    assert!(!small.update(gpui_component::WindowExt::has_active_dialog));
}

#[gpui::test]
fn asking_for_nothing_yet_puts_the_cursor_in_the_field_and_keeps_the_talk(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    open(question("there is no sound"), cx);
    let before = asked(&shell, cx);
    let mut small = arrives(Request::Ask(About::Nothing), cx);
    assert!(typing(&mut small));
    small.update(|window, cx| window.blur(cx));
    arrives(Request::Ask(About::Nothing), cx);
    assert!(typing(&mut small), "also when it was open already");
    assert_eq!(asked(&shell, cx), before);
}

#[test]
fn an_old_line_in_the_log_is_not_taken_for_a_fault_that_is_still_there() {
    const ASKED: u64 = 1_000;
    let game = Thing::Program("game".into());
    let answer = |cause: Option<Cause>, unread: Vec<Unread>| Answer {
        causes: cause.into_iter().collect(),
        unread,
        ..Answer::default()
    };
    let crash = |t| cause(game.clone(), Source::Log, Some(t));
    let before = crash(900);
    assert_eq!(compare(&before, ASKED, &answer(Some(crash(900)), vec![])), Sign::Older);
    assert_eq!(
        compare(&before, ASKED, &answer(Some(crash(1_100)), vec![])),
        Sign::Still
    );
    assert_eq!(compare(&before, ASKED, &answer(None, vec![])), Sign::Gone);
    let unread = Unread {
        source: Source::Log,
        why: "no permission".into(),
    };
    assert_eq!(
        compare(&before, ASKED, &answer(None, vec![unread])),
        Sign::Unread,
        "what could not be read is not said to be gone"
    );
}

#[test]
fn a_computer_that_could_not_be_read_whole_is_not_called_well() {
    let mut answer = Answer {
        outcome: Outcome::NothingUnusual,
        ..Answer::default()
    };
    assert_eq!(said(&answer).tone, crate::ui::widgets::mark::Tone::Good);
    answer.unread.push(Unread {
        source: Source::Log,
        why: "no permission".into(),
    });
    assert_eq!(said(&answer).tone, crate::ui::widgets::mark::Tone::Quiet);
}

#[test]
fn a_link_asks_about_the_very_thing_it_names() {
    const NOW: u64 = 1_790_000_000_000_000;
    let start = |link: Link| of_link(&link, NOW).map(|(_, start)| start);
    let of = |thing| Some(Start::Thing { thing, at_us: None });
    let service = Subject::Unit {
        name: "bluetooth.service".into(),
        user: false,
    };
    let (text, asked) = of_link(&service.into(), NOW).unwrap();
    assert_eq!(text, "What is wrong with bluetooth?");
    assert_eq!(
        Some(asked),
        of(Thing::Unit {
            name: "bluetooth.service".into(),
            user: false
        })
    );
    let process = |instance| Subject::Process {
        comm: "game".into(),
        instance,
    };
    assert_eq!(
        start(process(Some((7, 99))).into()),
        of(Thing::Process { pid: 7, start_time: 99 }),
        "another program of that name is not meant"
    );
    assert_eq!(start(process(None).into()), of(Thing::Program("game".into())));
    assert_eq!(start(Subject::Computer.into()), of(Thing::Computer));
    assert_eq!(start(Link::at(NOW)), Some(Start::Moment(NOW)));
    assert_eq!(start(Link::default()), None, "a plain visit asks nothing");
}

const AT: u64 = 1_790_000_000_000_000;

fn entry(message: &str, source: &str, unit: Option<&str>) -> Subject {
    Subject::Entry {
        message: message.to_owned().into(),
        source: source.to_owned().into(),
        unit: unit.map(|u| (u.into(), false)),
        pid: Some(712),
    }
}

// Each way in has to take the thing and its time along, or the answer is about something else or about now.
#[test]
fn every_way_in_asks_about_its_thing_at_its_time() {
    let service = || "bluetooth.service".to_owned();
    let bluetooth = || Thing::Unit {
        name: service(),
        user: false,
    };
    let thing = |thing, at_us| Start::Thing { thing, at_us };
    let line = |text: &str, source: &str, unit: Option<&str>| {
        Start::Line(AskedLine {
            text: text.into(),
            source: source.into(),
            unit: unit.map(|u| (u.into(), false)),
            at_us: Some(AT),
        })
    };
    let time = question::when(AT, AT);
    let device = |id: &str| Subject::Device(id.into());
    let table: Vec<(Subject, Option<u64>, String, Start)> = vec![
        (
            entry("Failed to set mode\n  at main", "bluetoothd", Some("bluetooth.service")),
            Some(AT),
            format!("What does this mean: “Failed to set mode” (bluetoothd[712], at {time})"),
            line("Failed to set mode\n  at main", "bluetoothd", Some("bluetooth.service")),
        ),
        (
            entry("a device went away", "kernel", None),
            Some(AT),
            format!("What does this mean: “a device went away” (kernel[712], at {time})"),
            line("a device went away", "kernel", None),
        ),
        (
            Subject::Failed {
                name: service(),
                user: false,
            },
            Some(AT),
            format!("Why did bluetooth.service fail at {time}?"),
            thing(bluetooth(), Some(AT)),
        ),
        (
            Subject::Unit {
                name: service(),
                user: false,
            },
            None,
            "What is wrong with bluetooth?".into(),
            thing(bluetooth(), None),
        ),
        (
            Subject::Process {
                comm: "game".into(),
                instance: Some((7, 99)),
            },
            None,
            "What is wrong with game?".into(),
            thing(Thing::Process { pid: 7, start_time: 99 }, None),
        ),
        (
            device("disk:sda"),
            None,
            "What is wrong with sda?".into(),
            thing(Thing::Device("disk:sda".into()), None),
        ),
        (
            device("net:wlan0"),
            None,
            "What is wrong with wlan0?".into(),
            thing(Thing::Device("net:wlan0".into()), None),
        ),
        (
            Subject::Mount("/home".into()),
            None,
            "What is wrong with /home?".into(),
            thing(Thing::Mount("/home".into()), None),
        ),
        (
            Subject::Connection {
                comm: "game".into(),
                instance: Some((7, 99)),
                remote: "192.0.2.1:443".into(),
            },
            None,
            "Why is game not connecting to 192.0.2.1:443?".into(),
            thing(Thing::Process { pid: 7, start_time: 99 }, None),
        ),
        (
            Subject::Event("Memory is above 90%".to_owned().into()),
            Some(AT),
            format!("What happened at {time}: Memory is above 90%?"),
            Start::Moment(AT),
        ),
        (
            Subject::Event("Disk writes are unusually high".to_owned().into()),
            None,
            "What is behind this: Disk writes are unusually high?".into(),
            thing(Thing::Computer, None),
        ),
    ];
    for (subject, at_us, said, start) in table {
        let link = Link {
            at_us,
            ..subject.into()
        };
        assert_eq!(of_link(&link, AT), Some((said, start)), "{link:?}");
    }
}

// Anyone can write to the log, so a line must stay words to read and never become a search or a command.
// A picture of the answer is what people show to others who help them.
#[test]
fn a_password_in_a_log_line_is_not_repeated_in_the_question() {
    let link = entry("login with password=hunter2 failed", "webshop", None).into();
    let (said, _) = of_link(&link, AT).unwrap();
    assert!(said.contains("login with") && !said.contains("hunter2"), "{said}");
}

#[test]
fn a_hostile_log_line_is_harmless() {
    let line = format!(
        "unit:kernel /(a+)+$/ since:yesterday \"\u{1b}[31m\u{202e}\u{7}{}",
        "x".repeat(100_000)
    );
    let link = Link {
        at_us: Some(AT),
        ..entry(&line, &line, None).into()
    };
    let (said, start) = of_link(&link, AT).unwrap();
    assert!(said.chars().count() < 400, "{}", said.len());
    assert!(!said.chars().any(|c| c.is_control() || c == '\u{202e}'), "{said:?}");
    assert!(
        matches!(start, Start::Line(_)),
        "the line is never read as words of the user"
    );
    let Some(Subject::Entry { message, .. }) = link.subject else {
        panic!()
    };
    assert!(message.as_str().len() <= crate::request::TEXT_MAX);
}

// A request comes from any program of the user, so it may not carry what only a click in sysman takes along.
#[test]
fn another_program_cannot_bring_a_log_entry_or_a_time() {
    for text in [
        r#"{"ask":{"entry":{"message":"x","source":"y"}}}"#,
        r#"{"ask":{"failed":{"name":"a.service","user":false}}}"#,
        r#"{"ask":{"unit":{"name":"a.service","user":false,"at_us":1}}}"#,
    ] {
        assert!(serde_json::from_str::<Request>(text).is_err(), "{text}");
    }
    let request: Request = serde_json::from_str(r#"{"ask":{"question":"x"}}"#).unwrap();
    assert_eq!(request.destination().unwrap().1.at_us, None);
}

#[gpui::test]
fn a_question_that_was_asked_leaves_the_field_empty_for_the_next_and_back_returns(cx: &mut TestAppContext) {
    ask_about(&[WELL]);
    let (shell, cx) = test_window(cx);
    cx.update(|_, cx| navigate(Tab::Services, View::Main, Link::default(), cx));
    settle(cx);
    cx.update(|_, cx| ask::ask_about(entry("no sound", "game", None), Some(AT), cx));
    wait(cx);
    let first = asked(&shell, cx);
    let Question::Cause(Start::Line(line)) = &first[0].question else {
        panic!("{first:?}")
    };
    assert_eq!((line.text.as_str(), line.at_us), ("no sound", Some(AT)));
    let field = |cx: &mut VisualTestContext| {
        let screen = ask_screen(&shell, cx);
        screen.read_with(cx, |screen, cx| {
            screen.input.as_ref().unwrap().read(cx).value().to_string()
        })
    };
    assert_eq!(field(cx), "", "it stands in the talk above");

    cx.simulate_input("why is there no sound");
    assert_eq!(field(cx), "why is there no sound");
    cx.simulate_keystrokes("enter");
    wait(cx);
    assert_eq!(asked(&shell, cx)[1].said.as_ref(), "why is there no sound");
    assert_eq!(field(cx), "");

    cx.update(|_, cx| crate::ui::shell::step(gpui::NavigationDirection::Back, cx));
    settle(cx);
    assert!(shell.read_with(cx, |shell, _| {
        shell.screen::<crate::screens::services::Services>().is_some()
    }));
}

#[test]
fn what_sysman_noticed_leads_to_an_answer_or_to_the_screen_that_has_it() {
    let item = |kind, target| Item {
        kind,
        severity: Severity::Warning,
        text: "x".into(),
        target,
        keys: Vec::new(),
        state: None,
    };
    let times = || Target::Times {
        from_us: 1,
        to_us: 2,
        behind: None,
    };
    let now = Now {
        items: vec![
            item(Kind::Crashes, times()),
            item(Kind::FailedSignIns, times()),
            item(Kind::MemoryPressure, Target::None),
        ],
        checked: vec![],
        ..Default::default()
    };
    let to: Vec<Tab> = noticed(Some(&now), &[]).iter().map(|n| n.to.0).collect();
    assert_eq!(to, [Tab::Ask, Tab::Logs, Tab::Ask]);
}

#[test]
fn a_thing_opens_where_the_app_shows_it() {
    let tab = |thing| screen(&thing, "x").0;
    let device = |id: &str| tab(Thing::Device(id.into()));
    assert_eq!(tab(unit("a.service")), Tab::Services);
    assert_eq!(
        (device("disk:sda"), device("net:eth0"), device("usb:1-1")),
        (Tab::Disk, Tab::Network, Tab::Hardware)
    );
}

fn names(all: &[ElementSnapshot], role: Role) -> Vec<String> {
    let of = all.iter().filter(|e| e.role() == Some(role));
    of.filter_map(|e| e.label().map(str::to_owned)).collect()
}

fn announced(all: &[ElementSnapshot]) -> Vec<String> {
    names(all, Role::Status)
}

#[gpui::test]
fn whoever_cannot_see_the_screen_can_tell_what_every_button_does(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (_, cx) = test_window(cx);
    open(Link::default(), cx);
    let empty = met(cx);
    assert_eq!(nameless(&empty), Vec::<String>::new());
    let buttons = names(&empty, Role::Button);
    for needed in [
        "Ask",
        "No sound",
        "It just happened",
        CHANGES,
        "Settings",
        "Back (Alt+Left)",
    ] {
        assert!(
            buttons.iter().any(|b| b == needed),
            "{needed:?} is not among {buttons:?}"
        );
    }

    open(question("there is no sound"), cx);
    let answered = met(cx);
    assert_eq!(nameless(&answered), Vec::<String>::new());
    let buttons = names(&answered, Role::Button);
    for needed in ["New question", "Restart", "Check again", "Details"] {
        assert!(
            buttons.iter().any(|b| b == needed),
            "{needed:?} is not among {buttons:?}"
        );
    }
}

#[gpui::test]
fn the_tab_that_is_open_says_so(cx: &mut TestAppContext) {
    let (_, cx) = test_window(cx);
    open(Link::default(), cx);
    let tabs: Vec<(String, Option<bool>)> = met(cx)
        .iter()
        .filter(|e| e.role() == Some(Role::Tab))
        .map(|e| (e.label().unwrap_or_default().to_owned(), e.selected()))
        .collect();
    assert_eq!(tabs.len(), Tab::ALL.len());
    let selected: Vec<&str> = tabs
        .iter()
        .filter(|(_, s)| *s == Some(true))
        .map(|(n, _)| n.as_str())
        .collect();
    assert_eq!(selected, ["Ask"]);
}

#[gpui::test]
fn a_finished_answer_is_told_once_with_how_sure_it_is(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    cx.update(|_, cx| navigate(Tab::Ask, View::Main, question("there is no sound"), cx));
    assert_eq!(announced(&met(cx)), ["Looking at this computer…"]);
    wait(cx);
    let cause = asked(&shell, cx)[0].causes()[0].clone();
    let told = announced(&met(cx));
    assert_eq!(told.len(), 1);
    assert!(
        told[0].contains(&cause.sentence) && told[0].contains(cause.sure.words()),
        "{told:?}"
    );

    cx.update(|_, cx| navigate(Tab::Services, View::Main, Link::default(), cx));
    settle(cx);
    open(Link::default(), cx);
    assert_eq!(
        announced(&met(cx)),
        Vec::<String>::new(),
        "an old answer is not read out again"
    );
}
