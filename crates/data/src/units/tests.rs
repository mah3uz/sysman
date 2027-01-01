use std::io;
use std::sync::{Arc, Mutex};

use zbus::zvariant::Value;

use super::bus::{unit_name, unit_path};
use super::*;
use crate::systemd::Ran;

const WAIT: Duration = Duration::from_secs(5);

type Sink = Box<dyn Fn(Signal) -> bool + Send + Sync>;

#[derive(Default)]
struct Machine {
    units: Vec<Listed>,
    files: Vec<(String, String)>,
    props: HashMap<String, Result<Props, ReadError>>,
    sink: Option<Sink>,
    lists: usize,
    reads: Vec<String>,
    holds_session: bool,
    dropped: bool,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Machine>>);

impl Fake {
    fn connect(&self) -> Connect {
        let fake = self.clone();
        Box::new(move || Ok(Box::new(fake) as Box<dyn Manager>))
    }

    fn set<R>(&self, f: impl FnOnce(&mut Machine) -> R) -> R {
        f(&mut self.0.lock().unwrap())
    }

    fn signal(&self, signal: Signal) {
        self.set(|m| m.sink.as_ref().unwrap()(signal));
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        // two owners means this is the worker's clone going: the test holds the other
        if let Ok(mut m) = self.0.lock()
            && Arc::strong_count(&self.0) == 2
        {
            m.dropped = true;
        }
    }
}

impl Manager for Fake {
    fn watch(&self, sink: Sink) -> Result<(), String> {
        self.set(|m| m.sink = Some(sink));
        Ok(())
    }

    fn list_units(&self) -> Result<Vec<Listed>, String> {
        Ok(self.set(|m| {
            m.lists += 1;
            m.units.clone()
        }))
    }

    fn list_unit_files(&self) -> Result<Vec<(String, String)>, String> {
        Ok(self.set(|m| m.files.clone()))
    }

    fn properties(&self, name: &str) -> Result<Props, ReadError> {
        self.set(|m| {
            m.reads.push(name.to_owned());
            match m.props.get(name) {
                Some(Ok(props)) => Ok(props.iter().map(|(k, v)| (k.clone(), v.try_clone().unwrap())).collect()),
                Some(Err(e)) => Err(e.clone()),
                None => Ok(Props::new()),
            }
        })
    }

    fn holds_session(&self, _: &str) -> Result<bool, String> {
        Ok(self.set(|m| m.holds_session))
    }
}

fn row(name: &str, active: &str, sub: &str) -> Listed {
    Listed {
        name: name.into(),
        description: format!("{name} description"),
        load: "loaded".into(),
        active: active.into(),
        sub: sub.into(),
    }
}

fn props<const N: usize>(values: [(&str, Value<'_>); N]) -> Props {
    values
        .into_iter()
        .map(|(k, v)| (k.to_string(), OwnedValue::try_from(v).unwrap()))
        .collect()
}

fn no_user() -> Connect {
    Box::new(|| Err("There is no user service manager on the bus.".into()))
}

struct Watched {
    _handle: Handle,
    events: Receiver<Event>,
    units: Units,
}

impl Watched {
    fn new(fake: &Fake) -> Self {
        let (handle, events) = subscribe_with(fake.connect(), no_user());
        Self {
            _handle: handle,
            events,
            units: Units::default(),
        }
    }

    fn until(&mut self, done: impl Fn(&Units) -> bool) {
        while !done(&self.units) {
            let event = self.events.recv_timeout(WAIT).expect("the event never came");
            self.units.apply(event);
        }
    }

    fn unit(&self, name: &str) -> &Unit {
        self.units
            .get(&Id {
                name: name.into(),
                user: false,
            })
            .unwrap()
    }

    fn names(&self) -> Vec<&str> {
        self.units.ordered().iter().map(|u| u.name.as_str()).collect()
    }
}

fn read(units: &Units, name: &str) -> bool {
    units
        .get(&Id {
            name: name.into(),
            user: false,
        })
        .is_some_and(|u| u.details == Details::Read)
}

#[test]
fn failed_units_come_first_and_their_details_are_read_unasked() {
    let fake = Fake::default();
    fake.set(|m| {
        m.units = vec![
            row("a-idle.service", "inactive", "dead"),
            row("b-run.service", "active", "running"),
            row("c-start.service", "activating", "start"),
            row("d-bad.service", "failed", "failed"),
            row("e-done.service", "active", "exited"),
        ];
        m.props.insert(
            "d-bad.service".into(),
            Ok(props([
                ("Result", "exit-code".into()),
                ("ExecMainCode", 1i32.into()),
                ("ExecMainStatus", 3i32.into()),
                ("InactiveEnterTimestamp", 42u64.into()),
            ])),
        );
    });
    let mut w = Watched::new(&fake);
    w.until(|u| read(u, "d-bad.service"));
    assert_eq!(
        w.names(),
        [
            "d-bad.service",
            "c-start.service",
            "b-run.service",
            "e-done.service",
            "a-idle.service"
        ]
    );
    let bad = w.unit("d-bad.service");
    assert_eq!(bad.exit, Some(Exit { code: 1, status: 3 }));
    assert_eq!((bad.result.as_deref(), bad.since), (Some("exit-code"), Some(42)));
    assert_eq!(
        fake.set(|m| m.reads.clone()),
        ["d-bad.service"],
        "only failed and visible units are read"
    );
}

#[test]
fn masked_files_are_listed_and_instances_take_their_templates_state() {
    let fake = Fake::default();
    fake.set(|m| {
        m.units = vec![row("getty@tty1.service", "active", "running")];
        m.files = vec![
            ("/usr/lib/systemd/system/getty@.service".into(), "enabled".into()),
            ("/etc/systemd/system/sleep.target".into(), "masked".into()),
            ("/etc/systemd/system/dbus.service".into(), "alias".into()),
        ];
    });
    let mut w = Watched::new(&fake);
    w.until(|u| matches!(u.system, State::Ready { .. }));
    assert_eq!(w.names(), ["getty@tty1.service", "sleep.target"]);
    assert_eq!(w.unit("getty@tty1.service").file_state.as_deref(), Some("enabled"));
    let masked = w.unit("sleep.target");
    assert_eq!((masked.load.as_str(), masked.active.as_str()), ("masked", "inactive"));
    assert_eq!(
        fake.set(|m| m.reads.len()),
        0,
        "reading a unit that is not loaded would load it"
    );
}

#[test]
fn an_instances_own_file_state_is_kept_over_its_templates() {
    let fake = Fake::default();
    fake.set(|m| {
        m.units = vec![row("serial-getty@ttyS0.service", "active", "running")];
        m.files = vec![(
            "/usr/lib/systemd/system/serial-getty@.service".into(),
            "indirect".into(),
        )];
        m.props.insert(
            "serial-getty@ttyS0.service".into(),
            Ok(props([("UnitFileState", "enabled-runtime".into())])),
        );
    });
    let mut w = Watched::new(&fake);
    w.until(|u| matches!(u.system, State::Ready { .. }));
    w._handle.visible(&[Id {
        name: "serial-getty@ttyS0.service".into(),
        user: false,
    }]);
    w.until(|u| read(u, "serial-getty@ttyS0.service"));
    fake.set(|m| m.units.push(row("other.service", "inactive", "dead")));
    fake.signal(Signal::Units);
    w.until(|u| u.ordered().len() == 2);
    assert_eq!(
        w.unit("serial-getty@ttyS0.service").file_state.as_deref(),
        Some("enabled-runtime"),
        "a later list must not put the template's state back"
    );
}

#[test]
fn a_unit_that_vanishes_before_its_details_are_read_is_skipped() {
    let fake = Fake::default();
    fake.set(|m| {
        m.units = vec![
            row("gone.service", "failed", "failed"),
            row("kept.service", "failed", "failed"),
        ];
        m.props.insert("gone.service".into(), Err(ReadError::Gone));
    });
    let mut w = Watched::new(&fake);
    w.until(|u| read(u, "kept.service"));
    assert!(!matches!(w.unit("gone.service").details, Details::Unreadable(_)));
    fake.set(|m| m.units.remove(0));
    w.until(|u| u.ordered().len() == 1);
    assert_eq!(fake.set(|m| m.reads.len()), 2, "a vanished unit is not asked for again");
}

#[test]
fn an_unanswered_read_says_so_and_does_not_wait_out_the_rest_of_the_batch() {
    let fake = Fake::default();
    fake.set(|m| {
        m.units = vec![
            row("a.service", "failed", "failed"),
            row("b.service", "failed", "failed"),
        ];
        m.props
            .insert("a.service".into(), Err(ReadError::Failed("slow".into())));
    });
    let mut w = Watched::new(&fake);
    let unreadable = Details::Unreadable("slow".into());
    w.until(|u| u.ordered().len() == 2 && u.ordered().iter().all(|u| u.details == unreadable));
    assert_eq!(fake.set(|m| m.reads.clone()), ["a.service"]);
}

#[test]
fn a_property_signal_moves_a_failing_unit_up_and_reads_it_again() {
    let fake = Fake::default();
    fake.set(|m| {
        m.units = vec![
            row("a.service", "active", "running"),
            row("z.service", "active", "running"),
        ];
    });
    let mut w = Watched::new(&fake);
    w.until(|u| matches!(u.system, State::Ready { .. }));
    fake.set(|m| m.units[1] = row("z.service", "failed", "failed"));
    fake.signal(Signal::Properties {
        name: "z.service".into(),
        props: props([("ActiveState", "failed".into()), ("SubState", "failed".into())]),
    });
    w.until(|u| read(u, "z.service"));
    assert_eq!(w.names(), ["z.service", "a.service"]);
    assert_eq!(fake.set(|m| m.lists), 1, "a property change needs no new list");
}

#[test]
fn a_reload_storm_is_listed_once_it_is_over() {
    let fake = Fake::default();
    fake.set(|m| m.units = vec![row("a.service", "active", "running")]);
    let mut w = Watched::new(&fake);
    w.until(|u| matches!(u.system, State::Ready { .. }));
    fake.signal(Signal::Reloading(true));
    for _ in 0..500 {
        fake.signal(Signal::Units);
    }
    thread::sleep(RELIST_EVERY * 2);
    assert_eq!(fake.set(|m| m.lists), 1, "nothing is listed in the middle of a reload");
    fake.set(|m| m.units.push(row("b.service", "active", "running")));
    fake.signal(Signal::Reloading(false));
    w.until(|u| u.ordered().len() == 2);
    for _ in 0..500 {
        fake.signal(Signal::Units);
    }
    thread::sleep(RELIST_EVERY * 2);
    let lists = fake.set(|m| m.lists);
    assert!(lists <= 4, "{lists} lists for a thousand signals");
}

#[test]
fn a_missing_user_manager_gives_its_reason_and_leaves_the_system_one_working() {
    let fake = Fake::default();
    fake.set(|m| m.units = vec![row("a.service", "active", "running")]);
    let mut w = Watched::new(&fake);
    w.until(|u| matches!(u.system, State::Ready { .. }) && matches!(u.user, State::Unavailable(_)));
    assert_eq!(
        w.units.user,
        State::Unavailable("There is no user service manager on the bus.".into())
    );
    assert_eq!(w.names(), ["a.service"]);
}

#[test]
fn dropping_the_handle_stops_the_thread_and_lets_the_bus_go() {
    let fake = Fake::default();
    let w = Watched::new(&fake);
    let events = w.events;
    drop(w._handle);
    loop {
        match events.recv_timeout(WAIT) {
            Ok(_) => continue,
            Err(e) => {
                assert_eq!(e, RecvTimeoutError::Disconnected, "both threads end");
                break;
            }
        }
    }
    assert!(fake.set(|m| m.dropped));
}

#[test]
fn not_set_values_are_absent_and_a_partial_signal_keeps_the_rest() {
    let mut unit = Unit::new("a.service", false);
    apply(
        &mut unit,
        &props([("MemoryCurrent", 7u64.into()), ("MainPID", 9u32.into())]),
    );
    apply(
        &mut unit,
        &props([
            ("CPUUsageNSec", u64::MAX.into()),
            ("TasksCurrent", u64::MAX.into()),
            ("InvocationID", vec![0u8; 16].into()),
        ]),
    );
    assert_eq!((unit.memory, unit.main_pid), (Some(7), Some(9)));
    assert_eq!((unit.cpu_ns, unit.tasks, unit.invocation.clone()), (None, None, None));
    apply(
        &mut unit,
        &props([
            ("MemoryCurrent", u64::MAX.into()),
            ("MainPID", 0u32.into()),
            ("InvocationID", vec![0xabu8, 1].into()),
        ]),
    );
    assert_eq!((unit.memory, unit.main_pid), (None, None));
    assert_eq!(unit.invocation.as_deref(), Some("ab01"));
}

#[test]
fn object_paths_round_trip_the_way_systemd_escapes_them() {
    let path = unit_path("0-a@b\\x2d.service");
    assert_eq!(path, "/org/freedesktop/systemd1/unit/_30_2da_40b_5cx2d_2eservice");
    assert_eq!(unit_name(&path).as_deref(), Some("0-a@b\\x2d.service"));
}

struct Systemctl {
    answer: Ran,
    calls: Mutex<Vec<String>>,
}

impl Runner for Systemctl {
    fn run(&self, _: &str, args: &[&str]) -> io::Result<Ran> {
        self.calls.lock().unwrap().push(args.join(" "));
        Ok(self.answer.clone())
    }
}

fn systemctl(ok: bool, stderr: &str) -> Systemctl {
    Systemctl {
        answer: Ran {
            ok,
            stdout: String::new(),
            stderr: stderr.into(),
        },
        calls: Mutex::default(),
    }
}

fn id(name: &str, user: bool) -> Id {
    Id {
        name: name.into(),
        user,
    }
}

#[test]
fn nothing_that_would_end_the_desktop_session_is_stopped() {
    let runner = systemctl(true, "");
    let fake = Fake::default();
    for name in ["gdm.service", "user@1000.service", "graphical.target"] {
        let refused = act_with(&runner, fake.connect(), Verb::Stop, &id(name, false));
        assert_eq!(refused, Err(ActError::Protected), "{name}");
    }
    fake.set(|m| m.holds_session = true);
    for verb in [Verb::Stop, Verb::Restart, Verb::Disable] {
        let refused = act_with(&runner, fake.connect(), verb, &id("compositor.service", true));
        assert_eq!(refused, Err(ActError::Protected));
    }
    let unchecked = act_with(&runner, no_user(), Verb::Stop, &id("a.service", true));
    assert!(matches!(unchecked, Err(ActError::Failed(_))), "unknown is not safe");
    assert!(runner.calls.lock().unwrap().is_empty());

    assert_eq!(
        act_with(&runner, fake.connect(), Verb::ResetFailed, &id("gdm.service", false)),
        Ok(())
    );
    fake.set(|m| m.holds_session = false);
    assert_eq!(
        act_with(&runner, fake.connect(), Verb::Stop, &id("a.timer", true)),
        Ok(())
    );
    assert_eq!(
        *runner.calls.lock().unwrap(),
        ["reset-failed -- gdm.service", "--user stop -- a.timer"]
    );
}

#[test]
fn without_a_polkit_agent_the_action_says_what_to_run_and_other_errors_are_systemctls() {
    let fake = Fake::default();
    let no_agent = systemctl(
        false,
        "Failed to start a.service: Interactive authentication required.\n",
    );
    assert_eq!(
        act_with(&no_agent, fake.connect(), Verb::Start, &id("a\\x2db.service", false)),
        Err(ActError::NoAgent {
            command: "sudo systemctl start 'a\\x2db.service'".into()
        })
    );
    let denied = systemctl(false, "Failed to reload a.service: Access denied\n");
    assert_eq!(
        act_with(&denied, fake.connect(), Verb::Reload, &id("a.service", false)),
        Err(ActError::Failed("Failed to reload a.service: Access denied".into()))
    );
}

#[test]
fn a_paused_unit_of_the_users_own_goes_on_before_it_is_stopped_and_others_say_they_are_paused() {
    let fake = Fake::default();
    let freezer = |name: &str, state: &str| {
        let props = props([("FreezerState", Value::from(state))]);
        fake.set(|m| m.props.insert(name.into(), Ok(props)));
    };
    freezer("a.service", "frozen");
    let runner = systemctl(true, "");
    for verb in [Verb::Stop, Verb::Restart] {
        assert_eq!(act_with(&runner, fake.connect(), verb, &id("a.service", true)), Ok(()));
    }
    assert_eq!(
        std::mem::take(&mut *runner.calls.lock().unwrap()),
        [
            "--user thaw -- a.service",
            "--user stop -- a.service",
            "--user thaw -- a.service",
            "--user restart -- a.service"
        ]
    );

    let paused = Err(ActError::Failed(
        "It is paused. It has to go on before you can stop it.".into(),
    ));
    assert_eq!(
        act_with(&runner, fake.connect(), Verb::Stop, &id("a.service", false)),
        paused
    );
    freezer("a.service", "frozen-by-parent");
    assert_eq!(
        act_with(&runner, fake.connect(), Verb::Stop, &id("a.service", true)),
        paused
    );
    assert!(runner.calls.lock().unwrap().is_empty(), "nothing it would only refuse");

    freezer("a.service", "frozen");
    let held = systemctl(false, "Failed to thaw unit a.service: no\n");
    assert_eq!(
        act_with(&held, fake.connect(), Verb::Stop, &id("a.service", true)),
        Err(ActError::Failed(
            "It is paused and could not be continued: Failed to thaw unit a.service: no".into()
        ))
    );
    assert_eq!(*held.calls.lock().unwrap(), ["--user thaw -- a.service"]);
}

#[test]
fn nothing_that_switches_the_machine_off_can_be_started() {
    for name in [
        "poweroff.target",
        "graphical.target",
        "systemd-poweroff.service",
        "systemd-soft-reboot.service",
        "systemd-suspend-then-hibernate.service",
        "systemd-hybrid-sleep.service",
        "systemd-factory-reset-reboot.service",
        "systemd-sysupdate-reboot.timer",
        "rescue.service",
    ] {
        assert!(!offered(Verb::Start, name) && !offered(Verb::Restart, name), "{name}");
    }
    for name in ["sshd.service", "man-db.timer", "cups.socket", "getty@tty2.service"] {
        assert!(offered(Verb::Start, name), "{name}");
    }
    assert!(
        offered(Verb::Enable, "nvidia-suspend.service"),
        "enabling does not start it"
    );
}

#[test]
fn a_command_that_stands_as_a_description_loses_its_password() {
    let shown = |name, text: &str| described(name, text.into());
    let typed = "/usr/bin/mysql --password=hunter2 shop";
    for (name, text) in [
        ("run-p1-i2.scope", typed.to_owned()),
        ("backup.service", format!("[systemd-run] {typed}")),
    ] {
        let said = shown(name, &text);
        assert!(!said.contains("hunter2") && said.contains("mysql"), "{said}");
    }
    assert_eq!(shown("a.service", "Password = prompts"), "Password = prompts");
}
