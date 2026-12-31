use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, AppContext, AsyncWindowContext, Bounds, Entity, Global, Pixels, SharedString, Size,
    TitlebarOptions, WeakEntity, Window, WindowBounds, WindowDecorations, WindowOptions, px, size,
};
use gpui_component::notification::Notification;
use gpui_component::{Root, WindowExt};

use crate::screens::help::{self, Help};
use crate::ui::ask_window::{self, AskWindow};
use crate::ui::closing::{self, Loss};
use crate::ui::context::Link;
use crate::ui::raise;
use crate::ui::shell::{self, Shell, Tab};
use crate::ui::views::View;
use crate::ui::widgets::confirm::Confirm;

/// How often it is looked whether what was asked to end has ended.
const ENDS: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Main,
    Ask,
}

impl Which {
    pub fn app_id(self) -> String {
        let main = "sysman".to_owned();
        // so that a compositor rule can route test windows off-screen
        #[cfg(debug_assertions)]
        let main = std::env::var("SYSMAN_DEV_APP_ID").unwrap_or(main);
        match self {
            Self::Main => main,
            Self::Ask => format!("{main}-ask"),
        }
    }

    fn other(self) -> Self {
        match self {
            Self::Main => Self::Ask,
            Self::Ask => Self::Main,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Main => "sysman",
            Self::Ask => ask_window::TITLE,
        }
    }
}

#[derive(Default)]
struct Windows {
    main: Option<AnyWindowHandle>,
    ask: Option<(AnyWindowHandle, WeakEntity<Help>)>,
}

impl Global for Windows {}

pub fn main_opened(window: &Window, cx: &mut App) {
    cx.default_global::<Windows>().main = Some(window.window_handle());
    ask_before_closing(Which::Main, window, cx);
}

pub fn ask_opened(help: &Entity<Help>, window: &Window, cx: &mut App) {
    cx.default_global::<Windows>().ask = Some((window.window_handle(), help.downgrade()));
    ask_before_closing(Which::Ask, window, cx);
}

pub fn handle(which: Which, cx: &App) -> Option<AnyWindowHandle> {
    let windows = cx.try_global::<Windows>()?;
    let handle = match which {
        Which::Main => windows.main?,
        Which::Ask => windows.ask.as_ref()?.0,
    };
    cx.windows().contains(&handle).then_some(handle)
}

pub fn is(which: Which, window: AnyWindowHandle, cx: &App) -> bool {
    handle(which, cx) == Some(window)
}

pub fn help(which: Which, cx: &App) -> Option<Entity<Help>> {
    handle(which, cx)?;
    match which {
        Which::Main => shell::current(cx)?.read(cx).screen::<Help>(),
        Which::Ask => cx.try_global::<Windows>()?.ask.as_ref()?.1.upgrade(),
    }
}

pub fn show_main(place: Option<(Tab, View, Link)>, token: Option<&str>, cx: &mut App) {
    if let Some(shell) = shell::current(cx).filter(|_| handle(Which::Main, cx).is_some()) {
        if let Some((tab, view, link)) = place {
            shell.update(cx, |shell, cx| shell.show(tab, view, &link, cx));
        }
        return raise(Which::Main, token, cx);
    }
    let shell = cx.new(|cx| Shell::new(place, cx));
    open_main(shell, cx);
    if token.is_some() {
        raise(Which::Main, token, cx);
    }
}

pub fn show_ask(link: &Link, token: Option<&str>, cx: &mut App) {
    if let Some(help) = help(Which::Ask, cx) {
        help.update(cx, |help, cx| help.ask_link(link, cx));
        return raise(Which::Ask, token, cx);
    }
    let options = options(Which::Ask, ask_window::remembered(), ask_window::LEAST, cx);
    let opened = cx.open_window(options, |window, cx| {
        window.set_window_title(Which::Ask.title());
        let view = cx.new(|cx| AskWindow::new(link, window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    });
    if let Err(e) = opened {
        return eprintln!("sysman: could not open a window: {e:#}");
    }
    if token.is_some() {
        raise(Which::Ask, token, cx);
    }
}

pub fn open_main(shell: Entity<Shell>, cx: &mut App) {
    let options = options(Which::Main, size(px(1280.), px(720.)), size(px(860.), px(520.)), cx);
    let opened = cx.open_window(options, |window, cx| {
        window.set_window_title(Which::Main.title());
        cx.new(|cx| Root::new(shell, window, cx))
    });
    if let Err(e) = opened {
        eprintln!("sysman: could not open a window: {e:#}");
    }
}

fn options(which: Which, wanted: Size<Pixels>, least: Size<Pixels>, cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, wanted, cx))),
        window_min_size: Some(least),
        titlebar: Some(TitlebarOptions {
            title: Some(which.title().into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        app_id: Some(which.app_id()),
        window_decorations: Some(WindowDecorations::Client),
        ..Default::default()
    }
}

fn raise(which: Which, token: Option<&str>, cx: &mut App) {
    // the window may come up under a pointer that is about to click
    if let Some(help) = help(which, cx) {
        help.update(cx, |help, cx| help.seen_anew(cx));
    }
    if let Some(handle) = handle(which, cx) {
        handle
            .update(cx, |_, window, cx| raise::raise(token, which.app_id(), window, cx))
            .ok();
    }
}

/// With which `to` takes the front from the other window, where the user just clicked.
pub fn token_for(to: Which, cx: &mut App) -> Option<String> {
    let from = cx.active_window().filter(|from| !is(to, *from, cx))?;
    from.update(cx, |_, window, _| raise::pass_on(window, &to.app_id()))
        .ok()?
}

/// The main window, brought to the front where the small one is in use.
pub fn main_in_front(cx: &mut App) -> Option<AnyWindowHandle> {
    if cx.active_window().is_some_and(|w| is(Which::Ask, w, cx)) {
        let token = token_for(Which::Main, cx);
        show_main(None, token.as_deref(), cx);
    }
    handle(Which::Main, cx)
}

pub fn tell(which: Which, said: impl Into<SharedString>, cx: &mut App) {
    let said = Notification::warning(said.into()).autohide(false);
    if let Some(handle) = handle(which, cx) {
        handle
            .update(cx, |_, window, cx| window.push_notification(said, cx))
            .ok();
    }
}

pub fn pop_out(cx: &mut App) {
    // the click is handled inside the window that the token comes from
    cx.defer(|cx| {
        let token = token_for(Which::Ask, cx);
        show_ask(&Link::default(), token.as_deref(), cx);
    });
}

pub fn type_a_question(which: Which, cx: &mut App) {
    let (Some(help), Some(handle)) = (help(which, cx), handle(which, cx)) else {
        return;
    };
    handle
        .update(cx, |_, window, cx| {
            window.defer(cx, move |window, cx| {
                if !window.has_active_dialog(cx) {
                    help.update(cx, |help, cx| help.focus_field(window, cx));
                }
            });
        })
        .ok();
}

fn ask_before_closing(which: Which, window: &Window, cx: &App) {
    window.on_window_should_close(cx, move |window, cx| may_close(which, window, cx));
}

pub fn close(which: Which, window: &mut Window, cx: &mut App) {
    if may_close(which, window, cx) {
        window.remove_window();
    }
}

type End = (fn(&mut App), fn(&App) -> bool);

fn remove_after(over: Vec<fn(&App) -> bool>, window: &mut Window, cx: &mut App) {
    if over.iter().all(|over| over(cx)) {
        return window.remove_window();
    }
    let wait = async move |cx: &mut AsyncWindowContext| {
        loop {
            cx.background_executor().timer(ENDS).await;
            let over = cx.update(|window, cx| {
                let over = over.iter().all(|over| over(cx));
                if over {
                    window.remove_window();
                }
                over
            });
            if over.unwrap_or(true) {
                return;
            }
        }
    };
    window.spawn(cx, wait).detach();
}

/// What runs ends with the last window; nobody could see or stop it any more.
fn may_close(which: Which, window: &mut Window, cx: &mut App) -> bool {
    let last = move |cx: &App| handle(which.other(), cx).is_none();
    let shown = help(which.other(), cx).is_some();
    let work = help::at_work(cx).filter(|_| !shown);
    let (question, ends): (_, Vec<End>) = if last(cx) {
        let mut losses = closing::losses(cx);
        losses.extend(work.map(|work| Loss {
            question: help::ending(work.why),
            end: help::end_talk,
            over: |_| true,
            in_dialog: false,
        }));
        if losses.iter().any(|loss| loss.in_dialog) {
            window.close_all_dialogs(cx);
        }
        let ends = losses.iter().map(|loss| (loss.end, loss.over)).collect();
        (closing::one(losses), ends)
    } else {
        let question = work.map(|work| Confirm {
            title: "Close this window?".into(),
            explain: work.goes_on,
            action: "Close",
            danger: false,
        });
        (question, Vec::new())
    };
    let Some(question) = question else {
        if last(cx) {
            help::end_talk(cx);
        }
        return true;
    };
    if window.has_active_dialog(cx) {
        return false;
    }
    question.ask(
        move |window, cx| {
            if !last(cx) {
                return window.remove_window();
            }
            ends.iter().for_each(|(end, _)| end(cx));
            help::end_talk(cx);
            remove_after(ends.iter().map(|(_, over)| *over).collect(), window, cx);
        },
        window,
        cx,
    );
    false
}
