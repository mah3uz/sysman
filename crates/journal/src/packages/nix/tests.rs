use std::cell::RefCell;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;

use super::*;

const DAY: u64 = 86_400_000_000;

struct Made {
    dir: tempfile::TempDir,
    refs: RefCell<HashMap<String, String>>,
    asked: RefCell<Vec<String>>,
    count: std::cell::Cell<u32>,
}

impl Made {
    fn new() -> Made {
        Made {
            dir: tempfile::tempdir().unwrap(),
            refs: Default::default(),
            asked: Default::default(),
            count: Default::default(),
        }
    }

    fn nix(&self) -> Nix {
        Nix::new(self.dir.path(), Path::new("/home/alice/.local/state"), "alice")
    }

    fn real(&self, path: &str) -> PathBuf {
        self.dir.path().join(path.trim_start_matches('/'))
    }

    fn store(&self, name: &str) -> String {
        self.count.set(self.count.get() + 1);
        let path = format!("/nix/store/{:032}-{name}", self.count.get());
        fs::create_dir_all(self.real(&path)).unwrap();
        path
    }

    fn link(&self, at: &str, to: &str) {
        let at = self.real(at);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        let _ = fs::remove_file(&at);
        symlink(to, at).unwrap();
    }

    /// An environment with these packages as references, each with a program of its name.
    fn environment(&self, name: &str, packages: &[&str]) -> String {
        let env = self.store(name);
        let mut refs = String::new();
        for package in packages {
            let path = self.store(package);
            let program = format!("{path}/bin/{package}");
            fs::create_dir_all(self.real(&path).join("bin")).unwrap();
            fs::write(self.real(&program), "").unwrap();
            self.link(&format!("{env}/bin/{package}"), &program);
            refs.push_str(&path);
            refs.push('\n');
        }
        self.refs.borrow_mut().insert(env.clone(), refs);
        env
    }

    fn system(&self, kernel: &str, packages: &[&str], of_alice: &[&str]) -> String {
        let top = self.store("nixos-system");
        self.link(&format!("{top}/sw"), &self.environment("system-path", packages));
        let kernel = self.store(kernel);
        fs::write(self.real(&kernel).join("bzImage"), "").unwrap();
        self.link(&format!("{top}/kernel"), &format!("{kernel}/bzImage"));
        let etc = self.store("etc");
        self.link(
            &format!("{etc}/etc/profiles/per-user/alice"),
            &self.environment("user-environment", of_alice),
        );
        self.link(&format!("{top}/etc"), &format!("{etc}/etc"));
        top
    }

    fn generation(&self, profile: &str, number: u64, target: &str, day: u64) {
        let link = format!("{profile}-{number}-link");
        self.link(&link, target);
        let path = std::ffi::CString::new(self.real(&link).as_os_str().as_bytes()).unwrap();
        let time = libc::timespec {
            tv_sec: (day * DAY / 1_000_000) as libc::time_t,
            tv_nsec: 0,
        };
        // SAFETY: the path is a NUL-terminated string and `times` holds the two entries the call reads.
        let set = unsafe {
            let times = [time, time];
            libc::utimensat(libc::AT_FDCWD, path.as_ptr(), times.as_ptr(), libc::AT_SYMLINK_NOFOLLOW)
        };
        assert_eq!(set, 0);
    }

    /// Points the profile at one of its generations.
    fn switch(&self, profile: &str, number: u64) {
        let name = profile.rsplit('/').next().unwrap();
        self.link(profile, &format!("{name}-{number}-link"));
    }

    fn run(&self, args: &[&str]) -> Option<String> {
        assert_eq!(args[..2], ["--query", "--references"]);
        self.asked.borrow_mut().push(args[2].into());
        self.refs.borrow().get(args[2]).cloned()
    }

    fn history(&self) -> History {
        self.nix().history(0, u64::MAX, &|args| self.run(args))
    }
}

const SYSTEM: &str = "/nix/var/nix/profiles/system";

fn lines(tx: &Transaction) -> Vec<String> {
    let text = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".into());
    let line = |c: &Change| format!("{:?} {} {} {}", c.action, c.name, text(&c.old), text(&c.new));
    tx.changes.iter().map(line).collect()
}

#[test]
fn a_new_system_generation_lists_what_differs_from_the_one_before() {
    let made = Made::new();
    let first = made.system(
        "linux-6.18.71",
        &[
            "htop-3.5.1",
            "tree-2.3.2",
            "glibc-2.42-103-bin",
            "fuse-2.9.9",
            "nix-info",
            "shadow-4.19.4-su",
        ],
        &["jq-1.8.2-bin"],
    );
    let second = made.system(
        "linux-6.19.1",
        &[
            "htop-3.5.3",
            "hello-2.12.3",
            "glibc-2.41-1-bin",
            "nix-info",
            "shadow-4.19.4",
        ],
        &["jq-1.8.2"],
    );
    made.generation(SYSTEM, 1, &first, 1);
    made.generation(SYSTEM, 2, &second, 2);
    let history = made.history();
    assert!(!history.partial && !history.gap);
    assert_eq!(history.first_us, Some(DAY));
    let [tx] = &history.transactions[..] else {
        panic!("{history:?}")
    };
    assert_eq!((tx.manager, tx.start_us), (Manager::Nix, 2 * DAY));
    assert_eq!(
        lines(tx),
        [
            "Removed fuse 2.9.9 -",
            "Downgraded glibc 2.42-103 2.41-1",
            "Installed hello - 2.12.3",
            "Upgraded htop 3.5.1 3.5.3",
            "Upgraded linux 6.18.71 6.19.1",
            "Removed tree 2.3.2 -",
        ]
    );
    assert!(tx.warnings.is_empty());
}

#[test]
fn a_rebuild_with_the_same_versions_says_nothing_and_a_rollback_goes_back() {
    let made = Made::new();
    let old = made.system("linux-6.18.71", &["htop-3.5.1"], &[]);
    let new = made.system("linux-6.18.71", &["htop-3.5.3"], &[]);
    let rebuilt = made.system("linux-6.18.71", &["htop-3.5.3"], &[]);
    for (number, target) in [(1, &old), (2, &new), (3, &rebuilt), (4, &old)] {
        made.generation(SYSTEM, number, target, number);
    }
    let found = made.history().transactions;
    let at: Vec<u64> = found.iter().map(|t| t.start_us / DAY).collect();
    assert_eq!(at, [2, 4]);
    assert_eq!(lines(&found[1]), ["Downgraded htop 3.5.3 3.5.1"]);
}

#[test]
fn removed_generations_are_stepped_over_and_said() {
    let made = Made::new();
    made.generation(SYSTEM, 39, &made.system("linux-6.18.71", &["htop-3.5.1"], &[]), 1);
    made.generation(SYSTEM, 42, &made.system("linux-6.18.71", &["htop-3.5.3"], &[]), 2);
    let history = made.history();
    assert!(history.gap);
    assert_eq!(
        history.transactions[0].warnings,
        ["compared with generation 39, as those between it and 42 were removed"]
    );
}

#[test]
fn a_users_own_profiles_are_read_from_the_new_and_the_old_place() {
    let made = Made::new();
    let profile = "/home/alice/.local/state/nix/profiles/profile";
    made.generation(profile, 1, &made.environment("profile", &["firefox-133.0"]), 1);
    made.generation(
        profile,
        2,
        &made.environment("profile", &["firefox-134.0", "env-manifest.nix"]),
        2,
    );
    let home = "/nix/var/nix/profiles/per-user/alice/home-manager";
    for (number, packages) in [
        (1, &["home-manager-path"][..]),
        (2, &["home-manager-path", "htop-3.3.0"]),
    ] {
        let generation = made.store("home-manager-generation");
        made.link(
            &format!("{generation}/home-path"),
            &made.environment("home-manager-path", packages),
        );
        made.generation(home, number, &generation, number + 2);
    }
    let found: Vec<_> = made.history().transactions.iter().flat_map(lines).collect();
    assert_eq!(found, ["Upgraded firefox 133.0 134.0", "Installed htop - 3.3.0"]);
}

#[test]
fn without_nix_store_the_programs_are_listed_and_called_partial() {
    let made = Made::new();
    made.generation(SYSTEM, 1, &made.system("linux-6.18.71", &["htop-3.5.1"], &[]), 1);
    made.generation(
        SYSTEM,
        2,
        &made.system("linux-6.18.71", &["htop-3.5.3", "hello-2.12.3"], &[]),
        2,
    );
    let history = made.nix().history(0, u64::MAX, &|_| None);
    assert!(history.partial);
    assert_eq!(history.transactions[0].warnings, [PARTIAL]);
    assert_eq!(
        lines(&history.transactions[0]),
        ["Installed hello - 2.12.3", "Upgraded htop 3.5.1 3.5.3"]
    );
}

#[test]
fn a_store_path_is_asked_for_once_and_only_for_the_time_asked_about() {
    let made = Made::new();
    for number in 1..=3 {
        let target = made.system("linux-6.18.71", &[&format!("htop-{number}")], &[]);
        made.generation(SYSTEM, number, &target, number);
    }
    let nix = made.nix();
    let run = |args: &[&str]| made.run(args);
    assert_eq!(nix.history(3 * DAY, u64::MAX, &run).transactions.len(), 1);
    assert_eq!(made.asked.borrow().len(), 4, "the two generations that are compared");
    assert_eq!(nix.history(0, u64::MAX, &run).transactions.len(), 2);
    assert_eq!(made.asked.borrow().len(), 6);
}

#[test]
fn without_the_profiles_folder_nothing_is_read_or_run() {
    let made = Made::new();
    let run = |_: &[&str]| panic!("nix-store must not run");
    assert!(made.nix().history(0, u64::MAX, &run).transactions.is_empty());
    let mut seen = BTreeMap::new();
    assert!(made.nix().switched(&mut seen, &run).is_empty());
    assert!(seen.is_empty());
}

#[test]
fn a_switch_a_rollback_and_a_test_are_each_told_once() {
    let made = Made::new();
    let old = made.system("linux-6.18.71", &["htop-3.5.1"], &[]);
    let new = made.system("linux-6.18.71", &["htop-3.5.3"], &[]);
    let tried = made.system("linux-6.18.71", &["htop-3.5.3", "hello-2.12.3"], &[]);
    made.generation(SYSTEM, 1, &old, 1);
    made.switch(SYSTEM, 1);
    made.link("/run/current-system", &old);
    let nix = made.nix();
    let mut seen = BTreeMap::new();
    let quiet = |_: &[&str]| panic!("nix-store must not run while nothing moved");
    assert!(
        nix.switched(&mut seen, &quiet).is_empty(),
        "the first look only remembers"
    );
    assert!(nix.switched(&mut seen, &quiet).is_empty());

    let told = |seen: &mut BTreeMap<String, String>| -> Vec<Vec<String>> {
        nix.switched(seen, &|args| made.run(args)).iter().map(lines).collect()
    };
    made.generation(SYSTEM, 2, &new, 2);
    made.switch(SYSTEM, 2);
    made.link("/run/current-system", &new);
    assert_eq!(told(&mut seen), [["Upgraded htop 3.5.1 3.5.3"]]);

    made.switch(SYSTEM, 1);
    made.link("/run/current-system", &old);
    assert_eq!(told(&mut seen), [["Downgraded htop 3.5.3 3.5.1"]]);

    made.link("/run/current-system", &tried);
    assert_eq!(
        told(&mut seen),
        [["Installed hello - 2.12.3", "Upgraded htop 3.5.1 3.5.3"]]
    );

    made.generation(SYSTEM, 2, &new, 2);
    made.switch(SYSTEM, 2);
    assert_eq!(told(&mut seen).len(), 1, "a generation made for the next start");
    made.link("/run/current-system", &new);
    assert!(told(&mut seen).is_empty(), "the start into it was told");
}
