use std::path::Path;

use schema::helper::{Request, SOCKET};
use schema::startup::{Answer, Kind as Told};

use super::{Item, Kind, OTHERS, Owner, clean, hash, tell_apart};

use crate::data::open_files::{Cancel, ask};

/// What starts for the other users and which keys sign in to them, or why the helper could not say.
pub fn others(cancel: &Cancel) -> Result<Answer, String> {
    // SAFETY: getuid has no preconditions.
    others_of(Path::new(SOCKET), unsafe { libc::getuid() }, cancel)
}

fn others_of(socket: &Path, own: u32, cancel: &Cancel) -> Result<Answer, String> {
    let mut answer: Answer = ask(socket, &Request::Startup, cancel)?;
    answer.items.retain(|i| i.uid != own);
    answer.unreadable.retain(|u| u.uid != Some(own));
    Ok(answer)
}

/// As the app's own reader would give it. The answer names no package and tells only what was not a password.
pub fn items(answer: &Answer) -> Vec<Item> {
    let item = |i: &schema::startup::Item| {
        let schedule = i.schedule.clone().unwrap_or_default();
        let what = match i.kind {
            Told::Cron | Told::SshKey => hash(&[&i.runs]),
            _ => i.name.clone(),
        };
        Item {
            id: format!("{OTHERS}{}:{:?}:{}:{what}", i.uid, i.kind, i.path.display()),
            fingerprint: hash(&[&i.runs, &schedule]),
            kind: match i.kind {
                Told::Unit => Kind::Unit,
                Told::Timer => Kind::Timer,
                Told::DropIn => Kind::DropIn,
                Told::Cron => Kind::Cron,
                Told::Autostart => Kind::Autostart,
                Told::SshKey => Kind::SshKey,
            },
            name: clean(&i.name),
            description: clean(&schedule),
            runs: clean(&i.runs),
            user: clean(&i.user),
            path: i.path.clone(),
            changed: i.changed,
            enabled: i.enabled,
            owner: Owner::Unknown("this is not looked up for other users' files".into()),
            modified_since_install: None,
            user_manager: matches!(i.kind, Told::Unit | Told::Timer | Told::DropIn),
        }
    };
    let mut items: Vec<Item> = answer.items.iter().map(item).collect();
    tell_apart(&mut items);
    items
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    use serde_json::{Value, json};

    use super::*;
    use crate::data::startup::{Marks, new_since};

    fn asked(reply: Value) -> Result<Answer, String> {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("helper.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let helper = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(stream.try_clone().unwrap())
                .read_line(&mut line)
                .unwrap();
            writeln!(stream, "{reply}").unwrap();
            line
        });
        let answer = others_of(&socket, 1000, &Cancel::default());
        assert_eq!(helper.join().unwrap(), "{\"cmd\":\"startup\"}\n");
        answer
    }

    #[test]
    fn this_users_own_items_are_left_to_the_apps_own_reader() {
        let item = |uid: u32| {
            json!({"kind": "ssh_key", "name": "k", "runs": "ssh-ed25519 SHA256:x", "user": "u", "uid": uid,
                   "path": "/k", "enabled": true})
        };
        let why = |uid: Option<u32>| json!({"uid": uid, "what": "/x", "why": "larger than 64 kB"});
        let answer = asked(json!({
            "items": [item(1000), item(0), item(1001)],
            "unreadable": [why(Some(1000)), why(Some(1001)), why(None)],
            "homes_error": "hidden",
        }))
        .unwrap();
        assert_eq!(answer.items.iter().map(|i| i.uid).collect::<Vec<_>>(), [0, 1001]);
        assert_eq!(
            answer.unreadable.iter().map(|u| u.uid).collect::<Vec<_>>(),
            [Some(1001), None]
        );
        assert_eq!(
            answer.homes_error.as_deref(),
            Some("hidden"),
            "never read as nothing found"
        );
    }

    #[test]
    fn the_first_answer_about_other_users_is_a_first_look_at_each_part_of_it() {
        let item = |kind: &str, runs: &str| json!({"kind": kind, "name": "n", "runs": runs, "user": "ana", "uid": 1001, "path": "/p", "enabled": true});
        let of = |all: Value| items(&serde_json::from_value(json!({"items": all, "unreadable": []})).unwrap());
        let new = |marks: &Marks, now: &[Item]| new_since(now, marks.seen.as_ref()).len();
        let mut marks = Marks::default();
        marks.look(&[]);
        let tables = of(json!([item("cron", "a")]));
        assert_eq!(
            new(&marks, &tables),
            0,
            "the helper was switched on, nobody added anything"
        );
        marks.look_at_others(&tables, false);
        let more = of(json!([item("cron", "a"), item("cron", "b"), item("ssh_key", "k")]));
        assert_eq!(new(&marks, &more), 1, "homes were closed until now, crontabs were not");
        marks.look_at_others(&more, true);
        let key = of(json!([item("ssh_key", "k"), item("ssh_key", "k2")]));
        assert_eq!(new(&marks, &key), 1);
        let twice = of(json!([item("cron", "a"), item("cron", "a")]));
        assert_ne!(twice[0].id, twice[1].id);
    }

    #[test]
    fn why_there_is_no_answer_is_told_apart() {
        let older = asked(json!({"error": "expected {\"cmd\":\"status\"} or {\"cmd\":\"read\"}"}));
        assert!(older.unwrap_err().contains("older than this app"));
        let failed = asked(json!({"error": "/etc/passwd: gone"}));
        assert!(failed.unwrap_err().contains("/etc/passwd: gone"));

        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("helper.sock");
        let ask = || others_of(&socket, 1000, &Cancel::default()).unwrap_err();
        assert!(ask().contains("not running"));
        let _listener = UnixListener::bind(&socket).unwrap();
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert!(ask().contains("may not ask"));
    }
}
