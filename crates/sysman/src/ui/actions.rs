use gpui::{Action, App, KeyBinding, NavigationDirection, SharedString, Window, actions};
use gpui_component::WindowExt;
use gpui_component::notification::Notification;

use crate::data::marks;
use crate::ui::context::Link;
use crate::ui::keys_sheet;
use crate::ui::settings;
use crate::ui::shell::{self, Tab};
use crate::ui::views;
use crate::ui::widgets::popover;
use crate::ui::windows::{self, Which};

actions!(
    sysman,
    [
        OpenSettings,
        GoBack,
        GoForward,
        Find,
        Search,
        ShowKeys,
        MarkMoment,
        GoToTime,
        ToggleDetails,
        ToggleHierarchy,
        CopyRow,
        SelectRow,
        BookmarkRow,
        FollowLog,
        NextError,
        PreviousError,
        NextFinding,
        PreviousFinding,
        PreviousMoment,
        NextMoment,
        HideApp,
        OnlyApp,
        SelectAll,
        SelectAbove,
        SelectBelow,
        EndProcess,
        KillProcess,
        PauseProcess,
        SlowProcess,
        ContinueProcess,
        RestoreProcess,
        StartUnit,
        StopUnit,
        RestartUnit,
        ReloadUnit,
        EnableUnit,
        DisableUnit,
        ClearUnitFailure,
        RunScheduled,
        TurnOffStartup,
        ExpectStartup,
        RunFind,
        StopFind,
        CopyFindCommand,
        ChooseFindFolder,
        OpenFound
    ]
);

#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = sysman, no_json)]
pub struct OpenTab(pub Tab);

pub struct Binding {
    /// Empty for an action that is only in the palette.
    pub keys: SharedString,
    pub action: Box<dyn Action>,
    pub label: &'static str,
    pub context: Option<&'static str>,
    /// Done by the screen that is open, which handles it only while it can.
    pub on_screen: bool,
}

impl Binding {
    fn new(keys: impl Into<SharedString>, action: impl Action, label: &'static str) -> Self {
        Self {
            keys: keys.into(),
            action: Box::new(action),
            label,
            context: None,
            on_screen: false,
        }
    }

    fn unless_typing(self) -> Self {
        Self {
            context: Some("!Input"),
            ..self
        }
    }

    fn on_screen(self) -> Self {
        Self {
            on_screen: true,
            ..self
        }
    }
}

pub fn commands() -> Vec<Binding> {
    let tabs = Tab::ALL
        .iter()
        .take(9)
        .enumerate()
        .map(|(i, &tab)| Binding::new(format!("ctrl-{}", i + 1), OpenTab(tab), tab.label()));
    tabs.chain([
        Binding::new("ctrl-k", Find, "Find anything"),
        Binding::new("?", ShowKeys, "Keyboard shortcuts").unless_typing(),
        Binding::new("/", Search, "Go to the search field").unless_typing(),
        Binding::new("ctrl-f", Search, "Go to the search field"),
        Binding::new("ctrl-,", OpenSettings, "Settings"),
        Binding::new("ctrl-m", MarkMoment, "Mark this moment"),
        Binding::new("alt-left", GoBack, "Back"),
        Binding::new("alt-right", GoForward, "Forward"),
        Binding::new("t", GoToTime, "Go to a time").unless_typing().on_screen(),
        Binding::new("f", FollowLog, "Follow new entries, or stop")
            .unless_typing()
            .on_screen(),
        Binding::new("n", NextError, "Next error").unless_typing().on_screen(),
        Binding::new("shift-n", PreviousError, "Previous error")
            .unless_typing()
            .on_screen(),
        Binding::new("]", NextFinding, "Next finding")
            .unless_typing()
            .on_screen(),
        Binding::new("[", PreviousFinding, "Previous finding")
            .unless_typing()
            .on_screen(),
        Binding::new(",", PreviousMoment, "Previous recorded moment")
            .unless_typing()
            .on_screen(),
        Binding::new(".", NextMoment, "Next recorded moment")
            .unless_typing()
            .on_screen(),
        Binding::new("x", HideApp, "Hide this app").unless_typing().on_screen(),
        Binding::new("o", OnlyApp, "Show only this app")
            .unless_typing()
            .on_screen(),
        Binding::new("m", SelectRow, "Select this row too, or not")
            .unless_typing()
            .on_screen(),
        Binding::new("b", BookmarkRow, "Bookmark this row, or not")
            .unless_typing()
            .on_screen(),
        Binding::new("ctrl-a", SelectAll, "Select every row")
            .unless_typing()
            .on_screen(),
        Binding::new("shift-up", SelectAbove, "Select the row above too")
            .unless_typing()
            .on_screen(),
        Binding::new("shift-down", SelectBelow, "Select the row below too")
            .unless_typing()
            .on_screen(),
        Binding::new("", ToggleDetails, "Show or hide the details").on_screen(),
        Binding::new("", CopyRow, "Copy the selected row").on_screen(),
        Binding::new("", ToggleHierarchy, "Show processes as a tree").on_screen(),
        Binding::new("", EndProcess, "End the selected process…").on_screen(),
        Binding::new("", KillProcess, "Force the selected process to quit…").on_screen(),
        Binding::new("", PauseProcess, "Pause the selected process…").on_screen(),
        Binding::new("", SlowProcess, "Give the selected process less of the processor").on_screen(),
        Binding::new("", ContinueProcess, "Continue the paused process").on_screen(),
        Binding::new("", RestoreProcess, "Give the slowed process its usual share").on_screen(),
        Binding::new("", StartUnit, "Start the selected service…").on_screen(),
        Binding::new("", StopUnit, "Stop the selected service…").on_screen(),
        Binding::new("", RestartUnit, "Restart the selected service…").on_screen(),
        Binding::new("", ReloadUnit, "Reload the selected service…").on_screen(),
        Binding::new("", EnableUnit, "Enable the selected service…").on_screen(),
        Binding::new("", DisableUnit, "Disable the selected service…").on_screen(),
        Binding::new("", ClearUnitFailure, "Clear the selected service's failure…").on_screen(),
        Binding::new("", RunScheduled, "Run the selected schedule now…").on_screen(),
        Binding::new("", TurnOffStartup, "Turn off the selected startup item…").on_screen(),
        Binding::new("", ExpectStartup, "Mark the selected startup item as expected, or not").on_screen(),
        Binding::new("", RunFind, "Find files now").on_screen(),
        Binding::new("", StopFind, "Stop finding").on_screen(),
        Binding::new("", CopyFindCommand, "Copy the search as a command").on_screen(),
        Binding::new("", ChooseFindFolder, "Choose the folder to look in").on_screen(),
        Binding::new("", OpenFound, "Open the selected file").on_screen(),
    ])
    .collect()
}

/// A key that types text needs a context with `!Input`, or it would fire while typing.
pub fn bindings() -> Vec<Binding> {
    commands().into_iter().filter(|b| !b.keys.is_empty()).collect()
}

pub fn install(cx: &mut App) {
    cx.bind_keys(bindings().into_iter().map(|b| {
        let context = b.context.map(|c| {
            gpui::KeyBindingContextPredicate::parse(c)
                .expect("a valid context")
                .into()
        });
        KeyBinding::load(&b.keys, b.action, context, false, None, &gpui::DummyKeyboardMapper).expect("valid keys")
    }));
    cx.bind_keys(["enter", "space"].map(|key| KeyBinding::new(key, gpui::NoAction, Some(popover::PRESSING))));
    cx.on_action(|_: &Find, cx| unless_dialog(cx, shell::find));
    cx.on_action(|_: &Search, cx| {
        let small = cx.active_window().is_some_and(|w| windows::is(Which::Ask, w, cx));
        let which = if small { Which::Ask } else { Which::Main };
        if small || windows::screen(which, cx).is_some() {
            return cx.defer(move |cx| windows::type_a_question(which, cx));
        }
        unless_dialog(cx, shell::search);
    });
    cx.on_action(|_: &ShowKeys, cx| unless_dialog(cx, keys_sheet::open));
    cx.on_action(|_: &MarkMoment, cx| unless_dialog(cx, mark_now));
    cx.on_action(|_: &OpenSettings, cx| unless_dialog(cx, |_, cx| settings::open(cx)));
    cx.on_action(|_: &GoBack, cx| unless_dialog(cx, |_, cx| shell::step(NavigationDirection::Back, cx)));
    cx.on_action(|_: &GoForward, cx| unless_dialog(cx, |_, cx| shell::step(NavigationDirection::Forward, cx)));
    cx.on_action(|&OpenTab(tab): &OpenTab, cx| {
        unless_dialog(cx, move |_, cx| {
            shell::navigate(tab, views::current(tab, cx), Link::default(), cx)
        })
    });
}

fn mark_now(window: &mut Window, cx: &mut App) {
    let now = jiff::Timestamp::now().as_second();
    let said = match marks::add(&marks::path(), now, "") {
        Ok(mark) => Notification::success(format!("Marked {}.", marks::clock(mark.t, "%H:%M:%S"))),
        Err(e) => Notification::warning(format!("Could not keep the mark: {e}")),
    };
    window.push_notification(said, cx);
    window.refresh();
}

/// What lies behind a modal dialog cannot be clicked, so a key must not change it either.
fn unless_dialog(cx: &mut App, run: impl FnOnce(&mut Window, &mut App) + 'static) {
    let Some(handle) = cx.active_window().or_else(|| cx.windows().first().copied()) else {
        return;
    };
    // the small window has no other screens, and an answer in it is not to be left by a slip
    if windows::is(Which::Ask, handle, cx) {
        return;
    }
    // A key is dispatched while its window is borrowed, so the window is updated once that returns.
    cx.defer(move |cx| {
        handle
            .update(cx, |_, window, cx| {
                if !window.has_active_dialog(cx) {
                    run(window, cx);
                }
            })
            .ok();
    });
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use gpui::{Keystroke, TestAppContext, VisualTestContext};

    use super::*;
    use crate::data::logs::fake;
    use crate::screens::logs::testing::entries;
    use crate::ui::shell::{Tab, navigate, settle, test_window};
    use crate::ui::views::View;

    #[test]
    fn a_key_does_one_thing_in_its_context() {
        let mut seen = HashSet::new();
        for b in bindings() {
            let keys: Vec<_> = b
                .keys
                .split(' ')
                .map(|k| Keystroke::parse(k).unwrap().unparse())
                .collect();
            assert!(seen.insert((keys, b.context)), "{} is bound twice", b.keys);
        }
    }

    #[test]
    fn no_key_that_types_text_fires_in_a_field() {
        for b in bindings() {
            let first = Keystroke::parse(b.keys.split(' ').next().unwrap()).unwrap();
            let m = first.modifiers;
            let types = first.key.chars().count() == 1 && !(m.control || m.alt || m.platform);
            assert!(
                !types || b.context.is_some_and(|c| c.contains("!Input")),
                "{} would fire while typing",
                b.keys
            );
        }
    }

    // the moment is gone by the time a screen is found, so the key works from any of them
    #[gpui::test]
    fn ctrl_m_marks_the_moment_wherever_one_is(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("marks.json");
        marks::INSTEAD.set(path.clone());
        let (_shell, cx) = test_window(cx);
        cx.simulate_keystrokes("ctrl-m");
        settle(cx);
        assert_eq!(marks::read(&path).len(), 1);
    }

    #[test]
    fn the_number_keys_follow_the_strip() {
        for (i, b) in bindings().iter().take(9).enumerate() {
            assert_eq!(b.keys, format!("ctrl-{}", i + 1));
            assert_eq!(b.label, Tab::ALL[i].label());
            assert!(b.action.partial_eq(&OpenTab(Tab::ALL[i])));
        }
    }

    #[gpui::test]
    fn no_letter_is_taken_with_ctrl_alt_or_super(cx: &mut TestAppContext) {
        fake::install(entries());
        let (_shell, cx) = test_window(cx);
        cx.update(|_, cx| navigate(Tab::Logs, View::Main, Default::default(), cx));
        settle(cx);
        cx.simulate_keystrokes("home");
        settle(cx);
        let mut letters = 0;
        for b in bindings() {
            let plain = Keystroke::parse(&b.keys).unwrap();
            let m = plain.modifiers;
            if plain.key.chars().count() != 1 || m.control || m.alt || m.platform {
                continue;
            }
            letters += 1;
            let fires = |keys: &str, cx: &mut VisualTestContext| {
                let pressed = [Keystroke::parse(keys).unwrap()];
                cx.update(|window, cx| {
                    let keymap = cx.key_bindings();
                    let (found, _) = keymap.borrow().bindings_for_input(&pressed, &window.context_stack());
                    found.iter().any(|f| f.action().partial_eq(b.action.as_ref()))
                })
            };
            assert!(fires(&b.keys, cx), "{} is bound", b.keys);
            for held in ["ctrl", "alt", "super"] {
                let keys = format!("{held}-{}", b.keys);
                assert!(!fires(&keys, cx), "{keys} does what {} does", b.keys);
            }
        }
        assert!(letters > 8);
    }
}
