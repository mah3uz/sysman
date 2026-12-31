//! Each screen has a thing it is known to hold, so that a screen that reports nothing cannot pass.
use gpui::{Modifiers, TestAppContext, VisualTestContext};

use crate::data::groups;
use crate::screens::logs::testing::{crashing, open};
use crate::ui::context::Link;
use crate::ui::settings;
use crate::ui::shell::{Tab, navigate, settle, test_window};
use crate::ui::views::View;
use crate::ui::widgets::{met, nameless};

/// Every button says what it is, and the one `known` to be on this screen is among what was looked at.
#[track_caller]
fn all_named(known: &str, cx: &mut VisualTestContext) {
    let all = met(cx);
    assert_eq!(nameless(&all), Vec::<String>::new(), "beside {known:?}");
    let labels: Vec<_> = all.iter().filter_map(|e| e.label()).collect();
    assert!(
        labels.iter().any(|l| l.contains(known)),
        "{known:?} is not among {labels:?}"
    );
}

#[track_caller]
fn click(label: &str, cx: &mut VisualTestContext) {
    let found = met(cx).into_iter().find(|e| e.label() == Some(label));
    let at = found.unwrap_or_else(|| panic!("no {label:?}")).bounds().center();
    cx.simulate_click(at, Modifiers::default());
    settle(cx);
}

#[gpui::test]
fn logs_its_findings_its_rows_an_open_entry_and_similar(cx: &mut TestAppContext) {
    let (_, cx) = open(crashing(), cx);
    all_named("Hide the findings", cx);
    all_named("dumped core", cx);
    all_named(", web, error: ", cx);
    let row = met(cx)
        .into_iter()
        .find(|e| e.label().is_some_and(|l| l.contains(", web, error: ")));
    cx.simulate_click(row.expect("a line").bounds().center(), Modifiers::default());
    settle(cx);
    all_named("Copy", cx);
}

#[gpui::test]
fn every_view_of_security_and_the_groups_with_their_editor(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("groups.toml");
    groups::save(&file, &groups::families()).unwrap();
    groups::INSTEAD.set(file);
    let (_, cx) = test_window(cx);
    cx.update(|_, cx| navigate(Tab::Logs, View::Security, Link::default(), cx));
    settle(cx);
    for part in ["Sign-ins", "Administrator", "Blocked", "Checks"] {
        click(part, cx);
        all_named(part, cx);
    }
    cx.update(|_, cx| navigate(Tab::Processes, View::Groups, Link::default(), cx));
    settle(cx);
    all_named("Browsers", cx);
    click("New group", cx);
    all_named("Negate this condition", cx);
}

#[gpui::test]
fn the_screens_without_readings(cx: &mut TestAppContext) {
    let (_, cx) = test_window(cx);
    for (tab, view, known) in [
        (Tab::Processes, View::Measure, "Choose the folder"),
        (Tab::Network, View::Main, "Larger view of Throughput"),
        (Tab::Network, View::Connections, "Talking"),
        (Tab::Disk, View::Find, "Choose the folder"),
        (Tab::Gpu, View::Main, "GPU"),
        (Tab::Energy, View::Main, "Energy"),
        (Tab::Help, View::Findings, "Peak memory"),
        (Tab::Help, View::Cases, "Cases"),
    ] {
        cx.update(|_, cx| navigate(tab, view, Link::default(), cx));
        settle(cx);
        all_named(known, cx);
    }
}

#[gpui::test]
fn every_tab_of_settings(cx: &mut TestAppContext) {
    let (_, cx) = test_window(cx);
    cx.update(|_, cx| settings::open(cx));
    settle(cx);
    for tab in ["General", "Collector", "Storage", "Modules", "Alerts", "Advanced"] {
        click(tab, cx);
        all_named("Close", cx);
    }
}
