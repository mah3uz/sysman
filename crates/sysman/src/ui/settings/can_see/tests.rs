use std::sync::{Arc, Mutex};

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use schema::activity::{Activity, ActivityMode, ActivityState};
use schema::gpu::{Device, Gpu};

use super::facts::{Desktop, Facts, Join, Systemd, join};
use super::made_up::{agent, all, helper, named, set, unit};
use super::rows::{Place, Row, State, Step, kept, rows};
use crate::data::agent::Missing;
use crate::data::deletion::Problem;
use crate::data::live::{Conn, Event};
use crate::data::systemd::{COLLECTOR, HELPER, Ran, Runner};
use crate::ui::settings::{Host, Settings, Toggle, open_can_see};
use crate::ui::shell::{settle, test_window};
use crate::ui::widgets::{met, nameless};

fn row(facts: &Facts, name: &str) -> Row {
    rows(facts)
        .into_iter()
        .find(|row| row.name == name)
        .unwrap_or_else(|| panic!("no row {name}"))
}

fn commands(row: &Row) -> Vec<&str> {
    let mut all = Vec::new();
    for step in &row.change {
        if let Step::Run(command) = step {
            all.push(command.as_str());
        }
    }
    all
}

fn said(row: &Row) -> String {
    let words = row.change.iter().map(|step| match step {
        Step::Say(text) | Step::Run(text) => text.clone(),
        Step::Open(label, _) => (*label).to_owned(),
    });
    row.missing
        .clone()
        .into_iter()
        .chain(words)
        .collect::<Vec<_>>()
        .join(" ")
}

fn read(facts: &mut Facts) -> &mut super::Read {
    facts.read.as_mut().unwrap()
}

fn with(change: impl FnOnce(&mut Facts)) -> Facts {
    let mut facts = all();
    change(&mut facts);
    facts
}

#[test]
fn a_part_that_is_fully_on_has_nothing_to_change_and_any_other_says_what_it_costs() {
    // a row that only says "Off" leaves the person where they were
    for name in ["all", "missing", "off", "nolog"] {
        for row in rows(&named(name).unwrap()()) {
            assert_eq!(row.missing.is_none(), row.state.full(), "{name}: {row:?}");
            assert!(row.state.full() || !said(&row).is_empty(), "{name}: {row:?}");
            assert!(!row.state.full() || row.change.is_empty(), "{name}: {row:?}");
        }
    }
    assert!(rows(&all()).iter().all(|row| row.state.full()));
}

#[test]
fn nothing_is_on_before_it_was_looked_at() {
    // the first picture of the page is often the only one that is read
    let facts = Facts {
        connected: false,
        collector: Systemd::Asking,
        helper: Systemd::Asking,
        helped: None,
        gpu: None,
        gpu_error: None,
        gpu_awaited: false,
        history: None,
        on_battery: None,
        read: None,
    };
    for row in rows(&facts) {
        assert!(matches!(row.state, State::Checking | State::Unknown), "{row:?}");
    }
    assert_eq!(kept(&facts), None, "no times are said that were not read");
}

#[test]
fn how_often_the_collector_reads_is_true_on_battery_too() {
    let about = |f: &dyn Fn(&mut Facts)| row(&with(f), "Collector").about;
    assert!(!about(&|_| ()).contains("battery"), "a desktop has none");
    let laptop = about(&|f| f.on_battery = Some(5));
    assert!(
        laptop.contains("every 2 seconds (5 on battery while sysman is closed)"),
        "{laptop}"
    );
}

#[test]
fn a_collector_that_is_not_there_is_started_in_the_way_of_this_system() {
    let of = |collector| {
        row(
            &with(|f| {
                f.connected = false;
                f.collector = collector;
            }),
            "Collector",
        )
    };
    let off = of(unit(true, false, "inactive"));
    assert_eq!(off.state, State::Off);
    assert_eq!(commands(&off), ["systemctl --user enable --now sysmand"]);
    let stopped = of(unit(true, true, "inactive"));
    assert_eq!(commands(&stopped), ["systemctl --user start sysmand"]);
    let failed = of(unit(true, true, "failed"));
    assert_eq!(
        commands(&failed)[0],
        "journalctl --user -u sysmand -e",
        "why comes first"
    );
    assert_eq!(of(unit(true, true, "active")).state, State::Unknown);
    assert_eq!(of(unit(false, false, "inactive")).state, State::NotInstalled);
    assert_eq!(of(Systemd::Asking).state, State::Checking);
    let without = of(Systemd::Silent);
    assert_eq!(without.state, State::Off);
    assert_eq!(commands(&without), [""; 0], "no systemctl where there is no systemd");
    let nixos = with(|f| {
        f.connected = false;
        f.collector = unit(true, false, "inactive");
        f.helper = unit(true, false, "inactive");
        f.helped = None;
        read(f).nixos = true;
    });
    assert_eq!(commands(&row(&nixos, "Collector")), ["services.sysman.enable = true;"]);
    assert_eq!(
        commands(&row(&nixos, "Helper")),
        ["services.sysman.helper.enable = true;"]
    );
    let lost = with(|f| {
        f.connected = false;
        read(f).session = false;
    });
    assert_eq!(row(&lost, "Collector").state, State::Unknown, "it was not looked for");
}

#[test]
fn a_systemd_that_says_nothing_is_not_taken_for_a_missing_program() {
    // without a user session `is-active` prints nothing, and the rest of the answer means nothing then
    let mut toggle = Toggle::new(COLLECTOR);
    assert_eq!(Systemd::of(&toggle), Systemd::Asking);
    let Systemd::Said(mut unit) = unit(true, false, "") else {
        unreachable!()
    };
    toggle.unit = Some(unit.clone());
    assert_eq!(Systemd::of(&toggle), Systemd::Silent);
    unit.active = "inactive".into();
    toggle.unit = Some(unit.clone());
    assert_eq!(Systemd::of(&toggle), Systemd::Said(unit));
    toggle = Toggle::new(HELPER);
    toggle.error = Some("systemctl: not found".into());
    assert_eq!(Systemd::of(&toggle), Systemd::Silent);
}

#[test]
fn a_helper_is_on_only_when_the_running_collector_reads_from_it() {
    let of = |change: fn(&mut Facts)| row(&with(change), "Helper");
    let off = of(|f| {
        f.helped = Some(helper("stopped", false, None));
        f.helper = unit(true, false, "inactive");
    });
    assert_eq!(off.state, State::Off);
    assert!(off.change.contains(&Step::Open("Show the switch", Place::Helper)));
    assert!(
        said(&off).contains("password"),
        "a password window must not be a surprise"
    );
    assert_eq!(commands(&off), [""; 0]);

    let denied = of(|f| {
        f.helped = Some(helper(
            "error",
            false,
            Some("connecting: Permission denied (os error 13)"),
        ))
    });
    assert_eq!(denied.state, State::NoPermission);
    assert_eq!(commands(&denied), ["sudo usermod -aG wheel $USER"]);
    assert!(
        said(&denied).contains("everything on a computer"),
        "this group is more than the helper"
    );
    assert!(said(&denied).contains("sign out and in again"));

    let broken = of(|f| f.helped = Some(helper("error", false, Some("bad answer"))));
    assert_eq!(broken.state, State::NotWorking);
    let part = of(|f| f.helped = Some(helper("running", false, None)));
    assert_eq!(part.state, State::Partly);
    assert!(part.missing.unwrap().contains("power"), "which of them it is");

    let alone = of(|f| {
        f.connected = false;
        f.helped = None;
    });
    assert_eq!(alone.state, State::Unknown, "nobody read from it");
    let refused = of(|f| {
        read(f).set = Ok(set("[modules.helper]\nenabled = false"));
        f.helped = None;
    });
    assert_eq!(refused.state, State::Off);
    assert!(refused.change.contains(&Step::Open("Show the switch", Place::Modules)));
    let absent = of(|f| {
        f.helper = unit(false, false, "inactive");
        f.helped = None;
    });
    assert_eq!(absent.state, State::NotInstalled);
    let mute = of(|f| {
        f.helper = Systemd::Silent;
        f.helped = None;
        f.connected = false;
    });
    assert_eq!(mute.state, State::Unknown);
}

#[test]
fn a_group_is_joined_by_a_command_only_where_that_command_works() {
    // a wrong command for `sudo` is worse than a sentence
    let groups = "root:x:0:\nsystemd-journal:x:190:other\nwheel:x:998:me,other\n";
    let of = |group, mine: &[u32], by_command| join(group, groups, "me", mine, by_command);
    assert_eq!(
        of("systemd-journal", &[1000], true),
        Join::Command("systemd-journal".into())
    );
    assert_eq!(
        of("systemd-journal", &[1000], false),
        Join::Ask("systemd-journal".into())
    );
    assert_eq!(of("wheel", &[1000], true), Join::SignIn("wheel".into()));
    assert_eq!(
        of("adm", &[1000], true),
        Join::Ask("adm".into()),
        "it is not in /etc/group"
    );

    for (join, by_command) in [
        (Join::Command("systemd-journal".into()), true),
        (Join::Ask("systemd-journal".into()), false),
        (Join::SignIn("systemd-journal".into()), false),
    ] {
        let mut facts = named("nolog").unwrap()();
        read(&mut facts).journal = join;
        let log = row(&facts, "System log");
        assert_eq!(log.state, State::NoPermission);
        assert_eq!(!commands(&log).is_empty(), by_command);
        assert!(said(&log).contains("sign out and in again"), "or it seems not to work");
    }
}

#[test]
fn a_log_that_is_not_there_is_no_question_of_permission() {
    let of = |change: fn(&mut super::Read)| {
        let facts = with(|f| change(read(f)));
        [row(&facts, "System log").state, row(&facts, "Crash reports").state]
    };
    assert_eq!(of(|r| r.log.no_journal = true), [State::NoneFound, State::Unknown]);
    assert_eq!(of(|r| r.log.backend = None), [State::NotPossible, State::Unknown]);
    assert_eq!(of(|r| r.log.crash_reports = false), [State::On, State::Off]);
    let facts = named("nolog").unwrap()();
    assert_eq!(row(&facts, "Crash reports").state, State::Partly);
}

#[test]
fn notifications_are_on_only_when_somebody_would_see_them() {
    let of = |change: fn(&mut Facts)| row(&with(change), "Notifications");
    assert_eq!(
        of(|f| f.connected = false).state,
        State::Off,
        "the collector sends them"
    );
    let off = of(|f| read(f).set = Ok(set("[alerts]\nenabled = false")));
    assert_eq!(off.state, State::Off);
    assert_eq!(off.change, [Step::Open("Show the switch", Place::Alerts)]);
    assert_eq!(of(|f| read(f).desktop = Desktop::ShowsNone).state, State::NotShown);
    assert_eq!(of(|f| read(f).desktop = Desktop::Unknown).state, State::Unknown);
    assert_eq!(of(|f| read(f).set = Err("line 3".into())).state, State::Unknown);
}

#[test]
fn a_history_is_on_only_while_it_is_recorded() {
    let of = |name: &str, change: &dyn Fn(&mut Facts)| {
        let mut facts = all();
        change(&mut facts);
        row(&facts, name)
    };
    let says = |state| {
        move |f: &mut Facts| {
            read(f).programs = Ok(Activity {
                state,
                ..Default::default()
            })
        }
    };
    for (told, state) in [
        (ActivityState::On, State::On),
        (ActivityState::Off, State::Off),
        (ActivityState::Starting, State::Checking),
        (ActivityState::Paused, State::Paused),
        (ActivityState::Unsupported, State::NotPossible),
        (ActivityState::Failed, State::NotWorking),
    ] {
        assert_eq!(of("Program history", &says(told)).state, state);
    }
    let counts = |f: &mut Facts| read(f).programs.as_mut().unwrap().mode = Some(ActivityMode::Counts);
    assert_eq!(of("Program history", &counts).state, State::Partly);
    let old = |f: &mut Facts| read(f).programs = Err(Problem::TooOld);
    assert_eq!(
        commands(&of("Program history", &old)),
        ["systemctl --user restart sysmand"]
    );
    let silent = |f: &mut Facts| read(f).programs = Err(Problem::Silent);
    assert_eq!(of("Program history", &silent).state, State::Unknown);

    let off = |f: &mut Facts| read(f).set = Ok(set("[connections]\nenabled = false"));
    let off = of("Connection history", &off);
    assert_eq!(
        (off.state, off.change.len()),
        (State::Off, 1),
        "with the way to its switch"
    );
    let full = |f: &mut Facts| f.history.as_mut().unwrap().reduced = true;
    assert_eq!(of("Connection history", &full).state, State::Paused);
    for name in ["Program history", "Connection history"] {
        assert_eq!(of(name, &|f| f.connected = false).state, State::Off);
    }
}

#[test]
fn a_graphics_card_that_may_not_be_read_is_not_called_absent() {
    let of = |change: fn(&mut Facts)| row(&with(change), "Graphics card").state;
    let refused = |f: &mut Facts| {
        let errors = [(
            "0000:01:00.0".into(),
            "opening /dev/nvidiactl: Permission denied".into(),
        )];
        f.gpu.as_mut().unwrap().backend_errors = errors.into();
    };
    assert_eq!(of(refused), State::NoPermission);
    assert_eq!(of(|f| f.gpu = Some(Gpu::default())), State::NoneFound);
    assert_eq!(of(|f| f.gpu = None), State::Unknown);
    assert_eq!(of(|f| f.connected = false), State::Unknown);
    let one_of_two = |f: &mut Facts| {
        let gpu = f.gpu.as_mut().unwrap();
        gpu.devices.insert("0000:02:00.0".into(), Device::default());
        gpu.backend_errors = [("0000:02:00.0".into(), "no driver".into())].into();
    };
    assert_eq!(of(one_of_two), State::Partly);
}

#[test]
fn an_assistant_is_ready_only_when_nothing_is_left_to_find_out() {
    // its program is not run for this page, so what only its version tells stays open
    let of = |agents| row(&with(|f| read(f).assistants = agents), "Assistant in Ask").state;
    assert_eq!(of(vec![]), State::NotInstalled);
    assert_eq!(of(vec![agent("OpenCode", Err(Missing::Unasked))]), State::Unknown);
    assert_eq!(of(vec![agent("Codex", Err(Missing::Newer("2")))]), State::NotPossible);
}

#[test]
fn the_times_are_those_that_are_set() {
    // a page about privacy with made-up times would be worse than none
    let text = "[retention]\nraw_hours = 36\nrollup_1m_days = 11\nrollup_15m_days = 400\nproc_rollup_days = 5\n\
                events_days = 33\nlog_days = 3\n[activity]\nraw_hours = 12\ndays = 9\ncommand_lines = false\n\
                [connections]\ndays = 4\nmax_mb = 55\n";
    let facts = with(|f| read(f).set = Ok(set(text)));
    let all = kept(&facts).unwrap();
    let of = |name| all.iter().find(|k| k.name == name).unwrap();
    for (name, parts) in [
        ("Readings", ["36 hours", "11 days", "400 days"].as_slice()),
        (
            "Programs",
            &["5 days", "12 hours", "9 days", "without its command line"],
        ),
        ("Connections", &["4 days", "55 MB"]),
        ("Events", &["33 days"]),
        ("Crash log", &["3 days"]),
    ] {
        for part in parts {
            assert!(of(name).what.contains(part), "{name}: {part} in {}", of(name).what);
        }
    }
    let unknown = with(|f| f.history = None);
    assert_eq!(kept(&unknown).unwrap()[0].size(), "Not known", "not nothing");
    let broken = with(|f| read(f).set = Err("line 3".into()));
    assert_eq!(kept(&broken), None);
}

/// Notes what would have been run, and answers as a system without either service.
#[derive(Default)]
struct Noted(Mutex<Vec<String>>);

impl Runner for Noted {
    fn run(&self, program: &str, args: &[&str]) -> std::io::Result<Ran> {
        self.0.lock().unwrap().push(format!("{program} {}", args.join(" ")));
        Ok(Ran {
            ok: false,
            stdout: "inactive\n".into(),
            stderr: String::new(),
        })
    }
}

fn page(cx: &mut TestAppContext) -> (Arc<Noted>, &mut VisualTestContext) {
    let (_, cx) = test_window(cx);
    let noted = Arc::new(Noted::default());
    cx.update(|_, cx| {
        cx.global_mut::<Host>().runner = noted.clone();
        open_can_see(cx);
    });
    settle(cx);
    (noted, cx)
}

fn settings(cx: &mut VisualTestContext) -> Entity<Settings> {
    cx.update(|_, cx| cx.global::<Host>().open.as_ref().unwrap().upgrade().unwrap())
}

fn labels(cx: &mut VisualTestContext) -> Vec<String> {
    met(cx).iter().filter_map(|e| e.label().map(str::to_owned)).collect()
}

fn state(name: &str, cx: &mut VisualTestContext) -> String {
    let start = format!("{name}: ");
    let all = labels(cx);
    let found = all.iter().find_map(|l| l.strip_prefix(&start)?.split_once(". "));
    found.unwrap_or_else(|| panic!("no {name} in {all:?}")).0.to_owned()
}

#[gpui::test]
fn opening_the_page_only_asks_systemd_how_things_are(cx: &mut TestAppContext) {
    // `enable`, `start` and the like for the helper would put a window for a password on the screen
    let (noted, cx) = page(cx);
    cx.executor().advance_clock(super::POLL * 3);
    settle(cx);
    let ran = noted.0.lock().unwrap().clone();
    assert!(!ran.is_empty());
    for command in ran {
        assert!(
            command.contains("is-enabled") || command.contains("is-active"),
            "{command}"
        );
    }
}

#[gpui::test]
fn a_row_changes_when_the_collector_comes_and_goes(cx: &mut TestAppContext) {
    let (_, cx) = page(cx);
    assert_ne!(state("Collector", cx), "On");
    assert_ne!(state("Connection history", cx), "On");
    let live = cx.update(|_, cx| cx.global::<Host>().live.clone());
    let tell = |conn, cx: &mut VisualTestContext| {
        live.update(cx, |live, cx| {
            live.apply(Event::Conn(conn));
            cx.notify();
        });
        settle(cx);
    };
    let asked = |cx: &mut VisualTestContext| settings(cx).read_with(cx, |view, _| view.can_see.asked);
    let before = asked(cx);
    tell(Conn::Connected, cx);
    assert_ne!(
        asked(cx),
        before,
        "its answers are asked for at once, not after a while"
    );
    assert_eq!(state("Collector", cx), "On");
    assert_eq!(state("Connection history", cx), "On");
    tell(Conn::Waiting, cx);
    assert_ne!(state("Collector", cx), "On");
}

#[gpui::test]
fn each_state_can_be_heard_and_leads_to_its_switch(cx: &mut TestAppContext) {
    let (_, cx) = page(cx);
    cx.simulate_resize(size(px(900.), px(4000.)));
    for name in ["all", "missing", "off", "nolog"] {
        let view = settings(cx);
        view.update(cx, |view, cx| {
            view.can_see.scene = named(name);
            cx.notify();
        });
        settle(cx);
        assert_eq!(nameless(&met(cx)), [""; 0], "{name}");
        for row in rows(&named(name).unwrap()()) {
            assert_eq!(state(row.name, cx), row.state.word(), "{name}: {}", row.name);
        }
    }
    let way = |cx: &mut VisualTestContext| {
        met(cx)
            .into_iter()
            .find(|e| e.label() == Some("Show the switch: Notifications"))
    };
    assert!(way(cx).is_none(), "it is on");
    settings(cx).update(cx, |view, cx| {
        view.can_see.scene = Some(|| {
            let mut facts = all();
            read(&mut facts).set = Ok(set("[alerts]\nenabled = false"));
            facts
        });
        cx.notify();
    });
    settle(cx);
    let at = way(cx).expect("the way to the switch").bounds().center();
    cx.simulate_click(at, Modifiers::default());
    settle(cx);
    assert!(settings(cx).read_with(cx, |view, _| view.tab == super::Tab::Alerts));
}
