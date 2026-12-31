use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use jiff::civil::date;

use super::*;

/// Answers a command by its program and arguments, as recorded from the tools' documented formats.
struct Recorded(Vec<(&'static str, &'static str)>);

impl Runner for Recorded {
    fn run(&self, program: &str, args: &[&str]) -> io::Result<Ran> {
        let line = format!("{program} {}", args.join(" "));
        let found = self.0.iter().find(|(start, _)| line.contains(start));
        Ok(Ran {
            ok: found.is_some(),
            stdout: found.map_or_else(String::new, |f| f.1.to_owned()),
            stderr: String::new(),
        })
    }
}

fn put(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn ask(root: &Path, runner: &dyn Runner, target: &Target) -> About {
    let env = Env {
        root,
        runner,
        data_dirs: vec![PathBuf::from("/usr/share")],
        user_units: root.join("home/me/.config/systemd/user"),
        today: date(2026, 12, 31),
    };
    env.about(target)
}

fn process(exe: &str, cmdline: &str) -> Target {
    Target::Process {
        pid: 7,
        comm: "x".into(),
        exe: Some(exe.into()),
        cmdline: cmdline.into(),
        kernel: false,
    }
}

fn run(root: &Path, exe: &str) -> About {
    ask(root, &Recorded(vec![]), &process(exe, exe))
}

fn pac(root: &Path, name: &str, extra: &str, files: &[&str]) {
    let dir = format!("var/lib/pacman/local/{name}-1.0-1");
    put(
        root,
        &format!("{dir}/desc"),
        &format!("%NAME%\n{name}\n\n%VERSION%\n1.0-1\n\n%DESC%\nThe {name} thing\n\n{extra}"),
    );
    put(
        root,
        &format!("{dir}/files"),
        &format!("%FILES%\n{}\n", files.join("\n")),
    );
    for file in files {
        put(root, file, "");
    }
}

fn arch() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    pac(root, "base", "%DEPENDS%\nbash\n", &[]);
    pac(
        root,
        "bash",
        "%DEPENDS%\nreadline>=8\n\n%PROVIDES%\nsh\n",
        &["usr/bin/bash"],
    );
    pac(root, "readline", "%REASON%\n1\n", &["usr/lib/libreadline.so"]);
    pac(root, "htop", "", &["usr/bin/htop"]);
    pac(root, "lsof", "%REASON%\n1\n", &["usr/bin/lsof"]);
    pac(
        root,
        "tool",
        "%DEPENDS%\nlibfoo.so=1-64\n\n%OPTDEPENDS%\nlsof: to list files\n",
        &["usr/bin/tool"],
    );
    pac(
        root,
        "foo",
        "%REASON%\n1\n\n%PROVIDES%\nlibfoo.so=1-64\n",
        &["usr/bin/foo"],
    );
    put(
        root,
        "var/log/pacman.log",
        "[2025-01-02T10:00:00+0000] [ALPM] installed htop (1.0-1)\n\
         [2025-02-02T10:00:00+0000] [ALPM] removed htop (1.0-1)\n\
         [2026-03-03T10:00:00+0000] [ALPM] installed htop (1.0-1)\n\
         [2026-09-09T10:00:00+0000] [ALPM] upgraded htop (1.0-1 -> 1.1-1)\n",
    );
    dir
}

#[test]
fn what_the_base_system_needs_is_said_to_be_part_of_it() {
    let dir = arch();
    for exe in ["/usr/bin/bash", "/usr/lib/libreadline.so"] {
        let about = run(dir.path(), exe);
        assert!(about.answer.starts_with("Part of the base system."), "{}", about.answer);
    }
    assert!(!run(dir.path(), "/usr/bin/htop").answer.contains("base system"));
}

#[test]
fn a_need_through_a_provided_name_is_not_missed() {
    let dir = arch();
    let answer = run(dir.path(), "/usr/bin/foo").answer;
    assert!(answer.contains("1 installed package needs it: tool."), "{answer}");
}

#[test]
fn an_optional_use_is_said_beside_no_requirement() {
    let dir = arch();
    let answer = run(dir.path(), "/usr/bin/lsof").answer;
    assert!(
        answer.contains("No other installed package asks for it. You may still use it yourself. tool can use it"),
        "{answer}"
    );
}

#[test]
fn the_date_is_the_first_install_not_the_last_update() {
    let dir = arch();
    let about = run(dir.path(), "/usr/bin/htop");
    assert_eq!(about.package.as_deref(), Some("htop 1.0-1: The htop thing"));
    assert_eq!(
        about.answer,
        "You, or whoever set up this computer, installed it on 3 March. No other installed package asks for it. You may still use it yourself."
    );
}

#[test]
fn an_unreadable_record_never_reads_as_nothing_needs_it() {
    let dir = arch();
    fs::create_dir_all(dir.path().join("var/lib/pacman/local/broken-1-1/desc")).unwrap();
    let answer = run(dir.path(), "/usr/bin/htop").answer;
    assert!(answer.starts_with("What needs it couldn't be checked"), "{answer}");
}

#[test]
fn a_file_no_package_ships_is_a_fact_with_its_folder() {
    let dir = arch();
    put(dir.path(), "opt/mine/run", "");
    let answer = run(dir.path(), "/opt/mine/run").answer;
    assert!(
        answer.starts_with("Not from a package: it is in /opt/mine."),
        "{answer}"
    );
}

#[test]
fn a_replaced_or_deleted_file_is_said() {
    let dir = arch();
    let about = run(dir.path(), "/usr/bin/htop (deleted)");
    assert!(about.notes[0].starts_with("Its file was replaced"));
    assert!(about.package.is_some());
    assert_eq!(
        run(dir.path(), "/usr/bin/gone (deleted)").notes,
        ["Its file was deleted after it started."]
    );
}

#[test]
fn an_interpreter_is_answered_about_its_script() {
    let dir = arch();
    let about = ask(
        dir.path(),
        &Recorded(vec![]),
        &process("/usr/bin/bash", "/usr/bin/bash -e /usr/bin/tool --x"),
    );
    // -e is the shell's flag here, so nothing is taken for a script
    assert!(about.package.unwrap().starts_with("bash"));
    let about = ask(
        dir.path(),
        &Recorded(vec![]),
        &process("/usr/bin/bash", "/usr/bin/bash -u /usr/bin/tool --x"),
    );
    assert!(about.package.unwrap().starts_with("tool"));
    assert_eq!(about.notes, ["It is the script /usr/bin/tool, run by bash."]);
}

#[test]
fn scripts_are_found_past_the_interpreters_options() {
    let args = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(
        script("python3.14", &args("python -W ignore -m http.server")),
        Runs::Module("http.server")
    );
    assert_eq!(
        script("java", &args("java -Xmx1g -cp a.jar -jar app.jar")),
        Runs::File("app.jar")
    );
    assert_eq!(script("java", &args("java -cp a.jar org.Main")), Runs::Nothing);
    assert_eq!(script("sh", &args("sh -c sleep")), Runs::Nothing);
}

#[test]
fn a_unit_file_is_answered_by_the_package_that_ships_it() {
    let dir = arch();
    pac(dir.path(), "cronie", "", &["usr/lib/systemd/system/cronie.service"]);
    fs::create_dir_all(dir.path().join("etc/systemd/system")).unwrap();
    symlink(
        "/usr/lib/systemd/system/cronie.service",
        dir.path().join("etc/systemd/system/cron.service"),
    )
    .unwrap();
    let unit = |path: &str| Target::Unit {
        fragment: Some(path.into()),
    };
    let about = ask(dir.path(), &Recorded(vec![]), &unit("/etc/systemd/system/cron.service"));
    assert!(about.package.unwrap().starts_with("cronie"));
    let made = ask(dir.path(), &Recorded(vec![]), &unit("/run/systemd/generator/x.mount"));
    assert!(made.answer.starts_with("systemd made it"));
}

#[test]
fn only_units_that_rest_on_a_service_are_named() {
    let names = ["multi-user.target".to_owned(), "docker.service".to_owned()];
    assert_eq!(
        units_line(&names).as_deref(),
        Some("systemd: docker.service asks for it.")
    );
    assert_eq!(units_line(&names[..1]), None);
}

#[test]
fn a_desktop_entry_gives_the_apps_name() {
    let dir = arch();
    put(
        dir.path(),
        "usr/share/applications/htop.desktop",
        "[Desktop Entry]\nName=Htop\nComment=Show system processes\nExec=htop\n",
    );
    assert_eq!(
        run(dir.path(), "/usr/bin/htop").title.as_deref(),
        Some("Htop: Show system processes")
    );
}

// dpkg's formats as documented; not checked on a real Debian
#[test]
fn debian_needs_base_and_choice_come_from_dpkg_and_apt() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let stanza = |name: &str, more: &str| {
        format!(
            "Package: {name}\nStatus: install ok installed\nArchitecture: amd64\nVersion: 2\nDescription: The {name}\n long text\n{more}\n"
        )
    };
    let status = [
        stanza("dash", "Essential: yes\nDepends: libc6 (>= 2.34)\n"),
        stanza("libc6", ""),
        stanza("curl", "Depends: libc6, libssl | libtls\n"),
        stanza("libssl", ""),
        "Package: gone\nStatus: deinstall ok config-files\nDepends: curl\n".to_owned(),
    ]
    .join("\n");
    put(root, "var/lib/dpkg/status", &status);
    put(
        root,
        "var/lib/apt/extended_states",
        "Package: libssl\nArchitecture: amd64\nAuto-Installed: 1\n",
    );
    put(
        root,
        "var/log/dpkg.log",
        "2026-03-03 10:00:00 install curl:amd64 <none> 2\n",
    );
    for (name, file) in [
        ("libc6", "usr/lib/libc.so"),
        ("curl", "usr/bin/curl"),
        ("libssl", "usr/lib/libssl.so"),
    ] {
        put(
            root,
            &format!("var/lib/dpkg/info/{name}:amd64.list"),
            &format!("/{file}\n"),
        );
        put(root, file, "");
    }
    assert!(
        run(root, "/usr/lib/libc.so")
            .answer
            .starts_with("Part of the base system.")
    );
    let curl = run(root, "/usr/bin/curl");
    assert_eq!(curl.package.as_deref(), Some("curl 2: The curl"));
    assert_eq!(
        curl.answer,
        "You, or whoever set up this computer, installed it on 3 March. No other installed package asks for it. You may still use it yourself."
    );
    let ssl = run(root, "/usr/lib/libssl.so").answer;
    assert!(
        ssl.starts_with(
            "It was installed as a dependency of something else, not by name. 1 installed package needs it: curl."
        ),
        "{ssl}"
    );
}

// rpm query formats as documented; not checked on a real Fedora or openSUSE
#[test]
fn rpm_needs_through_files_and_protected_packages() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "var/lib/rpm/rpmdb.sqlite", "");
    put(root, "etc/dnf/protected.d/sudo.conf", "sudo\n");
    put(root, "usr/bin/python3", "");
    put(root, "usr/bin/sudo", "");
    let owner = |name: &'static str, path: &'static str| (name, path);
    let rpm = Recorded(vec![
        owner(
            "-qf --qf [%{=NAME}\\t%{FILENAMES}\\t%{FILEDIGESTS}\\n] /usr/bin/python3",
            "python3\t/usr/bin/python3\t\n",
        ),
        owner(
            "-qf --qf [%{=NAME}\\t%{FILENAMES}\\t%{FILEDIGESTS}\\n] /usr/bin/sudo",
            "sudo\t/usr/bin/sudo\t\n",
        ),
        owner("RECOMMENDNAME", ""),
        owner(
            "REQUIRENAME",
            "python3\t3.13-1\tPython\t\tpython3\x1f\nsudo\t1.9-1\tSudo\t\tsudo\x1f\nmeson\t1-1\tBuild\t/usr/bin/python3\x1f\tmeson\x1f\n",
        ),
        owner("-ql python3", "/usr/bin/python3\n"),
    ]);
    let ask = |exe: &str| ask(root, &rpm, &process(exe, exe)).answer;
    let python = ask("/usr/bin/python3");
    assert!(python.contains("1 installed package needs it: meson."), "{python}");
    assert!(python.starts_with("It isn't recorded"), "{python}");
    assert!(ask("/usr/bin/sudo").starts_with("Part of the base system."));
}

// snap.yaml, flatpak info and .flatpak-info as documented; not checked on a real system
#[test]
fn apps_from_outside_the_packages_say_where_they_are_from() {
    let dir = arch();
    let root = dir.path();
    put(
        root,
        "snap/firefox/current/meta/snap.yaml",
        "name: firefox\nversion: '1.2'\nsummary: A browser\n",
    );
    let snap = run(root, "/snap/firefox/12/usr/lib/firefox");
    assert_eq!(snap.package.as_deref(), Some("firefox 1.2: A browser"));
    assert!(snap.answer.starts_with("A Snap,"));
    let store = run(
        root,
        "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-ripgrep-14.1.0/bin/rg",
    );
    assert_eq!(store.package.as_deref(), Some("ripgrep 14.1.0"));
    put(root, "proc/7/environ", "HOME=/h\0APPIMAGE=/h/Apps/x.AppImage\0");
    assert!(
        run(root, "/tmp/.mount_x1/usr/bin/x")
            .answer
            .contains("/h/Apps/x.AppImage")
    );
    put(
        root,
        "proc/7/root/.flatpak-info",
        "[Application]\nname=org.gnome.Calculator\n",
    );
    let flatpak = Recorded(vec![(
        "flatpak info",
        "\nCalculator - Perform arithmetic\n\n          ID: org.gnome.Calculator\n     Version: 47.0\n",
    )]);
    let app = ask(
        root,
        &flatpak,
        &process("/app/bin/gnome-calculator", "gnome-calculator"),
    );
    assert_eq!(app.title.as_deref(), Some("Calculator: Perform arithmetic"));
    assert_eq!(app.package.as_deref(), Some("org.gnome.Calculator 47.0"));
}

/// A package nothing else asks for, so only what the computer does with it can keep it from reading as unneeded.
fn alone(dir: &Path, name: &str, files: &[&str]) -> String {
    pac(dir, name, "", files);
    let exe = format!("/{}", files[0]);
    let answer = run(dir, &exe).answer;
    assert!(!answer.contains("asks for it"), "{answer}");
    answer
}

#[test]
fn a_kernel_is_never_said_to_be_asked_for_by_nothing() {
    let dir = arch();
    let answer = alone(dir.path(), "linux", &["usr/lib/modules/7.1/vmlinuz"]);
    assert!(answer.starts_with("The computer starts with this."), "{answer}");
}

#[test]
fn a_boot_loader_and_an_image_builder_are_part_of_starting() {
    let dir = arch();
    let loader = alone(dir.path(), "limine", &["usr/share/limine/BOOTX64.EFI"]);
    assert!(loader.starts_with("The computer starts with this."), "{loader}");
    let builder = alone(dir.path(), "mkinitcpio", &["usr/lib/initcpio/functions"]);
    assert!(
        builder.starts_with("It builds what the computer starts from."),
        "{builder}"
    );
}

#[test]
fn microcode_and_firmware_are_said_to_be_for_the_hardware() {
    let dir = arch();
    let microcode = alone(dir.path(), "amd-ucode", &["boot/amd-ucode.img"]);
    assert!(microcode.starts_with("The computer starts with this."), "{microcode}");
    let firmware = alone(dir.path(), "firmware", &["usr/lib/firmware/x.bin"]);
    assert!(firmware.starts_with("It holds drivers or firmware"), "{firmware}");
}

#[test]
fn a_loaded_driver_module_is_in_use() {
    let dir = arch();
    put(dir.path(), "proc/modules", "nvidia_drm 1 0 - Live 0x0\n");
    let answer = alone(
        dir.path(),
        "nvidia-open",
        &["usr/lib/modules/7.1/extramodules/nvidia-drm.ko.zst"],
    );
    assert!(answer.starts_with("This computer's hardware uses it."), "{answer}");
}

#[test]
fn an_enabled_or_running_service_keeps_a_package_in_use() {
    let dir = arch();
    let root = dir.path();
    let wants = root.join("etc/systemd/system/multi-user.target.wants");
    fs::create_dir_all(&wants).unwrap();
    symlink("/usr/lib/systemd/system/sshd.service", wants.join("sshd.service")).unwrap();
    let on = alone(
        root,
        "openssh",
        &["usr/bin/sshd", "usr/lib/systemd/system/sshd.service"],
    );
    assert!(on.starts_with("It is in use: sshd.service is turned on."), "{on}");
    put(root, "proc/9/cgroup", "0::/system.slice/getty@tty1.service\n");
    let running = alone(
        root,
        "getty",
        &["usr/bin/agetty", "usr/lib/systemd/system/getty@.service"],
    );
    assert!(
        running.starts_with("It is in use: getty@tty1.service is running now."),
        "{running}"
    );
}

#[test]
fn another_running_program_counts_but_the_selected_one_does_not() {
    let dir = arch();
    let root = dir.path();
    put(root, "proc/7/cmdline", "/usr/bin/htop\0");
    assert!(run(root, "/usr/bin/htop").answer.contains("asks for it"));
    put(root, "proc/8/cmdline", "/usr/bin/htop\0");
    let answer = run(root, "/usr/bin/htop").answer;
    assert!(answer.starts_with("It is in use: htop is running now."), "{answer}");
}

#[test]
fn a_kernel_that_is_only_brought_in_is_still_part_of_starting() {
    let dir = arch();
    pac(
        dir.path(),
        "kernel-meta",
        "%DEPENDS%\nlinux\n",
        &["usr/share/doc/kernel-meta/x"],
    );
    pac(dir.path(), "linux", "", &["usr/lib/modules/7.1/vmlinuz"]);
    let answer = run(dir.path(), "/usr/share/doc/kernel-meta/x").answer;
    assert!(
        answer.starts_with("It brings in linux. The computer starts with this."),
        "{answer}"
    );
}
