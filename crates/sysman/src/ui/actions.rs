use gpui::{Action, App, KeyBinding, NavigationDirection, SharedString, Window, actions};
use gpui_component::WindowExt;

use crate::ui::context::Link;
use crate::ui::settings;
use crate::ui::shell::{self, Tab};
use crate::ui::views;

actions!(sysman, [OpenSettings, GoBack, GoForward]);

/// Opens a tab at the view it last showed.
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = sysman, no_json)]
pub struct OpenTab(pub Tab);

/// One key and what it does; `context` limits it to where a matching element has the focus.
pub struct Binding {
    pub keys: SharedString,
    pub action: Box<dyn Action>,
    pub label: &'static str,
    pub context: Option<&'static str>,
}

/// Every key the app binds. A key that types text needs a context with `!Input`, or it would fire while typing.
pub fn bindings() -> Vec<Binding> {
    let tabs = Tab::ALL.iter().take(9).enumerate().map(|(i, &tab)| Binding {
        keys: format!("ctrl-{}", i + 1).into(),
        action: Box::new(OpenTab(tab)),
        label: tab.label(),
        context: None,
    });
    let settings = Binding {
        keys: "ctrl-,".into(),
        action: Box::new(OpenSettings),
        label: "Settings",
        context: None,
    };
    let back = Binding {
        keys: "alt-left".into(),
        action: Box::new(GoBack),
        label: "Back",
        context: None,
    };
    let forward = Binding {
        keys: "alt-right".into(),
        action: Box::new(GoForward),
        label: "Forward",
        context: None,
    };
    tabs.chain([settings, back, forward]).collect()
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
    cx.on_action(|_: &OpenSettings, cx| unless_dialog(cx, |_, cx| settings::open(cx)));
    cx.on_action(|_: &GoBack, cx| unless_dialog(cx, |_, cx| shell::step(NavigationDirection::Back, cx)));
    cx.on_action(|_: &GoForward, cx| unless_dialog(cx, |_, cx| shell::step(NavigationDirection::Forward, cx)));
    cx.on_action(|&OpenTab(tab): &OpenTab, cx| {
        unless_dialog(cx, move |_, cx| {
            shell::navigate(tab, views::current(tab, cx), Link::default(), cx)
        })
    });
}

/// What lies behind a modal dialog cannot be clicked, so a key must not change it either.
fn unless_dialog(cx: &mut App, run: impl FnOnce(&mut Window, &mut App) + 'static) {
    let Some(handle) = cx.active_window().or_else(|| cx.windows().first().copied()) else {
        return;
    };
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

    use gpui::Keystroke;

    use super::*;

    #[test]
    fn a_key_does_one_thing_in_its_context() {
        // of two bindings for one key only the later runs, so the other would be listed and dead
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

    #[test]
    fn the_number_keys_follow_the_strip() {
        for (i, b) in bindings().iter().take(9).enumerate() {
            assert_eq!(b.keys, format!("ctrl-{}", i + 1));
            assert_eq!(b.label, Tab::ALL[i].label());
            assert!(b.action.partial_eq(&OpenTab(Tab::ALL[i])));
        }
    }
}
