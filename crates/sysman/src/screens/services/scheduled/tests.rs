use crate::ui::shell::Tab;
use std::path::PathBuf;

use gpui::{Entity, TestAppContext, VisualTestContext};
use jiff::tz::TimeZone;

use super::day::{by_hand, summary};
use super::inspector::{can_run, completed, explain, log_query, sentence};
use super::list::{Item, Row};
use super::*;
use crate::data::cron::{Started, parse, parse_anacron};
use crate::data::timers::{DayRun, Outcome, Run, Timer, What};
use crate::data::units::{ActError, fake};
use crate::ui::shell::{Shell, settle, test_window};
use crate::ui::views::View;

const S: u64 = 1_000_000;
const MIN: u64 = 60 * S;
const H: u64 = 60 * MIN;
/// 2026-12-28 00:00 UTC, a Monday.
const MIDNIGHT: u64 = 1_798_416_000 * S;
const NOW: u64 = MIDNIGHT + 12 * H;

fn timer(stem: &str) -> Timer {
    Timer {
        name: format!("{stem}.timer"),
        unit: format!("{stem}.service"),
        active: true,
        file_state: "enabled".into(),
        ..Timer::default()
    }
}

fn ran(start_us: u64, took_us: u64, outcome: Outcome) -> Option<Run> {
    Some(Run {
        start_us: Some(start_us),
        took_us: Some(took_us),
        outcome,
    })
}

fn failed(stem: &str) -> Timer {
    Timer {
        failed: true,
        last_us: Some(NOW - 9 * H),
        run: ran(NOW - 9 * H, MIN, Outcome::Failed("exit-code".into())),
        ..timer(stem)
    }
}

fn cron(text: &str) -> cron::Table {
    parse(text, "/etc/crontab".as_ref(), None)
}

fn found(timers: Vec<Timer>, table: cron::Table, started: Vec<Started>) -> Found {
    Found {
        timers: Timers {
            timers,
            unavailable: Vec::new(),
        },
        table,
        starts: Ok(Starts {
            started,
            since_us: NOW - 24 * H,
        }),
    }
}

fn listed(f: &Found) -> Vec<Row> {
    let started = &f.starts.as_ref().unwrap().started;
    rows(f.timers.timers.clone(), f.table.clone(), started, NOW, &TimeZone::UTC)
}

fn started(t_us: u64, command: &str) -> Started {
    Started {
        t_us,
        user: "root".into(),
        command: command.into(),
    }
}

fn run_of(stem: &str, start_us: u64, took_us: Option<u64>) -> DayRun {
    DayRun {
        what: What::Timer {
            name: format!("{stem}.timer"),
            user: false,
        },
        start_us,
        took_us,
        planned: true,
    }
}

#[test]
fn what_needs_a_look_is_first_and_what_is_off_is_last() {
    let mut table = cron("0 13 * * * root soon\n61 * * * * root broken\n");
    table.ignored = vec![
        ("/etc/cron.daily/backup".into(), "not executable"),
        ("/etc/cron.daily/.placeholder".into(), "a hidden file"),
    ];
    let off = Timer {
        active: false,
        file_state: "disabled".into(),
        ..timer("off")
    };
    let late = Timer {
        overdue: true,
        next_us: Some(NOW - H),
        ..timer("late")
    };
    let rows = listed(&found(vec![off, late, failed("bad")], table, Vec::new()));
    let names: Vec<String> = rows.iter().map(Row::name).collect();
    assert_eq!(
        names,
        ["bad", "late", "backup", "Line 2 of crontab", "soon", "off"],
        "a file every Debian has in its cron folders is no news"
    );
}

#[test]
fn a_cron_job_never_claims_a_result() {
    let f = found(
        Vec::new(),
        cron("0 3 * * * root backup --to a\\%b\n0 4 * * * root other\n"),
        vec![started(NOW - 9 * H, "backup --to a\\%b")],
    );
    let rows = listed(&f);
    let of = |name: &str| rows.iter().find(|r| r.name().starts_with(name)).unwrap();
    assert_eq!(
        of("backup").last(),
        Some(NOW - 9 * H),
        "the log has the line as written"
    );
    assert_eq!(of("backup").word().1, "No result");
    assert!(sentence(of("backup"), &f).ends_with("Cron keeps no result."));
    assert!(sentence(of("other"), &f).starts_with("No start was found in the log since"));
    let refused = Found {
        starts: Err(LogError::NotPermitted),
        ..f.clone()
    };
    assert!(
        sentence(of("other"), &refused).contains("not permitted"),
        "a log that may not be read is not a job that did not start"
    );
}

#[test]
fn what_has_no_run_times_says_so() {
    let mut table = parse_anacron(
        "1 5 cron.daily nice run-parts /etc/cron.daily\n",
        "/etc/anacrontab".as_ref(),
    );
    let mut script = cron("* * * * * root /etc/cron.daily/logrotate\n").jobs.remove(0);
    (script.file, script.line) = ("/etc/cron.daily/logrotate".into(), 0);
    script.when = cron::When::Folder("daily");
    table.jobs.push(script);
    let f = found(Vec::new(), table, vec![started(NOW - H, "cron.daily")]);
    let rows = listed(&f);
    let of = |kind: Kind| rows.iter().find(|r| r.kind() == kind).unwrap();
    assert!(sentence(of(Kind::Folders), &f).contains("not recorded"));
    let daily = of(Kind::Anacron);
    assert_eq!((daily.last(), daily.next.first()), (Some(NOW - H), None));
    assert!(sentence(daily, &f).contains("no set time"));
}

#[test]
fn a_job_no_date_matches_is_among_those_that_never_run() {
    let rows = listed(&found(
        Vec::new(),
        cron("0 0 30 2 * root leap\n0 0 1 1 * root year\n"),
        Vec::new(),
    ));
    let states: Vec<Status> = rows.iter().map(Row::status).collect();
    assert_eq!(states, [Status::Never, Status::Any]);
}

#[test]
fn a_run_from_before_a_restart_is_not_called_a_success() {
    let f = found(Vec::new(), cron::Table::default(), Vec::new());
    let kept = Row::timer(Timer {
        last_us: Some(NOW - H),
        ..timer("kept")
    });
    assert_eq!(kept.word().1, "Waiting");
    assert!(sentence(&kept, &f).contains("not known"));
    let done = Row::timer(Timer {
        last_us: Some(NOW - H),
        run: ran(NOW - H, 42 * S, Outcome::Succeeded),
        ..timer("done")
    });
    assert_eq!(done.word().1, "Succeeded");
    assert!(sentence(&done, &f).ends_with("and took 42 s."));
}

#[test]
fn jobs_that_run_into_each_other_are_told_from_neighbours() {
    let rows: Vec<Row> = ["backup", "index", "mail"].map(|n| Row::timer(timer(n))).into();
    let at = |h: u64| MIDNIGHT + h * H;
    let runs = [
        run_of("backup", at(3), Some(2 * H)),
        run_of("index", at(4), None),
        run_of("mail", at(5), None),
    ];
    let strip = strip(&rows, &runs, MIDNIGHT, MIDNIGHT);
    let met: Vec<_> = strip.meetings.iter().map(|m| (m.from_us, m.names.join("+"))).collect();
    assert_eq!(met, [(at(4), "backup+index".to_owned())], "mail starts as backup ends");
    let names: Vec<&str> = strip.lanes.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["backup", "index", "mail"], "those that meet are first");
    assert!(strip.lanes[1].bars[0].tip.contains("at the same time as backup"));
    assert!(strip.lanes[2].meets.is_empty());
    assert!(summary(&strip, Day::Today, MIDNIGHT).ends_with("backup and index"));
}

#[test]
fn starts_a_minute_apart_do_not_count_as_together_though_the_log_is_seconds_late() {
    let rows: Vec<Row> = ["a", "b", "c"].map(|n| Row::timer(timer(n))).into();
    let runs = [
        run_of("a", NOW + 2 * S, None),
        run_of("b", NOW + 50 * S, None),
        run_of("c", NOW + MIN, None),
    ];
    let strip = strip(&rows, &runs, MIDNIGHT, NOW);
    assert_eq!(strip.meetings.len(), 1);
    assert_eq!(strip.meetings[0].names, ["a", "b"]);
}

#[test]
fn a_job_of_every_minute_is_one_bar_and_meets_nobody() {
    let f = found(
        Vec::new(),
        cron("* * * * * root poll\n0 13 * * * root noon\n"),
        Vec::new(),
    );
    let runs = timers::day(&[], &f.table.jobs, &[], MIDNIGHT, NOW, &TimeZone::UTC);
    let strip = strip(&listed(&f), &runs, MIDNIGHT, NOW);
    let poll = strip.lanes.iter().find(|l| l.name == "poll").unwrap();
    assert_eq!(
        (poll.runs, poll.bars.len()),
        (719, 1),
        "hundreds of marks would be drawn on top of each other"
    );
    assert!(
        strip.meetings.is_empty() && strip.often,
        "and it is said that it is left out"
    );
}

#[test]
fn a_run_started_by_hand_is_on_the_day_with_its_result() {
    let t = Timer {
        last_us: Some(NOW - 9 * H),
        run: ran(NOW - H, MIN, Outcome::Failed("exit-code".into())),
        ..timer("backup")
    };
    let mut runs = timers::day(std::slice::from_ref(&t), &[], &[], MIDNIGHT, NOW, &TimeZone::UTC);
    runs.extend(by_hand(std::slice::from_ref(&t), MIDNIGHT));
    let strip = strip(&[Row::timer(t)], &runs, MIDNIGHT, NOW);
    let marks: Vec<Mark> = strip.lanes[0].bars.iter().map(|b| b.mark).collect();
    assert_eq!(
        marks,
        [Mark::Ran(Tone::Quiet), Mark::Ran(Tone::Bad)],
        "its result says nothing of the run before"
    );
}

#[test]
fn a_run_that_ended_well_is_not_left_open_by_the_log() {
    let logged = log::Run {
        invocation: "a".into(),
        start_us: NOW,
        end_us: None,
        ending: Ending::Open,
    };
    let with = |run| Timer { run, ..timer("a") };
    let known = completed(
        std::slice::from_ref(&logged),
        &with(ran(NOW, 70 * S, Outcome::Succeeded)),
    );
    assert_eq!(
        (known[0].end_us, &known[0].ending),
        (Some(NOW + 70 * S), &Ending::Clean)
    );
    let other = completed(
        std::slice::from_ref(&logged),
        &with(ran(NOW + H, 70 * S, Outcome::Succeeded)),
    );
    assert_eq!(other[0].ending, Ending::Open, "another run's result is not this one's");
}

#[test]
fn run_now_says_what_is_started_and_is_not_offered_for_what_ends_the_session() {
    let said = explain(&timer("backup"));
    assert!(said.contains("backup.service") && said.contains("password"), "{said}");
    let own = Timer {
        user: true,
        ..timer("backup")
    };
    assert!(!explain(&own).contains("password"));
    assert!(can_run(&own));
    assert!(!can_run(&timer("nightly-reboot")));
}

#[test]
fn a_narrow_window_keeps_what_tells_whether_it_runs() {
    assert_eq!(Col::fitting(100.), [Col::State, Col::Name]);
    assert_eq!(Col::fitting(460.), [Col::State, Col::Name, Col::Next, Col::Last]);
    assert_eq!(Col::fitting(2000.).len(), 8);
}

fn open(f: Found, link: Link, cx: &mut TestAppContext) -> (Entity<Scheduled>, &mut VisualTestContext) {
    MACHINE.with_borrow_mut(|m| *m = Some(f));
    let (shell, cx) = test_window(cx);
    cx.update(|_, cx| crate::ui::shell::navigate(Tab::Services, View::Scheduled, link, cx));
    settle(cx);
    (screen(&shell, cx), cx)
}

fn screen(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<Scheduled> {
    shell.read_with(cx, |shell, _| shell.screen().expect("Scheduled is open"))
}

fn id(name: &str) -> Id {
    Id {
        name: name.into(),
        user: false,
    }
}

fn to(name: &str) -> Link {
    Subject::Unit {
        name: name.into(),
        user: false,
    }
    .into()
}

#[gpui::test]
fn nothing_is_started_before_the_question_is_answered(cx: &mut TestAppContext) {
    let f = found(vec![failed("backup")], cron::Table::default(), Vec::new());
    let (view, cx) = open(f, to("backup.timer"), cx);
    let ask = |cx: &mut VisualTestContext| {
        view.update_in(cx, |v, window, cx| v.ask_to_run(&id("backup.timer"), window, cx));
        settle(cx);
    };
    ask(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(fake::asked().is_empty(), "it was answered with no");
    let no_agent = ActError::NoAgent {
        command: "sudo systemctl start backup.service".into(),
    };
    fake::answer(Some(no_agent.clone()));
    ask(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(
        fake::asked(),
        [(Verb::Start, id("backup.service"))],
        "the unit, not its timer"
    );
    view.read_with(cx, |v, _| {
        assert_eq!(v.action.as_ref().unwrap().result, Some(Err(no_agent)));
    });
}

#[gpui::test]
fn a_job_read_again_stays_selected_and_the_filters_count_it(cx: &mut TestAppContext) {
    let table = || cron("0 13 * * * root noon\n");
    let (view, cx) = open(
        found(vec![timer("backup")], table(), Vec::new()),
        to("backup.timer"),
        cx,
    );
    let key = Key::Timer(id("backup.timer"));
    MACHINE.with_borrow_mut(|m| *m = Some(found(vec![failed("backup")], table(), Vec::new())));
    cx.executor().advance_clock(READ_EVERY);
    settle(cx);
    view.update(cx, |v, cx| {
        let rows = v.rows(cx);
        assert_eq!((rows.selected.clone(), rows.row_of(&key)), (Some(key.clone()), Some(0)));
        assert_eq!(rows.counts.status, [2, 1, 0, 0, 0]);
        v.set_filter(|f| f.kind = Kind::Cron, cx);
        v.step(1, cx);
        let noon = Key::Line(PathBuf::from("/etc/crontab"), 1);
        assert_eq!(v.rows(cx).selected, Some(noon), "a hidden row is no place to step from");
        assert!(matches!(v.rows(cx).row(0).unwrap().item, Item::Job(_)));
    });
}

#[test]
fn a_password_in_a_crontab_is_never_shown_searched_or_passed_on() {
    let table = cron("0 3 * * * root /usr/bin/mysqldump --password=hunter2 shop\n0 99 * * * root mysql -phunter2\n");
    assert_eq!((table.jobs.len(), table.bad.len()), (1, 1));
    let rows = list::rows(Vec::new(), table, &[], NOW, &TimeZone::UTC);
    let search = |query: &str| {
        let filter = list::Filter {
            query: query.into(),
            ..list::Filter::default()
        };
        rows.iter().filter(|r| filter.takes(r)).count()
    };
    for r in &rows {
        let query = log_query(r).unwrap_or_default();
        for said in [r.name(), r.command().unwrap(), r.description(), query] {
            assert!(!said.contains("hunter2"), "{said}");
        }
    }
    assert_eq!((search("mysqldump"), search("hunter2")), (1, 0));
    let job = rows.iter().find(|r| matches!(r.item, Item::Job(_))).unwrap();
    assert_eq!(
        log_query(job).unwrap(),
        "cat:scheduled \"/usr/bin/mysqldump --password=\"",
        "what stands before the password still finds the job's lines"
    );
    let unknown = DayRun {
        what: What::Cron {
            user: "root".into(),
            command: "mysql -phunter2".into(),
        },
        start_us: NOW,
        took_us: None,
        planned: false,
    };
    let strip = day::strip(&[], &[unknown], MIDNIGHT, NOW);
    assert!(strip.lanes.iter().all(|l| !l.name.contains("hunter2")));
}

#[gpui::test]
fn the_keys_reach_the_list_when_the_view_opens(cx: &mut TestAppContext) {
    let f = found(vec![timer("backup")], cron::Table::default(), Vec::new());
    let (view, cx) = open(f, Link::default(), cx);
    let selected = |cx: &VisualTestContext| view.read_with(cx, |v, cx| v.rows(cx).selected.clone());
    cx.simulate_keystrokes("down");
    assert_eq!(selected(cx), Some(Key::Timer(id("backup.timer"))));
    cx.simulate_keystrokes("escape");
    assert_eq!(selected(cx), None);
}

#[gpui::test]
fn a_job_is_opened_and_copied_from_the_list(cx: &mut TestAppContext) {
    let f = found(vec![failed("backup")], cron::Table::default(), Vec::new());
    let (view, cx) = open(f, Link::default(), cx);
    cx.simulate_keystrokes("down");
    settle(cx);
    view.update(cx, |v, cx| v.fold(true, cx));
    cx.simulate_keystrokes("enter ctrl-c");
    view.read_with(cx, |v, cx| assert!(v.inspector_open(cx), "Enter opens the details"));
    let copied = cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("backup.timer"));
}

#[gpui::test]
fn run_now_is_reached_from_the_palette_and_asks_first(cx: &mut TestAppContext) {
    use crate::ui::widgets::table::Rows;
    use crate::ui::widgets::{met, nameless};

    let f = found(vec![failed("backup")], cron::Table::default(), Vec::new());
    let (view, cx) = open(f, to("backup.timer"), cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
    settle(cx);
    assert_eq!(nameless(&met(cx)), Vec::<String>::new());
    let row = view.read_with(cx, |v, cx| v.rows(cx).name(0, cx));
    assert!(row.starts_with("backup, failed"), "{row}");

    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input("Run the selected schedule");
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        cx.update(gpui_component::WindowExt::has_active_dialog),
        "the question of the button"
    );
    assert!(fake::asked().is_empty(), "nothing starts before the answer");
}

#[test]
fn a_dash_says_why_by_what_the_row_is() {
    use super::list::Col;

    let idle = Row::timer(Timer {
        active: false,
        ..timer("backup")
    });
    assert_eq!(idle.why_blank(Col::Next), "The timer is off");
    assert_eq!(Row::timer(timer("backup")).why_blank(Col::Next), "No next run is set");
    let jobs = listed(&found(Vec::new(), cron("@reboot root /bin/true\n"), Vec::new()));
    assert_eq!(jobs[0].why_blank(Col::Next), "It runs when the computer starts");
    assert_eq!(jobs[0].why_blank(Col::Took), "How long a cron job runs is not recorded");
}
