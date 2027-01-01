use std::path::PathBuf;

use gpui::{App, Div, ParentElement, Styled, div};
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonVariants};
use gpui_kit_assets::IconName;
use jiff::Timestamp;
use jiff::tz::TimeZone;

pub use super::table::when;
use crate::data::conn_history::Problem;
#[cfg(not(test))]
use crate::data::history::db_path;
use crate::ui::settings;
use crate::ui::widgets::button::button;
use crate::ui::widgets::state::{RESTART, State, banner, command, needs_newer, state};

pub const STOPPED: &str = "Connections are not recorded any more: this is off in Settings. What was recorded before is \
                           shown until it expires.";

#[cfg(test)]
thread_local! {
    pub static RECORDED: std::cell::RefCell<PathBuf> = Default::default();
}

pub fn path() -> PathBuf {
    #[cfg(test)]
    return RECORDED.with_borrow(Clone::clone);
    #[cfg(not(test))]
    db_path()
}

/// The zone's distance from UTC, for `conn_history::bars`.
pub fn offset() -> i64 {
    TimeZone::system().to_offset(Timestamp::now()).seconds().into()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Recording {
    pub on: bool,
    pub days: u32,
}

pub fn recording() -> Recording {
    if cfg!(test) {
        return Recording { on: true, days: 7 };
    }
    // a file the collector refuses is told of in Settings; it then runs as it was
    let c = sysman_config::Config::load(&sysman_config::config_path())
        .map_or_else(|_| sysman_config::Connections::default(), |c| c.connections.clone());
    Recording {
        on: c.enabled,
        days: c.days,
    }
}

pub fn stopped(cx: &App) -> Div {
    banner(IconName::Info, STOPPED, cx).child(div().flex_1()).child(
        Button::new("connections-off")
            .ghost()
            .xsmall()
            .label("Settings…")
            .on_click(|_, _, cx| settings::open_connections(cx)),
    )
}

pub fn problem(problem: &Problem, cx: &App) -> Div {
    let unavailable = |title: &'static str, detail: String| state(State::Unavailable, title, detail, cx);
    match problem {
        Problem::NoHistory => {
            let detail = "sysmand records connections while it runs, and has not written anything yet.";
            unavailable("There are no records yet", detail.into())
        }
        Problem::TooOld => {
            let restart = div().flex().flex_row().items_center().children(command(RESTART, cx));
            let title = "The running collector is older than this app";
            unavailable(title, needs_newer("Past connections")).child(restart)
        }
        Problem::Failed(why) => state(State::Failed, "The records could not be read", why.clone(), cx),
        Problem::Stopped => div(),
    }
}

/// Where the records hold nothing at all.
pub fn empty(recording: Recording, cx: &App) -> Div {
    if recording.on {
        return state(
            State::Nothing,
            "Nothing is on record yet",
            "sysmand records connections by the minute while it runs. Those within this machine are left out.",
            cx,
        );
    }
    let detail = "Turned on, sysmand records which addresses each program connected to, when, and how much it sent and \
                  received. It stays on this machine.";
    state(State::Unavailable, "Connection history is off", detail, cx).child(
        button("connections-turn-on", "Turn on in Settings…", cx).on_click(|_, _, cx| settings::open_connections(cx)),
    )
}

/// Where the records hold something, but not of the time shown.
pub fn none_then(title: String, oldest: i64, cx: &App) -> Div {
    let detail = format!(
        "The records begin {}. This machine may have been off or asleep, or without a network. Connections within it \
         are not recorded.",
        when(oldest)
    );
    state(State::Nothing, title, detail, cx)
}
