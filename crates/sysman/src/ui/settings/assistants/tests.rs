use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, VisualTestContext};
use gpui_component::WindowExt;

use super::*;
use crate::data::agent::setup::{Outcome, Problem};
use crate::ui::assistants::scene::{claude, ready};
use crate::ui::assistants::tests::Fake;
use crate::ui::settings::open_assistants;
use crate::ui::shell::{settle, test_window};
use crate::ui::widgets::{met, nameless, press};

fn shown<'a>(change: impl FnOnce(&Fake), cx: &'a mut TestAppContext) -> (Fake, &'a mut VisualTestContext) {
    let (_, cx) = test_window(cx);
    let fake = cx.update(|_, cx| Fake::new(cx));
    change(&fake);
    cx.update(|_, cx| open_assistants(cx));
    settle(cx);
    (fake, cx)
}

fn said(cx: &mut VisualTestContext) -> String {
    let all = met(cx);
    let texts = all.iter().flat_map(|e| [e.label(), e.value()]);
    texts.flatten().collect::<Vec<_>>().join("\n")
}

fn click(label: &str, cx: &mut VisualTestContext) {
    clicks(label, 1, cx);
}

fn clicks(label: &str, times: usize, cx: &mut VisualTestContext) {
    let all = met(cx);
    let found = all.iter().rfind(|e| e.label() == Some(label));
    let position = found.unwrap_or_else(|| panic!("no {label:?}")).bounds().center();
    let (button, modifiers) = (MouseButton::Left, Modifiers::default());
    for click_count in 1..=times {
        cx.simulate_event(MouseDownEvent {
            button,
            position,
            modifiers,
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            button,
            position,
            modifiers,
            click_count,
        });
        settle(cx);
    }
}

#[gpui::test]
fn one_click_connects_and_a_double_click_does_no_more(cx: &mut TestAppContext) {
    let (fake, cx) = shown(|_| {}, cx);
    let before = said(cx);
    let fetches = fetches(claude().download.as_ref().unwrap());
    assert!(
        before.contains(&fetches),
        "it is fetched without having been said: {before}"
    );
    clicks("Connect Claude", 2, cx);
    assert_eq!(fake.asked(), ["start Claude"]);
    let all = cx.update(|_, cx| assistants(cx));
    assert!(
        !all.read_with(cx, |all, _| all.stopping()),
        "the second click stopped it"
    );
    let now = said(cx);
    assert!(now.contains("Fetching the connector"), "{now}");

    click("Stop setting up Claude", cx);
    assert!(all.read_with(cx, |all, _| all.stopping()));
    cx.update(|_, cx| fake.ends(Outcome::Stopped, cx));
    settle(cx);
    assert!(said(cx).contains("Nothing was changed"));
    click("Connect Claude", cx);
    assert_eq!(fake.asked().len(), 2);
}

#[gpui::test]
fn a_failure_says_why_and_can_be_tried_again(cx: &mut TestAppContext) {
    let (fake, cx) = shown(
        |fake| *fake.outcome.lock().unwrap() = Some(Outcome::Failed(Problem::NoNetwork)),
        cx,
    );
    click("Connect Claude", cx);
    assert!(said(cx).contains(&Problem::NoNetwork.text()));
    click("Try again to set up Claude", cx);
    assert_eq!(fake.asked().len(), 2);
}

#[gpui::test]
fn closing_settings_stops_nothing(cx: &mut TestAppContext) {
    let (fake, cx) = shown(|_| {}, cx);
    click("Connect Claude", cx);
    cx.update(|window, cx| window.close_all_dialogs(cx));
    settle(cx);
    let all = cx.update(|_, cx| assistants(cx));
    assert!(all.read_with(cx, |all, _| all.at_work().is_some() && !all.stopping()));
    cx.update(|_, cx| fake.ends(Outcome::Done, cx));
    settle(cx);
    cx.update(|_, cx| open_assistants(cx));
    settle(cx);
    assert!(said(cx).contains("Ready. Continue with Claude in Ask."));
}

#[gpui::test]
fn nothing_is_removed_before_the_user_agrees(cx: &mut TestAppContext) {
    let (fake, cx) = shown(|fake| fake.offers.lock().unwrap()[0] = ready(claude()), cx);
    click("Details of Claude", cx);
    click("Disconnect Claude", cx);
    assert!(fake.asked().is_empty());
    let question = removing("Claude", &ready(claude()).installed.unwrap());
    assert!(
        question
            .explain
            .contains("Your own Claude, its settings and your login stay")
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(fake.asked().is_empty(), "Escape is a no");
    click("Disconnect Claude", cx);
    click("Disconnect", cx);
    assert_eq!(fake.asked(), ["remove Claude"]);
    assert!(said(cx).contains("Disconnected. Your own Claude and your login stay."));
}

#[gpui::test]
fn it_works_with_the_keys_alone_and_all_of_it_has_a_name(cx: &mut TestAppContext) {
    let (fake, cx) = shown(|_| {}, cx);
    assert_eq!(nameless(&met(cx)), Vec::<String>::new());
    let reached = (0..40).any(|_| {
        cx.simulate_keystrokes("tab");
        settle(cx);
        met(cx)
            .iter()
            .any(|e| e.label() == Some("Connect Claude") && e.focused() == Some(true))
    });
    assert!(reached, "Tab never comes to it");
    press("space", cx);
    assert_eq!(fake.asked(), ["start Claude"]);
    settle(cx);
    let all = met(cx);
    let stop = all
        .iter()
        .find(|e| e.label() == Some("Stop setting up Claude"))
        .unwrap();
    assert_eq!(stop.focused(), Some(true), "the keys are lost with the button");
}

#[gpui::test]
fn which_one_ask_uses_first_can_be_chosen_once_there_is_a_choice(cx: &mut TestAppContext) {
    let first = |cx: &mut VisualTestContext| {
        let all = met(cx);
        let label = all
            .iter()
            .filter_map(|e| e.label())
            .find(|l| l.starts_with("Use first"));
        label.map(str::to_owned)
    };
    let (fake, cx) = shown(|fake| fake.offers.lock().unwrap()[0] = ready(claude()), cx);
    assert_eq!(first(cx), None, "one alone is no choice");
    let all = cx.update(|_, cx| assistants(cx));
    {
        let mut offers = fake.offers.lock().unwrap();
        offers[1] = ready(offers[1].clone());
    }
    all.update(cx, |all, cx| all.look(cx));
    settle(cx);
    assert_eq!(first(cx).as_deref(), Some("Use first: Claude"));
    all.update(cx, |all, cx| all.set_first("Codex", cx));
    settle(cx);
    assert_eq!(first(cx).as_deref(), Some("Use first: Codex"));
}
