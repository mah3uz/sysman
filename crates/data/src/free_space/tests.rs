use std::os::unix::fs::symlink;
use std::sync::Mutex;
use std::time::{Instant, UNIX_EPOCH};

use super::*;

pub(super) const MB: usize = 1 << 20;

pub(super) struct Fixture {
    dir: tempfile::TempDir,
}

pub(super) type Answers = &'static [(&'static str, &'static str)];

impl Fixture {
    pub(super) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["home", "sys", "bin"] {
            fs::create_dir(dir.path().join(folder)).unwrap();
        }
        fs::create_dir_all(dir.path().join("home/.local/share")).unwrap();
        Self { dir }
    }

    pub(super) fn path(&self, below: &str) -> PathBuf {
        fs::canonicalize(self.dir.path()).unwrap().join(below)
    }

    pub(super) fn write(&self, below: &str, len: usize) -> PathBuf {
        let path = self.path(below);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, vec![7u8; len]).unwrap();
        path
    }

    pub(super) fn text(&self, below: &str, text: &str) {
        let path = self.write(below, 0);
        fs::write(path, text).unwrap();
    }

    fn distribution(&self, id: &str) {
        self.text("sys/etc/os-release", &format!("ID={id}\n"));
    }

    fn tool(&self, name: &str) {
        self.write(&format!("bin/{name}"), 0);
    }

    pub(super) fn env(&self, answers: Answers) -> Env {
        let vars = [("HOME", self.path("home")), ("PATH", self.path("bin"))];
        Env {
            root: self.path("sys"),
            vars: vars
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.into_os_string()))
                .collect(),
            uid: unsafe { libc::getuid() },
            mounts: Table::new(),
            programs: Programs::default(),
            now: hold::file_clock(),
            limit: Duration::from_millis(200),
            run: Box::new(move |_, _, program, args| {
                let line = format!("{program} {}", args.join(" "));
                let said = answers.iter().find(|(asked, _)| line.starts_with(asked));
                Ok(Ran {
                    ok: said.is_some(),
                    stdout: said.map(|s| s.1.to_string()).unwrap_or_default(),
                    stderr: String::new(),
                })
            }),
            cancel: Arc::default(),
        }
    }
}

pub(super) fn look(env: &Env, rules: &[Rule]) -> Vec<Item> {
    let (tx, rx) = mpsc::channel();
    for rule in rules {
        rule(
            env,
            &Out {
                env,
                events: tx.clone(),
            },
        );
    }
    drop(tx);
    rx.iter()
        .filter_map(|e| match e {
            Event::Item(item) => Some(*item),
            Event::Home(_) | Event::Done => None,
        })
        .collect()
}

fn ids(items: &[Item]) -> Vec<&str> {
    let mut ids: Vec<_> = items.iter().map(|i| i.id.as_str()).collect();
    ids.sort();
    ids
}

fn find<'a>(items: &'a [Item], id: &str) -> &'a Item {
    items
        .iter()
        .find(|i| i.id == id)
        .unwrap_or_else(|| panic!("no {id} in {:?}", ids(items)))
}

#[test]
fn a_build_folder_is_offered_only_with_its_project_file() {
    let f = Fixture::new();
    f.write("home/code/app/Cargo.toml", 10);
    f.write("home/code/app/target/debug/app", 2 * MB);
    f.write("home/code/web/package.json", 10);
    f.write("home/code/web/node_modules/x/index.js", 2 * MB);
    // a folder's name alone proves nothing
    f.write("home/photos/target/shot.raw", 2 * MB);
    f.write("home/loose/node_modules/x/target/y", 2 * MB);
    f.write("home/.hidden/app/Cargo.toml", 10);
    f.write("home/.hidden/app/target/x", 2 * MB);
    let items = look(&f.env(&[]), &[developer::build_folders]);
    let app = format!("build:{}", f.path("home/code/app/target").display());
    let web = format!("build:{}", f.path("home/code/web/node_modules").display());
    assert_eq!(ids(&items), [app.as_str(), web.as_str()]);
    // nothing in it says that cargo made it, so only the person can tell
    let unsure = find(&items, &app);
    assert_eq!((unsure.level, &unsure.removal), (Level::YourDecision, &Removal::Trash));
    assert_eq!(find(&items, &web).removal, Removal::Trash);
    assert!(items.iter().all(|i| i.group == Group::LookFirst));
}

#[test]
fn what_holds_a_login_is_for_the_person_to_decide() {
    let f = Fixture::new();
    f.write("home/.cache/browserish/Default/Cookies", 100);
    f.write("home/.cache/browserish/Default/big", 30 * MB);
    f.write("home/.cache/editor/blob", 30 * MB);
    let items = look(&f.env(&[]), &[caches::apps]);
    assert_eq!(ids(&items), ["cache:browserish", "cache:editor"]);
    let warning = |id| find(&items, id).warning.clone().unwrap();
    assert!(warning("cache:browserish").contains("holds a login"));
    assert!(!warning("cache:editor").contains("holds"));
    let sums = totals(&items);
    assert_eq!((sums.comes_back, sums.look_first), (0, sums.your_decision));
    assert_eq!(sums.all(), sums.look_first);
}

#[test]
fn a_file_with_another_name_elsewhere_frees_nothing() {
    let f = Fixture::new();
    let inside = f.write("home/.cache/editor/a", 30 * MB);
    fs::hard_link(&inside, f.path("home/.cache/editor/b")).unwrap();
    let shared = f.write("home/kept", 30 * MB);
    fs::hard_link(&shared, f.path("home/.cache/editor/c")).unwrap();
    let items = look(&f.env(&[]), &[caches::apps]);
    let bytes = items[0].bytes.unwrap();
    assert!((30 * MB..31 * MB).contains(&(bytes as usize)), "{bytes}");
    assert_eq!(items[0].doubts, [Doubt::SharedNames]);
}

#[test]
fn links_are_not_followed_out_of_a_folder() {
    let f = Fixture::new();
    f.write("home/Music/song", 30 * MB);
    f.write("home/.cache/editor/blob", 1000);
    symlink(f.path("home/Music"), f.path("home/.cache/editor/music")).unwrap();
    symlink(f.path("home/Music"), f.path("home/.cache/thumbnails")).unwrap();
    symlink(f.path("home/Music"), f.path("home/.cache/linked")).unwrap();
    let items = look(&f.env(&[]), &[caches::thumbnails, caches::apps]);
    assert_eq!(ids(&items), ["cache:/small"]);
    assert!(items[0].bytes.unwrap() < MB as u64);
    assert_eq!(items[0].paths, [f.path("home/.cache/editor")]);
}

#[test]
fn an_odd_folder_variable_stops_the_rule_and_widens_nothing() {
    let f = Fixture::new();
    f.write("home/.cache/editor/blob", 30 * MB);
    f.write("home/.local/share/Trash/files/a", MB);
    let rules: &[Rule] = &[
        trash::look,
        caches::thumbnails,
        caches::apps,
        developer::caches,
        developer::build_folders,
    ];
    let nowhere = f.path("nowhere").into_os_string();
    for home in ["".into(), "home".into(), "/".into(), nowhere] {
        let mut env = f.env(&[]);
        env.vars.insert("HOME".into(), home.clone());
        let items = look(&env, rules);
        assert!(!items.is_empty());
        for item in items {
            assert!(
                item.unknown.is_some() && item.bytes.is_none() && item.paths.is_empty(),
                "{home:?} {item:?}"
            );
        }
    }
    for cache in [f.path("home").into_os_string(), f.path("").into_os_string()] {
        let mut env = f.env(&[]);
        env.vars.insert("XDG_CACHE_HOME".into(), cache);
        let items = look(&env, &[caches::apps]);
        assert_eq!(items.len(), 1);
        assert!(items[0].unknown.is_some() && items[0].paths.is_empty());
    }
    let mut env = f.env(&[]);
    env.vars.insert("XDG_CACHE_HOME".into(), "".into());
    assert_eq!(ids(&look(&env, &[caches::apps])), ["cache:editor"]);
}

#[test]
fn nothing_is_counted_twice() {
    let f = Fixture::new();
    f.tool("pip");
    f.write("home/.cache/pip/http/a", 30 * MB);
    f.write("home/.cache/thumbnails/large/a.png", 30 * MB);
    f.write("home/.cache/editor/blob", 30 * MB);
    f.write("home/.cache/nest/uv/a", 30 * MB);
    f.write("home/.cache/nest/own/x", 30 * MB);
    let mut env = f.env(&[]);
    env.vars
        .insert("UV_CACHE_DIR".into(), f.path("home/.cache/nest/uv").into());
    let items = look(&env, &[caches::thumbnails, caches::apps, developer::caches]);
    assert_eq!(
        ids(&items),
        ["cache:editor", "cache:nest", "dev:pip", "dev:uv", "thumbnails"]
    );
    let all = totals(&items).all();
    assert!((150 * MB..151 * MB).contains(&(all as usize)), "{all}");
    let pip = Removal::Command {
        line: "pip cache purge".into(),
        root: false,
    };
    assert_eq!(find(&items, "dev:pip").removal, pip);
    // no uv to run, so only the files themselves can go
    assert_eq!(find(&items, "dev:uv").removal, Removal::Trash);
    // moving all of nest would take the uv folder with it
    assert_eq!(find(&items, "cache:nest").paths, [f.path("home/.cache/nest/own")]);
}

#[test]
fn a_running_program_is_marked_and_kept_out_of_the_rest() {
    let f = Fixture::new();
    f.write("home/.cache/mozilla/firefox/x/cache2/a", 1000);
    f.write("home/.cache/editor/blob", 1000);
    f.write("home/.cache/quiet/blob", 1000);
    let mut env = f.env(&[]);
    env.programs.names = ["firefox".into()].into();
    env.programs.open = vec![f.path("home/.cache/editor/blob")];
    let items = look(&env, &[caches::apps]);
    assert!(find(&items, "cache:mozilla/firefox").running && find(&items, "cache:editor").running);
    assert_eq!(find(&items, "cache:/small").paths, [f.path("home/.cache/quiet")]);
}

#[test]
fn trash_is_found_at_home_and_on_each_disk() {
    let f = Fixture::new();
    f.write("home/.local/share/Trash/files/a", MB);
    f.write("home/.local/share/Trash/info/a.trashinfo", 10);
    let uid = unsafe { libc::getuid() };
    f.write(&format!("disk/.Trash-{uid}/files/b"), MB);
    // a shared trash that is not sticky may be anyone's trap
    f.write(&format!("disk/.Trash/{uid}/files/c"), MB);
    let mut env = f.env(&[]);
    let disk = f.path("disk");
    let line = format!("40 1 8:1 / {} rw - ext4 /dev/sdb1 rw\n", disk.display());
    env.mounts.add(line.as_bytes(), b"/", 0, &|| false);
    let items = look(&env, &[trash::look]);
    let other = format!("trash:{}/.Trash-{uid}", disk.display());
    assert_eq!(ids(&items), ["trash", other.as_str()]);
    let volume = find(&items, &other);
    assert_eq!(volume.disk.as_ref().unwrap().mount, disk);
    assert_eq!(volume.group, Group::LookFirst);
}

#[test]
fn a_disk_inside_a_folder_is_not_entered() {
    let f = Fixture::new();
    f.write("home/.cache/editor/blob", 1000);
    f.write("home/.cache/editor/share/big", 30 * MB);
    f.write("home/.cache/mounted/big", 30 * MB);
    let mut env = f.env(&[]);
    for (id, point) in [(40, "home/.cache/editor/share"), (41, "home/.cache/mounted")] {
        let line = format!("{id} 1 8:1 / {} rw - ext4 /dev/sdb1 rw\n", f.path(point).display());
        env.mounts.add(line.as_bytes(), b"/", 0, &|| false);
    }
    let items = look(&env, &[caches::apps]);
    assert_eq!(ids(&items), ["cache:editor"]);
    assert!(items[0].bytes.unwrap() < MB as u64);
    assert_eq!(items[0].level, Level::Never);
    assert!(!items[0].can_tick());
}

fn packaged(f: &Fixture, answers: Answers) -> Vec<Item> {
    look(&f.env(answers), &[system::packages])
}

#[test]
fn each_distribution_gets_its_own_command_for_packages() {
    for (id, file, line) in [
        ("ubuntu", "sys/var/cache/apt/archives/a_1_amd64.deb", "apt-get clean"),
        (
            "fedora",
            "sys/var/cache/libdnf5/repo/packages/a.rpm",
            "dnf clean packages",
        ),
        (
            "opensuse-tumbleweed",
            "sys/var/cache/zypp/packages/repo/a.rpm",
            "zypper clean",
        ),
    ] {
        let f = Fixture::new();
        f.text(
            "sys/etc/os-release",
            &format!("ID={id}\nID_LIKE=\"{}\"\n", id.split('-').next().unwrap()),
        );
        f.write(file, MB);
        let items = packaged(&f, &[]);
        assert_eq!(
            items[0].removal,
            Removal::Command {
                line: line.into(),
                root: true
            },
            "{id}"
        );
        assert_eq!(items[0].group, Group::ComesBack);
    }
}

#[test]
fn on_arch_old_packages_are_the_way_back() {
    let f = Fixture::new();
    f.distribution("arch");
    for name in ["a-1.pkg.tar.zst", "a-1.pkg.tar.zst.sig", "a-4.pkg.tar.zst"] {
        f.write(&format!("sys/var/cache/pacman/pkg/{name}"), MB);
    }
    let all = packaged(&f, &[]);
    assert_eq!(all[0].group, Group::LosesPast);
    assert!(matches!(all[0].removal, Removal::ByItself { .. }));
    assert!(all[0].bytes.unwrap() >= 3 * MB as u64);

    f.tool("paccache");
    let said =
        "==> Candidate packages:\na-1.pkg.tar.zst\n\n==> finished dry run: 1 candidates (disk space saved: 1 MiB)\n";
    let answers: Answers = Box::leak(Box::new([("paccache -dv", said)]));
    let some = packaged(&f, answers);
    assert_eq!(
        some[0].removal,
        Removal::Command {
            line: "paccache -r".into(),
            root: true
        }
    );
    assert_eq!(some[0].paths.len(), 2);
    assert!(some[0].bytes.unwrap() < 3 * MB as u64);

    let failed = packaged(&f, &[]);
    assert!(failed[0].unknown.is_some() && failed[0].bytes.is_none());
}

#[test]
fn only_old_closed_logs_are_counted() {
    let f = Fixture::new();
    let old = f.write("sys/var/log/journal/id/system@1.journal", MB);
    f.write("sys/var/log/journal/id/system@2.journal", MB);
    let current = f.write("sys/var/log/journal/id/system.journal", MB);
    for path in [old, current] {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(1000)).unwrap();
    }
    let items = look(&f.env(&[]), &[system::journal]);
    let bytes = items[0].bytes.unwrap();
    assert!((MB..2 * MB).contains(&(bytes as usize)), "{bytes}");
    assert_eq!(items[0].group, Group::LosesPast);
}

#[test]
fn the_running_kernel_and_the_one_before_are_never_offered() {
    let f = Fixture::new();
    f.distribution("fedora");
    f.tool("rpm");
    f.text("sys/proc/sys/kernel/osrelease", "6.10.1-200.fc40.x86_64\n");
    let answers: Answers = &[(
        "rpm -q",
        "kernel-core 6.9.0-100.fc40.x86_64 1000\nkernel-core 6.8.0-50.fc40.x86_64 300\n\
         kernel-core 6.10.1-200.fc40.x86_64 2000\npackage kernel-modules is not installed\n",
    )];
    let items = look(&f.env(answers), &[system::kernels]);
    assert_eq!(items[0].bytes, Some(300));
    assert!(matches!(items[0].removal, Removal::ByItself { .. }));

    let f = Fixture::new();
    f.distribution("debian");
    f.tool("apt-get");
    f.text("sys/proc/sys/kernel/osrelease", "6.1.0-20-amd64\n");
    let bad: Answers = &[("apt-get -s autoremove", "Remv linux-image-6.1.0-20-amd64 [6.1]\n")];
    assert!(look(&f.env(bad), &[system::kernels])[0].unknown.is_some());
    let fine: Answers = &[
        (
            "apt-get -s autoremove",
            "Remv linux-image-6.1.0-10-amd64 [6.1]\nRemv libfoo [1]\n",
        ),
        ("dpkg-query -W", "2048\n"),
    ];
    let items = look(&f.env(fine), &[system::kernels]);
    assert_eq!(items[0].bytes, Some(2048 * 1024));
    let line = "apt-get autoremove".to_string();
    assert_eq!(items[0].removal, Removal::Command { line, root: true });
}

#[test]
fn tools_say_their_own_totals() {
    let f = Fixture::new();
    for tool in ["flatpak", "snap", "docker"] {
        f.tool(tool);
    }
    f.write("sys/var/lib/snapd/snaps/core_1.snap", 500);
    let answers: Answers = &[
        ("flatpak list --app", "org.gnome.Platform/x86_64/46\n"),
        (
            "flatpak list --runtime",
            "org.gnome.Platform/x86_64/46\t1.0\u{a0}GB\norg.gnome.Platform/x86_64/44\t900.5\u{a0}MB\n\
             org.gnome.Platform.Locale/x86_64/46\t5\u{a0}MB\n",
        ),
        (
            "snap list --all",
            "Name Version Rev Tracking Publisher Notes\ncore 16 1 stable c disabled\ncore 16 2 stable c core\n",
        ),
        ("systemctl is-active", "active\n"),
        (
            "docker --host",
            "{\"Type\":\"Images\",\"Reclaimable\":\"5GB (68%)\"}\n{\"Type\":\"Local Volumes\",\"Reclaimable\":\"60GB\"}\n{\"Type\":\"Build Cache\",\"Reclaimable\":\"2GB\"}\n",
        ),
    ];
    let rules: &[Rule] = &[tools::flatpak, tools::snap, tools::containers];
    let items = look(&f.env(answers), rules);
    assert_eq!(find(&items, "flatpak").bytes, Some(900_500_000));
    assert_eq!(find(&items, "snap").bytes, Some(500));
    // volumes hold data that exists nowhere else
    assert_eq!(find(&items, "containers:docker").bytes, Some(7_000_000_000));
}

#[test]
fn a_stopped_docker_is_not_asked() {
    let f = Fixture::new();
    f.tool("docker");
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let mut env = f.env(&[]);
    env.run = Box::new(move |_, _, program, _| {
        log.lock().unwrap().push(program.to_string());
        Ok(Ran {
            ok: false,
            stdout: "inactive\n".into(),
            stderr: String::new(),
        })
    });
    let items = look(&env, &[tools::containers]);
    assert!(items[0].unknown.is_some());
    assert_eq!(*asked.lock().unwrap(), ["systemctl"]);
}

#[test]
fn a_missing_tool_gives_no_item() {
    let f = Fixture::new();
    f.distribution("debian");
    let rules: &[Rule] = &[tools::flatpak, tools::snap, tools::containers, system::kernels];
    assert!(look(&f.env(&[]), rules).is_empty());
}

#[test]
fn every_command_is_one_of_the_fixed_ones() {
    let fixed = [
        "apt-get clean",
        "apt-get autoremove",
        "dnf clean packages",
        "zypper clean",
        "zypper purge-kernels",
        "paccache -r",
        "journalctl --vacuum-time=2weeks",
        "flatpak uninstall --unused",
        "docker system prune -a",
        "podman system prune -a",
        "pip cache purge",
        "uv cache clean",
        "npm cache clean --force",
        "go clean -modcache",
    ];
    let source = [
        include_str!("system.rs"),
        include_str!("tools.rs"),
        include_str!("developer.rs"),
    ]
    .concat();
    let written = source
        .split("command(\"")
        .skip(1)
        .chain(source.split("line: \"").skip(1));
    for line in written.map(|s| s.split('"').next().unwrap()) {
        assert!(fixed.contains(&line), "{line}");
    }
}

fn hangs(env: &Env, out: &Out) {
    tools::snap(env, out);
}

#[test]
fn a_tool_that_hangs_is_given_up_and_holds_up_nothing() {
    static BOTH: [Rule; 2] = [hangs, caches::thumbnails];
    let f = Fixture::new();
    f.tool("snap");
    f.write("home/.cache/thumbnails/a.png", 100);
    let mut env = f.env(&[]);
    env.run = Box::new(|limit, cancel, _, _| changes::run_within(limit, cancel, "sleep", &["30"]));
    env.limit = Duration::from_secs(1);
    let began = Instant::now();
    let run = start_with(&BOTH, Arc::default(), move || env);
    let mut got = Vec::new();
    while let Event::Item(item) = run.events.recv_timeout(Duration::from_secs(10)).unwrap() {
        got.push((item.id.clone(), item.unknown.is_some(), began.elapsed()));
    }
    assert_eq!(got[0].0, "thumbnails");
    assert!(got[0].2 < Duration::from_millis(900), "{got:?}");
    assert_eq!((got[1].0.as_str(), got[1].1), ("snap", true));
    assert!(began.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_folder_named_other_is_not_the_group_of_small_ones() {
    let f = Fixture::new();
    f.write("home/.cache/other/blob", 30 * MB);
    f.write("home/.cache/small/blob", 1000);
    f.write("home/.cache/tiny/blob", 1000);
    let items = look(&f.env(&[]), &[caches::apps]);
    let mut all = ids(&items);
    all.sort();
    assert_eq!(
        all,
        ["cache:/small", "cache:other"],
        "ticking one must not tick the other"
    );
    assert_eq!(find(&items, "cache:/small").paths.len(), 2);
}
