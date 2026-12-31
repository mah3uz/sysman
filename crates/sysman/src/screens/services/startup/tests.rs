use gpui::{AppContext, AssetSource, Entity, TestAppContext, VisualTestContext};

use super::inspector::{came_of, can_turn_off, cause, explain, origin};
use super::list::Row;
use super::*;
use crate::data::startup::Owner;
use crate::data::units::about::CutsOff;
use crate::data::units::fake;
use crate::ui::shell::{Tab, settle, test_window};
use crate::ui::views::View;
use crate::ui::widgets::inspector::Outcome;
use crate::ui::widgets::mark::Tone;

fn thing(id: &str, kind: Kind) -> Item {
    Item {
        id: id.into(),
        fingerprint: "1".into(),
        kind,
        name: id.rsplit(':').next().unwrap().into(),
        description: String::new(),
        runs: "/usr/bin/x".into(),
        user: "root".into(),
        path: format!("/etc/{id}").into(),
        changed: None,
        enabled: true,
        owner: Owner::Package("x".into()),
        modified_since_install: Some(false),
        user_manager: id.starts_with("unit:user"),
    }
}

fn own_script() -> Item {
    Item {
        owner: Owner::None,
        ..thing("cron:mine", Kind::Cron)
    }
}

fn listed(items: &[Item]) -> Vec<Row> {
    rows(
        items,
        &[],
        Some(&Set::default()),
        &Marks::default(),
        Path::new("/home/u"),
    )
}

fn set(items: Vec<Item>, others: Result<Answer, String>, marks: &Path) {
    MACHINE.with_borrow_mut(|m| {
        *m = Some(Machine {
            items,
            unreadable: Vec::new(),
            others,
            marks: marks.to_owned(),
        })
    });
}

fn no_helper() -> Result<Answer, String> {
    Err("The privileged helper is not running".into())
}

fn open(cx: &mut TestAppContext) -> (Entity<Startup>, &mut VisualTestContext) {
    let (_, cx) = test_window(cx);
    let view = view(cx);
    (view, cx)
}

fn view(cx: &mut VisualTestContext) -> Entity<Startup> {
    let view = cx.update(|_, cx| cx.new(|cx| Startup::new(None, cx)));
    settle(cx);
    view
}

fn new_ones(view: &Entity<Startup>, cx: &mut VisualTestContext) -> Vec<String> {
    view.update(cx, |v, cx| {
        let new = v.rows(cx).all.iter().filter(|r| r.is(Show::New));
        new.map(Row::name).collect()
    })
}

#[gpui::test]
fn the_first_look_finds_nothing_new_and_what_comes_later_stays_marked_until_it_was_seen(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("startup.json");
    let old = thing("unit:system:old.service", Kind::Unit);
    set(vec![old.clone()], no_helper(), &path);
    let (first, cx) = open(cx);
    assert!(
        new_ones(&first, cx).is_empty(),
        "nobody added these since a look that never was"
    );

    cx.update(|_, cx| cx.remove_global::<Before>());
    set(vec![old, own_script()], no_helper(), &path);
    let second = view(cx);
    assert_eq!(new_ones(&second, cx), ["mine"]);
    let again = view(cx);
    assert_eq!(
        new_ones(&again, cx),
        ["mine"],
        "looking at another tab is not having seen it"
    );
    again.update(cx, |v, cx| v.mark_seen(cx));
    assert!(new_ones(&again, cx).is_empty());
}

#[gpui::test]
fn marks_that_cannot_be_read_are_reported_and_not_replaced(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("startup.json");
    std::fs::write(&path, "{ half").unwrap();
    set(vec![own_script()], no_helper(), &path);
    let (view, cx) = open(cx);
    view.update(cx, |v, cx| {
        v.expect(&own_script(), true, cx);
        assert!(v.marks_error.is_some());
    });
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ half");
}

#[gpui::test]
fn what_is_still_on_after_turning_it_off_is_said_and_not_called_done(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("startup.json");
    let item = thing("unit:user:sync.service", Kind::Unit);
    set(vec![item.clone()], no_helper(), &path);
    let (view, cx) = open(cx);
    let mut turn_off = |left: Vec<Item>| {
        set(left, no_helper(), &path);
        view.update(cx, |v, cx| v.turn_off(item.clone(), "sync".into(), cx));
        settle(cx);
        view.update(cx, |v, _| came_of(v.off.as_ref().unwrap(), Some(&item)).unwrap())
    };
    let Outcome::Failed { title, error } = turn_off(vec![item.clone()]) else {
        panic!("systemd accepted it, but it still starts");
    };
    assert!(
        title.ends_with("still on") && error.contains("--global"),
        "{title}: {error}"
    );
    assert!(matches!(turn_off(Vec::new()), Outcome::Done(_)));
    fake::answer(Some(ActError::NoAgent {
        command: "sudo systemctl disable sync.service".into(),
    }));
    let Outcome::NoAgent { command, .. } = turn_off(vec![item.clone()]) else {
        panic!("without a password prompt the command is the only way");
    };
    assert_eq!(command, "sudo systemctl disable sync.service");
    let asked = fake::asked();
    assert!(asked.iter().all(|(_, id)| id.name == "sync.service" && id.user));
}

#[gpui::test]
fn other_users_items_that_are_not_known_are_never_called_none(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("startup.json");
    set(vec![own_script()], no_helper(), &path);
    let (view, cx) = open(cx);
    let filter = Filter {
        of: For::Others,
        ..Filter::default()
    };
    let said = |others| nothing(&filter, &Counts::default(), 0, others);
    let (title, why) = said(Some(Err("The privileged helper is not running")));
    assert!(title.contains("not shown") && why.contains("not running"));
    assert!(said(None).0.starts_with("Reading"));
    assert!(said(Some(Ok(()))).0.starts_with("No items"));
    view.update(cx, |v, cx| assert!(v.foot(cx).is_some()));

    let closed = Answer {
        homes_error: Some("home folders are hidden".into()),
        ..Answer::default()
    };
    for (answer, limited) in [(closed, true), (Answer::default(), false)] {
        set(vec![own_script()], Ok(answer), &path);
        view.update(cx, |v, cx| v.read(cx));
        settle(cx);
        view.update(cx, |v, cx| assert_eq!(v.foot(cx).is_some(), limited));
    }
}

#[test]
fn an_own_script_raises_no_alarm_and_an_unknown_owner_is_not_called_unpackaged() {
    let unknown = Item {
        owner: Owner::Unknown("No package database of pacman, dpkg or rpm was found".into()),
        ..thing("unit:system:web.service", Kind::Unit)
    };
    let before: Set = [own_script(), unknown.clone()].map(|i| (i.id, i.fingerprint)).into();
    let items = [own_script(), unknown.clone()];
    let rows = rows(&items, &[], Some(&before), &Marks::default(), Path::new("/home/u"));
    let of = |name: &str| rows.iter().find(|r| r.name() == name).unwrap();
    assert_eq!(of("mine").word(), (Tone::Quiet, "On"));
    assert!(of("mine").is(Show::Unpackaged));
    assert!(!of("web").is(Show::Unpackaged));
    assert_eq!(of("web").from(), "Owner not known");
    assert!(!origin(&unknown).contains("not from a package"));
}

#[test]
fn an_expected_item_is_no_longer_pointed_out_until_it_changes() {
    let mut marks = Marks::default();
    marks.expect(&own_script(), true);
    let list = |item: Item| rows(&[item], &[], Some(&Set::default()), &marks, Path::new("/home/u"));
    let known = &list(own_script())[0];
    assert!(!known.is(Show::New) && !known.is(Show::Unpackaged) && known.is(Show::Expected));
    let changed = Item {
        fingerprint: "2".into(),
        ..own_script()
    };
    let changed = &list(changed)[0];
    assert!(changed.is(Show::New) && changed.is(Show::Unpackaged) && !changed.is(Show::Expected));
}

#[test]
fn only_what_has_a_switch_can_be_turned_off_and_only_for_this_user() {
    let can = |id: &str, kind: Kind| can_turn_off(&thing(id, kind));
    assert!(can("unit:system:a.service", Kind::Unit) && can("autostart:a.desktop", Kind::Autostart));
    for kind in KINDS.into_iter().flatten() {
        assert!(!can("other:1001:x", kind), "{kind:?} of another user");
        let has_switch = matches!(kind, Kind::Unit | Kind::Timer | Kind::Autostart);
        assert_eq!(can("x:y", kind), has_switch, "{kind:?}");
    }
    let off = Item {
        enabled: false,
        ..thing("autostart:a.desktop", Kind::Autostart)
    };
    assert!(!can_turn_off(&off));
}

#[test]
fn the_question_names_the_password_and_what_would_be_cut_off() {
    let system = thing("unit:system:net.service", Kind::Unit);
    let said = explain(&system, Some(CutsOff::Network));
    assert!(
        said.contains("password") && said.contains(CutsOff::Network.warning()),
        "{said}"
    );
    for own in [
        thing("unit:user:a.service", Kind::Unit),
        thing("autostart:a.desktop", Kind::Autostart),
    ] {
        assert!(
            !explain(&own, None).contains("password"),
            "{:?} is the user's own",
            own.kind
        );
    }
}

#[test]
fn a_file_or_unit_name_cannot_draw_outside_its_line() {
    let odd = Item {
        path: "/etc/a\u{1b}[31m\nb\u{202e}".into(),
        ..thing("unit:system:a\\x1b\\x0ab.service", Kind::Unit)
    };
    let row = &listed(&[odd])[0];
    for said in [row.name(), row.path()] {
        assert!(!said.chars().any(|c| c.is_control() || c == '\u{202e}'), "{said:?}");
    }
}

#[test]
fn places_that_could_not_be_read_are_said_with_every_empty_answer() {
    let (_, detail) = nothing(&Filter::default(), &Counts::default(), 2, None);
    assert!(detail.contains("2 places could not be read"), "{detail}");
    let sums = Sums {
        unread: 1,
        ..Sums::default()
    };
    assert!(summary(&sums, false).contains("could not be read"));
}

#[test]
fn every_row_has_an_icon_the_app_carries_and_a_cause() {
    let icons = Show::ALL
        .map(Show::icon)
        .into_iter()
        .chain(KINDS.map(icon))
        .chain(For::ALL.map(For::icon));
    for icon in icons {
        let found = crate::ui::Assets.load(&icon.path());
        assert!(
            matches!(found, Ok(Some(_))),
            "{} would show an empty space",
            icon.path()
        );
    }
    for kind in KINDS.into_iter().flatten() {
        assert!(cause(&thing("x:y", kind)).ends_with('.'));
    }
}

#[gpui::test]
fn the_keys_reach_the_list_when_the_view_opens(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    set(vec![own_script()], no_helper(), &dir.path().join("marks"));
    let (shell, cx) = test_window(cx);
    cx.update(|_, cx| {
        crate::ui::shell::navigate(
            crate::ui::shell::Tab::Services,
            crate::ui::views::View::Startup,
            Default::default(),
            cx,
        )
    });
    settle(cx);
    let view: Entity<Startup> = shell.read_with(cx, |shell, _| shell.screen().expect("Startup is open"));
    let selected = |cx: &mut VisualTestContext| view.read_with(cx, |v, cx| v.rows(cx).selected.clone());
    cx.simulate_keystrokes("down");
    assert!(selected(cx).is_some());
    cx.simulate_keystrokes("escape");
    assert_eq!(selected(cx), None);
}

#[gpui::test]
fn what_the_startup_buttons_do_is_offered_to_the_palette_for_the_selected_row(cx: &mut TestAppContext) {
    use crate::ui::actions::{ExpectStartup, TurnOffStartup};
    use crate::ui::widgets::table::Rows;
    use crate::ui::widgets::{met, nameless};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("startup.json");
    set(
        vec![thing("unit:user:sync.service", Kind::Unit)],
        no_helper(),
        &path,
    );
    let (shell, cx) = test_window(cx);
    cx.update(|_, cx| crate::ui::shell::navigate(Tab::Services, View::Startup, Default::default(), cx));
    settle(cx);
    let view: Entity<Startup> = shell.read_with(cx, |shell, _| shell.screen().expect("Startup is open"));
    let offered = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            [&TurnOffStartup as &dyn gpui::Action, &ExpectStartup].map(|a| window.is_action_available(a, cx))
        })
    };
    cx.simulate_keystrokes("down");
    settle(cx);
    assert_eq!(offered(cx), [true, true]);
    assert_eq!(nameless(&met(cx)), Vec::<String>::new());
    let row = view.read_with(cx, |v, cx| v.rows(cx).name(0, cx));
    assert!(row.starts_with("sync.service, ") || row.starts_with("sync, "), "{row}");
}
