use super::{Check, DAY, Family, Kind, Machine, State, clean, count, listed, why};
use crate::data::changes::{Kind as Changed, PackageChange};
use crate::data::startup::{Owner, preloaded};

const SECURE_BOOT: &str = "sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";
const UPDATES_DAYS: u64 = 30;

pub(super) fn preload(m: &Machine) -> Check {
    let new = |state, found: String| Check::new(Kind::Preload, state, found);
    let all = preloaded(m.root, m.runner);
    let file = "/etc/ld.so.preload";
    if let Some(u) = all.unreadable.iter().find(|u| u.what == file) {
        return new(State::Unknown, format!("{file} could not be read")).fact(file, u.why.clone());
    }
    if all.items.is_empty() {
        return new(State::Fine, "No library is loaded into every program".into()).fact(file, "names none");
    }
    let from = |owner: &Owner| match owner {
        Owner::Package(name) => format!("from the package {name}"),
        Owner::Unknown(_) => "package not known".to_owned(),
        _ => "from no package".to_owned(),
    };
    let names = |wanted: fn(&Owner) -> bool| -> Vec<String> {
        let all = all.items.iter().filter(|i| wanted(&i.owner));
        all.map(|i| i.name.rsplit('/').next().unwrap_or(&i.name).to_owned())
            .collect()
    };
    let own = names(|o| !matches!(o, Owner::Package(_) | Owner::Unknown(_)));
    let unsure = names(|o| matches!(o, Owner::Unknown(_)));
    let mut check =
        if !own.is_empty() {
            new(
            State::Look,
            format!("{} is loaded into every program, and comes from no package", listed(&own)),
        )
        .say(format!(
            "Find out what put it there: a monitoring or a game tool may. If nothing needs it, take its line out of \
             {file}. Keep a terminal with administrator rights open while you do, since a mistake there stops \
             programs from starting."
        ))
        } else if !unsure.is_empty() {
            new(
                State::Unknown,
                format!(
                    "{} is loaded into every program; from where is not known",
                    listed(&unsure)
                ),
            )
        } else {
            let all = names(|_| true);
            new(
                State::Fine,
                format!("{} is loaded into every program, by a package", listed(&all)),
            )
        };
    for item in &all.items {
        check = check.fact(item.name.clone(), from(&item.owner));
    }
    check
}

pub(super) fn updates(m: &Machine) -> Check {
    let new = |state, found: String| Check::new(Kind::Updates, state, found);
    let updated = |k: Changed| {
        matches!(
            k,
            Changed::Package(PackageChange::Upgraded | PackageChange::InstalledOrUpgraded)
        )
    };
    let last = m
        .packages
        .changes
        .iter()
        .filter(|c| updated(c.kind))
        .map(|c| c.when.to_us)
        .max();
    let unread = m.packages.checked.iter().find_map(|c| c.unread.clone());
    let how = |c: Check| {
        let c = c.say("Use this system's own update tool or software centre, or run:");
        match m.os.family {
            _ if m.has("run/ostree-booted") => c.run("rpm-ostree upgrade"),
            Family::Arch => c.run("sudo pacman -Syu"),
            Family::Debian => c.run("sudo apt update && sudo apt upgrade"),
            Family::Fedora => c.run("sudo dnf upgrade"),
            Family::Suse if m.os.id.contains("tumbleweed") => c.run("sudo zypper dup"),
            Family::Suse => c.run("sudo zypper update"),
            Family::Other => {
                let mut c = c;
                c.how = vec![super::How::Say(
                    "Use this system's own update tool or software centre.".into(),
                )];
                c
            }
        }
    };
    let mut check = match last {
        Some(us) => {
            let days = m.now_us.saturating_sub(us) / DAY;
            let ago = match days {
                0 => "in the last 24 hours".to_owned(),
                n => format!("{} ago", count(n as usize, "day", "days")),
            };
            let c = if days <= UPDATES_DAYS {
                new(State::Fine, format!("Last updated {ago}"))
            } else {
                how(new(State::Look, format!("Last updated {ago}")))
            };
            let packages = m.packages.changes.iter();
            let packages = packages.filter(|c| updated(c.kind) && c.when.to_us + DAY > us).count();
            c.fact("Last update", m.day(us))
                .fact("Packages then", packages.to_string())
        }
        None => match unread {
            Some(why) => new(State::Unknown, "No update is in the records that could be read".into())
                .fact("Records", clean(&why)),
            None => how(new(State::Look, "Not updated in the last 90 days".into())),
        },
    };
    if check.state != State::Fine {
        check.print = "old".into();
    }
    check.note("Whether newer versions are waiting was not asked. Flatpak and Snap programs are not counted.")
}

pub(super) fn confinement(m: &Machine) -> Check {
    let new = |state, found: String| Check::new(Kind::Confinement, state, found);
    if m.container {
        return new(
            State::Unknown,
            "This is a container; its computer decides the limits".into(),
        );
    }
    let selinux = m.text("sys/fs/selinux/enforce");
    let apparmor = m.text("sys/module/apparmor/parameters/enabled");
    let not_there = |r: &std::io::Result<String>| matches!(r, Err(e) if e.kind() == std::io::ErrorKind::NotFound);
    if let Ok(mode) = &selinux {
        return if mode.trim() == "1" {
            new(State::Fine, "SELinux is on".into()).fact("SELinux", "enforcing")
        } else {
            new(State::Look, "SELinux only takes notes; it stops nothing".into())
                .fact("SELinux", "permissive")
                .say(
                    "Look for its messages in Logs first: what it would have stopped may be something you use. To \
                     switch it on until the next restart:",
                )
                .run("sudo setenforce 1")
                .say("To keep it on, set SELINUX=enforcing in /etc/selinux/config.")
        };
    }
    let profiles = "Which programs have a profile was not read: that needs administrator rights.";
    if apparmor.as_ref().is_ok_and(|v| v.trim() == "Y") {
        return match m.on("apparmor.service") {
            Some(true) => new(State::Fine, "AppArmor is on".into())
                .fact("AppArmor", "on, and its profiles were loaded")
                .note(profiles),
            Some(false) => new(
                State::Unknown,
                "AppArmor is on, but its service loaded no profiles".into(),
            )
            .fact("AppArmor", "on, service not running")
            .say("An administrator can list the programs it limits:")
            .run("sudo aa-status")
            .note(profiles),
            None => new(
                State::Unknown,
                "AppArmor is on; whether it limits anything is not known".into(),
            )
            .fact("AppArmor", "on")
            .note(profiles),
        };
    }
    for (name, read) in [("SELinux", &selinux), ("AppArmor", &apparmor)] {
        if let Err(e) = read
            && !not_there(read)
        {
            return new(State::Unknown, format!("{name} could not be read")).fact(name, why(e));
        }
    }
    let off = |name: &str, how: &str| {
        new(State::Look, format!("{name} is installed and switched off"))
            .fact(name, "off")
            .say(how.to_owned())
    };
    if m.has("etc/selinux/config") {
        off(
            "SELinux",
            "Set SELINUX=permissive in /etc/selinux/config and restart. When Logs shows nothing you need being \
             refused, change it to enforcing. The first start takes longer.",
        )
    } else if m.has("etc/apparmor.d") && m.has("usr/lib/systemd/system/apparmor.service") {
        off(
            "AppArmor",
            "It is chosen when the kernel starts: look for apparmor=0, or an lsm= list without it, in the start-up \
             options.",
        )
    } else {
        new(
            State::Fine,
            format!("No AppArmor or SELinux, as is usual on {}", m.os.name),
        )
        .fact("AppArmor", "off")
        .fact("SELinux", "off")
        .note("Programs are still kept apart by their accounts and file permissions.")
    }
}

/// A computer that starts without EFI has no Secure Boot, so nothing is said about it.
pub(super) fn secure_boot(m: &Machine) -> Option<Check> {
    let new = |state, found: String| Check::new(Kind::SecureBoot, state, found);
    if m.container || !m.has("sys/firmware/efi") {
        return None;
    }
    // four bytes of attributes come before the value
    let value = std::fs::read(m.root.join(SECURE_BOOT)).map(|bytes| bytes.get(4).copied());
    let signed = matches!(m.os.family, Family::Debian | Family::Fedora | Family::Suse);
    Some(match value {
        Ok(Some(1)) => new(State::Fine, "On".into()).fact("Firmware says", "on"),
        Ok(Some(_)) if signed => new(State::Look, "Off".into()).fact("Firmware says", "off").say(
            "It is switched on in the computer's own settings (BIOS or UEFI), which a key such as F2 or Del opens \
             during start-up. Drivers built on this computer, as some graphics drivers are, may need to be signed \
             first. If the computer then does not start, switch it off there again.",
        ),
        Ok(Some(_)) => new(State::Fine, format!("Off, as is usual on {}", m.os.name))
            .fact("Firmware says", "off")
            .note(
                "This distribution does not sign what the computer starts. Switched on without keys of your own, the \
                 computer would not start.",
            ),
        Ok(None) => new(State::Unknown, "The firmware's answer could not be read".into()),
        Err(e) => new(State::Unknown, "The firmware does not say".into()).fact("Firmware says", why(&e)),
    })
}
