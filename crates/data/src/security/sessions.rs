use std::time::Duration;

use journal::categories::CRON_IDENTIFIERS;
use schema::startup::clean;
use zbus::zvariant::OwnedObjectPath;

use crate::why::{Props, bus_within, get_all, take};

const LOGIND: &str = "org.freedesktop.login1";
const TIMEOUT: Duration = Duration::from_secs(3);
const TEXT_CHARS: usize = 64;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub user: String,
    /// The other computer, for a session over the network.
    pub remote: Option<String>,
    pub is_remote: bool,
    pub kind: String,
    pub desktop: String,
    pub service: String,
    pub seat: String,
    pub tty: String,
    pub locked: bool,
    pub since_us: u64,
    pub idle_since_us: Option<u64>,
}

fn text(props: &mut Props, key: &str) -> String {
    let text: String = take(props, key).unwrap_or_default();
    clean(&text).trim().chars().take(TEXT_CHARS).collect()
}

fn session(id: &str, mut p: Props) -> Option<Session> {
    let service = text(&mut p, "Service");
    // before systemd 256 a scheduled job's session has the class of a person's
    let person = text(&mut p, "Class").starts_with("user") && !CRON_IDENTIFIERS.contains(&service.as_str());
    let ending = text(&mut p, "State") == "closing";
    let remote = text(&mut p, "RemoteHost");
    let idle = take::<bool>(&mut p, "IdleHint").unwrap_or_default();
    (person && !ending).then(|| Session {
        id: id.to_owned(),
        user: text(&mut p, "Name"),
        is_remote: take(&mut p, "Remote").unwrap_or_default(),
        remote: (!remote.is_empty()).then_some(remote),
        kind: text(&mut p, "Type"),
        desktop: text(&mut p, "Desktop"),
        service,
        // a seat is a name and a path
        seat: take::<zbus::zvariant::OwnedValue>(&mut p, "Seat")
            .and_then(|v| <(String, OwnedObjectPath)>::try_from(v).ok())
            .map(|(name, _)| name)
            .unwrap_or_default(),
        tty: text(&mut p, "TTY"),
        locked: take(&mut p, "LockedHint").unwrap_or_default(),
        since_us: take(&mut p, "Timestamp").unwrap_or_default(),
        idle_since_us: take(&mut p, "IdleSinceHint").filter(|_| idle),
    })
}

/// Asks logind, or elogind which answers the same way; blocks for up to a few seconds.
pub fn sessions() -> Result<Vec<Session>, String> {
    #[cfg(any(test, debug_assertions, feature = "test-support"))]
    if let Some(made_up) = super::demo::sessions() {
        return made_up;
    }
    let bus = bus_within(true, TIMEOUT)?;
    type Listed = Vec<(String, u32, String, String, OwnedObjectPath)>;
    let listed: Listed = bus
        .call_method(
            Some(LOGIND),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "ListSessions",
            &(),
        )
        .and_then(|m| m.body().deserialize())
        .map_err(|e| e.to_string())?;
    let mut found: Vec<Session> = listed
        .into_iter()
        // one that ended since the list was made is not an error
        .filter_map(|(id, .., path)| {
            let props = get_all(&bus, LOGIND, path.as_str(), "org.freedesktop.login1.Session").ok()?;
            session(&id, props)
        })
        .collect();
    found.sort_by_key(|s| s.since_us);
    Ok(found)
}
