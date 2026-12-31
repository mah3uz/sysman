use gpui::{Entity, TestAppContext, VisualTestContext};
use journal::Entry;
use journal::categories::ids;

use super::Logs;
use crate::data::logs::{fake, now_us};
use crate::ui::shell::{Shell, Tab, navigate, settle, test_window};
use crate::ui::views::View;

const SECOND: u64 = 1_000_000;

/// Twelve entries a second apart: `web` and `db` as services of users 1000 and 0, and one of the kernel's.
pub fn entries() -> Vec<Entry> {
    let now = now_us();
    let from = |i: u64, app: &str, uid: &str| {
        let (unit, exe) = (format!("{app}.service"), format!("/usr/bin/{app}"));
        let fields = [
            ("_COMM", app),
            ("_SYSTEMD_UNIT", unit.as_str()),
            ("_EXE", exe.as_str()),
            ("_UID", uid),
            ("_GID", uid),
        ];
        let priority = if i.is_multiple_of(4) { 3 } else { 6 };
        fake::entry(
            now - (20 - i) * SECOND,
            priority,
            app,
            &format!("request {i} was served"),
            &fields,
        )
    };
    let mut all: Vec<Entry> = (0..11)
        .map(|i| {
            if i < 7 {
                from(i, "web", "1000")
            } else {
                from(i, "db", "0")
            }
        })
        .collect();
    all.push(fake::entry(
        now - SECOND,
        4,
        "kernel",
        "a device went away",
        &[("_TRANSPORT", "kernel")],
    ));
    all
}

pub fn open(entries: Vec<Entry>, cx: &mut TestAppContext) -> (Entity<Logs>, &mut VisualTestContext) {
    fake::install(entries);
    let (shell, cx): (Entity<Shell>, _) = test_window(cx);
    cx.update(|_, cx| navigate(Tab::Logs, View::Main, Default::default(), cx));
    settle(cx);
    let logs = shell.read_with(cx, |shell, _| shell.screen().expect("Logs is open"));
    (logs, cx)
}

/// How many entries the list holds once the last change has been worked out.
pub fn shown(logs: &Entity<Logs>, cx: &mut VisualTestContext) -> u64 {
    settle(cx);
    logs.read_with(cx, |logs, _| logs.view.entries)
}

pub fn focus(logs: &Entity<Logs>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| logs.read(cx).keys.clone().focus(window, cx));
    cx.run_until_parked();
}

/// [`entries`] with two crashes, so that there are two findings.
pub fn crashing() -> Vec<Entry> {
    let mut all = entries();
    let crash = |i: usize, comm| {
        let extra = [("MESSAGE_ID", ids::COREDUMP), ("COREDUMP_COMM", comm), ("_COMM", comm)];
        fake::entry(all[i].t_us + 1, 2, "systemd-coredump", "dumped core", &extra)
    };
    let both = [crash(2, "old"), crash(8, "new")];
    all.extend(both);
    all.sort_by_key(|e| e.t_us);
    all
}
