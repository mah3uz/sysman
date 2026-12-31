use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::time::Duration;

use super::super::checks::{Family, Os};
use super::{Doubt, Env, Group, Item, Out, Removal, measure};

const JOURNAL_KEPT: Duration = Duration::from_secs(14 * 24 * 60 * 60);

fn command(line: &str) -> Removal {
    Removal::Command {
        line: line.into(),
        root: true,
    }
}

fn unread(e: &std::io::Error) -> &'static str {
    match e.kind() {
        ErrorKind::PermissionDenied => "Only an administrator may read it",
        _ => "It could not be read",
    }
}

fn pacman_folders(env: &Env) -> Vec<PathBuf> {
    let conf = fs::read_to_string(env.root.join("etc/pacman.conf")).unwrap_or_default();
    let mut out: Vec<PathBuf> = conf
        .lines()
        .filter_map(|l| l.trim().strip_prefix("CacheDir")?.trim_start().strip_prefix('='))
        .flat_map(str::split_whitespace)
        .filter_map(|p| p.strip_prefix('/'))
        .filter(|p| !p.trim_matches('/').is_empty() && !p.split('/').any(|part| part == ".."))
        .map(|p| env.root.join(p))
        .collect();
    if out.is_empty() {
        out.push(env.root.join("var/cache/pacman/pkg"));
    }
    out
}

fn downloads(group: Group, loses: &str) -> Item {
    Item::new("packages", "Downloaded packages", group).says(
        "Installers of software and updates, kept after they were installed.",
        loses,
    )
}

pub(super) fn packages(env: &Env, out: &Out) {
    let family = Os::read(&env.root).family;
    let again = "They are downloaded again if ever needed; a version no longer published cannot be.";
    let (folders, suffix, deep, item) = match family {
        Family::Arch => (
            pacman_folders(env),
            ".pkg.tar",
            false,
            downloads(Group::LosesPast, "Old versions are how you go back after a bad update."),
        ),
        Family::Debian => (
            vec![env.root.join("var/cache/apt/archives")],
            ".deb",
            false,
            downloads(Group::ComesBack, again).by(command("apt-get clean")),
        ),
        Family::Fedora => (
            vec![env.root.join("var/cache/libdnf5"), env.root.join("var/cache/dnf")],
            ".rpm",
            true,
            downloads(Group::ComesBack, again).by(command("dnf clean packages")),
        ),
        Family::Suse => (
            vec![env.root.join("var/cache/zypp/packages")],
            ".rpm",
            true,
            downloads(Group::ComesBack, again).by(command("zypper clean")),
        ),
        Family::Other => return,
    };
    let wanted = |name: &str, _: &Metadata| match suffix {
        ".pkg.tar" => name.contains(suffix),
        _ => name.ends_with(suffix),
    };
    let (mut size, mut found, mut kept) = (measure::Size::default(), Vec::new(), Vec::new());
    for folder in folders {
        match measure::files(env, &folder, deep, &wanted) {
            Ok((more, paths)) if !paths.is_empty() => {
                size.merge(more);
                found.extend(paths);
                kept.push(folder);
            }
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return out.send(item.cant_tell(unread(&e))),
        }
    }
    if found.is_empty() {
        return;
    }
    if family != Family::Arch {
        let mut item = item;
        size.fill(&mut item);
        item.paths = kept;
        return out.send(item);
    }
    if !env.has("paccache") {
        let mut item = item.by(Removal::ByItself {
            when: "Not by itself; needs one more tool".into(),
            text: "Nothing removes them by itself. The pacman-contrib package adds a tool that keeps the \
                   last three versions of each."
                .into(),
        });
        size.fill(&mut item);
        item.paths = kept;
        return out.send(item);
    }
    let mut item = item.by(command("paccache -r"));
    item.what = "Older installers of your software; the last three versions of each are kept.".into();
    // -d only lists
    let said = match env.ask("paccache", &["-dv"]) {
        Ok(said) => said,
        Err(why) => return out.send(item.cant_tell(why)),
    };
    let names: Vec<&str> = said
        .lines()
        .filter_map(|l| l.trim().rsplit('/').next())
        .filter(|n| n.contains(".pkg.tar") && !n.contains(char::is_whitespace))
        .collect();
    let candidates = |name: &str, _: &Metadata| names.contains(&name.strip_suffix(".sig").unwrap_or(name));
    let (mut size, mut paths) = (measure::Size::default(), Vec::new());
    for folder in kept {
        if let Ok((more, found)) = measure::files(env, &folder, false, &candidates) {
            size.merge(more);
            paths.extend(found);
        }
    }
    if paths.is_empty() {
        if said.contains("disk space saved") {
            out.send(item.cant_tell("The list of old versions could not be understood"));
        }
        return;
    }
    size.fill(&mut item);
    item.paths = paths;
    out.send(item);
}

pub(super) fn journal(env: &Env, out: &Out) {
    let item = Item::new("journal", "Old system logs", Group::LosesPast)
        .says(
            "The system's record of what happened, older than two weeks.",
            "You can no longer look up what happened before then, for example when a problem began.",
        )
        .by(command("journalctl --vacuum-time=2weeks"));
    let top = env.root.join("var/log/journal");
    let old = env.now - JOURNAL_KEPT;
    // only closed files are ever removed, and their names say so
    let wanted = |name: &str, meta: &Metadata| {
        name.contains('@')
            && (name.ends_with(".journal") || name.ends_with(".journal~"))
            && meta.modified().is_ok_and(|t| t < old)
    };
    let (size, paths) = match measure::files(env, &top, true, &wanted) {
        Ok(found) => found,
        Err(e) if e.kind() == ErrorKind::NotFound => return,
        Err(e) => return out.send(item.cant_tell(unread(&e))),
    };
    let mut item = item;
    size.fill(&mut item);
    if paths.is_empty() {
        if item.doubts.contains(&Doubt::Unread) {
            out.send(item.cant_tell("Only an administrator may read it"));
        }
        return;
    }
    item.paths = vec![top];
    out.send(item);
}

pub(super) fn core_dumps(env: &Env, out: &Out) {
    let item = Item::new("core-dumps", "Crash records", Group::LosesPast)
        .says(
            "A copy of each crashed program's memory, used to find out why it crashed.",
            "Those crashes can no longer be examined.",
        )
        .by(Removal::ByItself {
            when: "By itself, after about 2 weeks".into(),
            text: "The system removes them by itself, usually after about two weeks.".into(),
        });
    let top = env.root.join("var/lib/systemd/coredump");
    let (size, paths) = match measure::files(env, &top, false, &|_, _| true) {
        Ok(found) => found,
        Err(e) if e.kind() == ErrorKind::NotFound => return,
        Err(e) => return out.send(item.cant_tell(unread(&e))),
    };
    if paths.is_empty() {
        return;
    }
    let mut item = item;
    size.fill(&mut item);
    item.paths = vec![top];
    out.send(item);
}

pub(super) fn snapshots(env: &Env, out: &Out) {
    let has_entries = |path: &str| fs::read_dir(env.root.join(path)).is_ok_and(|mut d| d.next().is_some());
    let snapper = has_entries("etc/snapper/configs") || env.root.join(".snapshots").is_dir();
    let timeshift = env.root.join("etc/timeshift/timeshift.json").is_file() || has_entries("timeshift/snapshots");
    for (there, id, program) in [
        (snapper, "snapshots:snapper", "Snapper"),
        (timeshift, "snapshots:timeshift", "Timeshift"),
    ] {
        if !there {
            continue;
        }
        let item = Item::new(id, format!("System snapshots ({program})"), Group::LookFirst)
            .of(&program.to_lowercase())
            .says(
                "Earlier states of this computer, kept so you can go back after something breaks.",
                "You can no longer go back to the states you remove.",
            )
            .by(Removal::InProgram(program.into()));
        out.send(item.cant_tell(format!("{program} is set up here; only it can say how much they take")));
    }
}

fn kernel_item() -> Item {
    Item::new("kernels", "Old system kernels", Group::LookFirst).says(
        "Earlier versions of the core of the system, offered in the start menu.",
        "You cannot start the computer with them any more.",
    )
}

/// Versions in the order a person would put them: runs of digits count as numbers.
fn version_key(version: &str) -> Vec<(u64, String)> {
    version
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(|part| (part.parse().unwrap_or(0), part.to_owned()))
        .collect()
}

pub(super) fn kernels(env: &Env, out: &Out) {
    let family = Os::read(&env.root).family;
    let running = fs::read_to_string(env.root.join("proc/sys/kernel/osrelease")).unwrap_or_default();
    let running = running.trim();
    let found = match family {
        Family::Debian if env.has("apt-get") => debian(env, running),
        Family::Fedora if env.has("rpm") => {
            rpm(env, running, &["kernel-core", "kernel-modules", "kernel-modules-core"])
        }
        Family::Suse if env.has("rpm") => rpm(env, running, &["kernel-default"]),
        _ => return,
    };
    let bytes = match found {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return,
        Err(why) => return out.send(kernel_item().cant_tell(why)),
    };
    let mut item = match family {
        Family::Debian => {
            let mut item = kernel_item().by(command("apt-get autoremove"));
            item.loses
                .push_str(" The command also removes other packages that are no longer needed, so read its list.");
            item
        }
        Family::Suse => kernel_item().by(command("zypper purge-kernels")),
        _ => kernel_item().by(Removal::ByItself {
            when: "By itself, at the next update".into(),
            text: "The system keeps a fixed number and removes the oldest when it installs a new one.".into(),
        }),
    };
    item.bytes = Some(bytes);
    out.send(item);
}

fn debian(env: &Env, running: &str) -> Result<Option<u64>, String> {
    // -s only says what would happen
    let said = env.ask("apt-get", &["-s", "autoremove"])?;
    let names: Vec<&str> = said
        .lines()
        .filter_map(|l| l.strip_prefix("Remv ")?.split_whitespace().next())
        .filter(|n| {
            ["linux-image-", "linux-modules-", "linux-headers-"]
                .iter()
                .any(|p| n.starts_with(p))
        })
        .collect();
    if names.is_empty() {
        return Ok(None);
    }
    if running.is_empty() || names.iter().any(|n| n.ends_with(running)) {
        return Err("The list could not be checked against the running system".into());
    }
    let mut args = vec!["-W", "-f", "${Installed-Size}\\n", "--"];
    args.extend(&names);
    let sizes = env.ask("dpkg-query", &args)?;
    let kib: u64 = sizes.lines().filter_map(|l| l.trim().parse::<u64>().ok()).sum();
    Ok(Some(kib * 1024))
}

fn rpm(env: &Env, running: &str, packages: &[&str]) -> Result<Option<u64>, String> {
    let mut args = vec!["-q", "--qf", "%{NAME} %{VERSION}-%{RELEASE}.%{ARCH} %{SIZE}\\n"];
    args.extend(packages);
    // a name that is not installed makes rpm report failure with the rest listed
    let said = env.run("rpm", &args).map_err(|_| "rpm could not be run")?.stdout;
    let list: Vec<(&str, u64)> = said
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let (name, version, size) = (words.next()?, words.next()?, words.next()?);
            packages.contains(&name).then_some((version, size.parse().ok()?))
        })
        .collect();
    let mut versions: Vec<&str> = list.iter().map(|(v, _)| *v).collect();
    versions.sort_by_key(|v| version_key(v));
    versions.dedup();
    // the running one is `release` with an arch, or with a flavour in place of it
    let flavourless = running.strip_suffix("-default").unwrap_or(running);
    let Some(at) = versions
        .iter()
        .position(|v| *v == running || v.starts_with(&format!("{flavourless}.")))
    else {
        return match versions.len() {
            0 | 1 => Ok(None),
            _ => Err("The running kernel is not in the list".into()),
        };
    };
    let keep = [Some(at), at.checked_sub(1), Some(versions.len() - 1)];
    let old: Vec<&str> = versions
        .iter()
        .enumerate()
        .filter(|(i, _)| !keep.contains(&Some(*i)))
        .map(|(_, v)| *v)
        .collect();
    let bytes: u64 = list.iter().filter(|(v, _)| old.contains(v)).map(|(_, s)| s).sum();
    Ok((bytes > 0).then_some(bytes))
}
