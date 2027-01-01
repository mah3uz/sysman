use gpui::{Entity, TestAppContext, VisualTestContext};

use super::inspector::{explain, sensible, sentence};
use super::*;
use crate::data::units::about::CutsOff;
use crate::data::units::{Details, fake};
use crate::ui::actions::{RestartUnit, StartUnit, StopUnit};
use crate::ui::shell::{Shell, Tab, navigate, settle, test_window};
use crate::ui::views::View;

fn id(name: &str) -> Id {
    Id {
        name: name.into(),
        user: false,
    }
}

fn rows(units: Vec<Unit>, filter: Filter) -> UnitRows {
    let mut rows = UnitRows::new(filter);
    rows.units.apply(fake::listed(units));
    rows.rebuild();
    rows
}

fn names(rows: &UnitRows) -> Vec<&str> {
    rows.shown.iter().map(|i| i.name.as_str()).collect()
}

fn about() -> About {
    About {
        can_start: true,
        can_stop: true,
        ..About::default()
    }
}

#[test]
fn what_failed_is_first_then_what_starts_then_what_runs() {
    let rows = rows(
        vec![
            fake::unit("a-stopped.service", "inactive", "dead"),
            fake::unit("b-done.service", "active", "exited"),
            fake::unit("c-runs.service", "active", "running"),
            fake::unit("d-starts.service", "activating", "start"),
            fake::unit("e-failed.service", "failed", "failed"),
        ],
        Filter::default(),
    );
    assert_eq!(
        names(&rows),
        [
            "e-failed.service",
            "d-starts.service",
            "c-runs.service",
            "b-done.service",
            "a-stopped.service"
        ]
    );
}

#[test]
fn a_failed_mount_is_seen_without_looking_among_the_mounts() {
    let units = vec![
        fake::unit("data.mount", "failed", "failed"),
        fake::unit("home.mount", "active", "mounted"),
        fake::unit("cups.service", "active", "running"),
    ];
    let rows = rows(units, Filter::default());
    assert_eq!(names(&rows), ["data.mount", "cups.service"]);
    assert_eq!(rows.counts.status[1], 1, "and it is counted");
}

#[test]
fn the_mounts_a_users_manager_repeats_are_listed_once() {
    let filter = Filter {
        kind: Kind::Mounts,
        ..Filter::default()
    };
    let mut rows = rows(vec![fake::unit("home.mount", "active", "mounted")], filter);
    let of_user = |name| Unit {
        user: true,
        ..fake::unit(name, "active", "mounted")
    };
    rows.units.apply(Event::Listed {
        user: true,
        units: vec![of_user("home.mount"), of_user("run-user-1000-doc.mount")],
        files_error: None,
    });
    rows.rebuild();
    assert_eq!(names(&rows), ["home.mount", "run-user-1000-doc.mount"]);
}

#[test]
fn a_time_not_read_yet_is_neither_a_zero_nor_a_change() {
    let boot = 1_000;
    let read = Unit {
        since: Some(boot + 1),
        ..fake::unit("later.service", "active", "running")
    };
    let unread = Unit {
        details: Details::Unread,
        ..fake::unit("unread.service", "active", "running")
    };
    assert_eq!(sentence(&unread), "Reading…");
    let mut rows = rows(vec![read, unread], Filter::default());
    rows.started_up = [Some(boot), None];
    rows.rebuild();
    assert_eq!((rows.counts.status[4], rows.counts.unread), (1, 1));
}

#[test]
fn a_unit_with_only_a_file_is_not_read_unless_it_is_opened() {
    let file = Unit {
        load: String::new(),
        ..fake::unit("sshd.service", "inactive", "dead")
    };
    let mut rows = rows(
        vec![file, fake::unit("cups.service", "active", "running")],
        Filter::default(),
    );
    assert_eq!(rows.to_read(), [id("cups.service")], "systemd would load the other");
    rows.selected = Some(id("sshd.service"));
    assert_eq!(rows.to_read(), [id("cups.service"), id("sshd.service")]);
}

#[test]
fn a_machine_without_a_user_manager_still_lists_its_services() {
    let mut rows = rows(vec![fake::unit("cups.service", "active", "running")], Filter::default());
    rows.units.apply(Event::Unavailable {
        user: true,
        reason: "There is no user service manager on the bus.".into(),
    });
    assert!(!rows.unavailable_altogether());
    assert_eq!(names(&rows), ["cups.service"]);
    rows.units.apply(Event::Unavailable {
        user: false,
        reason: "This system is not run by systemd.".into(),
    });
    assert!(rows.unavailable_altogether());
}

#[test]
fn a_narrow_window_keeps_the_state_and_the_name() {
    assert_eq!(Col::fitting(100.), [Col::State, Col::Name]);
    assert_eq!(Col::fitting(2000.).len(), 8);
}

#[test]
fn stopping_what_carries_the_network_says_so_before_it_is_done() {
    let u = fake::unit("NetworkManager.service", "active", "running");
    let about = About {
        cuts_off: Some(CutsOff::Network),
        needed_by: vec!["wait.service".into(), "idle.service".into()],
        triggered_by: vec!["nm.socket".into()],
        ..about()
    };
    let active = |name: &str| name == "wait.service";
    let (stop, danger) = explain(Verb::Stop, &u, Some(&about), active);
    assert!(danger);
    assert!(stop.contains(CutsOff::Network.warning()), "{stop}");
    assert!(stop.contains("These stop with it: wait.service."), "{stop}");
    assert!(stop.contains("nm.socket can start it again"), "{stop}");
    let (restart, danger) = explain(Verb::Restart, &u, Some(&about), active);
    assert!(
        danger && restart.contains(CutsOff::Network.warning()),
        "a restart cuts it too"
    );
    let (unchecked, _) = explain(Verb::Stop, &u, None, active);
    assert!(unchecked.contains("could not check"), "{unchecked}");
}

#[test]
fn only_actions_the_state_allows_are_offered() {
    let failed = fake::unit("a.service", "failed", "failed");
    assert_eq!(sensible(&failed, Some(&about())), [Verb::Start, Verb::ResetFailed]);
    let running = Unit {
        file_state: Some("enabled".into()),
        ..fake::unit("a.service", "active", "running")
    };
    assert_eq!(
        sensible(&running, Some(&about())),
        [Verb::Restart, Verb::Stop, Verb::Disable],
        "it cannot reload"
    );
    let refuses = About {
        can_stop: false,
        ..about()
    };
    assert_eq!(sensible(&running, Some(&refuses)), [Verb::Disable]);
    let masked = Unit {
        load: "masked".into(),
        ..fake::unit("a.service", "inactive", "dead")
    };
    assert!(sensible(&masked, None).is_empty());
}

fn open(units: Vec<Unit>, link: Link, cx: &mut TestAppContext) -> (Entity<Services>, &mut VisualTestContext) {
    let (shell, cx) = test_window(cx);
    cx.update(|_, cx| navigate(Tab::Services, View::Main, link, cx));
    settle(cx);
    fake::send(fake::listed(units));
    settle(cx);
    (screen(&shell, cx), cx)
}

fn screen(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<Services> {
    shell.read_with(cx, |shell, _| shell.screen().expect("Services is open"))
}

fn to(name: &str) -> Link {
    Subject::Unit {
        name: name.into(),
        user: false,
    }
    .into()
}

#[gpui::test]
fn a_unit_that_fails_while_open_moves_up_and_stays_selected(cx: &mut TestAppContext) {
    let units = |state: &str, sub: &str| {
        vec![
            fake::unit("a.service", "active", "running"),
            fake::unit("z.service", state, sub),
        ]
    };
    let (services, cx) = open(units("active", "running"), to("z.service"), cx);
    let at = |cx: &VisualTestContext| {
        services.read_with(cx, |s, cx| {
            let rows = s.rows(cx);
            (rows.selected.clone(), rows.row_of(&id("z.service")))
        })
    };
    assert_eq!(at(cx), (Some(id("z.service")), Some(1)));
    fake::send(fake::listed(units("failed", "failed")));
    settle(cx);
    assert_eq!(at(cx), (Some(id("z.service")), Some(0)));
}

#[gpui::test]
fn nothing_is_asked_of_systemd_before_the_answer_to_the_question(cx: &mut TestAppContext) {
    let units = vec![fake::unit("z.service", "active", "running")];
    let (services, cx) = open(units, to("z.service"), cx);
    let press = |cx: &mut VisualTestContext| {
        services.update_in(cx, |s, window, cx| s.ask_to(&id("z.service"), Verb::Stop, window, cx));
        settle(cx);
    };
    press(cx);
    assert!(fake::asked().is_empty(), "the question is still open");
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(fake::asked().is_empty(), "and it was answered with no");
    press(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(fake::asked(), [(Verb::Stop, id("z.service"))]);
    services.read_with(cx, |s, _| {
        assert_eq!(s.action.as_ref().unwrap().result, Some(Ok(())));
    });
}

#[gpui::test]
fn without_a_password_prompt_the_command_to_run_is_kept_beside_the_unit(cx: &mut TestAppContext) {
    let units = vec![fake::unit("z.service", "inactive", "dead")];
    let (services, cx) = open(units, to("z.service"), cx);
    let no_agent = ActError::NoAgent {
        command: "sudo systemctl start z.service".into(),
    };
    fake::answer(Some(no_agent.clone()));
    services.update_in(cx, |s, window, cx| s.ask_to(&id("z.service"), Verb::Start, window, cx));
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    services.read_with(cx, |s, _| {
        assert_eq!(s.action.as_ref().unwrap().result, Some(Err(no_agent)));
    });
}

#[gpui::test]
fn a_link_shows_its_unit_whatever_was_filtered_before(cx: &mut TestAppContext) {
    let units = vec![
        fake::unit("a.service", "active", "running"),
        fake::unit("backup.timer", "active", "waiting"),
    ];
    let (services, cx) = open(units.clone(), Link::default(), cx);
    services.update(cx, |s, cx| {
        s.set_filter(
            |f| {
                f.status = Status::Failed;
                f.query = "nothing".into();
            },
            cx,
        )
    });
    let kept = services.read_with(cx, |s, cx| s.keep(cx)).at(&to("backup.timer"));
    let mut rows = rows(units, kept.filter);
    rows.selected = kept.selected;
    rows.rebuild();
    assert_eq!(rows.row_of(&id("backup.timer")), Some(0));
}

#[gpui::test]
fn the_keys_reach_the_list_when_the_view_opens(cx: &mut TestAppContext) {
    let units = vec![fake::unit("a.service", "active", "running")];
    let (services, cx) = open(units, Link::default(), cx);
    let selected = |cx: &VisualTestContext| services.read_with(cx, |s, cx| s.rows(cx).selected.clone());
    cx.simulate_keystrokes("down");
    assert_eq!(selected(cx), Some(id("a.service")));
    cx.simulate_keystrokes("escape");
    assert_eq!(selected(cx), None);
}

#[gpui::test]
fn what_a_units_buttons_do_is_offered_by_name_and_still_asks(cx: &mut TestAppContext) {
    let units = vec![fake::unit("z.service", "active", "running")];
    let (services, cx) = open(units, Link::default(), cx);
    let can = |cx: &mut VisualTestContext, action: &dyn gpui::Action| {
        cx.update(|window, cx| window.is_action_available(action, cx))
    };
    assert!(!can(cx, &StopUnit), "nothing is selected");
    cx.simulate_keystrokes("down");
    settle(cx);
    assert!(can(cx, &StopUnit) && can(cx, &RestartUnit));
    assert!(!can(cx, &StartUnit), "it has no button while the unit runs");
    cx.simulate_keystrokes("ctrl-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("z.service")
    );
    cx.dispatch_action(StopUnit);
    settle(cx);
    assert!(
        fake::asked().is_empty(),
        "the same question as the button, not the deed"
    );
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(fake::asked(), [(Verb::Stop, id("z.service"))]);
    drop(services);
}

#[gpui::test]
fn a_row_taken_by_mouse_is_walked_on_by_keys(cx: &mut TestAppContext) {
    let units = ["a", "b", "c", "d"].map(|n| fake::unit(&format!("{n}.service"), "active", "running"));
    let (services, cx) = open(units.to_vec(), Link::default(), cx);
    let keys = services.read_with(cx, |s, _| s.frame.keys.clone());
    let selected = |cx: &mut VisualTestContext| services.read_with(cx, |s, cx| s.rows(cx).selected.clone());
    crate::ui::widgets::table::worked_by_mouse(keys, true, selected, cx);
}

#[gpui::test]
fn every_thing_to_press_in_services_is_named_and_a_row_is_one_sentence(cx: &mut TestAppContext) {
    use crate::ui::widgets::table::Rows;
    use crate::ui::widgets::{met, nameless};

    let (services, cx) = open(vec![fake::unit("z.service", "failed", "failed")], to("z.service"), cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
    settle(cx);
    let all = met(cx);
    assert_eq!(nameless(&all), Vec::<String>::new());
    let row = services.read_with(cx, |this, cx| this.rows(cx).name(0, cx));
    assert!(row.starts_with("z, failed"), "{row}");
}

#[test]
fn a_dash_and_a_word_of_systemd_say_why_only_where_it_is_known() {
    use super::list::{Col, explained, why_blank};

    let mut unit = Unit {
        kind: "service".into(),
        active: "inactive".into(),
        ..Unit::default()
    };
    assert_eq!(why_blank(&unit, Col::Memory), "It is not running");
    unit.active = "active".into();
    assert_eq!(why_blank(&unit, Col::Memory), "Not known");
    unit.kind = "socket".into();
    assert_eq!(why_blank(&unit, Col::Restarts), "Only services are restarted");

    assert_eq!(
        explained("static", false).as_deref(),
        Some("Only when something asks for it")
    );
    assert_eq!(explained("enabled", false), None);
}
