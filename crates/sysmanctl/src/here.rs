use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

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

/// Some programs start this one with an almost empty environment.
///
/// # Safety
/// No other thread may be running.
pub unsafe fn restore_environment() {
    let uid = rustix::process::getuid().as_raw();
    let found = missing(
        |name| std::env::var_os(name),
        uid,
        Path::new("/run/user"),
        std::env::home_dir(),
    );
    for (name, value) in found {
        // SAFETY: the caller has no other thread.
        unsafe { std::env::set_var(name, value) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
