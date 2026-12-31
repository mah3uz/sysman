use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sysman_data::socket::connect;

pub const LIMITED: &str = "This runs in a sandbox: programs of the rest of the computer, its services, its log \
                           and the collector can't be seen from here, or only in part.";
pub const REFUSED: &str = "not allowed from here";
pub const UNITS_UNSEEN: &str = "which unit runs a program cannot be seen from here";

/// To take a connection; what is asked on it has a limit of its own.
pub const COLLECTOR_TAKES: Duration = Duration::from_secs(2);
// a refusal comes at once, whatever else is wrong with the socket
const REFUSAL_TAKES: Duration = Duration::from_millis(100);

/// What keeps this program from seeing the whole computer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Here {
    pub limited: bool,
    pub own_processes: bool,
    pub collector_refused: bool,
    pub system_bus_refused: bool,
    pub session_bus_refused: bool,
}

const INITS: [&str; 12] = [
    "systemd",
    "init",
    "openrc-init",
    "runit",
    "runit-init",
    "s6-svscan",
    "dinit",
    "shepherd",
    "finit",
    "initng",
    "sinit",
    "minit",
];

#[derive(Default)]
struct Seen {
    pid1: Option<String>,
    pid2: Option<String>,
    container: bool,
    refused: [bool; 3],
}

fn judge(seen: &Seen) -> Here {
    // the kernel's own thread is process 2 only where all processes are seen; an unreadable process 1 is hidepid
    let own_processes =
        seen.pid2.as_deref() != Some("kthreadd") && seen.pid1.as_deref().is_some_and(|init| !INITS.contains(&init));
    let [collector_refused, system_bus_refused, session_bus_refused] = seen.refused;
    Here {
        limited: own_processes || seen.container || seen.refused.contains(&true),
        own_processes,
        collector_refused,
        system_bus_refused,
        session_bus_refused,
    }
}

fn refused(socket: &Path) -> bool {
    connect(socket, REFUSAL_TAKES).is_err_and(|e| e.kind() == ErrorKind::PermissionDenied)
}

/// Another user's folder refuses anyone else, sandbox or not.
fn refused_own(socket: &Path) -> bool {
    let uid = rustix::process::getuid().as_raw();
    let own = socket
        .parent()
        .is_some_and(|dir| fs::metadata(dir).is_ok_and(|m| m.uid() == uid));
    own && refused(socket)
}

pub fn look() -> Here {
    let comm = |pid: u32| {
        let comm = fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        Some(comm.trim().to_owned())
    };
    let marks = [
        "/.dockerenv",
        "/run/.containerenv",
        "/run/systemd/container",
        "/.flatpak-info",
    ];
    let session = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().and_then(|address| {
        let path = address.strip_prefix("unix:path=")?;
        Some(PathBuf::from(path.split([',', ';']).next()?))
    });
    judge(&Seen {
        pid1: comm(1),
        pid2: comm(2),
        container: std::env::var_os("container").is_some() || marks.iter().any(|m| Path::new(m).exists()),
        refused: [
            sysman_config::socket_path().is_some_and(|p| refused_own(&p)),
            refused(Path::new("/run/dbus/system_bus_socket")),
            session.is_some_and(|p| refused_own(&p)),
        ],
    })
}

fn missing(
    set: impl Fn(&str) -> Option<OsString>,
    uid: u32,
    run_user: &Path,
    home: Option<PathBuf>,
) -> Vec<(&'static str, OsString)> {
    let set = |name: &str| set(name).filter(|v| !v.is_empty());
    let mut out = Vec::new();
    if set("HOME").is_none()
        && let Some(home) = home
    {
        out.push(("HOME", home.into()));
    }
    let runtime = match set("XDG_RUNTIME_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => {
            let dir = run_user.join(uid.to_string());
            if !fs::metadata(&dir).is_ok_and(|m| m.is_dir() && m.uid() == uid) {
                return out;
            }
            out.push(("XDG_RUNTIME_DIR", dir.clone().into()));
            dir
        }
    };
    let bus = runtime.join("bus");
    if set("DBUS_SESSION_BUS_ADDRESS").is_none() && bus.exists() {
        let mut address = OsString::from("unix:path=");
        address.push(bus);
        out.push(("DBUS_SESSION_BUS_ADDRESS", address));
    }
    out
}

/// Some programs start this one with an almost empty environment; what can be found out again.
pub fn missing_variables() -> Vec<(&'static str, OsString)> {
    let uid = rustix::process::getuid().as_raw();
    missing(
        |name| std::env::var_os(name),
        uid,
        Path::new("/run/user"),
        std::env::home_dir(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(pid1: &str, pid2: &str) -> Seen {
        let comm = |c: &str| (!c.is_empty()).then(|| c.to_owned());
        Seen {
            pid1: comm(pid1),
            pid2: comm(pid2),
            ..Seen::default()
        }
    }

    #[test]
    fn a_normal_system_with_any_init_is_not_called_a_sandbox() {
        // an agent told so for nothing would stop trusting every answer
        for (pid1, pid2) in [
            ("systemd", "kthreadd"),
            ("init", "kthreadd"),
            ("runit", "kthreadd"),
            ("an-init-nobody-listed", "kthreadd"),
            ("init", "init(Ubuntu)"),
            ("", ""),
        ] {
            assert!(!judge(&seen(pid1, pid2)).limited, "{pid1} {pid2}");
        }
    }

    #[test]
    fn own_processes_container_marks_and_refused_sockets_are_each_enough() {
        // without this an agent believes that nothing else runs
        for (pid1, pid2) in [("bwrap", ""), ("sh", ""), ("sysmanctl", "sh"), ("bash", "ps")] {
            assert!(judge(&seen(pid1, pid2)).limited, "{pid1} {pid2}");
        }
        let toolbox = Seen {
            container: true,
            ..seen("systemd", "kthreadd")
        };
        assert!(judge(&toolbox).limited);
        let blocked = Seen {
            refused: [true, false, false],
            ..seen("systemd", "kthreadd")
        };
        let here = judge(&blocked);
        assert!(here.limited && here.collector_refused && !here.system_bus_refused);
    }

    #[test]
    fn a_socket_that_may_not_be_opened_is_refused_and_a_missing_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s");
        assert!(!refused_own(&path));
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        assert!(!refused_own(&path));
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
        // root may open anything
        assert_eq!(refused_own(&path), !rustix::process::getuid().is_root());
    }

    #[test]
    fn an_empty_environment_is_filled_in_only_from_folders_that_are_the_users_own() {
        let run = tempfile::tempdir().unwrap();
        let uid = rustix::process::getuid().as_raw();
        let own = run.path().join(uid.to_string());
        let home = || Some(PathBuf::from("/home/made-up"));
        assert_eq!(
            missing(|_| None, uid, run.path(), home()),
            [("HOME", "/home/made-up".into())]
        );
        fs::create_dir(&own).unwrap();
        fs::write(own.join("bus"), "").unwrap();
        let address = OsString::from(format!("unix:path={}", own.join("bus").display()));
        assert_eq!(
            missing(|_| None, uid, run.path(), None),
            [
                ("XDG_RUNTIME_DIR", own.clone().into()),
                ("DBUS_SESSION_BUS_ADDRESS", address)
            ]
        );
        fs::create_dir(run.path().join((uid + 1).to_string())).unwrap();
        assert_eq!(
            missing(|_| None, uid + 1, run.path(), None),
            [],
            "a folder of that name that another user owns"
        );
        let set = |_: &str| Some(OsString::from("/kept"));
        assert_eq!(missing(set, uid, run.path(), home()), []);
    }
}
