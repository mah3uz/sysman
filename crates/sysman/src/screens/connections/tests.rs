use gpui::{TestAppContext, VisualTestContext};

use super::model::tests::{connection, reading};
use super::records::RECORDED;
use super::*;
use crate::data::conn_history::tests::Recorded;
use crate::ui::shell::{Shell, navigate, settle, test_window};
use crate::ui::views::View;
use crate::ui::widgets::met;
use crate::ui::widgets::range::{Period, Range, Scope, period, pick};
use crate::ui::widgets::table::{self, Col as _};
use crate::ui::widgets::timeline::Brushed;

fn go(tab: Tab, view: View, link: Link, cx: &mut VisualTestContext) {
    cx.update(|_, cx| navigate(tab, view, link, cx));
    settle(cx);
}

fn screen(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<Connections> {
    shell.read_with(cx, |shell, _| shell.screen().expect("Connections is open"))
}

fn fill(shell: &Entity<Shell>, t: f64, cx: &mut VisualTestContext) {
    let rows = vec![
        connection(1, Some("fox"), "192.0.2.1", 443),
        connection(2, Some("ssh"), "192.0.2.7", 22),
    ];
    screen(shell, cx).update(cx, |this, cx| this.apply(Ok(reading(t, rows)), cx));
    cx.run_until_parked();
}

#[gpui::test]
fn without_a_daemon_the_page_says_so_and_fills_in_once_it_answers(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    go(Tab::Network, View::Connections, Link::default(), cx);
    let page = |cx: &VisualTestContext| screen(&shell, cx).read_with(cx, |this, _| this.page.clone());
    assert_eq!(page(cx), Page::Missing(Problem::NoDaemon));
    fill(&shell, 100., cx);
    assert_eq!(page(cx), Page::Ready);
}

#[gpui::test]
fn the_keys_walk_the_list_and_details_outlive_the_connection(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    go(Tab::Network, View::Connections, Link::default(), cx);
    fill(&shell, 100., cx);
    let s = screen(&shell, cx);
    cx.update(|window, cx| s.read(cx).keys.clone().focus(window, cx));
    cx.simulate_keystrokes("down");
    let inspected = |cx: &VisualTestContext| s.read_with(cx, |this, _| this.inspected.clone());
    let Some(Inspected::Talking { rows, gone: false, .. }) = inspected(cx) else {
        panic!("the first row is selected");
    };
    for t in [102., 104.] {
        s.update(cx, |this, cx| this.apply(Ok(reading(t, vec![])), cx));
        cx.run_until_parked();
    }
    assert!(
        matches!(inspected(cx), Some(Inspected::Talking { rows: kept, gone: true, .. }) if kept == rows),
        "what was being read is not taken away"
    );
    cx.simulate_keystrokes("escape");
    assert_eq!(inspected(cx), None);
}

#[gpui::test]
fn coming_back_keeps_the_filter_and_the_selection_and_a_link_wins_over_them(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    go(Tab::Network, View::Connections, Link::default(), cx);
    fill(&shell, 100., cx);
    screen(&shell, cx).update(cx, |this, cx| {
        this.filter("port:22".into(), cx);
        this.talking.step(1, cx);
    });
    cx.run_until_parked();
    let kept = |cx: &VisualTestContext| screen(&shell, cx).read_with(cx, |this, cx| this.keep(cx));
    let left = kept(cx);
    assert!(left.selected.is_some());
    go(Tab::Gpu, View::Main, Link::default(), cx);
    go(Tab::Network, View::Connections, Link::default(), cx);
    assert_eq!(kept(cx), left);

    let remote = Subject::Remote("192.0.2.1".parse().unwrap());
    go(Tab::Network, View::Connections, remote.into(), cx);
    fill(&shell, 100., cx);
    screen(&shell, cx).read_with(cx, |this, cx| {
        let model = &this.talking.read(cx).model;
        let names: Vec<_> = model.lines.iter().map(|l| &*model.rows[l.rows[0]].name).collect();
        assert_eq!(names, ["fox"], "the old filter would have hidden it");
        assert_eq!(model.selected, None);
    });
}

#[gpui::test]
fn a_link_to_a_port_opens_what_listens_on_it(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    go(Tab::Network, View::Main, Subject::Port(8080).into(), cx);
    let kept = screen(&shell, cx).read_with(cx, |this, cx| this.keep(cx));
    assert_eq!((kept.show, kept.text.as_str()), (Show::Listening, "port:8080"));

    go(Tab::Network, View::Connections, Subject::Listening.into(), cx);
    let kept = screen(&shell, cx).read_with(cx, |this, cx| this.keep(cx));
    assert_eq!((kept.show, kept.text.as_str()), (Show::Listening, ""));
    assert_eq!(kept.port_controls.reachable, Some(true));
}

#[test]
fn a_saved_list_cannot_run_a_formula_and_holds_each_connection_once() {
    let mut talking = Talking::default();
    talking.model.read(&reading(
        100.,
        vec![
            connection(1, Some("=cmd()"), "192.0.2.1", 443),
            connection(2, Some("=cmd()"), "192.0.2.1", 443),
        ],
    ));
    let csv = talking.export().csv();
    assert_eq!(csv.lines().count(), 3, "{csv}");
    assert!(csv.lines().nth(1).unwrap().starts_with("\"'=cmd()\","));
}

fn look_back(cx: &mut TestAppContext, when: When) -> (Entity<Connections>, &mut VisualTestContext) {
    let (shell, cx) = test_window(cx);
    go(Tab::Network, View::Connections, Link::default(), cx);
    fill(&shell, 100., cx);
    let s = screen(&shell, cx);
    s.update(cx, |this, cx| this.set_when(when, cx));
    wait(cx);
    (s, cx)
}

fn wait(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
}

fn remotes(s: &Entity<Connections>, cx: &VisualTestContext) -> Vec<String> {
    s.read_with(cx, |this, cx| {
        let rows = &this.current().read(cx).model;
        let mut all: Vec<String> = rows
            .lines
            .iter()
            .flat_map(|l| &l.rows)
            .map(|i| rows.rows[*i].c.remote.addr.to_string())
            .collect();
        all.sort();
        all.dedup();
        all
    })
}

fn recorded() -> (Recorded, i64) {
    let (db, now) = (Recorded::new(), jiff::Timestamp::now().as_second());
    RECORDED.set(db.path());
    db.add(now - 5 * 86400, 1, "out", "192.0.2.7", 10)
        .add(now - 7200, 1, "out", "192.0.2.7", 10)
        .add(now - 120, 1, "out", "192.0.2.1", 90);
    (db, now)
}

#[gpui::test]
fn the_same_program_stays_selected_and_searched_for_when_looking_back(cx: &mut TestAppContext) {
    let (_db, _) = recorded();
    let (s, cx) = look_back(cx, When::Now);
    s.update(cx, |this, cx| {
        this.filter("port:443".into(), cx);
        this.talking.with(cx, |t| {
            let r = t.model.rows.iter().find(|r| &*r.name == "fox").unwrap();
            t.model.selected = Some(Key::Connection(r.id()));
        });
        this.set_controls(|c: &mut Controls| c.phase = Some(model::Phase::Closing), cx);
        this.set_when(When::Last(Range::H1), cx);
    });
    wait(cx);
    assert_eq!(
        remotes(&s, cx),
        ["192.0.2.1"],
        "no state is recorded, so none may hide a row"
    );
    s.read_with(cx, |this, _| {
        let Some(Inspected::Talking { key, rows, .. }) = &this.inspected else {
            panic!("the address is still inspected");
        };
        assert!(matches!(key, Key::Remote(_, a) if a.to_string() == "192.0.2.1"));
        assert_eq!(rows[0].past.as_ref().unwrap().count, 1);
    });
    cx.update(|window, cx| s.read(cx).keys.clone().focus(window, cx));
    cx.simulate_keystrokes("down");
    s.read_with(cx, |this, _| {
        let shown = this.inspected.as_ref();
        assert!(matches!(shown, Some(Inspected::Talking { rows, .. }) if rows[0].past.is_some()));
    });
}

#[gpui::test]
fn a_narrower_time_lists_only_its_own_and_tells_what_was_new_then(cx: &mut TestAppContext) {
    let (_db, now) = recorded();
    let (s, cx) = look_back(cx, When::Last(Range::H24));
    assert_eq!(remotes(&s, cx), ["192.0.2.1", "192.0.2.7"]);
    let new = |cx: &VisualTestContext| s.read_with(cx, |this, cx| this.past.read(cx).model.counts.sum.new);
    assert_eq!(new(cx), 1, "192.0.2.7 is known from five days ago");
    s.update(cx, |this, cx| this.brushed(Brushed::Slice(0.9, 0.999), cx));
    wait(cx);
    assert!(remotes(&s, cx).contains(&"192.0.2.1".to_owned()));
    s.update(cx, |this, cx| this.brushed(Brushed::Slice(0.88, 0.94), cx));
    wait(cx);
    let window = s.read_with(cx, |this, _| this.history.window.unwrap());
    assert!(window.1 < now - 120 && window.0 < now - 3600, "{window:?}");
    assert!(!remotes(&s, cx).contains(&"192.0.2.1".to_owned()));
    s.update(cx, |this, cx| this.brushed(Brushed::DoubleClick, cx));
    wait(cx);
    assert_eq!(remotes(&s, cx).len(), 2);
}

#[gpui::test]
fn records_are_shown_without_a_running_collector_and_a_missing_file_is_explained(cx: &mut TestAppContext) {
    let (_db, _) = recorded();
    let (shell, cx) = test_window(cx);
    go(Tab::Network, View::Connections, Link::default(), cx);
    let s = screen(&shell, cx);
    s.update(cx, |this, cx| this.set_when(When::All, cx));
    wait(cx);
    assert_eq!(
        s.read_with(cx, |this, _| this.page.clone()),
        Page::Missing(Problem::NoDaemon)
    );
    assert_eq!(remotes(&s, cx).len(), 2);
    assert!(s.read_with(cx, |this, cx| this.past_state(cx).is_none()));
    RECORDED.set("/nonexistent/history.db".into());
    s.update(cx, |this, cx| this.set_when(When::Last(Range::H1), cx));
    wait(cx);
    assert!(s.read_with(cx, |this, cx| this.past_state(cx).is_some()));
    assert!(remotes(&s, cx).is_empty(), "rows of the time before are not left there");
}

#[gpui::test]
fn a_filter_looks_through_more_than_the_list_can_hold_and_gives_it_back(cx: &mut TestAppContext) {
    let (db, now) = recorded();
    for i in 0..150 {
        db.add(now - 180, 3, "out", &format!("198.51.100.{i}"), 1000);
    }
    let (s, cx) = look_back(cx, When::Last(Range::H1));
    assert_eq!(remotes(&s, cx).len(), 100);
    assert!(!remotes(&s, cx).contains(&"192.0.2.1".to_owned()), "it moved least");
    s.update(cx, |this, cx| this.filter("app:fox".into(), cx));
    wait(cx);
    assert_eq!(remotes(&s, cx), ["192.0.2.1"]);
    s.update(cx, |this, cx| this.filter(String::new(), cx));
    wait(cx);
    assert_eq!(remotes(&s, cx).len(), 100);
}

#[gpui::test]
fn a_range_from_another_screen_is_what_looking_back_shows_and_now_stays_live(cx: &mut TestAppContext) {
    let (_db, now) = recorded();
    cx.update(|cx| pick(Scope::Dashboard, Period::Last(Range::H6), cx));
    let (s, cx) = look_back(cx, When::Now);
    let when = |cx: &VisualTestContext| s.read_with(cx, |this, _| this.history.when);
    assert_eq!(when(cx), When::Now, "a live preset does not hide what is connected now");
    s.update(cx, |this, cx| this.set_when(When::Last(Range::H24), cx));
    wait(cx);
    cx.update(|_, cx| assert_eq!(period(Scope::Dashboard, cx), Period::Last(Range::H24)));
    cx.update(|_, cx| pick(Scope::Dashboard, Period::Last(Range::M5), cx));
    wait(cx);
    assert_eq!(when(cx), When::Last(Range::H1), "the shortest it has");
    cx.update(|_, cx| assert_eq!(period(Scope::Dashboard, cx), Period::Last(Range::M5)));
    let earlier = Period::Exact(now - 8000, now - 7000);
    cx.update(|_, cx| pick(Scope::Dashboard, earlier, cx));
    wait(cx);
    assert_eq!(remotes(&s, cx), ["192.0.2.7"], "only what talked then");
    s.update(cx, |this, cx| this.set_when(When::Now, cx));
    cx.update(|_, cx| assert_eq!(period(Scope::Dashboard, cx), Period::Last(Range::M5)));
}

#[gpui::test]
fn a_click_on_the_network_page_shows_the_same_time_of_that_program_or_address(cx: &mut TestAppContext) {
    let (_db, now) = recorded();
    let (shell, cx) = test_window(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(3000.)));
    let opened = |over, row: &str, cx: &mut VisualTestContext| {
        cx.update(|_, cx| pick(Scope::Network, over, cx));
        go(Tab::Network, View::Main, Link::default(), cx);
        let found = met(cx);
        let at = found.iter().find(|e| e.label().is_some_and(|l| l.starts_with(row)));
        let at = at.unwrap_or_else(|| panic!("no {row}")).bounds().center();
        cx.simulate_click(at, gpui::Modifiers::default());
        wait(cx);
        let s = screen(&shell, cx);
        let kept = s.read_with(cx, |this, cx| this.keep(cx));
        (kept, remotes(&s, cx))
    };
    let (kept, shown) = opened(Period::Last(Range::H24), "fox,", cx);
    assert_eq!((kept.when, kept.window), (When::Last(Range::H24), None));
    assert!(matches!(kept.selected, Some(Key::App(_))));
    assert_eq!(shown, ["192.0.2.1", "192.0.2.7"]);
    let (kept, shown) = opened(Period::Last(Range::H24), "192.0.2.7,", cx);
    assert_eq!(
        (kept.when, shown),
        (When::Last(Range::H24), vec!["192.0.2.7".to_owned()])
    );

    let (kept, _) = opened(Period::Last(Range::M5), "fox,", cx);
    assert_eq!(kept.when, When::Last(Range::H1), "the shortest it has");
    let (from, to) = kept.window.expect("the five minutes are marked in it");
    assert!(from <= now - 200 && to - from <= 360, "{from} to {to}");

    let earlier = Period::Exact(now - 8000, now - 7000);
    let (kept, shown) = opened(earlier, "fox,", cx);
    assert_eq!(
        (kept.when, shown),
        (When::Exact(now - 8000, now - 7000), vec!["192.0.2.7".to_owned()])
    );
}

#[test]
fn a_narrow_list_shows_whole_columns_and_never_one_direction_alone() {
    let talking = Talking::default();
    for room in (420..1200).step_by(20).map(|r| r as f32) {
        for cols in [
            talking.cols(room),
            Talking {
                past: true,
                ..Default::default()
            }
            .cols(room),
        ] {
            let taken: f32 = cols.iter().map(|c| c.width()).sum();
            assert!(taken <= room - table::SCROLLBAR, "{taken} in {room}");
            assert_eq!(cols.contains(&Col::Down), cols.contains(&Col::Up));
            assert_eq!(cols.contains(&Col::Received), cols.contains(&Col::Sent));
        }
        let taken: f32 = PortCol::fitting(room).iter().map(|c| c.width()).sum();
        assert!(taken <= room - table::SCROLLBAR, "ports: {taken} in {room}");
    }
}

#[gpui::test]
fn a_connection_is_copied_and_opened_from_the_list_alone(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    go(Tab::Network, View::Connections, Link::default(), cx);
    fill(&shell, 100., cx);
    let s = screen(&shell, cx);
    cx.simulate_keystrokes("down");
    settle(cx);
    s.update(cx, |this, cx| this.toggle_inspector(cx));
    cx.simulate_keystrokes("enter ctrl-c");
    s.read_with(cx, |this, _| assert!(this.inspector_open(), "Enter opens the details"));
    let copied = cx.read_from_clipboard().and_then(|c| c.text());
    assert!(
        copied.is_some_and(|c| c.contains('\t')),
        "Ctrl+C takes the row, as its menu does"
    );
}

#[gpui::test]
fn a_connection_just_opened_or_closed_says_so(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    go(Tab::Network, View::Connections, Link::default(), cx);
    fill(&shell, 100., cx);
    let rows = vec![connection(3, Some("curl"), "192.0.2.9", 80)];
    screen(&shell, cx).update(cx, |this, cx| this.apply(Ok(reading(102., rows)), cx));
    let said: Vec<String> = met(cx).iter().filter_map(|e| e.label().map(str::to_owned)).collect();
    let row = |with: &str| said.iter().any(|l| l.ends_with(with));
    assert!(row(", just opened") && row(", just closed"), "{said:?}");
}

#[test]
fn a_missing_round_trip_blames_udp_only_where_all_of_it_is_udp() {
    use schema::connections::Proto;

    use super::table::no_tcp_figure;

    assert_eq!(
        no_tcp_figure([Proto::Udp].into_iter()),
        "Only TCP connections have this"
    );
    assert_eq!(no_tcp_figure([Proto::Udp, Proto::Tcp].into_iter()), "Not known");
}
