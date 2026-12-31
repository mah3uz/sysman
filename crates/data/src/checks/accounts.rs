use std::collections::BTreeSet;

use super::{Check, Kind, Machine, State, clean, listed, why};

const ADMINS: [&str; 3] = ["wheel", "sudo", "admin"];
/// Whoever may start a container or write to a disk can change any file on the computer.
const AS_GOOD_AS_ADMINS: [&str; 4] = ["docker", "lxd", "incus-admin", "disk"];
const FIRST_PERSON: u32 = 1000;

struct Account {
    name: String,
    uid: u32,
    gid: u32,
    shell: String,
}

fn accounts(m: &Machine) -> std::io::Result<Vec<Account>> {
    let account = |line: &str| {
        let f: Vec<&str> = line.split(':').collect();
        Some(Account {
            name: clean(f.first()?),
            uid: f.get(2)?.parse().ok()?,
            gid: f.get(3)?.parse().ok()?,
            shell: clean(f.get(6)?),
        })
    };
    Ok(m.text("etc/passwd")?.lines().filter_map(account).collect())
}

/// Fedora and others name a directory service here even when none is set up, so it only limits what is said.
fn elsewhere(m: &Machine, check: Check) -> Check {
    let asks = |l: &str| {
        let sources = l.strip_prefix("passwd:").or_else(|| l.strip_prefix("group:"));
        sources.is_some_and(|s| {
            s.split_whitespace()
                .any(|w| ["sss", "ldap", "winbind", "nis"].contains(&w))
        })
    };
    let directory = m.text("etc/nsswitch.conf").is_ok_and(|t| t.lines().any(asks));
    if directory {
        check.note("Accounts that come from a directory server were not looked at.")
    } else {
        check
    }
}

pub(super) fn like_root(m: &Machine) -> Check {
    let new = |state, found: String| Check::new(Kind::RootAccounts, state, found);
    let all = match accounts(m) {
        Ok(all) if !all.is_empty() => all,
        Ok(_) => return new(State::Unknown, "/etc/passwd names no accounts".into()),
        Err(e) => return new(State::Unknown, format!("/etc/passwd: {}", why(&e))),
    };
    let zero: Vec<&Account> = all.iter().filter(|a| a.uid == 0).collect();
    let others: Vec<String> = zero
        .iter()
        .filter(|a| a.name != "root")
        .map(|a| a.name.clone())
        .collect();
    let mut check = if others.is_empty() {
        new(State::Fine, "Only root has root's rights".into())
    } else {
        let has = if others.len() == 1 { "has" } else { "have" };
        new(
            State::Look,
            format!("{} {has} the same rights as root", listed(&others)),
        )
        .say(
            "If you did not make it for a reason, lock it, and see whether anything still needs it before you \
                 delete it:",
        )
        .run(format!("sudo usermod --lock --expiredate 1 {}", others[0]))
    };
    for a in zero {
        check = check.fact(a.name.clone(), format!("user number 0 · {}", a.shell));
    }
    elsewhere(m, check)
}

pub(super) fn administrators(m: &Machine) -> Check {
    let new = |state, found: String| Check::new(Kind::Administrators, state, found);
    let (all, groups) = match (accounts(m), m.text("etc/group")) {
        (Ok(all), Ok(groups)) => (all, groups),
        (Err(e), _) => return new(State::Unknown, format!("/etc/passwd: {}", why(&e))),
        (_, Err(e)) => return new(State::Unknown, format!("/etc/group: {}", why(&e))),
    };
    let members = |wanted: &[&'static str]| -> Vec<(&'static str, BTreeSet<String>)> {
        let of = |name: &&'static str| {
            let line = groups.lines().find(|l| l.split(':').next() == Some(*name))?;
            let f: Vec<&str> = line.split(':').collect();
            let gid: Option<u32> = f.get(2).and_then(|g| g.parse().ok());
            let listed = f.get(3).unwrap_or(&"").split(',').map(clean).filter(|n| !n.is_empty());
            let first = all.iter().filter(|a| Some(a.gid) == gid).map(|a| a.name.clone());
            let who: BTreeSet<String> = listed.chain(first).filter(|n| n != "root").collect();
            (!who.is_empty()).then_some((*name, who))
        };
        wanted.iter().filter_map(of).collect()
    };
    let (admins, close) = (members(&ADMINS), members(&AS_GOOD_AS_ADMINS));
    let people: BTreeSet<String> = admins.iter().flat_map(|(_, who)| who.clone()).collect();
    let service = |name: &&String| {
        all.iter()
            .any(|a| a.name == **name && a.uid != 0 && a.uid < FIRST_PERSON)
    };
    let services: Vec<String> = people.iter().filter(service).cloned().collect();
    let quietly: Vec<(&str, String)> = close
        .iter()
        .flat_map(|(group, who)| who.difference(&people).map(|n| (*group, n.clone())))
        .collect();
    let names: Vec<String> = people.iter().cloned().collect();
    let mut check = if let Some(name) = services.first() {
        let group = admins
            .iter()
            .find(|(_, who)| who.contains(name))
            .map_or("", |(g, _)| *g);
        new(
            State::Look,
            format!("{} is an administrator, and not a person", listed(&services)),
        )
        .say("Services seldom need this. If this one does not:")
        .run(format!("sudo gpasswd --delete {name} {group}"))
    } else if let Some((group, name)) = quietly.first() {
        let mut who: Vec<String> = quietly.iter().map(|(_, n)| n.clone()).collect();
        who.dedup();
        let is = if who.len() == 1 { "is" } else { "are" };
        new(
            State::Look,
            format!("{} {is} not listed as administrator, but can do the same", listed(&who)),
        )
        .say(format!(
            "The group {group} gives those rights without a password. If {name} does not need it:"
        ))
        .run(format!("sudo gpasswd --delete {name} {group}"))
    } else if names.is_empty() {
        new(State::Fine, "No account but root is in an administrator group".into())
    } else {
        let can = if names.len() == 1 {
            "is an administrator"
        } else {
            "are administrators"
        };
        new(State::Fine, format!("{} {can}", listed(&names)))
    };
    // who else joins later must bring an ignored row back
    check.print = [&services, &quietly.iter().map(|(g, n)| format!("{g}:{n}")).collect()]
        .into_iter()
        .flat_map(|v: &Vec<String>| v.clone())
        .collect::<Vec<_>>()
        .join(" ");
    for (group, who) in admins.iter().chain(&close) {
        let who: Vec<&str> = who.iter().map(String::as_str).collect();
        check = check.fact(format!("Group {group}"), who.join(", "));
    }
    let check = check.note("The rules of sudo itself are not read: only an administrator may see them.");
    elsewhere(m, check)
}
