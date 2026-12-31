use std::process::{Command, Output, Stdio};

fn run(args: &[&str]) -> Output {
    let home = tempfile::tempdir().unwrap();
    Command::new(env!("CARGO_BIN_EXE_sysmanctl"))
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_RUNTIME_DIR", home.path().join("run"))
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn a_bare_session_without_a_collector_still_gets_an_answer_and_is_told_what_is_missing() {
    let out = run(&["about"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("Kernel: "), "{text}");
    assert!(text.contains("Collector: not running"), "{text}");
}

#[test]
fn an_empty_environment_still_finds_the_users_own_folders() {
    let out = Command::new(env!("CARGO_BIN_EXE_sysmanctl"))
        .arg("about")
        .env_clear()
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{text}");
    let uid = rustix::process::getuid().as_raw();
    if std::path::Path::new(&format!("/run/user/{uid}")).is_dir() {
        assert!(!text.contains("XDG_RUNTIME_DIR is not set"), "{text}");
    }
}

#[test]
fn what_is_not_known_ends_with_2_and_one_sentence() {
    for args in [
        &["reboot"][..],
        &["now", "--fix"],
        &["changes", "--since", "soon"],
        &["logs", "untt:sshd"],
        &["mcp", "--json"],
    ] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        assert_eq!(String::from_utf8_lossy(&out.stderr).lines().count(), 1, "{args:?}");
    }
}

#[test]
fn a_reader_that_stops_early_is_no_error() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sysmanctl"))
        .arg("--help")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
}
