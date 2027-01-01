use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, VisualTestContext};
use gpui_component::WindowExt;

use super::*;
use crate::data::agent::local::{Chosen, Kind};
use crate::data::agent::need::{NEEDS_NODE, made_up};
use crate::ui::assistants::scene::{three_models, with};
use crate::ui::assistants::tests::Fake;
use crate::ui::settings::{open_assistants, open_storage};
use crate::ui::shell::{settle, test_window};
use crate::ui::widgets::{met, nameless, press};

fn shown(change: impl FnOnce(&Fake), cx: &mut TestAppContext) -> (Fake, &mut VisualTestContext) {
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

const COPY: &str = "Copy the command";

fn command() -> String {
    made_up("Claude", State::NotConnected, true)
        .step
        .unwrap()
        .command
        .unwrap()
}

#[gpui::test]
fn the_command_appears_with_the_click_which_starts_nothing(cx: &mut TestAppContext) {
    let (fake, cx) = shown(|_| {}, cx);
    let before = said(cx);
    assert!(
        before.contains("Claude: Not connected") && !before.contains(COPY),
        "{before}"
    );
    let looked = fake.counts()[1];
    clicks("Connect Claude", 2, cx);
    let now = said(cx);
    assert!(
        now.contains("Run this in a terminal."),
        "a double click closed it again: {now}"
    );
    assert_eq!(fake.counts()[1], looked, "a program was run for a click");
    click(COPY, cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied, Some(command()));
}

#[gpui::test]
fn it_becomes_connected_by_itself_once_the_command_was_run(cx: &mut TestAppContext) {
    let (fake, cx) = shown(|_| {}, cx);
    click("Connect Claude", cx);
    fake.runs_the_command();
    Fake::wait(cx);
    let now = said(cx);
    assert!(now.contains("Claude: Connected. Ready to use in Ask."), "{now}");
    assert!(!now.contains(COPY), "the row stays open");
    assert!(fake.is_quiet(cx), "it still looks for what is there");
}

#[gpui::test]
fn one_that_is_found_but_can_not_run_says_why_and_stays_open(cx: &mut TestAppContext) {
    let (fake, cx) = shown(|_| {}, cx);
    click("Connect Claude", cx);
    fake.runs_the_command();
    fake.is("Claude", State::NeedsNode);
    Fake::wait(cx);
    let now = said(cx);
    assert!(now.contains(NEEDS_NODE) && now.contains("Not connected"), "{now}");
}

// looking on where nobody sees it would cost power for nothing
#[gpui::test]
fn closing_the_row_another_page_or_settings_ends_the_looking(cx: &mut TestAppContext) {
    let (fake, cx) = shown(|_| {}, cx);
    click("Connect Claude", cx);
    assert!(!fake.is_quiet(cx));
    click("Cancel connecting Claude", cx);
    assert!(fake.is_quiet(cx), "the row is closed");

    click("Connect Claude", cx);
    assert!(!fake.is_quiet(cx));
    cx.update(|_, cx| open_storage(cx));
    settle(cx);
    assert!(fake.is_quiet(cx), "another page is shown");

    cx.update(|_, cx| open_assistants(cx));
    settle(cx);
    click("Connect Claude", cx);
    assert!(!fake.is_quiet(cx));
    cx.update(|window, cx| window.close_all_dialogs(cx));
    settle(cx);
    assert!(fake.is_quiet(cx), "Settings is closed");
}

#[gpui::test]
fn coming_back_to_the_window_finds_what_was_added_without_a_click(cx: &mut TestAppContext) {
    let (fake, cx) = shown(|_| {}, cx);
    cx.deactivate_window();
    settle(cx);
    fake.runs_the_command();
    fake.is("goose", State::Connected);
    cx.update(|window, _| window.activate_window());
    settle(cx);
    let now = said(cx);
    assert!(
        now.contains("Claude: Connected") && now.contains("goose: Connected"),
        "{now}"
    );
}

#[gpui::test]
fn one_that_is_not_here_has_only_the_page_of_its_maker(cx: &mut TestAppContext) {
    let (_, cx) = shown(|_| {}, cx);
    assert!(!said(cx).contains("Connect goose"));
    click("How to install goose, in the browser", cx);
    let page = made_up("goose", State::Absent, true).step.unwrap().page;
    assert_eq!(cx.opened_url().as_deref(), page);
}

#[gpui::test]
fn it_works_with_the_keys_alone_and_all_of_it_has_a_name(cx: &mut TestAppContext) {
    let (_, cx) = shown(|_| {}, cx);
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
    settle(cx);
    let all = met(cx);
    assert_eq!(nameless(&all), Vec::<String>::new());
    let cancel = all.iter().find(|e| e.label() == Some("Cancel connecting Claude"));
    assert_eq!(
        cancel.unwrap().focused(),
        Some(true),
        "the keys are lost with the button"
    );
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
    let (fake, cx) = shown(|fake| fake.is("Claude", State::Connected), cx);
    assert_eq!(first(cx), None, "one alone is no choice");
    let all = cx.update(|_, cx| assistants(cx));
    fake.is("Codex", State::Connected);
    all.update(cx, |all, cx| all.look(cx));
    settle(cx);
    assert_eq!(first(cx).as_deref(), Some("Use first: Claude"));
    all.update(cx, |all, cx| all.set_first("Codex", cx));
    settle(cx);
    assert_eq!(first(cx).as_deref(), Some("Use first: Codex"));
}

fn last_chosen(fake: &Fake) -> Option<String> {
    let all = fake.chosen.lock().unwrap();
    all.last().unwrap().as_ref().map(|chosen| chosen.model.clone())
}

#[gpui::test]
fn the_model_that_is_chosen_is_the_one_looked_for_from_then_on(cx: &mut TestAppContext) {
    let (fake, cx) = shown(|fake| fake.serves(three_models()), cx);
    let now = said(cx);
    assert!(
        now.contains("Local model: Connected. Your questions stay on this computer."),
        "{now}"
    );
    assert_eq!(
        last_chosen(&fake),
        None,
        "what sysman proposes is no choice of the user"
    );
    click("Model: qwen3.5:9b", cx);
    click("gemma4:12b · 7.5 GB", cx);
    assert_eq!(last_chosen(&fake).as_deref(), Some("gemma4:12b"));
    let now = said(cx);
    assert!(
        now.contains("Model: gemma4:12b") && now.contains("Give Ollama more context"),
        "{now}"
    );
    assert!(fake.is_quiet(cx), "the servers are asked all the time");
    assert_eq!(nameless(&met(cx)), Vec::<String>::new());
}

#[gpui::test]
fn one_that_can_not_be_used_says_why_and_can_not_be_chosen(cx: &mut TestAppContext) {
    let (fake, cx) = shown(|fake| fake.serves(three_models()), cx);
    click("Model: qwen3.5:9b", cx);
    click("llama2:13b · 6.9 GB · can't look into the computer", cx);
    let all = cx.update(|_, cx| assistants(cx));
    all.update(cx, |all, cx| all.look(cx));
    settle(cx);
    assert_eq!(last_chosen(&fake), None);
}

#[gpui::test]
fn a_chosen_model_that_is_gone_is_said_and_no_other_takes_its_place(cx: &mut TestAppContext) {
    let (fake, cx) = shown(|fake| fake.serves(three_models()), cx);
    let gone = Chosen {
        server: three_models()[0].address.clone(),
        model: "mistral-small4:24b".into(),
    };
    let all = cx.update(|_, cx| assistants(cx));
    all.update(cx, |all, cx| all.choose_model(gone, cx));
    settle(cx);
    let now = said(cx);
    assert!(now.contains("The model that you chose is not there"), "{now}");
    assert!(now.contains("Model: mistral-small4:24b"), "{now}");

    fake.serves(vec![]);
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    let now = said(cx);
    assert!(
        now.contains("No model server is running"),
        "coming back did not look again: {now}"
    );
}

#[gpui::test]
fn without_opencode_the_local_model_has_the_page_of_opencode(cx: &mut TestAppContext) {
    let (_, cx) = shown(|_| {}, cx);
    click("How to install OpenCode, in the browser", cx);
    let page = made_up("OpenCode", State::Absent, true).step.unwrap().page;
    assert_eq!(cx.opened_url().as_deref(), page);
}

#[gpui::test]
fn two_servers_are_told_apart_and_one_alone_is_not_named(cx: &mut TestAppContext) {
    let (fake, cx) = shown(|fake| fake.serves(three_models()), cx);
    click("Model: qwen3.5:9b", cx);
    assert!(!said(cx).contains("Ollama"));
    press("escape", cx);
    let [mut servers, other] = [three_models(), three_models()];
    servers.extend(other);
    (servers[1].kind, servers[1].address) = (Kind::LmStudio, "http://127.0.0.1:1234".into());
    fake.serves(servers);
    let all = cx.update(|_, cx| assistants(cx));
    all.update(cx, |all, cx| all.look(cx));
    settle(cx);
    click("Model: qwen3.5:9b", cx);
    let now = said(cx);
    assert!(now.contains("Ollama") && now.contains("LM Studio"), "{now}");
}

// it takes up to two seconds, for which the window would stand still
#[gpui::test]
fn the_servers_are_never_asked_by_the_window_itself(cx: &mut TestAppContext) {
    let (_, cx) = shown(|fake| fake.serves(three_models()), cx);
    let asked_by = std::sync::Arc::new(std::sync::Mutex::new(0));
    let all = cx.update(|_, cx| assistants(cx));
    let (count, servers) = (asked_by.clone(), three_models());
    all.update(cx, |all, cx| {
        all.ways.local = std::sync::Arc::new(move |chosen| {
            *count.lock().unwrap() += 1;
            with(servers.clone(), chosen)
        });
        let chosen = Chosen {
            server: three_models()[0].address.clone(),
            model: "gemma4:12b".into(),
        };
        all.choose_model(chosen, cx);
        assert_eq!(*asked_by.lock().unwrap(), 0);
        assert!(all.choosing());
    });
    settle(cx);
    assert_eq!(*asked_by.lock().unwrap(), 1);
}
