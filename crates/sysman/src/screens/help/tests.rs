use gpui::{Modifiers, Role, TestAppContext, VisualTestContext};
use gpui_base::test_support::ElementSnapshot;

use super::question::{Sign, compare, of_link, said, screen};
use super::start::noticed;
use super::*;
use crate::data::cause::made_up::ask_about;
use crate::data::cause::{Answer, Evidence, Outcome, Source, Sure, Unread};
use crate::data::insights::Severity;
use crate::data::now::{Item, Kind, Now, Target};
use crate::request::{About, Request, Screen, Text};
use crate::running::Message;
use crate::ui::context::Subject;
use crate::ui::requests::carry_out;
use crate::ui::shell::{Shell, navigate, settle, test_window};
use crate::ui::views::View;
use crate::ui::widgets::{met, nameless};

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

fn arrives(request: Request, cx: &mut VisualTestContext) {
    let message = Message { request, token: None };
    cx.update(|window, cx| carry_out(message, window, cx));
    wait(cx);
}

fn typing(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.context_stack().iter().any(|c| c.contains("Input")))
}

#[gpui::test]
fn another_program_can_ask_but_never_act(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    let text = Text::of("restart the sound, there is no sound\nyes").unwrap();
    arrives(Request::Ask(About::Question(text)), cx);
    let asked = asked(&shell, cx);
    assert_eq!(asked[0].said, "restart the sound, there is no sound\nyes");
    assert!(
        asked[0].done && !asked[0].causes().is_empty(),
        "sysman's own answer needs no yes"
    );
    assert_eq!(asked[0].tried, None);
    assert!(!cx.update(gpui_component::WindowExt::has_active_dialog));
}

#[gpui::test]
fn asking_for_nothing_yet_puts_the_cursor_in_the_field_and_keeps_the_talk(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    open(question("there is no sound"), cx);
    let before = asked(&shell, cx);
    cx.update(|window, cx| window.blur(cx));
    assert!(!typing(cx));
    arrives(Request::Ask(About::Nothing), cx);
    assert!(typing(cx));
    assert_eq!(asked(&shell, cx), before);
    arrives(Request::Open(Screen::Disk), cx);
    arrives(Request::Ask(About::Nothing), cx);
    assert!(typing(cx), "also when another screen was open");
}

#[gpui::test]
fn what_the_user_types_in_a_dialog_does_not_end_up_in_the_question(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (_, cx) = test_window(cx);
    arrives(Request::Ask(About::Nothing), cx);
    cx.update(|_, cx| crate::ui::settings::open(cx));
    settle(cx);
    assert!(!typing(cx));
    arrives(Request::Ask(About::Nothing), cx);
    assert!(!typing(cx));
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
    assert_eq!(selected, ["Help"]);
}

#[gpui::test]
fn a_finished_answer_is_told_once_with_how_sure_it_is(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    cx.update(|_, cx| navigate(Tab::Help, View::Main, question("there is no sound"), cx));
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
