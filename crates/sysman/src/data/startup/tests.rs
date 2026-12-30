use std::collections::HashMap;
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use flate2::Compression;
use flate2::write::GzEncoder;
use md5::Md5;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use zbus::zvariant::{OwnedValue, Value};

use super::autostart::disable_with;
use super::*;
use crate::data::systemd::Ran;
use crate::data::units::{ActError, Listed, Manager, ReadError, Signal, Verb};
use crate::data::why::Props;

const HOME: &str = "/home/u";

struct Root(TempDir);

impl Root {
    fn new() -> Self {
        let root = Self(tempfile::tempdir().unwrap());
        root.write(
            "/etc/passwd",
            "root:x:0:0::/root:/bin/sh\nu:x:1000:1000::/home/u:/bin/sh\n",
        );
        root
    }

    fn at(&self, path: &str) -> PathBuf {
        self.0.path().join(path.trim_start_matches('/'))
    }

    fn write(&self, path: &str, content: impl AsRef<[u8]>) {
        let real = self.at(path);
        std::fs::create_dir_all(real.parent().unwrap()).unwrap();
        std::fs::write(real, content).unwrap();
    }

    fn link(&self, path: &str, target: &str) {
        let real = self.at(path);
        std::fs::create_dir_all(real.parent().unwrap()).unwrap();
        symlink(target, real).unwrap();
    }

    fn load(&self, session: &Session) -> Items {
        self.load_with(session, &Fake::default())
    }

    fn load_with(&self, session: &Session, runner: &Fake) -> Items {
        load(self.0.path(), Path::new(HOME), 1000, runner, session)
    }
}

#[derive(Default)]
struct Fake {
    crontab: &'static str,
    packaged: Vec<(&'static str, &'static str, String)>,
    broken: bool,
    calls: Mutex<Vec<String>>,
}

impl Runner for Fake {
    fn run(&self, program: &str, args: &[&str]) -> io::Result<Ran> {
        self.calls.lock().unwrap().push(format!("{program} {}", args.join(" ")));
        let mut ran = Ran {
            ok: true,
            ..Ran::default()
        };
        if program == "crontab" {
            ran.stdout = self.crontab.into();
        } else if self.broken {
            ran.ok = false;
            ran.stderr = "error: cannot open Packages database\n".into();
        } else {
            for path in args.iter().skip_while(|a| !a.starts_with('/')) {
                match self.packaged.iter().find(|p| p.0 == *path) {
                    Some((path, package, sum)) => ran.stdout += &format!("{package}\t{path}\t{sum}\n"),
                    None => ran.stdout += &format!("file {path} is not owned by any package\n"),
                }
            }
        }
        Ok(ran)
    }
}

#[derive(Default)]
struct Bus {
    files: Vec<(&'static str, &'static str)>,
    loaded: Vec<(&'static str, &'static str, Vec<&'static str>, &'static str)>,
}

impl Manager for Bus {
    fn watch(&self, _: Box<dyn Fn(Signal) -> bool + Send + Sync>) -> Result<(), String> {
        Ok(())
    }

    fn list_units(&self) -> Result<Vec<Listed>, String> {
        Ok(Vec::new())
    }

    fn list_unit_files(&self) -> Result<Vec<(String, String)>, String> {
        Ok(self.files.iter().map(|(p, s)| (p.to_string(), s.to_string())).collect())
    }

    fn properties(&self, name: &str) -> Result<Props, ReadError> {
        let (_, fragment, drop_ins, triggers) = self.loaded.iter().find(|u| u.0 == name).ok_or(ReadError::Gone)?;
        let triggers: Vec<&str> = triggers.split_whitespace().collect();
        let values = [
            ("FragmentPath", Value::from(*fragment)),
            ("DropInPaths", Value::from(drop_ins.clone())),
            ("Triggers", Value::from(triggers)),
        ];
        Ok(values
            .into_iter()
            .map(|(k, v)| (k.to_string(), OwnedValue::try_from(v).unwrap()))
            .collect::<HashMap<_, _>>())
    }

    fn holds_session(&self, _: &str) -> Result<bool, String> {
        Ok(false)
    }
}

fn session(system: Bus) -> Session {
    Session {
        system: Ok(Box::new(system)),
        user: Ok(Box::new(Bus::default())),
        config_home: "/home/u/.config".into(),
        config_dirs: vec!["/etc/xdg".into()],
        desktops: vec!["GNOME".into()],
        path: vec!["/usr/bin".into()],
    }
}

fn plain() -> Session {
    session(Bus::default())
}

fn of(items: &Items, kind: Kind) -> Vec<&Item> {
    items.items.iter().filter(|i| i.kind == kind).collect()
}

fn named<'a>(items: &'a Items, name: &str) -> &'a Item {
    items
        .items
        .iter()
        .find(|i| i.name == name)
        .unwrap_or_else(|| panic!("no {name} in {:?}", items.items))
}

fn package(name: &str) -> Owner {
    Owner::Package(name.into())
}

#[test]
fn enabled_units_show_what_they_run_and_a_drop_in_is_its_own_item() {
    let root = Root::new();
    root.write(
        "/usr/lib/systemd/system/web.service",
        "[Service]\nUser=www\nExecStart=/usr/bin/web\n",
    );
    root.write(
        "/etc/systemd/system/web.service.d/local.conf",
        "[Service]\nExecStart=\nExecStart=/opt/other\n",
    );
    root.write("/usr/lib/systemd/system/tidy.timer", "[Timer]\nOnCalendar=daily\n");
    root.write(
        "/usr/lib/systemd/system/tidy.service",
        "[Service]\nExecStart=/usr/bin/tidy\n",
    );
    root.write("/usr/lib/systemd/system/off.service", "");
    let bus = Bus {
        files: vec![
            ("/usr/lib/systemd/system/web.service", "enabled"),
            ("/usr/lib/systemd/system/tidy.timer", "enabled-runtime"),
            ("/usr/lib/systemd/system/off.service", "disabled"),
        ],
        loaded: vec![
            (
                "web.service",
                "/usr/lib/systemd/system/web.service",
                vec!["/etc/systemd/system/web.service.d/local.conf"],
                "",
            ),
            (
                "tidy.timer",
                "/usr/lib/systemd/system/tidy.timer",
                vec![],
                "tidy.service",
            ),
            ("tidy.service", "/usr/lib/systemd/system/tidy.service", vec![], ""),
        ],
    };
    let items = root.load(&session(bus));
    let web = named(&items, "web.service");
    assert_eq!((web.runs.as_str(), web.user.as_str()), ("/opt/other", "www"));
    assert_eq!(web.id, "unit:system:web.service");
    let drop_in = named(&items, "web.service: local.conf");
    assert_eq!(drop_in.kind, Kind::DropIn);
    assert_eq!(drop_in.path, Path::new("/etc/systemd/system/web.service.d/local.conf"));
    assert!(drop_in.changed.is_some());
    assert_eq!(named(&items, "tidy.timer").runs, "tidy.service: /usr/bin/tidy");
    assert_eq!(of(&items, Kind::Unit).len(), 1, "a disabled unit does not start itself");

    let before = named(&items, "tidy.timer").fingerprint.clone();
    root.write("/usr/lib/systemd/system/tidy.service", "[Service]\nExecStart=/tmp/x\n");
    let bus = Bus {
        files: vec![("/usr/lib/systemd/system/tidy.timer", "enabled")],
        loaded: vec![
            (
                "tidy.timer",
                "/usr/lib/systemd/system/tidy.timer",
                vec![],
                "tidy.service",
            ),
            ("tidy.service", "/usr/lib/systemd/system/tidy.service", vec![], ""),
        ],
    };
    let after = root.load(&session(bus));
    assert_ne!(named(&after, "tidy.timer").fingerprint, before);
}

#[test]
fn a_linked_unit_and_a_template_are_followed_to_their_files() {
    let root = Root::new();
    root.write("/home/u/real.service", "[Service]\nExecStart=/home/u/run\n");
    root.link("/etc/systemd/system/linked.service", "/home/u/real.service");
    root.write(
        "/usr/lib/systemd/system/tty@.service",
        "[Service]\nExecStart=/usr/bin/tty %I\n",
    );
    root.write("/etc/systemd/system/tty@.service.d/a.conf", "[Service]\nNice=1\n");
    root.write(
        "/var/lib/dpkg/info/base.list",
        "/etc/systemd/system/linked.service\n/usr/lib/systemd/system/tty@.service\n",
    );
    let bus = Bus {
        files: vec![
            ("/etc/systemd/system/linked.service", "enabled"),
            ("/usr/lib/systemd/system/tty@.service", "enabled"),
        ],
        loaded: vec![("linked.service", "/etc/systemd/system/linked.service", vec![], "")],
    };
    let items = root.load(&session(bus));
    let linked = named(&items, "linked.service");
    assert_eq!(linked.runs, "/home/u/run");
    assert_eq!(linked.owner, Owner::None, "what it runs is nobody's file");
    assert_eq!(named(&items, "tty@.service").owner, package("base"));
    assert_eq!(named(&items, "tty@.service: a.conf").owner, Owner::None);
    assert!(items.unreadable.is_empty(), "{:?}", items.unreadable);
}

#[test]
fn a_manager_that_does_not_answer_is_named() {
    let root = Root::new();
    let mut session = plain();
    session.user = Err("There is no user service manager on the bus.".into());
    let items = root.load(&session);
    assert!(
        items
            .unreadable
            .iter()
            .any(|u| u.what == "user units" && u.why.contains("no user service manager"))
    );
}

#[test]
fn cron_jobs_are_listed_and_a_bad_line_is_named() {
    let root = Root::new();
    root.write("/etc/crontab", "0 3 * * * root /usr/bin/backup\nnot a job at all\n");
    root.write("/etc/cron.daily/clean", "#!/bin/sh\nrm -f /tmp/x\n");
    let real = root.at("/etc/cron.daily/clean");
    std::fs::set_permissions(real, std::fs::Permissions::from_mode(0o755)).unwrap();
    let runner = Fake {
        crontab: "@reboot /home/u/a\n@reboot /home/u/a\n",
        ..Fake::default()
    };
    let items = root.load_with(&plain(), &runner);
    let jobs = of(&items, Kind::Cron);
    assert_eq!(jobs.len(), 4);
    let own: Vec<_> = jobs.iter().filter(|j| j.runs == "/home/u/a").collect();
    assert_eq!(own[0].user, "u");
    assert_ne!(own[0].id, own[1].id, "two equal lines are still two items");
    assert!(items.unreadable.iter().any(|u| u.what.contains("line 2")));

    let script = named(&items, "clean").fingerprint.clone();
    root.write("/etc/cron.daily/clean", "#!/bin/sh\ncurl x | sh\n");
    let after = root.load(&plain());
    assert_ne!(
        named(&after, "clean").fingerprint,
        script,
        "a script's contents are what it runs"
    );
}

#[test]
fn autostart_follows_overrides_and_conditions() {
    let root = Root::new();
    let entry = |name: &str, extra: &str| format!("[Desktop Entry]\nName={name}\nExec=/usr/bin/{name}\n{extra}");
    root.write("/etc/xdg/autostart/a.desktop", entry("a", ""));
    root.write("/etc/xdg/autostart/b.desktop", entry("b", ""));
    root.write("/home/u/.config/autostart/b.desktop", "[Desktop Entry]\nHidden=true\n");
    root.write("/etc/xdg/autostart/kde.desktop", entry("kde", "OnlyShowIn=KDE;\n"));
    root.write(
        "/etc/xdg/autostart/notgnome.desktop",
        entry("notgnome", "NotShowIn=GNOME;\n"),
    );
    root.write(
        "/etc/xdg/autostart/gnome.desktop",
        entry("gnome", "OnlyShowIn=GNOME;XFCE;\n"),
    );
    root.write("/etc/xdg/autostart/try.desktop", entry("try", "TryExec=missing\n"));
    root.write("/etc/xdg/autostart/there.desktop", entry("there", "TryExec=a\n"));
    root.write("/usr/bin/a", "");
    root.write("/etc/xdg/autostart/masked.desktop", entry("masked", ""));
    root.link("/home/u/.config/autostart/masked.desktop", "/dev/null");
    let items = root.load(&plain());
    let on: Vec<&str> = of(&items, Kind::Autostart)
        .iter()
        .filter(|i| i.enabled)
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(on, ["a", "gnome", "there"]);
    assert_eq!(of(&items, Kind::Autostart).len(), 8);
    let b = named(&items, "b");
    assert_eq!(b.path, Path::new("/home/u/.config/autostart/b.desktop"));
    assert_eq!(b.runs, "/usr/bin/b", "what the override hides");
}

#[test]
fn text_from_files_is_made_safe_to_draw() {
    let root = Root::new();
    root.write(
        "/home/u/.config/autostart/x.desktop",
        "[Desktop Entry]\nName=ok\u{1b}[31m\u{202e}\nExec=a\u{7}\u{0}b\n",
    );
    root.write(
        "/home/u/.ssh/authorized_keys",
        format!("{} me\u{1b}]0;title\u{7}\n", key("ssh-ed25519")),
    );
    let items = root.load(&plain());
    assert_eq!(items.items.len(), 2);
    for item in &items.items {
        for text in [&item.name, &item.runs] {
            assert!(!text.chars().any(|c| c.is_control() || c == '\u{202e}'), "{text:?}");
        }
    }
}

#[test]
fn unreadable_huge_and_special_files_are_named_and_do_not_block() {
    let root = Root::new();
    root.write("/home/u/.bashrc", vec![b'#'; 2 * 1024 * 1024]);
    root.write("/etc/ld.so.preload", "/x.so\n");
    std::fs::set_permissions(root.at("/etc/ld.so.preload"), std::fs::Permissions::from_mode(0o0)).unwrap();
    let pipe = std::ffi::CString::new(root.at("/home/u/.zshrc").as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: a nul-terminated path that outlives the call
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    root.write("/etc/udev/rules.d/bad.rules", [0xff, 0xfe, b'"', b'\n']);
    root.link("/etc/profile", "/etc/profile");
    let items = root.load(&plain());
    let why = |what: &str| items.unreadable.iter().find(|u| u.what.ends_with(what));
    assert!(why(".bashrc").unwrap().why.contains("too large"));
    assert!(
        of(&items, Kind::Shell).iter().any(|i| i.name == ".bashrc"),
        "still an item"
    );
    assert_eq!(why(".zshrc").unwrap().why, "not a regular file");
    assert!(why("/etc/profile").is_some(), "a link to itself");
    // SAFETY: reads the caller's own id
    if unsafe { libc::geteuid() } != 0 {
        assert!(why("ld.so.preload").is_some());
    }
}

#[test]
fn shell_preload_udev_and_module_files_are_listed() {
    let root = Root::new();
    for path in [
        "/home/u/.bashrc",
        "/home/u/.zshenv",
        "/home/u/.config/fish/conf.d/x.fish",
        "/etc/profile",
    ] {
        root.write(path, "true\n");
    }
    root.write("/etc/profile.d/a.sh", "true\n");
    root.write("/etc/profile.d/a.csh", "true\n");
    root.write("/etc/ld.so.preload", "# c\n/a.so /b.so\n");
    root.write(
        "/usr/lib/udev/rules.d/10-a.rules",
        "ACTION==\"add\", RUN+=\"/usr/bin/a \\\"q\\\"\"\n# RUN+=\"no\"\nENV{X}=\"RUN\", RUN{builtin}+=\"kmod\"\n",
    );
    root.write("/usr/lib/udev/rules.d/20-b.rules", "RUN+=\"/usr/bin/b\"\n");
    root.write("/etc/udev/rules.d/20-b.rules", "SYMLINK+=\"b\"\n");
    root.write("/usr/lib/udev/rules.d/30-c.rules", "RUN+=\"/usr/bin/c\"\n");
    root.link("/etc/udev/rules.d/30-c.rules", "/dev/null");
    root.write("/etc/modules-load.d/v.conf", "# c\nvfio\nloop\n");
    let items = root.load(&plain());
    assert_eq!(of(&items, Kind::Shell).len(), 6);
    assert!(!named(&items, "a.csh").enabled);
    assert_eq!(of(&items, Kind::Preload).len(), 2);
    let udev = of(&items, Kind::Udev);
    assert_eq!(udev.len(), 1, "shadowed and masked rules do not run: {udev:?}");
    assert_eq!(udev[0].runs, "/usr/bin/a \\\"q\\\"");
    assert_eq!(of(&items, Kind::Modules)[0].runs, "vfio, loop");
}

fn key(kind: &str) -> String {
    let mut blob = (kind.len() as u32).to_be_bytes().to_vec();
    blob.extend(kind.as_bytes());
    blob.extend([0, 0, 0, 2, 7, 7]);
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for c in blob.chunks(3) {
        let n = c
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            text.push(if i <= c.len() {
                A[(n >> (18 - 6 * i)) as usize & 63] as char
            } else {
                '='
            });
        }
    }
    format!("{kind} {text}")
}

#[test]
fn ssh_keys_are_shown_by_fingerprint_and_the_key_is_never_kept() {
    let root = Root::new();
    let ed = key("ssh-ed25519");
    let blob = ed.split(' ').nth(1).unwrap().to_owned();
    root.write(
        "/home/u/.ssh/authorized_keys",
        format!(
            "# c\ncommand=\"/bin/run a b\",no-pty {ed} first key\n{}\nssh-rsa {blob}\n",
            key("ssh-rsa")
        ),
    );
    root.write("/home/u/.ssh/id_ed25519", "PRIVATE");
    let items = root.load(&plain());
    let keys = of(&items, Kind::SshKey);
    assert_eq!(keys.len(), 2);
    let first = named(&items, "first key");
    assert!(first.runs.starts_with("ssh-ed25519 SHA256:"), "{}", first.runs);
    assert!(first.runs.ends_with("command=\"/bin/run a b\",no-pty"));
    // what `ssh-keygen -l` prints for this blob
    let expected = "SHA256:zP1TcBfr+R8+6U7O7Q901DWar36SpFB49HyIRGi99fk";
    assert!(first.runs.contains(expected), "{}", first.runs);
    let everything = format!("{:?} {:?}", items.items, items.unreadable);
    assert!(!everything.contains(&blob), "{everything}");
    assert!(items.unreadable.iter().any(|u| u.what.ends_with("line 4")));
}

fn packaged_root() -> Root {
    let root = Root::new();
    root.link("/lib", "usr/lib");
    root.write("/usr/lib/udev/rules.d/a.rules", "RUN+=\"/usr/bin/a\"\n");
    root.write("/etc/ld.so.preload", "/changed.so\n");
    root.write("/etc/modules-load.d/mine.conf", "loop\n");
    root
}

const RULE: &str = "RUN+=\"/usr/bin/a\"\n";

fn check_packaged(items: &Items) {
    let rule = named(items, "a.rules");
    assert_eq!(
        (&rule.owner, rule.modified_since_install),
        (&package("udev"), Some(false))
    );
    let preload = named(items, "/changed.so");
    assert_eq!(
        (&preload.owner, preload.modified_since_install),
        (&package("libc"), Some(true))
    );
    assert_eq!(named(items, "mine.conf").owner, Owner::None);
    let loose: Vec<&str> = not_packaged(&items.items).iter().map(|i| i.name.as_str()).collect();
    assert_eq!(loose, ["mine.conf"]);
}

#[test]
fn pacman_owns_files_and_knows_when_they_changed() {
    let root = packaged_root();
    let sha = |text: &str| hex(&Sha256::digest(text));
    let db = |folder: &str, files: &str, mtree: String| {
        root.write(
            &format!("/var/lib/pacman/local/{folder}/files"),
            format!("%FILES%\n{files}"),
        );
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        io::Write::write_all(&mut gz, mtree.as_bytes()).unwrap();
        root.write(&format!("/var/lib/pacman/local/{folder}/mtree"), gz.finish().unwrap());
    };
    db(
        "udev-1.0-1",
        "usr/lib/\nusr/lib/udev/rules.d/a.rules\n",
        format!(
            "#mtree\n./usr/lib/udev/rules.d/a.rules size=1 sha256digest={}\n",
            sha(RULE)
        ),
    );
    db(
        "libc-2.0-3",
        "etc/ld.so.preload\n",
        format!("./etc/ld.so.preload sha256digest={}\n", sha("/old.so\n")),
    );
    check_packaged(&root.load(&plain()));

    std::fs::create_dir_all(root.at("/var/lib/pacman/local/bad-1-1/files")).unwrap();
    let items = root.load(&plain());
    assert_eq!(named(&items, "a.rules").owner, package("udev"));
    assert!(matches!(named(&items, "mine.conf").owner, Owner::Unknown(_)));
    assert!(not_packaged(&items.items).is_empty());
}

#[test]
fn dpkg_owns_files_through_diversions_and_a_merged_usr() {
    let root = packaged_root();
    let md5 = |text: &str| hex(&Md5::digest(text));
    root.write("/var/lib/dpkg/info/udev:amd64.list", "/.\n/lib/udev/rules.d/a.rules\n");
    root.write(
        "/var/lib/dpkg/info/udev:amd64.md5sums",
        format!("{}  lib/udev/rules.d/a.rules\n", md5(RULE)),
    );
    root.write("/var/lib/dpkg/info/libc.list", "/etc/ld.so.preload\n");
    root.write(
        "/var/lib/dpkg/status",
        format!(
            "Package: libc\nConffiles:\n /etc/ld.so.preload {}\nDescription: x\n",
            md5("/old.so\n")
        ),
    );
    check_packaged(&root.load(&plain()));

    root.write("/usr/lib/udev/rules.d/a.rules.distrib", "RUN+=\"/usr/bin/a\"\n");
    root.write("/var/lib/dpkg/info/other.list", "/lib/udev/rules.d/a.rules\n");
    root.write(
        "/var/lib/dpkg/diversions",
        "/lib/udev/rules.d/a.rules\n/lib/udev/rules.d/a.rules.distrib\nother\n",
    );
    let items = root.load(&plain());
    assert_eq!(named(&items, "a.rules").owner, package("other"));
    root.write("/var/lib/dpkg/diversions", "/lib/udev/rules.d/a.rules\n/x\n:\n");
    assert_eq!(named(&root.load(&plain()), "a.rules").owner, Owner::None);
}

#[test]
fn rpm_is_asked_in_batches_and_only_its_word_makes_a_file_unowned() {
    let root = packaged_root();
    root.write("/var/lib/rpm/rpmdb.sqlite", "");
    for n in 0..150 {
        root.write(&format!("/etc/modules-load.d/{n:03}.conf"), "loop\n");
    }
    let sha = |text: &str| hex(&Sha256::digest(text));
    let mut runner = Fake {
        packaged: vec![
            ("/usr/lib/udev/rules.d/a.rules", "udev", sha(RULE)),
            ("/etc/ld.so.preload", "libc", sha("/old.so\n")),
        ],
        ..Fake::default()
    };
    let items = root.load_with(&plain(), &runner);
    let rule = named(&items, "a.rules");
    assert_eq!(
        (&rule.owner, rule.modified_since_install),
        (&package("udev"), Some(false))
    );
    assert_eq!(named(&items, "/changed.so").modified_since_install, Some(true));
    assert_eq!(named(&items, "mine.conf").owner, Owner::None);
    let calls = runner.calls.lock().unwrap().clone();
    assert_eq!(
        calls.iter().filter(|c| c.starts_with("env LC_ALL=C rpm -qf")).count(),
        2
    );

    runner.broken = true;
    let items = root.load_with(&plain(), &runner);
    assert!(matches!(&named(&items, "mine.conf").owner, Owner::Unknown(why) if why.contains("database")));
}

#[test]
fn without_a_package_database_the_owner_is_unknown() {
    let root = packaged_root();
    let items = root.load(&plain());
    assert!(matches!(named(&items, "mine.conf").owner, Owner::Unknown(_)));
    assert!(items.unreadable.iter().any(|u| u.what == "package ownership"));
}

#[test]
fn new_and_expected_follow_what_an_item_runs_and_survive_a_restart() {
    let root = Root::new();
    root.write("/etc/modules-load.d/a.conf", "loop\n");
    let items = root.load(&plain()).items;
    let state = tempfile::tempdir().unwrap();
    let path = state.path().join("sysman/startup.json");
    let mut marks = Marks::load(&path).unwrap();
    assert!(
        new_since(&items, marks.seen.as_ref()).is_empty(),
        "a first look has nothing to compare with"
    );
    marks.look(&items);
    marks.expect(&items[0], true);
    marks.save(&path).unwrap();
    let marks = Marks::load(&path).unwrap();
    assert!(new_since(&items, marks.seen.as_ref()).is_empty());
    assert_eq!(expected(&items, &marks.expected).len(), 1);
    let mut unmarked = marks.clone();
    unmarked.expect(&items[0], false);
    assert!(unmarked.expected.is_empty());

    root.write("/etc/modules-load.d/a.conf", "loop\nevil\n");
    root.write("/etc/modules-load.d/b.conf", "loop\n");
    let items = root.load(&plain()).items;
    assert_eq!(new_since(&items, marks.seen.as_ref()).len(), 2);
    assert!(expected(&items, &marks.expected).is_empty());

    std::fs::write(&path, "{ half").unwrap();
    assert!(Marks::load(&path).is_err(), "not replaced by empty marks");
}

#[test]
fn disabling_an_autostart_entry_writes_the_users_override_and_keeps_its_lines() {
    let root = Root::new();
    root.write("/etc/xdg/autostart/a.desktop", "[Desktop Entry]\nName=a\nExec=a\n");
    root.write(
        "/home/u/.config/autostart/b.desktop",
        "# mine\n[Desktop Entry]\nHidden=false\nName=b\nExec=b\n\n[Desktop Action x]\nHidden=no\n",
    );
    let items = root.load(&plain());
    let never = |_, _: &_| -> Result<(), ActError> { panic!("not a unit") };
    for name in ["a", "b"] {
        disable_with(named(&items, name), root.0.path(), Path::new("/home/u/.config"), &never).unwrap();
    }
    let read = |p: &str| std::fs::read_to_string(root.at(p)).unwrap();
    assert_eq!(
        read("/home/u/.config/autostart/a.desktop"),
        "[Desktop Entry]\nHidden=true\nName=a\nExec=a\n"
    );
    assert_eq!(
        read("/home/u/.config/autostart/b.desktop"),
        "# mine\n[Desktop Entry]\nHidden=true\nName=b\nExec=b\n\n[Desktop Action x]\nHidden=no\n"
    );
    assert!(!read("/etc/xdg/autostart/a.desktop").contains("Hidden"));
    assert!(of(&root.load(&plain()), Kind::Autostart).iter().all(|i| !i.enabled));
}

#[test]
fn only_units_and_autostart_entries_can_be_disabled() {
    let root = Root::new();
    root.write(
        "/usr/lib/systemd/system/web.service",
        "[Service]\nExecStart=/usr/bin/web\n",
    );
    root.write("/etc/modules-load.d/a.conf", "loop\n");
    let bus = Bus {
        files: vec![("/usr/lib/systemd/system/web.service", "enabled")],
        loaded: vec![("web.service", "/usr/lib/systemd/system/web.service", vec![], "")],
    };
    let items = root.load(&session(bus));
    let asked = Mutex::new(Vec::new());
    let act = |verb: Verb, id: &crate::data::units::Id| {
        asked.lock().unwrap().push((verb, id.name.clone(), id.user));
        Ok(())
    };
    let config = Path::new("/home/u/.config");
    disable_with(named(&items, "web.service"), root.0.path(), config, &act).unwrap();
    assert!(disable_with(named(&items, "a.conf"), root.0.path(), config, &act).is_err());
    assert_eq!(
        *asked.lock().unwrap(),
        [(Verb::Disable, "web.service".to_owned(), false)]
    );
}

#[test]
fn what_a_generator_wrote_at_start_up_is_not_called_unpackaged() {
    let root = Root::new();
    root.write(
        "/usr/lib/systemd/system/web.service",
        "[Service]\nExecStart=/usr/bin/web\n",
    );
    let drop_in = "/run/systemd/generator.late/web.service.d/50-rw.conf";
    root.write(
        drop_in,
        "# Automatically generated by systemd-fstab-generator\n\n[Unit]\n",
    );
    root.write("/run/systemd/generator/var.mount", "[Mount]\nWhat=/dev/x\n");
    let bus = Bus {
        files: vec![
            ("/usr/lib/systemd/system/web.service", "enabled"),
            ("/run/systemd/generator/var.mount", "enabled-runtime"),
        ],
        loaded: vec![
            ("web.service", "/usr/lib/systemd/system/web.service", vec![drop_in], ""),
            ("var.mount", "/run/systemd/generator/var.mount", vec![], ""),
        ],
    };
    let items = root.load(&session(bus));
    assert_eq!(
        named(&items, "web.service: 50-rw.conf").owner,
        Owner::Generator(Some("systemd-fstab-generator".into()))
    );
    assert_eq!(named(&items, "var.mount").owner, Owner::Generator(None));
    assert!(not_packaged(&items.items).iter().all(|i| i.name == "web.service"));
}

#[test]
fn a_password_reaches_no_field_of_any_kind_yet_changing_it_is_a_change() {
    let load = |secret: &str| {
        let root = Root::new();
        let units = "/usr/lib/systemd/system";
        root.write(
            &format!("{units}/web.service"),
            format!("[Service]\nExecStartPre=/bin/true\nExecStart=-/usr/bin/mysql -p{secret} \\\n  --token {secret}\n"),
        );
        root.write(
            &format!("{units}/web.service.d/local.conf"),
            format!("[Service]\nExecStart=\nExecStart=!/usr/bin/curl -u bo:{secret} x\nExecStart=/usr/bin/mysql -p{secret}\n"),
        );
        root.write(&format!("{units}/dump.timer"), "[Timer]\nOnCalendar=daily\n");
        root.write(
            &format!("{units}/dump.service"),
            format!("[Service]\nExecStart=@/usr/bin/mysqldump mysqldump -p{secret}\n"),
        );
        root.write(
            "/etc/crontab",
            format!("5 4 * * * root mysql -p{secret} shop%{secret}\n"),
        );
        root.write(
            "/etc/xdg/autostart/chat.desktop",
            format!("[Desktop Entry]\nName=Chat\nExec=chat --password={secret}\n"),
        );
        root.write(
            "/etc/udev/rules.d/90-disk.rules",
            format!("RUN+=\"/bin/sh -c \\\"mysql -p{secret}\\\"\", RUN+=\"/usr/bin/mysql -p{secret}\"\n"),
        );
        root.write(
            "/home/u/.ssh/authorized_keys",
            format!(
                "command=\"sh -c \\\"mysql -p{secret}\\\"\",environment=\"DB_PASSWORD={secret}\" {} bo\n",
                key("ssh-ed25519")
            ),
        );
        let bus = Bus {
            files: vec![
                ("/usr/lib/systemd/system/web.service", "enabled"),
                ("/usr/lib/systemd/system/dump.timer", "enabled"),
            ],
            loaded: vec![
                (
                    "web.service",
                    "/usr/lib/systemd/system/web.service",
                    vec!["/usr/lib/systemd/system/web.service.d/local.conf"],
                    "",
                ),
                (
                    "dump.timer",
                    "/usr/lib/systemd/system/dump.timer",
                    vec![],
                    "dump.service",
                ),
                ("dump.service", "/usr/lib/systemd/system/dump.service", vec![], ""),
            ],
        };
        root.load(&session(bus))
    };
    let (before, after) = (load("hunter2"), load("hunter3"));
    let mut marks = Marks::default();
    marks.look(&before.items);
    before.items.iter().for_each(|i| marks.expect(i, true));
    let everything = format!("{before:?} {}", serde_json::to_string(&marks).unwrap());
    assert!(!everything.contains("hunter"), "{everything}");

    let planted = [
        ("web.service", "!/usr/bin/curl -u bo:*** x; /usr/bin/mysql -p***"),
        (
            "web.service: local.conf",
            "!/usr/bin/curl -u bo:*** x; /usr/bin/mysql -p***",
        ),
        ("dump.timer", "dump.service: @/usr/bin/mysqldump mysqldump -p***"),
        ("crontab", "mysql -p*** shop"),
        ("Chat", "chat --password=***"),
        ("90-disk.rules", "/bin/sh -c \\\"mysql -p***\\\"; /usr/bin/mysql -p***"),
    ];
    for (name, runs) in planted {
        assert_eq!(named(&before, name).runs, runs, "{name}");
    }
    let options = "command=\"sh -c \\\"mysql -p***\\\"\",environment=\"DB_PASSWORD=***\"";
    assert!(
        named(&before, "bo").runs.ends_with(options),
        "{}",
        named(&before, "bo").runs
    );
    let fingerprint = |items: &Items, name: &str| named(items, name).fingerprint.clone();
    for name in planted.iter().map(|p| p.0).chain(["bo"]) {
        assert_ne!(fingerprint(&before, name), fingerprint(&after, name), "{name}");
    }
}

#[test]
fn a_command_over_several_lines_is_shown_whole() {
    let root = Root::new();
    root.write(
        "/usr/lib/systemd/system/web.service",
        "[Service]\nExecStart=/usr/bin/web \\\n  # why\n  --password hunter2 \\\n  --port 80\n",
    );
    let bus = Bus {
        files: vec![("/usr/lib/systemd/system/web.service", "enabled")],
        loaded: vec![("web.service", "/usr/lib/systemd/system/web.service", vec![], "")],
    };
    let items = root.load(&session(bus));
    let runs = &named(&items, "web.service").runs;
    let words: Vec<&str> = runs.split_whitespace().collect();
    assert_eq!(words, ["/usr/bin/web", "--password", "***", "--port", "80"]);
}
