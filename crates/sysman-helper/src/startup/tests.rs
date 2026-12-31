use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

use super::*;

const BO: u32 = 4242;
const KEY: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIAcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcH";
const KEY_PRINT: &str = "SHA256:gNSIRW+2Iyiuvsdp/bgjy38bvWHw6wQm3tuoXrl3WjQ";
const BARE: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIAkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJ";
const BARE_PRINT: &str = "SHA256:xcTb/ZL8NmQsvo9k2j/c7dIyp7nvDnswfPZHlzcZwz0";

/// `ana` is whoever runs the tests; what is hers counts as root's in `bo`'s home.
struct Machine {
    dir: tempfile::TempDir,
    me: u32,
}

impl Machine {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let me = fs::metadata(dir.path()).unwrap().uid();
        let m = Self { dir, me };
        m.write(
            "etc/passwd",
            &format!(
                "ana:x:{me}:{me}::/home/ana:/bin/sh\nbo:x:{BO}:{BO}::/home/bo:/bin/sh\ndaemon:x:2:2::/:/bin/false\n"
            ),
        );
        fs::create_dir_all(m.dir.path().join("home/ana")).unwrap();
        fs::create_dir_all(m.dir.path().join("home/bo")).unwrap();
        m
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    }

    fn link(&self, to: &str, path: &str) {
        let path = self.dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(to, path).unwrap();
    }

    fn read_until(&self, stop: Stop) -> Answer {
        let mut mounts = Table::new();
        mounts.add(&b"1 0 8:1 / / rw - ext4 /dev/x rw\n"[..], b"/", 0, &|| false);
        read_with(self.dir.path(), &mounts, self.me, stop).unwrap()
    }

    fn read(&self) -> Answer {
        self.read_until(&|| false)
    }
}

fn of(answer: &Answer, kind: Kind) -> Vec<(&str, &str, &str, bool)> {
    let items = answer.items.iter().filter(|i| i.kind == kind);
    items
        .map(|i| (i.user.as_str(), i.name.as_str(), i.runs.as_str(), i.enabled))
        .collect()
}

fn whys(answer: &Answer) -> Vec<(&str, &str)> {
    let all = answer.unreadable.iter();
    all.map(|u| (u.what.as_str(), u.why.as_str())).collect()
}

#[test]
fn crontabs_give_schedule_and_command_and_nothing_else_they_hold() {
    let m = Machine::new();
    m.write(
        "var/spool/cron/crontabs/bo",
        "# note hunter-comment\nDB_PASSWORD=hunter-env\n\n\
         5 4 * jan-mar MON-Fri\tmysql -phunter-arg shop < \\%F.sql%hunter-stdin\n\
         -@Daily curl https://bo:hunter-url@example.org/\n\
         my secret pass word is hunter-line\n\
         @often hunter-nick\n61 * * * * hunter-minute\n* * * * *\n",
    );
    m.write("var/spool/cron/crontabs/gone", "* * * * * hunter-orphan\n");
    m.write("var/spool/cron/crontabs/tmp.x1", "");
    let answer = m.read();
    assert_eq!(
        of(&answer, Kind::Cron),
        [
            ("bo", "bo", "mysql -p*** shop < %F.sql", true),
            ("bo", "bo", "curl https://bo:***@example.org/", true),
        ]
    );
    let schedules: Vec<_> = answer.items.iter().filter_map(|i| i.schedule.as_deref()).collect();
    assert_eq!(schedules, ["5 4 * jan-mar MON-Fri", "@Daily"]);
    let table = "/var/spool/cron/crontabs";
    assert_eq!(
        whys(&answer),
        [
            (&*format!("{table}/gone"), "/etc/passwd has no account of this name"),
            (&*format!("{table}/bo line 6"), "not a schedule and a command"),
            (&*format!("{table}/bo line 7"), "not a schedule and a command"),
            (&*format!("{table}/bo line 8"), "not a schedule and a command"),
            (&*format!("{table}/bo line 9"), "not a schedule and a command"),
        ]
    );
    let sent = serde_json::to_string(&answer).unwrap();
    assert!(!sent.contains("hunter"), "{sent}");
    assert_eq!(serde_json::from_str::<Answer>(&sent).unwrap(), answer);
}

#[test]
fn keys_are_type_fingerprint_and_comment_and_never_key_material() {
    let m = Machine::new();
    let broken = KEY.split_at(40);
    m.write(
        "home/bo/.ssh/authorized_keys",
        &format!(
            "ssh-ed25519 {KEY} bo@desk\ncommand=\"hunter-option\" ssh-ed25519 {BARE}\n\
             ssh-ed25519 {} {}\n-----BEGIN hunter-private-----\nssh-ed25519 {KEY} two ssh-ed25519 {BARE}\n",
            broken.0, broken.1
        ),
    );
    m.write("home/bo/.ssh/authorized_keys2", &format!("ssh-ed25519 {KEY} second\n"));
    m.write("home/bo/.ssh/id_ed25519", "hunter-identity");
    m.write(
        "home/bo/.ssh/id_ed25519.pub",
        &format!("ssh-ed25519 {KEY} hunter-pub\n"),
    );
    let answer = m.read();
    let runs = |print: &str| format!("ssh-ed25519 {print}");
    assert_eq!(
        of(&answer, Kind::SshKey),
        [
            ("bo", "bo@desk", &*runs(KEY_PRINT), true),
            ("bo", BARE_PRINT, &*runs(BARE_PRINT), true),
            ("bo", "two ssh-ed25519 ***", &*runs(KEY_PRINT), true),
            ("bo", "second", &*runs(KEY_PRINT), true),
        ]
    );
    let file = "/home/bo/.ssh/authorized_keys";
    let why = "not a key that could be read";
    assert_eq!(
        whys(&answer),
        [(&*format!("{file} line 3"), why), (&*format!("{file} line 4"), why)]
    );
    let sent = serde_json::to_string(&answer).unwrap();
    for secret in ["hunter", "AAAA", broken.1, &KEY[20..40]] {
        assert!(!sent.contains(secret), "{secret} in {sent}");
    }
}

#[test]
fn autostart_entries_are_told_even_when_what_they_run_is_not() {
    let m = Machine::new();
    let at = |name: &str| format!("home/bo/.config/autostart/{name}");
    m.write(
        &at("chat.desktop"),
        "[Desktop Entry]\nName=Chat\nComment=hunter-comment\nExec=chat --token hunter-token\n[Desktop Action x]\nExec=hunter-action\n",
    );
    m.write(&at("off.desktop"), "[Desktop Entry]\nExec=off\nHidden=true\n");
    m.write(&at("notes.txt"), "hunter-notes");
    m.write(
        &at("big.desktop"),
        &format!("[Desktop Entry]\nExec=big\n#{}", "x".repeat(70_000)),
    );
    m.write("elsewhere", "[Desktop Entry]\nExec=hunter-linked\n");
    m.link("../../../../elsewhere", &at("linked.desktop"));
    m.link("/dev/null", &at("masked.desktop"));
    let answer = m.read();
    assert_eq!(
        of(&answer, Kind::Autostart),
        [
            ("bo", "big.desktop", "", true),
            ("bo", "Chat", "chat --token ***", true),
            ("bo", "linked.desktop", "", true),
            ("bo", "masked.desktop", "", false),
            ("bo", "off.desktop", "off", false),
        ]
    );
    assert_eq!(
        whys(&answer),
        [
            ("/home/bo/.config/autostart/big.desktop", "larger than 64 kB"),
            (
                "/home/bo/.config/autostart/linked.desktop",
                "a symbolic link, which is not followed"
            ),
        ]
    );
    assert!(!serde_json::to_string(&answer).unwrap().contains("hunter"));
}

#[test]
fn enabled_units_are_found_by_name_and_their_link_is_not_followed() {
    let m = Machine::new();
    let own = "home/bo/.config/systemd/user";
    m.write("elsewhere.service", "[Service]\nExecStart=hunter-linked\n");
    m.write(
        &format!("{own}/sync@.service"),
        "[Service]\nEnvironment=KEY=hunter-env\nExecStart=-/usr/bin/mysql \\\n# hunter-comment\n  -phunter-arg %i\nExecStop=hunter-stop\n",
    );
    m.link(
        "/elsewhere.service",
        &format!("{own}/default.target.wants/sync@home.service"),
    );
    m.write(
        "usr/lib/systemd/user/clean.timer",
        "[Timer]\nOnCalendar=daily\nOnBootSec=5min\n",
    );
    m.write(
        "usr/lib/systemd/user/clean.service",
        "[Service]\nExecStart=/usr/bin/clean\n",
    );
    m.link(
        "/usr/lib/systemd/user/clean.timer",
        &format!("{own}/timers.target.wants/clean.timer"),
    );
    m.write(
        &format!("{own}/clean.service.d/more.conf"),
        "[Service]\nExecStart=\nExecStart=clean --all\n",
    );
    m.write(
        &format!("{own}/idle.service"),
        "[Service]\nExecStart=hunter-not-enabled\n",
    );
    m.link("/dev/null", &format!("{own}/off.service"));
    m.link("x", &format!("{own}/default.target.wants/off.service"));
    m.link(
        "/elsewhere.service",
        &format!("{own}/default.target.wants/lost.service"),
    );
    let answer = m.read();
    assert_eq!(
        of(&answer, Kind::Unit),
        [
            ("bo", "lost.service", "", true),
            ("bo", "off.service", "", false),
            ("bo", "sync@home.service", "-/usr/bin/mysql    -p*** %i", true),
        ]
    );
    assert_eq!(
        of(&answer, Kind::Timer),
        [("bo", "clean.timer", "clean.service: clean --all", true)]
    );
    assert_eq!(
        of(&answer, Kind::DropIn),
        [("bo", "clean.service: more.conf", "clean --all", true)]
    );
    let timer = answer.items.iter().find(|i| i.kind == Kind::Timer).unwrap();
    assert_eq!(timer.schedule.as_deref(), Some("OnCalendar=daily; OnBootSec=5min"));
    assert_eq!(timer.path, Path::new("/usr/lib/systemd/user/clean.timer"));
    let lost = format!("/{own}/default.target.wants/lost.service");
    assert_eq!(whys(&answer), [(&*lost, "its unit file was not found")]);
    assert!(!serde_json::to_string(&answer).unwrap().contains("hunter"));
}

#[test]
fn a_timer_cannot_name_a_file_outside_the_unit_folders() {
    let m = Machine::new();
    let own = "home/bo/.config/systemd/user";
    m.write(&format!("{own}/x.timer"), "[Timer]\nUnit=../../../private/x.service\n");
    m.write("home/bo/private/x.service", "[Service]\nExecStart=hunter\n");
    m.link("x", &format!("{own}/timers.target.wants/x.timer"));
    assert_eq!(of(&m.read(), Kind::Timer), [("bo", "x.timer", "x.service", true)]);
}

#[test]
fn hidden_home_folders_are_an_error_and_not_nothing_found() {
    let m = Machine::new();
    m.write("var/spool/cron/bo", "@reboot sync\n");
    m.write("home/bo/.config/autostart/a.desktop", "[Desktop Entry]\nExec=a\n");
    let mut mounts = Table::new();
    let home = m.dir.path().join("home");
    let text = format!(
        "1 0 8:1 / / rw - ext4 /dev/x rw\n2 1 0:25 /systemd/inaccessible/dir {} ro - tmpfs tmpfs ro\n",
        home.display()
    );
    mounts.add(text.as_bytes(), b"/", 0, &|| false);
    let answer = read_with(m.dir.path(), &mounts, m.me, &|| false).unwrap();
    assert!(answer.homes_error.as_deref().unwrap().contains("ProtectHome"));
    assert_eq!(
        of(&answer, Kind::Cron),
        [("bo", "bo", "sync", true)],
        "crontabs are not in homes"
    );
    assert_eq!(answer.items.len(), 1);
    assert_eq!(m.read().homes_error, None);
}

#[test]
fn a_persons_missing_home_is_told_and_a_service_accounts_is_not() {
    let m = Machine::new();
    m.write(
        "etc/passwd",
        "cat:x:1001:1::/home/cat:/bin/sh\nftp:x:14:14::/srv/ftp:/bin/false\n",
    );
    assert_eq!(whys(&m.read()), [("/home/cat", "there is no such file or folder")]);
}

#[test]
fn one_user_with_too_much_hides_nothing_of_the_others() {
    let m = Machine::new();
    for n in 0..MAX_FILES_EACH + 50 {
        m.write(
            &format!("home/ana/.config/autostart/{n:04}.desktop"),
            "[Desktop Entry]\nExec=x\n",
        );
        m.link("x", &format!("home/ana/.config/systemd/user/a.wants/{n}.service"));
    }
    m.write("home/bo/.config/autostart/his.desktop", "[Desktop Entry]\nExec=his\n");
    let answer = m.read();
    assert!(of(&answer, Kind::Autostart).contains(&("bo", "his.desktop", "his", true)));
    assert_eq!(
        whys(&answer),
        [(
            "what else ana starts",
            "more than is read for one user, or too slow to read"
        )]
    );
    let read = of(&answer, Kind::Autostart).iter().filter(|i| i.2 == "x").count();
    assert!(read < MAX_FILES_EACH, "{read}");

    let item = answer.items[0].clone();
    let of_uid = |uid, n| vec![Item { uid, ..item.clone() }; n];
    let (items, total) = share(vec![of_uid(1, 5000), of_uid(2, 3)]);
    assert_eq!((items.len(), total), (MAX_ITEMS, Some(5003)));
    assert_eq!(items.iter().filter(|i| i.uid == 2).count(), 3);
    let long = Item {
        runs: "x".repeat(MAX_BYTES / 10),
        ..item.clone()
    };
    let (items, total) = share(vec![vec![long; 20], of_uid(2, 1)]);
    assert!(items.len() < 12 && items.iter().any(|i| i.uid == 2));
    assert_eq!(total, Some(21));
    assert_eq!(share(vec![of_uid(1, 3)]).1, None);
}

#[test]
fn a_flood_of_reasons_is_counted_and_does_not_grow_the_answer() {
    let m = Machine::new();
    m.write("var/spool/cron/ana", &"nonsense\n".repeat(500));
    let answer = m.read();
    assert_eq!(answer.unreadable.len(), MAX_UNREADABLE_EACH);
    assert_eq!(answer.more_unreadable, 500 - MAX_UNREADABLE_EACH as u64);
}

#[test]
fn running_out_of_time_says_how_many_accounts_are_left() {
    let m = Machine::new();
    let answer = m.read_until(&|| true);
    assert_eq!(whys(&answer), [("3 more accounts", "there was no time left for them")]);
}

#[test]
fn an_account_listed_twice_is_read_once() {
    let m = Machine::new();
    m.write(
        "etc/passwd",
        &format!("bo:x:{BO}:1::/home/bo:\nbob:x:{BO}:1::/home/bo:\nbo:x:{BO}:1::/home/bo:\n"),
    );
    m.write("home/bo/.config/autostart/a.desktop", "[Desktop Entry]\nExec=a\n");
    assert_eq!(m.read().items.len(), 1);
}

#[test]
fn no_text_a_user_can_write_stops_the_helper() {
    let pieces = [
        "ssh-ed25519",
        " ",
        "\t",
        "\"",
        "\\",
        "%",
        "\\%",
        "=",
        "Exec",
        "ExecStart=",
        "\\\n",
        "\n",
        "@daily",
        "*",
        "/",
        "~",
        "-",
        ",",
        "é",
        "\u{202e}",
        "\0",
        "://",
        ":",
        "@",
        "mysql",
        "-p",
        "'",
        "$(",
        "AAAA",
        "[Desktop Entry]\n",
        "&",
    ];
    let mut seed = 7u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    for _ in 0..5000 {
        let text: String = (0..next() % 24).map(|_| pieces[next() % pieces.len()]).collect();
        parse::desktop(&text);
        let texts = [text.clone()];
        parse::commands(&texts);
        parse::schedule(&texts);
        parse::template(&text);
        parse::activates(&text, &texts);
        for (_, line) in parse::lines(&text) {
            parse::cron(line);
            Key::parse(line).map(|k| parse::comment(&k.comment));
        }
    }
}
