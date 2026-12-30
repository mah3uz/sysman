use std::fs;
use std::path::Path;

use super::{Check, Kind, Machine, State, clean};
use crate::data::now::unescape;

const DEEPEST: usize = 8;
const OWN_ENCRYPTION: [&str; 5] = [
    "ecryptfs",
    "fuse.gocryptfs",
    "fuse.cryfs",
    "fuse.encfs",
    "fuse.securefs",
];

struct Mount {
    point: String,
    number: String,
    kind: String,
    source: String,
}

enum Cover {
    Encrypted(String),
    Plain(String),
    Unsure(String),
}

fn mounts(text: &str) -> Vec<Mount> {
    let mount = |line: &str| {
        let (left, right) = line.split_once(" - ")?;
        let (left, right): (Vec<&str>, Vec<&str>) = (left.split(' ').collect(), right.split(' ').collect());
        Some(Mount {
            point: unescape(left.get(4)?),
            number: (*left.get(2)?).to_owned(),
            kind: (*right.first()?).to_owned(),
            source: unescape(right.get(1)?),
        })
    };
    text.lines().filter_map(mount).collect()
}

fn blocks(m: &Machine) -> std::path::PathBuf {
    m.root.join("sys/class/block")
}

fn named(m: &Machine, source: &str) -> Option<String> {
    let name = source.strip_prefix("/dev/")?;
    if let Some(mapped) = name.strip_prefix("mapper/") {
        let is = |e: &fs::DirEntry| fs::read_to_string(e.path().join("dm/name")).is_ok_and(|n| n.trim() == mapped);
        let found = fs::read_dir(blocks(m)).ok()?.flatten().find(is)?;
        return Some(found.file_name().to_string_lossy().into_owned());
    }
    blocks(m).join(name).exists().then(|| name.to_owned())
}

/// Every disk or partition behind a mount; a btrfs file system can span several and has no number of its own.
fn devices(m: &Machine, mount: &Mount) -> Option<Vec<String>> {
    let names = |dir: &Path| -> Vec<String> {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        entries.map(|e| e.file_name().to_string_lossy().into_owned()).collect()
    };
    if mount.kind == "btrfs" {
        let first = named(m, &mount.source)?;
        let all = m.root.join("sys/fs/btrfs");
        let pools = names(&all).into_iter().map(|id| names(&all.join(id).join("devices")));
        return Some(pools.into_iter().find(|p| p.contains(&first)).unwrap_or(vec![first]));
    }
    let numbered = fs::read_link(m.root.join("sys/dev/block").join(&mount.number)).ok();
    let numbered = numbered.and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()));
    numbered.or_else(|| named(m, &mount.source)).map(|n| vec![n])
}

/// `None` when what is below the device cannot be seen, as for a loop device over a file.
fn encrypted(m: &Machine, name: &str, depth: usize) -> Option<bool> {
    let dir = blocks(m).join(name);
    if depth > DEEPEST || name.starts_with("loop") || !dir.exists() {
        return None;
    }
    let id = fs::read_to_string(dir.join("dm/uuid")).unwrap_or_default();
    // these two check the data and do not hide it
    let checks_only = id.starts_with("CRYPT-VERITY") || id.starts_with("CRYPT-INTEGRITY");
    if id.starts_with("CRYPT-") && !checks_only {
        return Some(true);
    }
    let below = fs::read_dir(dir.join("slaves")).into_iter().flatten().flatten();
    let below: Vec<Option<bool>> = below
        .map(|e| encrypted(m, &e.file_name().to_string_lossy(), depth + 1))
        .collect();
    match below.is_empty() {
        true => Some(false),
        false if below.contains(&Some(false)) => Some(false),
        false => below.into_iter().collect::<Option<Vec<_>>>().map(|_| true),
    }
}

fn cover(m: &Machine, mount: &Mount) -> Cover {
    let kind = clean(&mount.kind);
    if OWN_ENCRYPTION.contains(&kind.as_str()) {
        return Cover::Encrypted(format!("encrypted by {kind}"));
    }
    if ["zfs", "bcachefs"].contains(&kind.as_str()) {
        return Cover::Unsure(format!("{kind} encrypts by itself, which cannot be seen here"));
    }
    let Some(devices) = devices(m, mount) else {
        return Cover::Unsure(format!(
            "on {} ({kind}), which is no disk of this computer",
            clean(&mount.source)
        ));
    };
    let on = clean(&devices.join(", "));
    let all: Vec<Option<bool>> = devices.iter().map(|d| encrypted(m, d, 0)).collect();
    if all.contains(&Some(false)) {
        // fscrypt encrypts single folders, and leaves this one where it was set up
        let folders = [mount.point.as_str(), "/"].map(|p| Path::new(p).join(".fscrypt"));
        let folders = folders.iter().any(|p| m.has(&p.to_string_lossy()[1..]));
        if folders {
            return Cover::Unsure(format!("{on} is not encrypted; single folders may be, by fscrypt"));
        }
        Cover::Plain(format!("{on}, not encrypted"))
    } else if all.contains(&None) {
        Cover::Unsure(format!("what is below {on} cannot be seen"))
    } else {
        Cover::Encrypted(format!("{on}, encrypted"))
    }
}

pub(super) fn check(m: &Machine) -> Check {
    let new = |state, found: &str| Check::new(Kind::Disk, state, found);
    if m.container {
        return new(
            State::Unknown,
            "This is a container, whose disks are the computer's around it",
        );
    }
    let all = match m.text("proc/self/mountinfo") {
        Ok(text) => mounts(&text),
        Err(_) => return new(State::Unknown, "The mounted disks could not be read"),
    };
    // a later mount covers an earlier one at the same place
    let at = |point: &str| all.iter().rev().find(|x| x.point == point);
    let system = at("/").and_then(|x| match x.kind.as_str() {
        // an image-based system starts from an overlay, with its disk mounted here
        "overlay" | "composefs" => at("/sysroot").or(Some(x)),
        _ => Some(x),
    });
    let home = m.home.ancestors().find_map(|p| at(&p.to_string_lossy()));
    let home = home.and_then(|h| if h.point == "/" { system } else { Some(h) });
    let (Some(system), Some(home)) = (system, home) else {
        return new(State::Unknown, "The mounted disks could not be read");
    };
    let covers = (cover(m, system), cover(m, home));
    let virtual_machine = m.text("proc/cpuinfo").is_ok_and(|t| {
        t.lines()
            .any(|l| l.starts_with("flags") && l.split(' ').any(|w| w == "hypervisor"))
    });
    let check = match &covers {
        (_, Cover::Unsure(_)) | (Cover::Unsure(_), Cover::Encrypted(_)) => {
            new(State::Unknown, "Whether the disks are encrypted cannot be seen here")
        }
        (Cover::Encrypted(_), Cover::Encrypted(_)) => new(State::Fine, "The system and your home folder are encrypted"),
        (Cover::Plain(_), Cover::Encrypted(_)) => new(State::Fine, "Your home folder is encrypted; the system is not"),
        _ if virtual_machine => new(
            State::Unknown,
            "Not encrypted in this virtual machine; its host may do it",
        ),
        (Cover::Encrypted(_), Cover::Plain(_)) => new(State::Look, "Your home folder is not encrypted"),
        (_, Cover::Plain(_)) => new(State::Look, "The disks are not encrypted"),
    };
    let check = if check.state == State::Look {
        check.say(
            "The usual moment is when a system is installed: the installer offers it. Until then, keep what matters \
             most in an encrypted folder or on an encrypted drive.",
        )
    } else {
        check
    };
    let say = |c: &Cover| match c {
        Cover::Encrypted(t) | Cover::Plain(t) | Cover::Unsure(t) => t.clone(),
    };
    check
        .fact("System", say(&covers.0))
        .fact("Home folder", say(&covers.1))
        .note("A drive that encrypts itself is not seen here.")
}
