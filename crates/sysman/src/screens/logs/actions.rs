use std::process::{Command, Stdio};
use std::time::Duration;

use gpui::{AnyElement, ClipboardItem, Context, IntoElement, ParentElement, Styled, Task, Window, div};
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonVariants};
use gpui_kit_assets::IconName;
use journal::Entry;
use journal::categories::source;
use journal::findings::FindingKind;

use super::export::{self, fields_json, text_line};
use super::{Inspected, Logs, inspector, model, read_entry};
use crate::data::open_files::start_time;
#[cfg(test)]
use crate::data::systemd::Ran;
use crate::data::systemd::{Runner, System};
use crate::ui::ask;
use crate::ui::context::{self, Link, Subject};
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::inspector::{Outcome, action, actions, outcome, outcome_box};
use crate::ui::widgets::text_sheet::{self, Head};

const COPIED: Duration = Duration::from_millis(1500);
const COREDUMPCTL_TIMEOUT_S: u32 = 10;
/// How far around the entry's time to look for its dump; systemd-coredump logs a few seconds after the crash.
const DUMP_WINDOW_S: u64 = 120;

/// What the restart action is doing for the selected row.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Restart {
    Confirm,
    Running,
    Done(Result<(), String>),
    /// systemctl could not ask for a password: nothing on the desktop answers polkit.
    NoAgent,
}

/// Units whose restart ends the user's session or the desktop under them.
const SESSION_UNITS: &[&str] = &[
    "user",
    "user-runtime-dir",
    "display-manager",
    "gdm",
    "gdm3",
    "sddm",
    "lightdm",
    "greetd",
    "ly",
    "dbus",
    "dbus-broker",
];

/// A unit name that is safe to hand to `systemctl restart`: well formed, a service, socket or mount, and not one
/// whose restart takes the session down. Transient D-Bus activated services come and go on their own.
pub(crate) fn restartable_unit(name: &str) -> bool {
    let Some(stem) = [".service", ".socket", ".mount"]
        .into_iter()
        .find_map(|s| name.strip_suffix(s))
    else {
        return false;
    };
    let well_formed = name.len() <= 255
        && !name.starts_with('-')
        && name.matches('@').count() <= 1
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":-_.\\@".contains(&b));
    let (prefix, instance) = stem.split_once('@').map_or((stem, None), |(p, i)| (p, Some(i)));
    well_formed
        && !prefix.is_empty()
        && instance.is_none_or(|i| !i.is_empty())
        && !SESSION_UNITS.contains(&prefix)
        && !prefix.starts_with("dbus-:")
}

/// A unit a failure entry names, which the inspector may offer to restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Target {
    pub unit: String,
    pub user: bool,
}

impl Target {
    pub fn args(&self) -> Vec<&str> {
        let mut args = Vec::with_capacity(3);
        if self.user {
            args.push("--user");
        }
        args.extend(["restart", "--", self.unit.as_str()]);
        args
    }
}

/// Only failures are offered a restart, and a user unit only when it is this user's, since `systemctl --user` reaches
/// no one else's manager. `UNIT` is a field anyone can write, so the entry must come from the manager itself: pid 1,
/// or this user's `systemd`, as journald records them.
pub(super) fn restart_target(kind: Option<FindingKind>, e: &Entry, uid: u32) -> Option<Target> {
    if !matches!(kind, Some(FindingKind::FailedUnit | FindingKind::RestartLoop)) {
        return None;
    }
    let target = match e.get("UNIT") {
        Some(unit) => (e.get("_PID") == Some("1")).then(|| Target {
            unit: unit.to_string(),
            user: false,
        }),
        None => {
            let unit = e.get("USER_UNIT")?;
            let mine = e.get("_UID").and_then(|u| u.parse::<u32>().ok()) == Some(uid);
            (mine && e.get("_COMM") == Some("systemd")).then(|| Target {
                unit: unit.to_string(),
                user: true,
            })
        }
    }?;
    restartable_unit(&target.unit).then_some(target)
}

/// The service an entry is from or about, unless it is another user's own, which Services cannot show.
fn service_of(e: &Entry, me: u32) -> Option<(String, bool)> {
    let manager = e.get("_PID") == Some("1");
    let named = [
        (e.get("USER_UNIT"), true),
        (e.get("UNIT").filter(|_| manager), false),
        (e.get("_SYSTEMD_USER_UNIT"), true),
        (e.get("_SYSTEMD_UNIT"), false),
    ];
    let (name, user) = named.into_iter().find_map(|(name, user)| Some((name?, user)))?;
    let other = user && e.get("_UID").and_then(|u| u.parse().ok()) != Some(me);
    (name.ends_with(".service") && !other).then(|| (name.to_string(), user))
}

pub(super) fn sudo_restart(unit: &str) -> String {
    format!("sudo systemctl restart {unit}")
}

fn restart(runner: &dyn Runner, target: &Target) -> Restart {
    let args = target.args();
    let ran = match runner.run("systemctl", &args) {
        Ok(ran) => ran,
        Err(e) => return Restart::Done(Err(format!("Could not run systemctl: {e}"))),
    };
    if ran.ok {
        return Restart::Done(Ok(()));
    }
    let message = ran.stderr.trim();
    if message.contains("Interactive authentication required") {
        return Restart::NoAgent;
    }
    Restart::Done(Err(if message.is_empty() {
        format!("systemctl {} failed", args.join(" "))
    } else {
        message.to_owned()
    }))
}

/// The stack traces systemd-coredump wrote into the entry's message, from the first thread on.
pub(super) fn stack_trace(message: &str) -> Option<&str> {
    let at = message.find("Stack trace of thread")?;
    Some(message[at..].trim_end())
}

/// `coredumpctl info` for the dump of `pid` made around `t_us`, under `timeout` so a slow debuginfod lookup cannot hang
/// the sheet.
pub(super) fn coredumpctl_args(pid: u32, t_us: u64) -> Vec<String> {
    let t = t_us / 1_000_000;
    vec![
        COREDUMPCTL_TIMEOUT_S.to_string(),
        "coredumpctl".into(),
        "info".into(),
        "--no-pager".into(),
        "-1".into(),
        format!("--since=@{}", t.saturating_sub(DUMP_WINDOW_S)),
        format!("--until=@{}", t + DUMP_WINDOW_S),
        pid.to_string(),
    ]
}

fn coredumpctl(pid: u32, t_us: u64) -> Result<String, String> {
    let out = Command::new("timeout")
        .args(coredumpctl_args(pid, t_us))
        .env("SYSTEMD_COLORS", "0")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Could not run coredumpctl: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim_end().to_string();
    match out.status.code() {
        Some(124) => Err(format!(
            "coredumpctl did not answer within {COREDUMPCTL_TIMEOUT_S} seconds."
        )),
        _ if !stdout.is_empty() => Ok(stdout),
        _ => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(if stderr.is_empty() {
                "coredumpctl found no dump for this process.".into()
            } else {
                stderr
            })
        }
    }
}

pub(super) fn is_crash(e: &Entry) -> bool {
    e.get("COREDUMP_PID").is_some()
}

/// What a question about an entry takes with it.
pub(crate) fn entry_subject(e: &Entry, message: &str, me: u32) -> Subject {
    // the handler's unit is named after the one dump
    let handler = e.get("SYSLOG_IDENTIFIER").filter(|_| is_crash(e));
    let from = handler.map_or_else(|| source(e).to_string(), str::to_owned);
    Subject::Entry {
        message: message.to_owned().into(),
        source: from.to_string().into(),
        // a crash is logged by the dump's handler, which is not what failed
        unit: service_of(e, me).filter(|_| !is_crash(e)),
        pid: e.get("_PID").and_then(|p| p.parse().ok()),
    }
}

impl Logs {
    pub(super) fn ask_row(&mut self, row: u32, cx: &mut Context<Self>) {
        let Some((t_us, from)) = self
            .scan
            .index()
            .row(row)
            .map(|r| (r.t_us, self.scan.index().name(r.source).to_string()))
        else {
            return;
        };
        let (scan, fetcher, stop) = (self.scan.clone(), self.fetcher.clone(), self.stop.clone());
        let task = cx
            .background_executor()
            .spawn(async move { read_entry(scan, &fetcher, row, &stop) });
        cx.spawn(async move |_, cx| {
            let read = task.await;
            let message = inspector::full_message(&read);
            let subject = match (&read.entry, &read.transaction) {
                (Some(e), _) => Some(entry_subject(e, &message, unsafe { libc::getuid() })),
                (None, Some(_)) => Some(Subject::Entry {
                    message: message.into(),
                    source: from.into(),
                    unit: None,
                    pid: None,
                }),
                // gone from the journal, its time is still worth asking about
                (None, None) => None,
            };
            cx.update(|cx| ask::ask_about(subject, Some(t_us), cx));
        })
        .detach();
    }

    /// The inspector's actions for the selected entry, under its message.
    pub(super) fn actions(&self, i: &Inspected, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = theme(cx);
        let row = i.row;
        let copied = self.copied.filter(|(r, _)| *r == row).map(|(_, which)| which);
        let copy = |id: &'static str, label: &'static str, icon: IconName, text: String, cx: &Context<Self>| {
            let done = copied == Some(id);
            action(
                id,
                if done { IconName::Check } else { icon },
                if done { "Copied" } else { label },
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                this.copied_feedback(row, id, cx);
            }))
        };
        let (t_us, priority, from) = {
            let index = self.scan.index();
            index
                .row(row)
                .map(|r| (r.t_us, r.priority, index.name(r.source).to_string()))
                .unwrap_or_default()
        };
        let from = i.entry.as_deref().map_or(from, |e| source(e).to_string());
        let time = export::time(t_us, &self.tz);
        let text = text_line(&time, priority, &from, &inspector::full_message(i));
        let kind = i.finding.and_then(|f| self.view.singles.get(f)).map(|c| c.kind);
        let target = i
            .entry
            .as_deref()
            .and_then(|e| restart_target(kind, e, unsafe { libc::getuid() }));
        let crash = i.entry.as_deref().filter(|e| is_crash(e)).cloned();
        let links = i.entry.as_deref().map(|e| self.entry_links(e));
        let restarting = self.restart.as_ref().filter(|(r, _)| *r == row).map(|(_, s)| s.clone());
        let buttons = actions()
            .child(
                action("logs-ask", ask::ICON, ask::LABEL)
                    .on_click(cx.listener(move |this, _, _, cx| this.ask_row(row, cx))),
            )
            .children(links.into_iter().flatten())
            .child(copy("logs-copy", "Copy", IconName::Copy, text, cx))
            .children(
                i.entry
                    .as_deref()
                    .map(|e| copy("logs-copy-fields", "Copy fields", IconName::Copy, fields_json(e), cx)),
            )
            .children(self.marked(row).is_none().then(|| {
                action("logs-bookmark", IconName::Bookmark, "Bookmark")
                    .on_click(cx.listener(move |this, _, window, cx| this.toggle_mark_of(row, window, cx)))
            }))
            .child(
                action("logs-report", IconName::ClipboardList, "Report")
                    .on_click(cx.listener(move |this, _, window, cx| this.report_row(row, window, cx))),
            )
            .children(crash.map(|e| {
                action("logs-backtrace", IconName::ListTree, "Show backtrace")
                    .on_click(move |_, window, cx| open_backtrace(&e, window, cx))
            }))
            .children(target.clone().filter(|_| restarting.is_none()).map(|_| {
                action("logs-restart", IconName::RotateCw, "Restart unit").on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.restart = Some((row, Restart::Confirm));
                        cx.notify();
                    },
                ))
            }));
        let status = target.zip(restarting).map(|(target, state)| {
            let unit = target.unit.clone();
            let state = match state {
                Restart::Confirm if self.no_agent && !target.user => Restart::NoAgent,
                s => s,
            };
            let line = || outcome_box(cx).gap(rem_px(8.));
            match state {
                Restart::Confirm => line()
                    .child(
                        div()
                            .flex_1()
                            .min_w(rem_px(140.))
                            .flex()
                            .flex_col()
                            .child(div().font_weight(t.weight_semibold).child(format!("Restart {unit}?")))
                            .child(div().text_size(t.small_caption).text_color(t.text_secondary).child(
                                if target.user {
                                    "Your user's service manager restarts it."
                                } else {
                                    "The system asks for your password first."
                                },
                            )),
                    )
                    .child(
                        Button::new("logs-restart-cancel")
                            .xsmall()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.restart = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("logs-restart-ok")
                            .xsmall()
                            .primary()
                            .label("Restart")
                            .on_click(cx.listener(move |this, _, _, cx| this.run_restart(row, target.clone(), cx))),
                    ),
                Restart::Running => outcome(Outcome::Running(format!("Restarting {unit}…")), cx),
                Restart::Done(Ok(())) => outcome(Outcome::Done(format!("Restarted {unit}")), cx).gap(rem_px(8.)),
                Restart::Done(Err(error)) => outcome(
                    Outcome::Failed {
                        title: format!("Could not restart {unit}"),
                        error,
                    },
                    cx,
                ),
                Restart::NoAgent => outcome(
                    Outcome::NoAgent {
                        title: format!("{unit} was not restarted"),
                        command: sudo_restart(&unit),
                    },
                    cx,
                ),
            }
        });
        div().flex().flex_col().gap(rem_px(6.)).child(buttons).children(status)
    }

    /// The buttons to what an entry is about.
    fn entry_links(&self, e: &Entry) -> Vec<AnyElement> {
        let t_us = e.t_us;
        let go = |id: &'static str, icon: IconName, label: &'static str, to: (Tab, Link)| {
            let (tab, link) = to;
            action(id, icon, label)
                .on_click(move |_, _, cx| navigate(tab, View::Main, link.clone(), cx))
                .into_any_element()
        };
        let mut out = Vec::new();
        if let Some(pid) = e.get("_PID").and_then(|p| p.parse::<u32>().ok()) {
            let comm = e.get("_COMM").unwrap_or_default().to_string();
            let button = action("logs-process", IconName::List, "Process").on_click(move |_, _, cx| {
                let (tab, link) = context::logged_process(&comm, pid, t_us, start_time(pid));
                navigate(tab, View::Main, link, cx)
            });
            out.push(button.into_any_element());
        }
        let then = context::processes_at(t_us);
        out.push(go(
            "logs-processes-then",
            IconName::Clock,
            "Processes at this time",
            then,
        ));
        if let Some((name, user)) = service_of(e, unsafe { libc::getuid() }) {
            let to = context::logged_unit(&name, user, t_us);
            out.push(go("logs-service", IconName::Layers, "Service", to));
        }
        if let Some(uid) = e.get("_UID").and_then(|u| u.parse().ok()) {
            let to = context::logged_user(&self.person(uid), t_us);
            out.push(go("logs-user", IconName::User, "This user", to));
        }
        out
    }

    fn copied_feedback(&mut self, row: u32, which: &'static str, cx: &mut Context<Self>) {
        self.copied = Some((row, which));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED).await;
            this.update(cx, |this, cx| {
                if this.copied == Some((row, which)) {
                    this.copied = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn run_restart(&mut self, row: u32, target: Target, cx: &mut Context<Self>) {
        self.restart = Some((row, Restart::Running));
        cx.notify();
        let task = cx.background_executor().spawn(async move { restart(&System, &target) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.no_agent |= result == Restart::NoAgent;
                if this.restart.as_ref().is_some_and(|(r, _)| *r == row) {
                    this.restart = Some((row, result));
                    cx.notify();
                }
                this.read_states_again(cx);
            })
            .ok();
        })
        .detach();
    }
}

pub(super) fn open_backtrace(e: &Entry, window: &mut Window, cx: &mut gpui::App) {
    let comm = e.get("COREDUMP_COMM").unwrap_or("process").to_string();
    let pid: Option<u32> = e.get("COREDUMP_PID").and_then(|p| p.parse().ok());
    let subtitle = match pid {
        Some(pid) => format!("{comm} · pid {pid}"),
        None => comm,
    };
    let message = model::plain(e.message());
    let t_us = e
        .get("COREDUMP_TIMESTAMP")
        .and_then(|t| t.parse().ok())
        .unwrap_or(e.t_us);
    let (from, text) = match (stack_trace(&message), pid) {
        (Some(trace), _) => ("From the journal entry", Task::ready(Ok(trace.to_string()))),
        (None, Some(pid)) => (
            "From coredumpctl info",
            cx.background_executor().spawn(async move { coredumpctl(pid, t_us) }),
        ),
        (None, None) => (
            "From the journal entry",
            Task::ready(Err("The entry names no process to look up.".into())),
        ),
    };
    let head = Head {
        title: "Backtrace",
        subtitle: format!("{subtitle} · {from}").into(),
        waiting: "Asking coredumpctl for the dump…",
    };
    text_sheet::open(head, text, window, cx);
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::super::testing::{crashing, entries, focus, open, shown};
    use crate::ui::shell::settle;
    use std::collections::BTreeMap;

    use super::*;

    fn entry(fields: &[(&str, &str)]) -> Entry {
        Entry {
            t_us: 0,
            fields: fields
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<BTreeMap<_, _>>(),
        }
    }

    #[test]
    fn a_question_about_an_entry_takes_its_writer_along() {
        let e = entry(&[
            ("_SYSTEMD_UNIT", "bluetooth.service"),
            ("SYSLOG_IDENTIFIER", "bluetoothd"),
            ("_PID", "712"),
        ]);
        let expected = Subject::Entry {
            message: "Failed to set mode".to_owned().into(),
            source: "bluetooth".to_owned().into(),
            unit: Some(("bluetooth.service".into(), false)),
            pid: Some(712),
        };
        assert_eq!(entry_subject(&e, "Failed to set mode", 1000), expected);
        let dumped = entry(&[("_SYSTEMD_UNIT", "systemd-coredump@1.service"), ("COREDUMP_PID", "7")]);
        let Subject::Entry { unit, .. } = entry_subject(&dumped, "dumped core", 1000) else {
            panic!()
        };
        assert_eq!(unit, None, "the handler of the dump is not what crashed");
    }

    #[test]
    fn only_failures_are_offered_a_restart() {
        let failed = entry(&[("UNIT", "keyd.service"), ("_PID", "1")]);
        assert_eq!(
            restart_target(Some(FindingKind::FailedUnit), &failed, 1000),
            Some(Target {
                unit: "keyd.service".into(),
                user: false
            })
        );
        assert!(restart_target(Some(FindingKind::RestartLoop), &failed, 1000).is_some());
        assert_eq!(
            restart_target(None, &failed, 1000),
            None,
            "a unit's ordinary message is not a failure"
        );
        assert_eq!(restart_target(Some(FindingKind::Crash), &failed, 1000), None);
    }

    #[test]
    fn a_user_unit_is_restarted_only_for_its_own_user() {
        let mine = entry(&[
            ("USER_UNIT", "pipewire.service"),
            ("_UID", "1000"),
            ("_COMM", "systemd"),
        ]);
        let target = restart_target(Some(FindingKind::FailedUnit), &mine, 1000).unwrap();
        assert_eq!(target.args(), ["--user", "restart", "--", "pipewire.service"]);
        assert_eq!(restart_target(Some(FindingKind::FailedUnit), &mine, 1001), None);
    }

    #[test]
    fn only_the_service_manager_can_name_a_unit_to_restart() {
        let failed = Some(FindingKind::FailedUnit);
        let forged = entry(&[("UNIT", "sshd.service"), ("_PID", "4242")]);
        assert_eq!(
            restart_target(failed, &forged, 1000),
            None,
            "any local user can log UNIT=; only pid 1 speaks for the system manager"
        );
        let forged_user = entry(&[("USER_UNIT", "pipewire.service"), ("_UID", "1000"), ("_COMM", "bash")]);
        assert_eq!(restart_target(failed, &forged_user, 1000), None);
        let option = entry(&[("UNIT", "--host=attacker"), ("_PID", "1")]);
        assert_eq!(
            restart_target(failed, &option, 1000),
            None,
            "never something systemctl reads as an option"
        );
    }

    #[test]
    fn units_that_take_the_session_down_are_never_offered() {
        for unit in [
            "keyd.service",
            "cups.socket",
            "home.mount",
            "getty@tty2.service",
            "systemd-pcrproduct.service",
        ] {
            assert!(restartable_unit(unit), "{unit}");
        }
        for unit in [
            "user@1000.service",
            "user-runtime-dir@1000.service",
            "session-2.scope",
            "user.slice",
            "graphical.target",
            "gdm.service",
            "sddm.service",
            "lightdm.service",
            "greetd.service",
            "ly@tty2.service",
            "display-manager.service",
            "dbus.service",
            "dbus-:1.2-org.gnome.Nautilus@0.service",
            "getty@.service",
            "-.mount",
            "--host=x.service",
            "a b.service",
            "keyd",
            ".service",
        ] {
            assert!(!restartable_unit(unit), "{unit}");
        }
    }

    struct Fake(Ran);

    impl Runner for Fake {
        fn run(&self, _: &str, _: &[&str]) -> std::io::Result<Ran> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn without_a_polkit_agent_the_restart_says_what_to_run_instead() {
        let target = Target {
            unit: "keyd.service".into(),
            user: false,
        };
        let refused = Fake(Ran {
            ok: false,
            stdout: String::new(),
            stderr: "Failed to restart keyd.service: Interactive authentication required.\n".into(),
        });
        assert_eq!(restart(&refused, &target), Restart::NoAgent);
        assert_eq!(sudo_restart(&target.unit), "sudo systemctl restart keyd.service");
        let denied = Fake(Ran {
            ok: false,
            stdout: String::new(),
            stderr: "Failed to restart keyd.service: Access denied\n".into(),
        });
        assert_eq!(
            restart(&denied, &target),
            Restart::Done(Err("Failed to restart keyd.service: Access denied".into()))
        );
    }

    #[test]
    fn a_system_unit_is_restarted_through_systemd_not_the_user_manager() {
        let target = Target {
            unit: "keyd.service".into(),
            user: false,
        };
        assert_eq!(target.args(), ["restart", "--", "keyd.service"]);
    }

    #[test]
    fn the_journal_trace_starts_at_the_first_thread() {
        let message = "Process 42 (app) of user 1000 dumped core.\n\nModule libc.so.6\nStack trace of thread 42:\n\
                       #0  0x1 raise (libc.so.6 + 0x1)\n\nStack trace of thread 43:\n#0  0x2 poll\n";
        let trace = stack_trace(message).unwrap();
        assert!(trace.starts_with("Stack trace of thread 42:"));
        assert!(trace.ends_with("#0  0x2 poll"), "every thread is kept");
        assert_eq!(stack_trace("Process 42 (app) of user 1000 dumped core."), None);
    }

    #[test]
    fn coredumpctl_picks_the_dump_of_that_pid_near_that_time_and_gives_up() {
        let args = coredumpctl_args(4242, 1_760_000_000_500_000);
        assert_eq!(args[0], "10", "timeout(1) stops it after ten seconds");
        assert_eq!(&args[1..5], ["coredumpctl", "info", "--no-pager", "-1"]);
        assert!(args.contains(&"--since=@1759999880".to_string()));
        assert!(args.contains(&"--until=@1760000120".to_string()));
        assert_eq!(args.last().unwrap(), "4242");
    }

    #[test]
    fn copied_entries_read_like_a_journal_line() {
        assert_eq!(
            text_line("2026-10-15 21:20:50.123", 3, "keyd", "boom"),
            "2026-10-15 21:20:50.123 Error keyd: boom"
        );
        let e = entry(&[("MESSAGE", "boom"), ("_PID", "7")]);
        let json: BTreeMap<String, String> = serde_json::from_str(&fields_json(&e)).unwrap();
        assert_eq!(json["_PID"], "7");
    }

    #[test]
    fn an_entry_leads_to_the_service_it_is_from_or_about_and_to_no_other_users() {
        let of = |fields: &[(&str, &str)]| service_of(&entry(fields), 1000);
        let named = |name: &str, user| Some((name.to_string(), user));
        let ran = [("_PID", "9"), ("_UID", "0"), ("_SYSTEMD_UNIT", "cups.service")];
        assert_eq!(of(&ran), named("cups.service", false));
        let about = [("_PID", "1"), ("UNIT", "cups.service"), ("_SYSTEMD_UNIT", "init.scope")];
        assert_eq!(of(&about), named("cups.service", false));
        let mine = [
            ("_UID", "1000"),
            ("_SYSTEMD_USER_UNIT", "pipewire.service"),
            ("_SYSTEMD_UNIT", "user@1000.service"),
        ];
        assert_eq!(of(&mine), named("pipewire.service", true));
        let theirs = [("_UID", "1001"), ("_SYSTEMD_USER_UNIT", "pipewire.service")];
        assert_eq!(of(&theirs), None);
        assert_eq!(of(&[("_SYSTEMD_UNIT", "session-1.scope")]), None);
    }

    #[gpui::test]
    fn the_letter_keys_work_the_log_and_stay_letters_in_a_field(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        focus(&logs, cx);
        let at = |cx: &mut VisualTestContext| logs.read_with(cx, |l, _| l.selected);

        cx.simulate_keystrokes("n");
        assert_eq!(at(cx), Some(0), "with nothing chosen it starts at the first error");
        cx.simulate_keystrokes("n");
        assert_eq!(at(cx), Some(4), "ordinary lines are stepped over");
        cx.simulate_keystrokes("shift-n");
        assert_eq!(at(cx), Some(0));

        let follows = logs.read_with(cx, |l, _| l.follow);
        cx.simulate_keystrokes("ctrl-f alt-f super-f");
        focus(&logs, cx);
        assert_eq!(
            logs.read_with(cx, |l, _| l.follow),
            follows,
            "a chord is not the letter"
        );
        cx.simulate_keystrokes("f");
        assert_eq!(logs.read_with(cx, |l, _| l.follow), !follows);

        cx.simulate_keystrokes("o");
        assert_eq!(shown(&logs, cx), 7, "only the app of the chosen line");
        logs.update(cx, |l, cx| l.edit(String::new(), cx));
        shown(&logs, cx);
        focus(&logs, cx);
        cx.simulate_keystrokes("home x");
        assert_eq!(shown(&logs, cx), 5, "all but that app");

        focus(&logs, cx);
        cx.simulate_keystrokes("t");
        settle(cx);
        assert!(logs.read_with(cx, |l, _| l.picker_open));
        cx.simulate_keystrokes("escape");
        settle(cx);

        let before = logs.read_with(cx, |l, _| (l.follow, l.selected));
        cx.update(|window, cx| {
            let input = logs.read(cx).input.clone().unwrap();
            gpui::Focusable::focus_handle(input.read(cx), cx).focus(window, cx);
        });
        cx.run_until_parked();
        cx.simulate_input("fnNxomt[]b");
        logs.read_with(cx, |l, cx| {
            assert!(l.input.as_ref().unwrap().read(cx).value().ends_with("fnNxomt[]b"));
            assert_eq!((l.follow, l.selected, l.picker_open), (before.0, before.1, false));
        });
    }

    #[gpui::test]
    fn the_brackets_walk_the_findings_and_stop_at_the_ends(cx: &mut TestAppContext) {
        let (logs, cx) = open(crashing(), cx);
        shown(&logs, cx);
        focus(&logs, cx);
        let cards: Vec<_> = logs.read_with(cx, |l, _| l.view.cards.iter().map(|c| c.members.clone()).collect());
        assert!(cards.len() >= 2, "{cards:?}");
        let last = cards.len() - 1;
        let mut press = |key: &str| {
            cx.simulate_keystrokes(key);
            shown(&logs, cx);
            logs.read_with(cx, |l, _| l.controls.finding.clone())
        };
        assert_eq!(press("["), Some(cards[last].clone()), "from none, back is the last");
        assert_eq!(press("]"), Some(cards[last].clone()), "it stops at the end");
        for _ in 0..last {
            press("[");
        }
        assert_eq!(press("["), Some(cards[0].clone()), "and at the start");
        logs.update(cx, |l, cx| l.set_finding(None, cx));
        shown(&logs, cx);
        focus(&logs, cx);
        let mut press = |key: &str| {
            cx.simulate_keystrokes(key);
            shown(&logs, cx);
            logs.read_with(cx, |l, _| l.controls.finding.clone())
        };
        assert_eq!(press("]"), Some(cards[0].clone()));
        assert_eq!(press("]"), Some(cards[1].clone()));
        assert_eq!(press("["), Some(cards[0].clone()));
    }
}
