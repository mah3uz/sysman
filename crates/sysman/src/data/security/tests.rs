use std::collections::HashMap;

use journal::Entry;

use super::*;
use crate::data::logs::Query;

const HOUR: u64 = 3600 * SECOND;
const NOW: u64 = 500 * HOUR;

pub(crate) type Writer = &'static [(&'static str, &'static str)];

const SSHD: Writer = &[
    ("_UID", "0"),
    ("_EXE", "/usr/lib/ssh/sshd-session"),
    ("_COMM", "sshd-session"),
];
const SDDM: Writer = &[
    ("_UID", "0"),
    ("_EXE", "/usr/lib/sddm/sddm-helper"),
    ("_COMM", "sddm-helper"),
];
pub(crate) const SUDO: Writer = &[("_UID", "1000"), ("_EXE", "/usr/bin/sudo"), ("_COMM", "sudo")];
const DOAS: Writer = &[("_UID", "0"), ("_EXE", "/usr/bin/doas"), ("_COMM", "doas")];
const POLKIT: Writer = &[
    ("_UID", "102"),
    ("_SYSTEMD_UNIT", "polkit.service"),
    ("_COMM", "polkitd"),
];
const MANAGER: Writer = &[
    ("_PID", "1"),
    ("_UID", "0"),
    ("UNIT", "run-p1-i2.service"),
    ("MESSAGE_ID", UNIT_STARTED),
];
const WRONG_SUDO: &str = "pam_unix(sudo:auth): authentication failure; logname=alex uid=1000 euid=0 tty=/dev/pts/1 ruser=alex rhost=  user=alex";

pub(crate) fn line(ago_s: u64, writer: Writer, message: &str) -> Entry {
    let mut e = Entry {
        t_us: NOW - ago_s * SECOND,
        fields: Default::default(),
    };
    for (k, v) in writer.iter().chain(&[("MESSAGE", message), ("SYSLOG_FACILITY", "10")]) {
        e.fields.insert((*k).into(), (*v).into());
    }
    e
}

pub(crate) fn read(mut lines: Vec<Entry>) -> Book {
    lines.sort_by_key(|e| std::cmp::Reverse(e.t_us));
    digest(lines.into_iter().map(Ok), &demo::names(), usize::MAX).unwrap()
}

fn row(g: &Group) -> Vec<&str> {
    g.values.iter().map(|(_, v)| &**v).collect()
}

#[test]
fn no_password_in_a_command_reaches_anything_shown() {
    const SECRET: &str = "hunter2secret";
    let command = format!("/usr/bin/mysql --user=alex --password={SECRET} -e status");
    let curl = format!("/usr/bin/curl -u alex:{SECRET} https://example.org");
    let mut lines = vec![];
    for (i, c) in [command, curl].iter().enumerate() {
        let ago = 100 * (i as u64 + 1);
        lines.push(line(
            ago,
            SUDO,
            &format!("alex : TTY=pts/1 ; PWD=/ ; USER=root ; COMMAND={c}"),
        ));
        lines.push(line(
            ago + 1,
            SUDO,
            &format!("alex : command not allowed ; TTY=pts/1 ; PWD=/ ; USER=root ; COMMAND={c}"),
        ));
        lines.push(line(
            ago + 2,
            DOAS,
            &format!("alex ran command {c} as root from /home/alex"),
        ));
        lines.push(line(ago + 3, DOAS, &format!("command not permitted for alex: {c}")));
        lines.push(line(ago + 4, MANAGER, &format!("Started [run0] {c}.")));
        lines.push(line(ago + 5, POLKIT, &format!("Operator of unix-session:2 FAILED to authenticate to gain authorization for action org.example.x for unix-process:9:1 [{c}] (owned by unix-user:alex)")));
    }
    let n = lines.len();
    let book = read(lines);
    let commands = book.groups.iter().filter(|g| g.get(Field::Command).is_some()).count();
    assert_eq!(commands, n, "every one of them is listed: {:#?}", book.groups);
    let all = format!("{book:?}");
    assert!(
        all.contains("mysql") && all.contains("curl"),
        "the rest of the command stays"
    );
    assert!(!all.contains(SECRET), "{all}");
}

#[test]
fn a_name_that_is_no_account_is_counted_but_never_shown() {
    const TYPED: &str = "my-Passw0rd";
    let book = read(vec![
        line(9, SSHD, &format!("Invalid user {TYPED} from 192.0.2.7 port 4000")),
        line(
            8,
            SSHD,
            &format!("Failed password for invalid user {TYPED} from 192.0.2.7 port 4000 ssh2"),
        ),
        line(
            7,
            SSHD,
            &format!(
                "error: maximum authentication attempts exceeded for invalid user {TYPED} from 192.0.2.7 port 4000 ssh2 [preauth]"
            ),
        ),
        line(
            6,
            SDDM,
            &format!(
                "pam_unix(sddm:auth): authentication failure; logname= uid=0 euid=0 tty=:0 ruser= rhost=  user={TYPED}"
            ),
        ),
        line(5, SSHD, &format!("Invalid user {TYPED} from 192.0.2.8 port 4000")),
    ]);
    assert!(!format!("{book:?}").contains(TYPED), "{book:#?}");
    let users: Vec<_> = book.groups.iter().map(|g| g.get(Field::User).map(|u| &**u)).collect();
    assert_eq!(users, [Some("Unknown user"); 4]);
    let tries: u32 = book
        .groups
        .iter()
        .filter(|g| g.outcome == Outcome::Failed)
        .flat_map(|g| &g.times)
        .map(|t| t.n)
        .sum();
    assert_eq!(tries, 3, "the line that only names the user is not a second try");
}

#[test]
fn wrong_passwords_are_told_with_the_sign_in_they_led_to() {
    let failed = "pam_unix(sddm:auth): authentication failure; logname= uid=0 euid=0 tty=:0 ruser= rhost=  user=alex";
    let opened = "pam_unix(sddm:session): session opened for user alex(uid=1000) by (uid=0)";
    let book = read(vec![
        line(9000, SDDM, failed),
        line(130, SDDM, failed),
        line(120, SDDM, failed),
        line(100, SDDM, opened),
        line(50, SDDM, opened),
    ]);
    let signed_in = book.groups.iter().find(|g| g.outcome == Outcome::Allowed).unwrap();
    assert_eq!(
        row(signed_in),
        ["alex", "This computer", "Login screen (sddm)", "Signed in"]
    );
    let wrong: Vec<u32> = signed_in.times.iter().map(|t| t.wrong).collect();
    assert_eq!(
        wrong,
        [2, 0],
        "hours ago is another matter, and the next sign-in had none"
    );
}

#[test]
fn a_mistyped_sudo_password_is_part_of_its_command_and_not_a_row_of_its_own() {
    let ran = "alex : TTY=pts/1 ; PWD=/ ; USER=root ; COMMAND=/usr/bin/id";
    let book = read(vec![line(20, SUDO, WRONG_SUDO), line(10, SUDO, ran)]);
    assert_eq!(book.groups.len(), 1, "{:#?}", book.groups);
    assert_eq!(book.groups[0].times[0].wrong, 1);
    let alone = read(vec![line(20, SUDO, WRONG_SUDO)]);
    assert_eq!(
        row(&alone.groups[0]),
        ["alex", "Wrong password", "pts/1", "sudo"],
        "nothing followed it"
    );
    assert_eq!(alone.groups[0].part, Part::Rights);
}

#[test]
fn a_script_that_may_not_ask_is_not_told_as_a_refusal() {
    let asked = "alex : a password is required ; PWD=/ ; USER=root ; COMMAND=/usr/bin/true";
    let book = read(vec![line(9, SUDO, WRONG_SUDO), line(5, SUDO, asked)]);
    assert_eq!(book.groups.len(), 1, "the wrong password belongs to it");
    let g = &book.groups[0];
    assert_eq!((g.outcome, g.times[0].wrong), (Outcome::Failed, 1));
    assert_eq!(
        g.get(Field::Result).map(|r| &**r),
        Some("Not run: no password was given")
    );
}

#[test]
fn what_is_not_understood_is_counted_by_program() {
    const DROPBEAR: Writer = &[
        ("_UID", "0"),
        ("_COMM", "dropbear"),
        ("SYSLOG_IDENTIFIER", "drop\u{202e}bear"),
    ];
    const CRON: Writer = &[("_UID", "0"), ("_EXE", "/usr/bin/crond"), ("_COMM", "crond")];
    let book = read(vec![
        line(9, DROPBEAR, "Password auth succeeded for 'alex' from 192.0.2.7:4000"),
        line(8, DROPBEAR, "Exit (alex): Disconnect received"),
        line(
            7,
            CRON,
            "pam_unix(crond:session): session opened for user root(uid=0) by root(uid=0)",
        ),
        line(6, SSHD, "Connection closed by 192.0.2.7 port 4000"),
        line(5, SSHD, "Something new in OpenSSH 12"),
        line(4, MANAGER, "Started A service of no interest."),
    ]);
    let unknown: HashMap<&str, u64> = book.unknown.iter().map(|(p, n)| (&**p, *n)).collect();
    assert_eq!(
        unknown,
        HashMap::from([("drop bear", 2), ("sshd-session", 1)]),
        "never silently dropped"
    );
    assert_eq!(book.lines, 5, "units starting are not sign-in lines");
    assert!(book.groups.is_empty(), "a scheduled job is nobody signing in");
}

#[test]
fn hostile_names_are_shortened_cleaned_and_quoted_in_the_link_to_logs() {
    const FTP: Writer = &[("_UID", "0"), ("_EXE", "/usr/bin/vsftpd"), ("_COMM", "vsftpd")];
    let host = format!("x\"/.*/{}", "a".repeat(500));
    let book = read(vec![line(
        5,
        FTP,
        &format!("pam_unix(vsftpd:auth): authentication failure; logname= uid=0 euid=0 tty=ftp ruser=x rhost={host}"),
    )]);
    let g = &book.groups[0];
    assert!(g.get(Field::From).unwrap().chars().count() <= 65, "{g:?}");
    let q = Query::parse(&g.query, NOW, &TimeZone::UTC);
    assert!(q.only.patterns.is_empty() && q.problems.is_empty(), "{}", g.query);
    assert!(
        q.only.text.iter().any(|t| t.starts_with("x\"/.*/")),
        "found as plain text: {:?}",
        q.only.text
    );
}

#[test]
fn reading_stops_at_the_newest_events_and_says_so() {
    let ran = |ago| {
        line(
            ago,
            SUDO,
            &format!("alex : PWD=/ ; USER=root ; COMMAND=/usr/bin/id {ago}"),
        )
    };
    let mut lines: Vec<Entry> = (1..=9).map(ran).collect();
    lines.sort_by_key(|e| std::cmp::Reverse(e.t_us));
    let book = digest(lines.into_iter().map(Ok), &demo::names(), 4).unwrap();
    assert_eq!((book.groups.len(), book.short), (4, Some(Short::TooMany)));
    assert_eq!(
        book.from_us,
        NOW - 4 * SECOND,
        "older ones are not claimed to have been looked at"
    );
}

#[test]
fn a_rows_link_finds_its_own_line() {
    let sudo = line(10, SUDO, "alex : TTY=pts/1 ; PWD=/ ; USER=root ; COMMAND=/usr/bin/id");
    let ssh = line(
        9,
        SSHD,
        "Accepted publickey for alex from 192.0.2.7 port 4000 ssh2: ED25519 SHA256:abc",
    );
    let failed = line(
        8,
        SSHD,
        "Failed password for invalid user bob from 203.0.113.5 port 51000 ssh2",
    );
    for e in [sudo, ssh, failed] {
        let book = read(vec![e.clone()]);
        let text = between(&book.groups[0].query, e.t_us, e.t_us, &TimeZone::UTC);
        let q = Query::parse(&text, NOW, &TimeZone::UTC);
        let (from, to) = q.window().unwrap();
        assert!(
            q.problems.is_empty() && from <= e.t_us && e.t_us <= to.unwrap(),
            "{text}"
        );
        assert!(q.search().is_none_or(|s| s.matches(&e)), "{text}");
    }
}
