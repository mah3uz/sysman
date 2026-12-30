use anyhow::Result;
use journal::auth::{From, Kind, auth_event};
use journal::categories::ids;
use journal::reader::{Fields, Filter, Seek};
use journal::{Entry, auth::AuthEvent};

use super::open_journal;

const SIGN_IN_LINES: usize = 60;
const SIGN_IN_WINDOW_US: u64 = 60_000_000;

/// What logind and the sign-in program wrote about a session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Session {
    pub user: Option<String>,
    pub from: Option<String>,
    pub start_us: u64,
    pub end_us: Option<u64>,
}

/// `None` when logind wrote nothing about it that may be read.
pub fn session(boot_id: &str, id: u32) -> Result<Option<Session>> {
    let mut journal = open_journal()?;
    // any program can write a SESSION_ID, so only logind's own lines count
    let filter = Filter::default()
        .any([("MESSAGE_ID", ids::SESSION_NEW), ("MESSAGE_ID", ids::SESSION_STOP)])
        .any([("SESSION_ID", id.to_string())])
        .any([("_BOOT_ID", boot_id)])
        .any([("_SYSTEMD_UNIT", "systemd-logind.service")]);
    journal.set_filter(&filter)?;
    journal.seek(Seek::Head)?;
    let mut told = vec![];
    while told.len() < 2
        && let Some(e) = journal.next(Fields::All)?
    {
        told.push(e);
    }
    let Some(mut session) = of(&told) else { return Ok(None) };
    if let Some(leader) = told[0].get("LEADER") {
        let filter = Filter::default().any([("_PID", leader)]).any([("_BOOT_ID", boot_id)]);
        journal.set_filter(&filter)?;
        let from = session.start_us.saturating_sub(SIGN_IN_WINDOW_US);
        journal.seek(Seek::Realtime(from))?;
        let mut lines = vec![];
        while lines.len() < SIGN_IN_LINES
            && let Some(e) = journal.next(Fields::All)?
            && e.t_us <= session.start_us + SIGN_IN_WINDOW_US
        {
            lines.push(e);
        }
        session.from = place(lines.iter().filter_map(auth_event));
    }
    Ok(Some(session))
}

fn of(told: &[Entry]) -> Option<Session> {
    let is = |e: &&Entry, id| e.get("MESSAGE_ID") == Some(id);
    let new = told.first().filter(|e| is(e, ids::SESSION_NEW))?;
    Some(Session {
        user: new.get("USER_ID").map(str::to_string),
        from: None,
        start_us: new.t_us,
        end_us: told.iter().find(|e| is(e, ids::SESSION_STOP)).map(|e| e.t_us),
    })
}

/// The program that asks for a password on this computer names no address, so its name stands for the place.
fn place(events: impl Iterator<Item = AuthEvent>) -> Option<String> {
    let mut signed_in: Vec<AuthEvent> = events
        .filter(|e| e.kind == Kind::SignedIn && e.trusted && e.service != "systemd-logind")
        .collect();
    let remote = signed_in
        .iter()
        .position(|e| matches!(e.from, Some(From::Address(_) | From::Host(_))));
    let event = signed_in.swap_remove(remote.unwrap_or(0).min(signed_in.len().checked_sub(1)?));
    Some(match event.from {
        Some(From::Address(a)) => format!("{a}, through {}", event.service),
        Some(From::Host(h)) => format!("{h}, through {}", event.service),
        Some(From::Local) | None => format!("this computer, through {}", event.service),
    })
}

/// Whether logind still holds the session, for one that began in the running boot.
pub fn is_open(id: u32) -> bool {
    std::path::Path::new("/run/systemd/sessions")
        .join(id.to_string())
        .exists()
}

#[cfg(test)]
mod tests {
    use super::super::index::tests::entry;
    use super::*;

    fn logind(t: u64, id: &str) -> Entry {
        entry(t, 6, "systemd-logind", "", &[("MESSAGE_ID", id), ("USER_ID", "alex")])
    }

    fn root(comm: &str, message: &str) -> AuthEvent {
        let fields = [("_UID", "0"), ("_COMM", comm), ("_TRANSPORT", "syslog")];
        auth_event(&entry(1, 6, comm, message, &fields)).expect("a sign-in")
    }

    #[test]
    fn a_session_whose_start_is_no_longer_in_the_journal_gets_no_false_start() {
        let whole = of(&[logind(10, ids::SESSION_NEW), logind(90, ids::SESSION_STOP)]).unwrap();
        assert_eq!((whole.start_us, whole.end_us), (10, Some(90)));
        assert_eq!(whole.user.as_deref(), Some("alex"));
        assert_eq!(of(&[logind(90, ids::SESSION_STOP)]), None);
    }

    #[test]
    fn a_remote_sign_in_is_told_from_one_at_the_computer() {
        let ssh = [
            root(
                "sshd-session",
                "Accepted publickey for alex from 192.0.2.7 port 50412 ssh2: ED25519 SHA256:x",
            ),
            root(
                "gdm-session-wor",
                "pam_unix(gdm-password:session): session opened for user alex(uid=1000) by alex(uid=0)",
            ),
        ];
        let [remote, local] = ssh;
        let from = place([local.clone(), remote].into_iter()).unwrap();
        assert!(from.starts_with("192.0.2.7"), "the address says more: {from}");
        assert_eq!(
            place([local].into_iter()).as_deref(),
            Some("this computer, through gdm-password")
        );
        assert_eq!(place(std::iter::empty()), None, "nothing is guessed");
    }
}
