use gpui::{TestAppContext, VisualTestContext};

use super::model::tests::{connection, reading};
use super::*;
use crate::ui::shell::{Shell, navigate, settle, test_window};
use crate::ui::views::View;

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
