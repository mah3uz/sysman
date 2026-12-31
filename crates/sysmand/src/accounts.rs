use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use journal::Entry;
use journal::auth::{Kind, auth_event};
use schema::startup::{Key, clean};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::events::Event;

const QUIET_NS: i128 = 2_000_000_000;
const MOST_BYTES: u64 = 4 << 20;
const FIRST_PERSON: u32 = 1000;
const NOBODY: u32 = 65534;
const ADMINS: [&str; 8] = [
    "wheel",
    "sudo",
    "admin",
    "docker",
    "disk",
    "libvirt",
    "lxd",
    "incus-admin",
];
const TOOLS: [&str; 8] = [
    "useradd", "usermod", "userdel", "adduser", "deluser", "gpasswd", "groupmod", "chsh",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct User {
    uid: u32,
    gid: u32,
    shell: String,
}

impl User {
    fn signs_in(&self) -> bool {
        let shell = self.shell.rsplit('/').next().unwrap_or_default();
        !matches!(shell, "nologin" | "false" | "sync" | "shutdown" | "halt")
    }

    /// Packages make accounts below the first person's, a few of them with a shell.
    fn person(&self) -> bool {
        self.signs_in() && self.uid >= FIRST_PERSON && self.uid != NOBODY
    }
}

type Users = BTreeMap<String, User>;
/// Each administrator group's id and listed members.
type Groups = BTreeMap<String, (u32, BTreeSet<String>)>;
/// Fingerprint and comment; the key itself is never kept.
type Keys = BTreeMap<String, String>;

/// What was last seen. A part is `None` until it has been read once, and nothing is said about it then.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Seen {
    users: Option<Users>,
    groups: Option<Groups>,
    keys: Option<Keys>,
}

/// Modification and change times, size and inode.
type Stamp = (i128, i128, u64, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let m = fs::metadata(path).ok()?;
    let ns = |s: i64, ns: i64| i128::from(s) * 1_000_000_000 + i128::from(ns);
    Some((
        ns(m.mtime(), m.mtime_nsec()),
        ns(m.ctime(), m.ctime_nsec()),
        m.size(),
        m.ino(),
    ))
}

pub struct Watch {
    files: [PathBuf; 3],
    uid: u32,
    stamps: Option<[Option<Stamp>; 3]>,
}

enum Text {
    Is(String),
    Missing,
    Unreadable,
}

fn read(path: &Path) -> Text {
    // a pipe in a file's place would hold the thread
    let text = fs::metadata(path).and_then(|m| {
        if !m.is_file() || m.len() > MOST_BYTES {
            return Err(ErrorKind::Unsupported.into());
        }
        let mut bytes = Vec::new();
        File::open(path)?.take(MOST_BYTES).read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    });
    match text {
        Ok(text) => Text::Is(text),
        Err(e) if e.kind() == ErrorKind::NotFound => Text::Missing,
        Err(_) => Text::Unreadable,
    }
}

/// `None` for a file caught half written: cut off inside a line, a line short of fields, or no root left.
fn table(text: &str, fields: usize) -> Option<Vec<Vec<&str>>> {
    if !text.ends_with('\n') {
        return None;
    }
    let lines = text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with(['#', '+', '-']));
    let rows: Vec<Vec<&str>> = lines.map(|l| l.split(':').collect()).collect();
    let whole = rows.iter().all(|r| r.len() == fields);
    (whole && rows.iter().any(|r| r[0] == "root" && r[2] == "0")).then_some(rows)
}

fn users(text: &str) -> Option<Users> {
    table(text, 7)?
        .into_iter()
        .map(|r| {
            let user = User {
                uid: r[2].parse().ok()?,
                gid: r[3].parse().ok()?,
                shell: clean(r[6]),
            };
            Some((clean(r[0]), user))
        })
        .collect()
}

fn groups(text: &str) -> Option<Groups> {
    table(text, 4)?
        .into_iter()
        .filter(|r| ADMINS.contains(&r[0]))
        .map(|r| {
            let members = r[3].split(',').filter(|m| !m.is_empty()).map(clean).collect();
            Some((r[0].to_string(), (r[2].parse().ok()?, members)))
        })
        .collect()
}

fn keys(text: &str) -> Option<Keys> {
    let mut out = Keys::new();
    let lines = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'));
    for line in lines {
        match Key::parse(line) {
            Some(key) => drop(out.insert(key.fingerprint, key.comment)),
            // a last line with no end may still be being written
            None if !text.ends_with('\n') && text.trim_end().ends_with(line) => return None,
            None => {}
        }
    }
    Some(out)
}

/// The administrator groups of each account, by membership or as its own group.
fn admins(users: &Users, groups: &Groups) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (group, (gid, members)) in groups {
        let primary = users.iter().filter(|(_, u)| u.gid == *gid).map(|(name, _)| name);
        for name in members.iter().chain(primary) {
            out.entry(name.clone()).or_default().insert(group.clone());
        }
    }
    out
}

fn listed(groups: &[String]) -> String {
    match groups {
        [rest @ .., last] if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => groups.join(""),
    }
}

fn event(t: i64, change: &str, account: &str, summary: String, mut data: serde_json::Value) -> Event {
    let fingerprint = data["fingerprint"].as_str().unwrap_or_default();
    let key = format!("{change}:{account}:{fingerprint}");
    data["change"] = change.into();
    data["account"] = account.into();
    data["severity"] = match change {
        "uid0" | "key_added" => "warning",
        _ => "normal",
    }
    .into();
    Event {
        t,
        kind: "account".into(),
        key,
        boot_id: None,
        summary,
        data,
    }
}

fn account_events(old: &Seen, new: &Seen, [passwd_t, group_t]: [i64; 2]) -> Vec<Event> {
    let (Some(was), Some(is)) = (&old.users, &new.users) else {
        return Vec::new();
    };
    let none = BTreeMap::new();
    let both = old.groups.as_ref().zip(new.groups.as_ref());
    let (had, has) = match both {
        Some((a, b)) => (admins(was, a), admins(is, b)),
        None => (none.clone(), none),
    };
    let names: BTreeSet<&String> = was
        .keys()
        .chain(is.keys())
        .chain(had.keys())
        .chain(has.keys())
        .collect();
    let mut out = Vec::new();
    for name in names {
        let empty = BTreeSet::new();
        let (before, after) = (had.get(name).unwrap_or(&empty), has.get(name).unwrap_or(&empty));
        let joined: Vec<String> = after.difference(before).cloned().collect();
        let left: Vec<String> = before.difference(after).cloned().collect();
        let (mut said_joined, mut said_left) = (false, false);
        match (was.get(name), is.get(name)) {
            (a, Some(b)) if b.uid == 0 && name != "root" && a.is_none_or(|a| a.uid != 0) => {
                said_joined = true;
                let summary = format!("{name} has UID 0, the same rights as root");
                out.push(event(passwd_t, "uid0", name, summary, json!({ "groups": joined })));
            }
            (None, Some(b)) if b.person() => {
                said_joined = true;
                let summary = match &joined[..] {
                    [] => format!("New account {name}"),
                    groups => format!("New account {name}, in {}", listed(groups)),
                };
                out.push(event(passwd_t, "added", name, summary, json!({ "groups": joined })));
            }
            (Some(a), None) if a.person() || a.uid == 0 => {
                said_left = true;
                let summary = format!("Account {name} removed");
                out.push(event(passwd_t, "removed", name, summary, json!({ "groups": left })));
            }
            (Some(a), Some(b)) => {
                let mut what = Vec::new();
                if a.uid != b.uid && (a.signs_in() || b.signs_in()) {
                    what.push(format!("UID {} to {}", a.uid, b.uid));
                }
                // a package may move a system account between shells; gaining one that signs in is another matter
                let watched = a.person() || b.person() || b.uid == 0 || !a.signs_in();
                if a.shell != b.shell && b.uid != NOBODY && watched && (a.signs_in() || b.signs_in()) {
                    what.push(format!("login shell {} to {}", a.shell, b.shell));
                }
                if !what.is_empty() {
                    let what = what.join(", ");
                    let summary = format!("{name}: {what}");
                    out.push(event(passwd_t, "changed", name, summary, json!({ "what": what })));
                }
            }
            _ => {}
        }
        if !said_joined && !joined.is_empty() {
            let summary = format!("{name} added to {}", listed(&joined));
            out.push(event(group_t, "joined", name, summary, json!({ "groups": joined })));
        }
        if !said_left && !left.is_empty() {
            let summary = format!("{name} removed from {}", listed(&left));
            out.push(event(group_t, "left", name, summary, json!({ "groups": left })));
        }
    }
    out
}

fn key_events(old: &Keys, new: &Keys, owner: &str, t: i64) -> Vec<Event> {
    let one = |change: &str, words: &str, fingerprint: &String, comment: &String| {
        let named = if comment.is_empty() { fingerprint } else { comment };
        let summary = format!("{words} for {owner}: {named}");
        let data = json!({ "fingerprint": fingerprint, "comment": comment });
        event(t, change, owner, summary, data)
    };
    let added = new.iter().filter(|(f, _)| !old.contains_key(*f));
    let removed = old.iter().filter(|(f, _)| !new.contains_key(*f));
    added
        .map(|(f, c)| one("key_added", "New SSH key", f, c))
        .chain(removed.map(|(f, c)| one("key_removed", "SSH key removed", f, c)))
        .collect()
}

impl Watch {
    pub fn new(root: &Path, home: &Path, uid: u32) -> Watch {
        Watch {
            files: [
                root.join("etc/passwd"),
                root.join("etc/group"),
                home.join(".ssh/authorized_keys"),
            ],
            uid,
            stamps: None,
        }
    }

    /// The changes since `saved`, which is brought up to date. A file written in the last moments is left for the next
    /// call, as is one that changes while it is read.
    pub fn poll(&mut self, saved: &mut Option<String>, now: SystemTime) -> Vec<Event> {
        let stamps = self.files.each_ref().map(|f| stamp(f));
        if self.stamps == Some(stamps) {
            return Vec::new();
        }
        let now_ns = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i128);
        let busy = stamps
            .iter()
            .flatten()
            .any(|s| (now_ns - s.0.max(s.1)).abs() < QUIET_NS);
        if busy {
            return Vec::new();
        }
        let texts = self.files.each_ref().map(|f| read(f));
        if self.files.each_ref().map(|f| stamp(f)) != stamps {
            return Vec::new();
        }
        self.stamps = Some(stamps);

        let old: Seen = saved
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        let [passwd, group, authorized] = &texts;
        let parsed = |t: &Text| match t {
            Text::Is(t) => Some(t.clone()),
            _ => None,
        };
        let new = Seen {
            users: parsed(passwd).and_then(|t| users(&t)).or_else(|| old.users.clone()),
            groups: parsed(group).and_then(|t| groups(&t)).or_else(|| old.groups.clone()),
            keys: match authorized {
                Text::Is(t) => keys(t).or_else(|| old.keys.clone()),
                // no file yet is no keys, so the first one added later is news
                Text::Missing => Some(old.keys.clone().unwrap_or_default()),
                Text::Unreadable => old.keys.clone(),
            },
        };

        let now_s = (now_ns / 1_000_000_000) as i64;
        let at = stamps.map(|s| s.map_or(now_s, |s| ((s.0.max(s.1) / 1_000_000_000) as i64).min(now_s)));
        let mut out = account_events(&old, &new, [at[0], at[1]]);
        if let (Some(was), Some(is)) = (&old.keys, &new.keys) {
            let owner = new
                .users
                .iter()
                .flatten()
                .find(|(_, u)| u.uid == self.uid)
                .map_or_else(|| self.uid.to_string(), |(name, _)| name.clone());
            out.extend(key_events(was, is, &owner, at[2]));
        }
        *saved = serde_json::to_string(&new).ok();
        out
    }
}

/// The account of a UID, as last seen.
pub fn name_of(saved: Option<&str>, uid: u32) -> Option<String> {
    let seen: Seen = serde_json::from_str(saved?).ok()?;
    seen.users?
        .into_iter()
        .find(|(_, u)| u.uid == uid)
        .map(|(name, _)| name)
}

/// Says who made a change when the journal lines around it name exactly one person.
pub fn say_who(event: &mut Event, lines: &[Entry], name: impl Fn(u32) -> Option<String>) {
    let account = event.data["account"].as_str().unwrap_or_default().to_string();
    let groups: Vec<&str> = event.data["groups"]
        .as_array()
        .map(|g| g.iter().filter_map(|g| g.as_str()).collect())
        .unwrap_or_default();
    // no account tool writes a key file
    if event.data["fingerprint"].is_string() {
        return;
    }
    let mut who = BTreeSet::new();
    for a in lines.iter().filter_map(auth_event) {
        let about = match a.kind {
            Kind::AccountAdded | Kind::AccountChanged | Kind::AccountRemoved | Kind::GroupChanged => match &a.user {
                Some(user) => *user == account,
                None => a.group.as_deref().is_some_and(|g| groups.contains(&g)),
            },
            Kind::Elevated if a.service == "sudo" => a.command.as_deref().is_some_and(|c| {
                let mut words = c.split_whitespace();
                let tool = words.next().and_then(|w| w.rsplit('/').next());
                tool.is_some_and(|t| TOOLS.contains(&t)) && words.any(|w| w == account)
            }),
            _ => false,
        };
        if about {
            let by = match a.kind {
                Kind::Elevated => a.by,
                _ => a.uid.and_then(&name).or(a.by),
            };
            who.extend(by);
        }
    }
    if who.len() == 1 {
        event.data["by"] = who.pop_first().into();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use serde_json::Value;

    use super::*;

    const PASSWD: &str = "root:x:0:0::/root:/bin/bash\nana:x:1000:1000::/home/ana:/bin/zsh\n";
    const GROUP: &str = "root:x:0:\nwheel:x:998:ana\ndocker:x:970:\nana:x:1000:\n";

    struct Machine {
        dir: tempfile::TempDir,
        saved: Option<String>,
        watch: Watch,
    }

    impl Machine {
        fn new() -> Machine {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir_all(dir.path().join("etc")).unwrap();
            fs::create_dir_all(dir.path().join(".ssh")).unwrap();
            let watch = Watch::new(dir.path(), dir.path(), 1000);
            let mut m = Machine {
                dir,
                saved: None,
                watch,
            };
            m.write("etc/passwd", PASSWD);
            m.write("etc/group", GROUP);
            assert_eq!(m.poll(), [], "the first run records nothing");
            m
        }

        fn write(&mut self, path: &str, text: &str) {
            fs::write(self.dir.path().join(path), text).unwrap();
        }

        fn poll(&mut self) -> Vec<Event> {
            let later = SystemTime::now() + Duration::from_secs(10);
            self.watch.poll(&mut self.saved, later)
        }

        fn restart(&mut self) {
            self.watch = Watch::new(self.dir.path(), self.dir.path(), 1000);
        }
    }

    fn told(events: &[Event]) -> Vec<&str> {
        events.iter().map(|e| e.summary.as_str()).collect()
    }

    /// A public key made of nothing, so no real one is in the source.
    fn key(fill: u8, comment: &str) -> String {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut blob = Vec::new();
        for field in [&b"ssh-ed25519"[..], &[fill; 32]] {
            blob.extend((field.len() as u32).to_be_bytes());
            blob.extend(field);
        }
        let mut text = String::new();
        for chunk in blob.chunks(3) {
            let bits = chunk
                .iter()
                .enumerate()
                .fold(0u32, |all, (i, b)| all | u32::from(*b) << (16 - 8 * i));
            (0..=chunk.len()).for_each(|i| text.push(A[(bits >> (18 - 6 * i)) as usize & 63] as char));
        }
        format!("ssh-ed25519 {text} {comment}\n")
    }

    #[test]
    fn a_change_made_while_the_collector_was_off_is_found_once() {
        let mut m = Machine::new();
        m.restart();
        m.write("etc/passwd", &format!("{PASSWD}bo:x:1001:1001::/home/bo:/bin/bash\n"));
        m.write("etc/group", &GROUP.replace("wheel:x:998:ana", "wheel:x:998:ana,bo"));
        let found = m.poll();
        assert_eq!(told(&found), ["New account bo, in wheel"], "one event, not two");
        assert_eq!(found[0].data["severity"], "normal");
        m.restart();
        assert_eq!(m.poll(), [], "and not again after the next start");
    }

    #[test]
    fn a_packages_system_account_is_quiet_until_it_gets_power() {
        let mut m = Machine::new();
        let system = "git:x:972:972::/:/usr/bin/nologin\npostgres:x:971:971::/var/lib/postgres:/bin/bash\n";
        m.write("etc/passwd", &format!("{PASSWD}{system}"));
        assert_eq!(m.poll(), []);
        m.write(
            "etc/passwd",
            &format!("{PASSWD}{}", system.replace("/usr/bin/nologin", "/bin/sh")),
        );
        assert_eq!(told(&m.poll()), ["git: login shell /usr/bin/nologin to /bin/sh"]);
        m.write("etc/group", &GROUP.replace("docker:x:970:", "docker:x:970:ana"));
        assert_eq!(told(&m.poll()), ["ana added to docker"]);
    }

    #[test]
    fn a_second_root_is_worth_a_look_and_a_removed_account_is_one_event() {
        let mut m = Machine::new();
        m.write("etc/passwd", &format!("{PASSWD}toor:x:0:0::/root:/bin/sh\n"));
        let found = m.poll();
        assert_eq!(told(&found), ["toor has UID 0, the same rights as root"]);
        assert_eq!(found[0].data["severity"], "warning");
        m.write("etc/passwd", "root:x:0:0::/root:/bin/bash\n");
        m.write("etc/group", &GROUP.replace("wheel:x:998:ana", "wheel:x:998:"));
        assert_eq!(told(&m.poll()), ["Account ana removed", "Account toor removed"]);
    }

    #[test]
    fn a_file_written_again_with_the_same_accounts_says_nothing() {
        let mut m = Machine::new();
        m.write("etc/passwd.new", PASSWD);
        fs::rename(m.dir.path().join("etc/passwd.new"), m.dir.path().join("etc/passwd")).unwrap();
        assert_eq!(m.poll(), []);
    }

    #[test]
    fn a_file_caught_half_written_or_gone_is_no_news() {
        let mut m = Machine::new();
        let cut = format!("{}sh", PASSWD.trim_end_matches("zsh\n"));
        for text in ["", "root:x:0:0::/root:/bin/bash\nana:x:10", "root:x:0:0::/root\n", &cut] {
            m.write("etc/passwd", text);
            assert_eq!(m.poll(), [], "{text:?}");
        }
        m.write("etc/group", "");
        assert_eq!(m.poll(), []);
        fs::remove_file(m.dir.path().join("etc/passwd")).unwrap();
        assert_eq!(m.poll(), []);
        m.write("etc/passwd", PASSWD);
        m.write("etc/group", GROUP);
        assert_eq!(m.poll(), [], "what was seen before is still what is compared with");
    }

    #[test]
    fn a_file_is_read_only_once_it_is_quiet() {
        let mut m = Machine::new();
        m.write("etc/passwd", "root:x:0:0::/root:/bin/bash\n");
        assert_eq!(m.watch.poll(&mut m.saved, SystemTime::now()), [], "just written");
        assert_eq!(told(&m.poll()), ["Account ana removed"]);
    }

    #[test]
    fn a_key_is_known_by_fingerprint_and_comment_and_kept_nowhere() {
        let mut m = Machine::new();
        let line = key(7, "bo@laptop");
        m.write(".ssh/authorized_keys", &line);
        let found = m.poll();
        assert_eq!(
            told(&found),
            ["New SSH key for ana: bo@laptop"],
            "no file before means no keys"
        );
        assert_eq!(found[0].data["severity"], "warning");
        assert!(found[0].data["fingerprint"].as_str().unwrap().starts_with("SHA256:"));
        let blob = line.split(' ').nth(1).unwrap();
        let kept = format!("{found:?} {}", m.saved.as_deref().unwrap());
        assert!(!kept.contains(blob), "{kept}");

        let cut = &line[..30];
        m.write(".ssh/authorized_keys", cut);
        assert_eq!(m.poll(), [], "half a key");
        fs::remove_file(m.dir.path().join(".ssh/authorized_keys")).unwrap();
        assert_eq!(m.poll(), []);
        m.write(".ssh/authorized_keys", &key(9, ""));
        let found = m.poll();
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].summary, "SSH key removed for ana: bo@laptop");
    }

    fn logged(exe: &str, loginuid: &str, message: &str) -> Entry {
        let fields = [
            ("_UID", "0"),
            ("_EXE", exe),
            ("_AUDIT_LOGINUID", loginuid),
            ("MESSAGE", message),
        ];
        let fields: BTreeMap<String, String> = fields.map(|(k, v)| (k.into(), v.into())).into();
        Entry { t_us: 0, fields }
    }

    #[test]
    fn who_did_it_is_said_only_when_the_journal_names_one_person() {
        let name = |uid| (uid == 1000).then(|| "ana".to_string());
        let by = |lines: &[Entry]| {
            let mut e = event(0, "added", "bo", String::new(), json!({ "groups": [] }));
            say_who(&mut e, lines, name);
            e.data["by"].clone()
        };
        let useradd = |uid| logged("/usr/bin/useradd", uid, "new user: name=bo, UID=1001, GID=1001");
        assert_eq!(by(&[useradd("1000")]), "ana");
        let sudo = logged(
            "/usr/bin/sudo",
            "1000",
            "sam : TTY=pts/0 ; PWD=/ ; USER=root ; COMMAND=/usr/bin/useradd bo",
        );
        assert_eq!(by(std::slice::from_ref(&sudo)), "sam");
        assert_eq!(by(&[sudo, useradd("1000")]), Value::Null, "two people");
        let other = logged("/usr/bin/useradd", "1000", "new user: name=cy, UID=1002, GID=1002");
        assert_eq!(by(&[other]), Value::Null);
        assert_eq!(by(&[]), Value::Null);
    }
}
