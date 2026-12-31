use std::fs;
use std::path::Path;

use super::bus::finished_starting;
use super::{Id, Manager, ReadError, connect, get};
use crate::open_files::{proc_text, started_at};
use crate::why::Props;

const FILE_LIMIT: usize = 1 << 20;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct About {
    pub triggered_by: Vec<String>,
    pub wanted_by: Vec<String>,
    pub needs: Vec<String>,
    pub wants: Vec<String>,
    /// Stopped along with it.
    pub needed_by: Vec<String>,
    pub listen: Vec<(String, String)>,
    pub cgroup: Option<String>,
    pub main: Option<Main>,
    pub can_start: bool,
    pub can_stop: bool,
    pub can_reload: bool,
    pub cuts_off: Option<CutsOff>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Main {
    pub pid: u32,
    /// Unix seconds.
    pub start_time: u64,
    pub comm: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutsOff {
    Network,
    Display,
    SignIn,
}

impl CutsOff {
    pub fn warning(self) -> &'static str {
        match self {
            Self::Network => "It sets up the network: connections can drop, a remote session included.",
            Self::Display => "It runs the display: the desktop and every open program can close.",
            Self::SignIn => {
                "Signing in and permission prompts depend on it: you may not be able to sign in again until it runs."
            }
        }
    }
}

pub fn about(id: &Id) -> Result<About, String> {
    if cfg!(any(test, feature = "test-support")) {
        return Err("not read in tests".into());
    }
    let mut about = about_with(&*connect(id.user)?, id)?;
    about.main = about.main.and_then(|m| main_process(m.pid));
    Ok(about)
}

pub(super) fn about_with(manager: &dyn Manager, id: &Id) -> Result<About, String> {
    let props = manager.properties(&id.name).map_err(|e| match e {
        ReadError::Gone => "The unit is gone.".to_owned(),
        ReadError::Failed(e) => e,
    })?;
    Ok(parse(&props))
}

fn parse(props: &Props) -> About {
    let list = |keys: &[&str]| {
        let mut names: Vec<String> = keys
            .iter()
            .flat_map(|k| get::<Vec<String>>(props, k).unwrap_or_default())
            // every unit has a slice, which says nothing about it
            .filter(|n| !n.ends_with(".slice"))
            .collect();
        names.sort();
        names.dedup();
        names
    };
    let yes = |key| get::<bool>(props, key).unwrap_or(false);
    About {
        triggered_by: list(&["TriggeredBy"]),
        wanted_by: list(&["WantedBy", "RequiredBy", "BoundBy", "UpheldBy"]),
        needs: list(&["Requires", "Requisite", "BindsTo"]),
        wants: list(&["Wants"]),
        needed_by: list(&["RequiredBy", "BoundBy", "ConsistsOf"]),
        listen: get(props, "Listen").unwrap_or_default(),
        cgroup: get::<String>(props, "ControlGroup").filter(|c| c.len() > 1),
        main: get::<u32>(props, "MainPID").filter(|p| *p != 0).map(|pid| Main {
            pid,
            start_time: 0,
            comm: String::new(),
        }),
        can_start: yes("CanStart"),
        can_stop: yes("CanStop"),
        can_reload: yes("CanReload"),
        cuts_off: cuts_off(props),
    }
}

/// By what the unit is ordered before and the names it answers to, so it holds for programs not known here.
fn cuts_off(props: &Props) -> Option<CutsOff> {
    let before = get::<Vec<String>>(props, "Before").unwrap_or_default();
    let names = get::<Vec<String>>(props, "Names").unwrap_or_default();
    let bus = get::<String>(props, "BusName").unwrap_or_default();
    let is = |list: &[String], names: &[&str]| list.iter().any(|n| names.contains(&n.as_str()));
    if is(&names, &["display-manager.service"]) {
        Some(CutsOff::Display)
    } else if is(&before, &["nss-user-lookup.target"])
        || [
            "org.freedesktop.login1",
            "org.freedesktop.PolicyKit1",
            "org.freedesktop.home1",
        ]
        .contains(&bus.as_str())
    {
        Some(CutsOff::SignIn)
    } else if is(&before, &["network.target", "network-pre.target"]) {
        Some(CutsOff::Network)
    } else {
        None
    }
}

fn main_process(pid: u32) -> Option<Main> {
    let stat = proc_text(Path::new("/proc"), pid, "stat").ok()?;
    // comm may contain spaces and parentheses, so it runs to the last ")"
    let (head, rest) = stat.rsplit_once(')')?;
    let ticks = rest.split_whitespace().nth(19)?.parse().ok()?;
    Some(Main {
        pid,
        start_time: started_at(ticks)?,
        comm: head.split_once('(')?.1.to_owned(),
    })
}

/// When the manager finished starting, in microseconds; `None` while it still is.
pub fn started_up(user: bool) -> Result<Option<u64>, String> {
    if cfg!(any(test, feature = "test-support")) {
        return Ok(None);
    }
    finished_starting(user)
}

/// The unit file and its drop-ins one after the other, each under its path, as `systemctl cat` shows them.
pub fn files(paths: &[String]) -> Result<String, String> {
    let mut out = String::new();
    for path in paths {
        let text = fs::read_to_string(Path::new(path)).map_err(|e| format!("Could not read {path}: {e}"))?;
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&format!("# {path}\n{}", text.trim_end()));
        if out.len() > FILE_LIMIT {
            return Err(format!("{path} is too large to show."));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use zbus::zvariant::{OwnedValue, Value};

    use super::*;

    fn props(values: &[(&str, Value<'_>)]) -> Props {
        values
            .iter()
            .map(|(k, v)| (k.to_string(), OwnedValue::try_from(v.try_clone().unwrap()).unwrap()))
            .collect()
    }

    fn names(names: &[&str]) -> Value<'static> {
        Value::from(names.iter().map(|n| n.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn what_cuts_the_user_off_is_known_by_its_role_and_not_by_its_name() {
        let of = |p: &[(&str, Value<'_>)]| parse(&props(p)).cuts_off;
        assert_eq!(
            of(&[("Before", names(&["shutdown.target", "network.target"]))]),
            Some(CutsOff::Network),
            "any network manager, one we never heard of included"
        );
        assert_eq!(
            of(&[("Names", names(&["newdm.service", "display-manager.service"]))]),
            Some(CutsOff::Display)
        );
        assert_eq!(
            of(&[("Before", names(&["nss-user-lookup.target"]))]),
            Some(CutsOff::SignIn),
            "accounts from a directory service"
        );
        assert_eq!(
            of(&[("BusName", Value::from("org.freedesktop.login1"))]),
            Some(CutsOff::SignIn)
        );
        assert_eq!(of(&[("Before", names(&["shutdown.target"]))]), None);
    }

    #[test]
    fn what_stops_with_it_is_what_needs_it_not_what_merely_wants_it() {
        let a = parse(&props(&[
            ("WantedBy", names(&["multi-user.target"])),
            ("RequiredBy", names(&["app.service"])),
            ("ConsistsOf", names(&["part.service"])),
            ("Requires", names(&["system.slice", "db.service"])),
        ]));
        assert_eq!(a.needed_by, ["app.service", "part.service"]);
        assert_eq!(a.wanted_by, ["app.service", "multi-user.target"]);
        assert_eq!(
            a.needs,
            ["db.service"],
            "a slice is how it is filed, not something it needs"
        );
    }

    #[test]
    fn a_unit_file_that_may_not_be_read_says_so_and_shows_no_half() {
        let dir = tempfile::tempdir().unwrap();
        let path = |n: &str| dir.path().join(n).display().to_string();
        std::fs::write(path("a.service"), "[Service]\nExecStart=/bin/a\n").unwrap();
        std::fs::write(path("b.conf"), "[Service]\nNice=5\n").unwrap();
        let text = files(&[path("a.service"), path("b.conf")]).unwrap();
        assert_eq!(text.matches("# ").count(), 2, "each part under its own path");
        let error = files(&[path("a.service"), path("gone.conf")]).unwrap_err();
        assert!(error.contains("gone.conf"));
    }
}
