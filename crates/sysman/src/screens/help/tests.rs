use gpui::{Modifiers, TestAppContext, VisualTestContext};

use super::question::{Sign, compare, of_link, said, screen};
use super::start::noticed;
use super::*;
use crate::data::cause::made_up::ask_about;
use crate::data::cause::{Answer, Evidence, Outcome, Source, Sure, Unread};
use crate::data::insights::Severity;
use crate::data::now::{Item, Kind, Now, Target};
use crate::ui::context::Subject;
use crate::ui::shell::{Shell, navigate, settle, test_window};
use crate::ui::views::View;

macro_rules! machine {
    ($name:literal) => {
        include_str!(concat!("../../data/cause/cases/", $name, ".toml"))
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
    cx.update(|_, cx| navigate(Tab::Help, View::Main, link, cx));
    wait(cx);
}

fn help(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Entity<Help> {
    shell
        .read_with(cx, |shell, _| shell.screen::<Help>())
        .expect("Help is open")
}

fn asked(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<Asked> {
    help(shell, cx).read_with(cx, |help, _| help.talk.asked.clone())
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

    click("help-again", cx);
    let second = asked(&shell, cx);
    let before = second[1].before.as_ref().expect("it knows what was wrong before");
    assert_eq!(second[1].question, second[0].question, "the same is asked");
    let Some(Reply::Cause(answer)) = second[1].reply.as_deref() else {
        panic!("{second:?}")
    };
    assert_eq!(compare(&before.causes[0], before.at_us, answer), Sign::Still);

    click("help-again", cx);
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
    click("help-try-0", cx);
    assert_eq!(asked(&shell, cx)[0].tried, None);
    assert!(cx.update(|window, cx| gpui_component::WindowExt::has_active_dialog(window, cx)));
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
    cx.update(|_, cx| navigate(Tab::Help, View::Main, question("there is no sound"), cx));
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
    help(&shell, cx).update(cx, |help, cx| help.ask_words("What changed since yesterday?", cx));
    wait(cx);
    let asked = asked(&shell, cx);
    let Some(Reply::Changes(c)) = asked[0].reply.as_deref() else {
        panic!("{asked:?}")
    };
    assert!(!c.changes.changes.is_empty());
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

#[test]
fn what_sysman_noticed_leads_to_an_answer_or_to_the_screen_that_has_it() {
    let item = |kind, target| Item {
        kind,
        severity: Severity::Warning,
        text: "x".into(),
        target,
    };
    let times = || Target::Times { from_us: 1, to_us: 2 };
    let now = Now {
        items: vec![
            item(Kind::Crashes, times()),
            item(Kind::FailedSignIns, times()),
            item(Kind::MemoryPressure, Target::None),
        ],
        checked: vec![],
    };
    let to: Vec<Tab> = noticed(Some(&now), &[]).iter().map(|n| n.to.0).collect();
    assert_eq!(to, [Tab::Help, Tab::Logs, Tab::Help]);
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
