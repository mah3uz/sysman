use std::path::PathBuf;

use gpui::{Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px};
use rusqlite::{Connection, params};

use super::axis::{Shape, items};
use super::words::{moment, nothing, why};
use super::*;
use crate::data::activity::{Connection as Remote, Ended, Folded, Format, Lane, Leads, Slice, Why};
use crate::data::logs::fake;
use crate::ui::context::{Link, Subject};
use crate::ui::did;
use crate::ui::shell::{Shell, Tab, navigate, settle, test_window};
use crate::ui::views::View;
use crate::ui::widgets::{met, nameless};

const T: i64 = 1_700_000_000 / 3600 * 3600;
const HOUR: i64 = 3600;
const EVERYTHING: Whose = Whose::Everything;

/// A shell of alex in session 3 that ran make, which ran cc twice; an hour later curl, which failed.
fn made_up() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(schema::db::SCHEMA).unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    store::set_aside(&tx).unwrap();
    tx.commit().unwrap();
    conn.execute_batch(
        "INSERT INTO programs VALUES (1, '/usr/bin/bash', 'bash'), (2, '/usr/bin/make', 'make'),
           (3, '/usr/bin/cc', 'cc'), (4, '/usr/bin/curl', 'curl');
         INSERT INTO units VALUES (1, 'session-3.scope'), (2, 'web.service');
         INSERT INTO conn_owners VALUES (1, 1000, 1, 4);",
    )
    .unwrap();
    let runs = [
        (0, 100, 1, 1, 0),
        (600, 101, 100, 2, 0),
        (601, 102, 101, 3, 0),
        (620, 103, 101, 3, 256),
        (HOUR + 60, 104, 100, 4, 256),
    ];
    for (after, pid, ppid, program, status) in runs {
        let t = T + after;
        conn.execute(
            "INSERT INTO execs VALUES (?1, ?2, ?3, 1000, ?4, 0, 1, 'run ' || ?2, ?5, ?6)",
            params![t * US, pid, ppid, program, (t + 30) * US, status],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO exec_hourly VALUES (?1, 1000, ?2, 0, 1, 1, ?3, ?4, ?4)
             ON CONFLICT DO UPDATE SET count = count + 1, failed = failed + ?3",
            params![t / HOUR * HOUR, program, i64::from(status != 0), t * US],
        )
        .unwrap();
    }
    let minute = T + HOUR + 60;
    conn.execute_batch(&format!(
        "INSERT INTO conn_1m VALUES ({minute}, 1, 'out', 'tcp', x'c0000201', 443, 2, 1, 10, 20, 0, NULL);
         INSERT INTO events VALUES ({}, 'packages', 'p', NULL, 'Updated a package',
           '{{\"requested_by\":\"alex (1000)\",\"command\":\"pacman --password=hunter2secret -S cc\"}}');",
        T + 300
    ))
    .unwrap();
    (dir, path)
}

fn go(link: Link, cx: &mut VisualTestContext) {
    cx.update(|_, cx| navigate(Tab::Logs, View::Security, link, cx));
    settle(cx);
}

fn shown(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<Activity> {
    shell.read_with(cx, |shell, cx| {
        let security: Entity<Security> = shell.screen().expect("Security is open");
        security.read(cx).activity.clone().expect("Activity is open")
    })
}

/// Opened on `whose` over three hours of the made-up history.
fn open(whose: Whose, cx: &mut TestAppContext) -> (tempfile::TempDir, Entity<Shell>, &mut VisualTestContext) {
    fake::install(vec![]);
    let (dir, path) = made_up();
    let (shell, cx) = test_window(cx);
    let link = Link {
        range: Some((T, T + 3 * HOUR)),
        ..Subject::Activity(whose).into()
    };
    go(link, cx);
    let a = shown(&shell, cx);
    a.update(cx, |a, cx| {
        a.db = path;
        a.load(cx);
    });
    settle(cx);
    a.read_with(cx, |a, _| assert_eq!(a.problem, None));
    (dir, shell, cx)
}

fn where_is(a: &Entity<Activity>, lane: LaneKind, item: usize, cx: &VisualTestContext) -> Point<Pixels> {
    a.read_with(cx, |a, _| {
        let area = a.brush.area();
        let middle = a.laid.as_ref().unwrap().1[lane as usize][item].middle();
        let above: f32 = (0..lane as usize)
            .map(|l| {
                if a.read.as_ref().unwrap().lanes[l].total == 0 {
                    17.
                } else {
                    26.
                }
            })
            .sum();
        point(area.left() + area.size.width * middle, area.top() + px(above + 12.))
    })
}

fn selected(a: &Entity<Activity>, cx: &VisualTestContext) -> Option<(LaneKind, String)> {
    a.read_with(cx, |a, cx| a.selected_mark(cx).map(|(kind, m)| (kind, m.title)))
}

fn mark(t: i64, ended: Option<Ended>) -> Mark {
    Mark {
        t_us: t * US,
        end_us: None,
        title: "x".into(),
        detail: String::new(),
        ended,
        count: 1,
        leads: Leads::default(),
    }
}

fn lane(kind: LaneKind, marks: Vec<Mark>) -> Lane {
    Lane {
        kind,
        total: marks.len() as u64,
        marks,
        folded: None,
        since: None,
        limit: None,
        hourly_only: false,
        missed: None,
    }
}

// what is drawn stands for what happened: none may be lost where many fall together, and none lie over another
#[test]
fn marks_never_overlap_and_none_is_lost() {
    let marks: Vec<Mark> = (0..500)
        .map(|i| mark(T + i * i % 3600, (i % 9 == 0).then_some(Ended::Failed)))
        .collect();
    let mut sorted = marks;
    sorted.sort_by_key(|m| m.t_us);
    let failed = sorted.iter().filter(|m| m.ended.is_some()).count() as u64;
    let lane = lane(LaneKind::Programs, sorted);
    for cells in [8, 60, 400] {
        let items = items(&lane, (T * US, (T + HOUR) * US), cells);
        assert!(items.len() <= cells);
        assert_eq!(items.iter().map(|i| i.count).sum::<u64>(), 500);
        assert_eq!(items.iter().map(|i| i.failed).sum::<u64>(), failed);
        assert!(items.windows(2).all(|w| w[0].to <= w[1].from + 1e-4), "{cells} cells");
    }
}

#[test]
fn counts_that_have_no_room_each_are_added_up() {
    let slices = (0..240).map(|i| Slice {
        t_us: (T + i * 360) * US,
        count: 3,
        failed: 1,
    });
    let folded = Folded {
        slice_s: 360,
        slices: slices.collect(),
    };
    let lane = Lane {
        folded: Some(folded),
        total: 720,
        ..lane(LaneKind::Programs, vec![])
    };
    let items = items(&lane, (T * US, (T + 86400) * US), 50);
    assert!(items.len() <= 50, "{}", items.len());
    assert_eq!(
        items
            .iter()
            .map(|i| (i.count, i.failed))
            .fold((0, 0), |s, i| (s.0 + i.0, s.1 + i.1)),
        (720, 240)
    );
}

// colour alone would not tell a colour-blind person what went wrong
#[test]
fn how_it_ended_has_a_shape_of_its_own() {
    let of = |ended| Shape::of(LaneKind::Programs, ended);
    assert_eq!(of(None), Shape::Dot);
    assert_eq!(of(Some(Ended::Ok)), Shape::Dot);
    assert_eq!(of(Some(Ended::Code(1))), Shape::Ring);
    assert_eq!(of(Some(Ended::Signal(9))), Shape::Ring);
    assert_eq!(of(Some(Ended::Refused)), Shape::Diamond);
    assert_eq!(Shape::of(LaneKind::Crashes, Some(Ended::Failed)), Shape::Diamond);
}

// an empty lane must never pass for a quiet night when nothing was written down
#[test]
fn each_reason_for_an_empty_lane_is_said_in_words_of_its_own() {
    let reasons = [
        Why::Off,
        Why::Starting,
        Why::Paused,
        Why::Unsupported("no proc connector".into()),
        Why::Failed("out of memory".into()),
        Why::CollectorSilent,
        Why::TooOld,
        Why::NeverRecorded,
        Why::NotKept(T),
        Why::OwnJournalOnly,
        Why::ReadOnlyFrom(T),
        Why::Unreadable("no such file".into()),
        Why::NotForSubject,
        Why::SubjectPartly,
    ];
    let of = Whose::Session("3".into());
    let quiet = nothing(&lane(LaneKind::Programs, vec![]), &of);
    let mut said: Vec<String> = Vec::new();
    for reason in reasons {
        let text = nothing(
            &Lane {
                limit: Some(reason.clone()),
                ..lane(LaneKind::Programs, vec![])
            },
            &of,
        );
        assert!(text.contains(&why(&reason, &of)), "{reason:?}: {text}");
        assert!(text != quiet && !said.contains(&text), "{reason:?}: {text}");
        said.push(text);
    }
    assert_eq!(said[0], "Not recorded: switched off in Settings, Collector");
}

// Enter has to lead to the line, the moment, the connection or the unit it means, not to a screen in general
#[test]
fn a_mark_leads_to_the_right_place() {
    let first = |kind, leads: Leads| {
        let m = Mark {
            leads,
            title: "curl".into(),
            ..mark(T, None)
        };
        doors(kind, &m)
    };
    let at = (T * US) as u64;
    let line = first(
        LaneKind::SignIns,
        Leads {
            line: Some("s=1".into()),
            ..Leads::default()
        },
    );
    assert_eq!(line[0].to, (Tab::Logs, View::Main, Link::at(at)));
    let process = first(
        LaneKind::Programs,
        Leads {
            process: Some((104, T)),
            unit: Some("web.service".into()),
            ..Leads::default()
        },
    );
    let instance = Subject::Process {
        comm: "curl".into(),
        instance: Some((104, T as u64)),
    };
    assert_eq!(process[0].to, (Tab::Processes, View::Main, Link::about(instance, at)));
    let did = Whose::Process { pid: 104, start: T };
    assert_eq!(process[1].to, did::way(did));
    let unit = Subject::Unit {
        name: "web.service".into(),
        user: false,
    };
    assert_eq!(process.last().unwrap().to, (Tab::Services, View::Main, unit.into()));
    let remote = "192.0.2.1".parse().unwrap();
    let connection = first(
        LaneKind::Connections,
        Leads {
            connection: Some(Remote {
                t: T,
                remote: Some(remote),
                port: 443,
                uid: Some(1000),
                program: None,
            }),
            ..Leads::default()
        },
    );
    let (tab, view, link) = &connection[0].to;
    assert_eq!(
        (*tab, *view, &link.subject),
        (Tab::Network, View::Connections, &Some(Subject::Remote(remote)))
    );
    assert_eq!(link.range.map(|r| r.0), Some(T));
    // the time of a crash is not when the process began
    let crash = first(
        LaneKind::Crashes,
        Leads {
            process: Some((104, T)),
            ..Leads::default()
        },
    );
    assert!(crash.iter().all(|d| d.to.0 != Tab::Processes));
}

#[gpui::test]
fn enter_on_the_axis_opens_what_is_selected(cx: &mut TestAppContext) {
    let (_dir, shell, cx) = open(Whose::User(1000), cx);
    let a = shown(&shell, cx);
    cx.update(|window, cx| a.read(cx).axis_keys.clone().focus(window, cx));
    settle(cx);
    cx.simulate_keystrokes("end");
    while selected(&a, cx).is_some_and(|s| s.0 != LaneKind::Connections) {
        let before = selected(&a, cx);
        cx.simulate_keystrokes("down");
        assert_ne!(selected(&a, cx), before, "down goes on to the next lane");
    }
    cx.simulate_keystrokes("enter");
    settle(cx);
    let there = shell.read_with(cx, |shell, _| {
        shell.screen::<crate::screens::connections::Connections>()
    });
    assert!(there.is_some());
}

// an administrator without a mouse has to get at every mark as well
#[gpui::test]
fn arrows_go_along_a_lane_and_between_lanes_past_empty_ones(cx: &mut TestAppContext) {
    let (_dir, shell, cx) = open(EVERYTHING, cx);
    let a = shown(&shell, cx);
    cx.update(|window, cx| a.read(cx).axis_keys.clone().focus(window, cx));
    settle(cx);
    let programs = |name: &str| Some((LaneKind::Programs, name.to_owned()));
    cx.simulate_keystrokes("home");
    assert_eq!(selected(&a, cx), programs("bash"));
    cx.simulate_keystrokes("end");
    assert_eq!(selected(&a, cx), programs("curl"));
    let when = |cx: &VisualTestContext| a.read_with(cx, |a, cx| a.selected_mark(cx).unwrap().1.t_us);
    let last = when(cx);
    cx.simulate_keystrokes("left");
    let before = when(cx);
    assert!(before < last);
    // the marks may be grouped anew while the details slide in, so right need not end where left began
    cx.simulate_keystrokes("right");
    assert!(when(cx) > before);
    cx.simulate_keystrokes("end");
    assert_eq!(selected(&a, cx), programs("curl"));
    cx.simulate_keystrokes("down");
    assert_eq!(selected(&a, cx).unwrap().0, LaneKind::Connections);
    cx.simulate_keystrokes("down");
    assert_eq!(
        selected(&a, cx).unwrap().0,
        LaneKind::Packages,
        "accounts and crashes are empty"
    );
    let said = a.read_with(cx, |a, _| a.said.clone().unwrap());
    assert!(
        said.contains("Packages") && said.contains("Updated a package"),
        "{said}"
    );
    cx.simulate_keystrokes("up up escape");
    assert_eq!(selected(&a, cx), None);
}

#[gpui::test]
fn a_mark_and_its_row_are_selected_together(cx: &mut TestAppContext) {
    let (_dir, shell, cx) = open(EVERYTHING, cx);
    let a = shown(&shell, cx);
    a.update(cx, |a, cx| a.only(Some(LaneKind::Packages), cx));
    settle(cx);
    let at = where_is(&a, LaneKind::Connections, 0, cx);
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_click(at, Modifiers::default());
    settle(cx);
    a.read_with(cx, |a, cx| {
        let list = a.list.read(cx);
        let row = grid::selected_row(list).expect("its row is in the list, though it showed packages only");
        assert_eq!(list.lines[row].key.kind, LaneKind::Connections);
    });
    a.update(cx, |a, cx| {
        let key = a
            .list
            .read(cx)
            .lines
            .iter()
            .find(|l| l.key.t_us == (T + HOUR + 60) * US && l.key.kind == LaneKind::Programs);
        let key = key.unwrap().key;
        a.list.with(cx, |l| l.selected = Some(key));
    });
    settle(cx);
    a.read_with(cx, |a, cx| {
        let (lane, item) = a.chosen_item(cx).expect("the axis marks what the list selects");
        assert_eq!(lane, LaneKind::Programs as usize);
        let item = &a.laid.as_ref().unwrap().1[lane][item];
        assert!((item.from_us..item.to_us).contains(&((T + HOUR + 60) * US)));
    });
}

// a drag that cannot be taken back would lose the night that was looked at
#[gpui::test]
fn a_drag_narrows_the_time_and_escape_takes_it_back(cx: &mut TestAppContext) {
    let (_dir, shell, cx) = open(EVERYTHING, cx);
    let a = shown(&shell, cx);
    let whole = a.read_with(cx, |a, _| a.period);
    let area = a.read_with(cx, |a, _| a.brush.area());
    let at = |f: f32| point(area.left() + area.size.width * f, area.top() + px(20.));
    cx.simulate_mouse_down(at(0.3), MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(at(0.5), MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(at(0.5), MouseButton::Left, Modifiers::default());
    settle(cx);
    a.read_with(cx, |a, _| {
        assert!(a.period.span_s() < whole.span_s() / 4, "{:?}", a.period);
        let read = a.read.as_ref().unwrap();
        assert_eq!((read.from, read.to), a.period.bounds(0.), "the shorter time was read");
        assert_eq!(a.outer, [whole]);
    });
    cx.simulate_keystrokes("escape");
    settle(cx);
    a.read_with(cx, |a, _| assert_eq!((a.period, a.outer.len()), (whole, 0)));
}

// a slow answer for the last user would show what they did under the name of this one
#[gpui::test]
fn an_old_answer_never_replaces_a_newer_one(cx: &mut TestAppContext) {
    let (_dir, shell, cx) = open(EVERYTHING, cx);
    let a = shown(&shell, cx);
    let old = a.read_with(cx, |a, _| {
        (a.asked, (**a.read.as_ref().unwrap()).clone(), a.stop.clone())
    });
    a.update(cx, |a, cx| a.choose(Whose::Program("curl".into()), cx));
    assert!(old.2.is_set(), "what is no longer wanted stops reading");
    a.read_with(cx, |a, _| {
        assert!(a.read.is_some() && a.reading, "the last picture stays meanwhile")
    });
    settle(cx);
    let programs =
        |cx: &VisualTestContext| a.read_with(cx, |a, _| a.read.as_ref().unwrap().lane(LaneKind::Programs).total);
    assert_eq!(programs(cx), 1);
    a.update(cx, |a, cx| a.answered(old.0, Ok((old.1, None)), cx));
    assert_eq!(programs(cx), 1);
}

#[gpui::test]
fn back_and_forward_go_through_the_subjects_and_their_times(cx: &mut TestAppContext) {
    let (_dir, shell, cx) = open(EVERYTHING, cx);
    let a = shown(&shell, cx);
    let state = |cx: &VisualTestContext| a.read_with(cx, |a, _| (a.whose.clone(), a.period));
    let first = state(cx);
    a.update(cx, |a, cx| a.choose(Whose::User(1000), cx));
    settle(cx);
    a.update(cx, |a, cx| a.narrow(T * US, (T + HOUR) * US, cx));
    settle(cx);
    let last = state(cx);
    assert_eq!(last, (Whose::User(1000), Period::Exact(T, T + HOUR)));
    cx.simulate_keystrokes("alt-left alt-left");
    settle(cx);
    assert_eq!(state(cx), first);
    cx.update(|_, cx| assert_eq!(period(Scope::Activity, cx), first.1, "the picker says the same"));
    cx.simulate_keystrokes("alt-right alt-right");
    settle(cx);
    assert_eq!(state(cx), last);
    a.read_with(cx, |a, _| {
        assert_eq!(a.outer.len(), 1, "and Escape still leads back from there")
    });
    go(Subject::Activity(Whose::Program("make".into())).into(), cx);
    assert_eq!(
        state(cx).0,
        Whose::Program("make".into()),
        "a link from elsewhere in the same view"
    );
}

#[gpui::test]
fn leaving_for_another_part_of_security_and_coming_back_keeps_the_subject(cx: &mut TestAppContext) {
    let (_dir, shell, cx) = open(Whose::User(1000), cx);
    let security: Entity<Security> = shell.read_with(cx, |shell, _| shell.screen().unwrap());
    security.update(cx, |s, cx| s.show(super::super::Page::Checks, cx));
    settle(cx);
    security.read_with(cx, |s, _| assert!(s.activity.is_none() && s.on_checks));
    security.update(cx, |s, cx| s.show(super::super::Page::Activity, cx));
    settle(cx);
    shown(&shell, cx).read_with(cx, |a, _| assert_eq!(a.whose, Whose::User(1000)));
}

#[gpui::test]
fn what_started_what_opens_and_closes_by_arrows(cx: &mut TestAppContext) {
    let (_dir, shell, cx) = open(Whose::Session("3".into()), cx);
    let a = shown(&shell, cx);
    a.update(cx, |a, cx| a.show_below(Below::Tree, cx));
    cx.update(|window, cx| a.read(cx).keys.clone().focus(window, cx));
    settle(cx);
    let names = |cx: &VisualTestContext| -> Vec<String> {
        a.read_with(cx, |a, cx| {
            let tree = a.tree.read(cx);
            (0..tree.lines.len())
                .map(|i| tree.node(i).unwrap().name.clone())
                .collect()
        })
    };
    assert_eq!(names(cx), ["bash", "make", "cc", "cc", "curl"]);
    cx.simulate_keystrokes("home down left");
    settle(cx);
    assert_eq!(names(cx), ["bash", "make", "curl"]);
    assert_eq!(
        selected(&a, cx),
        Some((LaneKind::Programs, "make".into())),
        "the axis and the details go with it"
    );
    cx.simulate_keystrokes("right");
    settle(cx);
    assert_eq!(names(cx).len(), 5);
    cx.simulate_keystrokes("down left");
    settle(cx);
    assert_eq!(
        selected(&a, cx),
        Some((LaneKind::Programs, "make".into())),
        "a leaf leads to what started it"
    );
    a.update(cx, |a, cx| a.choose(Whose::User(1000), cx));
    settle(cx);
    a.read_with(cx, |a, _| assert_eq!(a.below, Below::List, "a user is no tree"));
}

#[gpui::test]
fn starts_per_hour_add_up_and_name_the_programs(cx: &mut TestAppContext) {
    let (_dir, shell, cx) = open(EVERYTHING, cx);
    let a = shown(&shell, cx);
    a.update(cx, |a, cx| a.show_below(Below::Hours, cx));
    settle(cx);
    a.read_with(cx, |a, _| {
        let hours = a.hours.as_ref().expect("read once it is looked at");
        assert_eq!(hours.programs[0], "cc");
        let (cells, most) = view::folded(hours, (T, T + 3 * HOUR));
        assert_eq!((cells.len(), most), (3, 2));
        let sums: Vec<u64> = cells.iter().map(|c| c.iter().sum()).collect();
        assert_eq!(sums, [4, 1, 0]);
        let (week, _) = view::folded(hours, (T - 6 * 86400, T + 86400));
        assert!(week.len() <= 48);
        assert_eq!(week.iter().flatten().sum::<u64>(), 5, "wider columns lose nothing");
    });
}

#[gpui::test]
fn no_password_is_on_the_screen_or_in_what_is_exported(cx: &mut TestAppContext) {
    let (_dir, shell, cx) = open(EVERYTHING, cx);
    let a = shown(&shell, cx);
    a.update(cx, |a, cx| {
        a.only(Some(LaneKind::Packages), cx);
        let key = a.list.read(cx).lines[0].key;
        a.select(Some(key), cx);
    });
    settle(cx);
    let labels: Vec<String> = met(cx).iter().filter_map(|e| e.label().map(str::to_owned)).collect();
    let shown = a.read_with(cx, |a, cx| {
        let (kind, m) = a.selected_mark(cx).unwrap();
        words::sentence(kind, &m)
    });
    assert!(shown.contains("pacman") && shown.contains("***"), "{shown}");
    let exported = a.read_with(cx, |a, _| {
        [Format::Text, Format::JsonLines].map(|f| a.exported(f).unwrap())
    });
    assert!(exported[0].0.ends_with(".txt") && exported[1].0.ends_with(".jsonl"));
    assert!(
        exported
            .iter()
            .all(|(_, text)| text.contains("pacman") && text.contains("curl"))
    );
    let all = [labels.join("\n"), shown, exported[0].1.clone(), exported[1].1.clone()];
    assert!(all.iter().all(|text| !text.contains("hunter2secret")));
}

#[gpui::test]
fn everything_to_press_has_a_name_and_a_lane_is_one_sentence(cx: &mut TestAppContext) {
    let (_dir, _shell, cx) = open(Whose::Session("3".into()), cx);
    let all = met(cx);
    assert_eq!(nameless(&all), [] as [String; 0]);
    let said = |part: &str| {
        all.iter()
            .filter_map(|e| e.label())
            .find(|l| l.starts_with(part))
            .map(str::to_owned)
    };
    let programs = said("Programs").expect("the lane reports itself");
    assert!(programs.contains("5 programs started"), "{programs}");
    let crashes = said("Crashes").unwrap();
    assert!(crashes.contains("Nothing in this time"), "{crashes}");
    assert!(said("What happened from").unwrap().contains(&moment(T * US)));
}

#[gpui::test]
fn a_name_typed_is_found_among_what_was_recorded(cx: &mut TestAppContext) {
    let (_dir, shell, cx) = open(EVERYTHING, cx);
    let a = shown(&shell, cx);
    let input = a.read_with(cx, |a, _| a.field.input.clone().unwrap());
    cx.update(|window, _| window.activate_window());
    settle(cx);
    cx.update(|window, cx| input.update(cx, |i, cx| i.focus(window, cx)));
    settle(cx);
    let offers = |cx: &mut VisualTestContext| -> Vec<String> {
        let all = met(cx);
        let labels = all.iter().filter_map(|e| e.label().map(str::to_owned));
        labels
            .filter(|l| l.ends_with(" start") || l.ends_with(" starts"))
            .collect()
    };
    assert!(
        offers(cx).contains(&"session Session 3, 5 starts".to_owned()),
        "an empty field shows what there is"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(offers(cx).is_empty());
    a.update(cx, |a, _| a.field.offers = None);
    cx.simulate_keystrokes("down");
    settle(cx);
    assert!(!offers(cx).is_empty(), "opened by a key, the list is read as well");
    cx.simulate_input("mak");
    settle(cx);
    assert_eq!(offers(cx), ["program make, 1 start"]);
    cx.simulate_keystrokes("enter");
    settle(cx);
    a.read_with(cx, |a, _| assert_eq!(a.whose, Whose::Program("make".into())));
}
