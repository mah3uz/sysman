use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const VERSION: libc::c_ulong = 1;
const PATH_BENEATH: libc::c_ulong = 1;

const WRITE_FILE: u64 = 1 << 1;
const REMOVE_DIR: u64 = 1 << 4;
const REMOVE_FILE: u64 = 1 << 5;
const MAKE_CHAR: u64 = 1 << 6;
const MAKE_DIR: u64 = 1 << 7;
const MAKE_REG: u64 = 1 << 8;
const MAKE_SOCK: u64 = 1 << 9;
const MAKE_FIFO: u64 = 1 << 10;
const MAKE_BLOCK: u64 = 1 << 11;
const MAKE_SYM: u64 = 1 << 12;
const REFER: u64 = 1 << 13;
const TRUNCATE: u64 = 1 << 14;
const SCOPE_SIGNAL: u64 = 1 << 1;

const DEVICES: [&str; 6] = [
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/tty",
    "/dev/ptmx",
    "/dev/pts",
];

/// A way to change something on this computer without root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    /// Writing, making, moving and deleting files.
    WriteFiles,
    /// Cutting off what is in a file, which older kernels count apart from writing.
    EmptyFiles,
    /// Stopping other programs.
    SignalPrograms,
    /// Permissions, owner and times of a file.
    ChangeModes,
    /// Restarting a service, changing a setting over the bus and the like.
    AskServices,
}

/// What the kernel stops an agent from doing outside its own folders, and what it leaves open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub stopped: Vec<Power>,
    pub open: Vec<Power>,
}

impl Held {
    fn under(abi: i64) -> Self {
        let since = |power| match power {
            Power::WriteFiles => Some(1),
            Power::EmptyFiles => Some(3),
            Power::SignalPrograms => Some(6),
            Power::ChangeModes | Power::AskServices => None,
        };
        let (stopped, open) = [
            Power::WriteFiles,
            Power::EmptyFiles,
            Power::SignalPrograms,
            Power::ChangeModes,
            Power::AskServices,
        ]
        .into_iter()
        .partition(|&power| since(power).is_some_and(|first| abi >= first));
        Self { stopped, open }
    }

    pub fn stops(&self, power: Power) -> bool {
        self.stopped.contains(&power)
    }
}

/// What a talk started now would be held to.
pub fn held() -> Held {
    Held::under(abi())
}

#[repr(C)]
struct Ruleset {
    fs: u64,
    net: u64,
    scoped: u64,
}

#[repr(C, packed)]
struct Beneath {
    allowed: u64,
    parent: i32,
}

/// 0 where the kernel has no Landlock or it is switched off.
fn abi() -> i64 {
    // SAFETY: with this flag the kernel takes no attributes and only answers a number.
    unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<Ruleset>(),
            0usize,
            VERSION,
        )
    }
    .max(0)
}

/// `None` where the kernel holds nothing. The caller restricts the child with it before it runs anything.
pub(super) fn ruleset(allowed: &[PathBuf]) -> io::Result<Option<OwnedFd>> {
    build(abi(), allowed)
}

fn build(abi: i64, allowed: &[PathBuf]) -> io::Result<Option<OwnedFd>> {
    if abi < 1 {
        return Ok(None);
    }
    let file = WRITE_FILE | if abi >= 3 { TRUNCATE } else { 0 };
    let refer = if abi >= 2 { REFER } else { 0 };
    let all = file
        | refer
        | REMOVE_DIR
        | REMOVE_FILE
        | MAKE_CHAR
        | MAKE_DIR
        | MAKE_REG
        | MAKE_SOCK
        | MAKE_FIFO
        | MAKE_BLOCK
        | MAKE_SYM;
    let attributes = Ruleset {
        fs: all,
        net: 0,
        scoped: if abi >= 6 { SCOPE_SIGNAL } else { 0 },
    };
    // SAFETY: the pointer and size describe `attributes`; fields a kernel does not know are zero for it.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &raw const attributes,
            size_of::<Ruleset>(),
            0,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel just gave this descriptor to us alone.
    let rules = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    for path in allowed.iter().map(PathBuf::as_path).chain(DEVICES.map(Path::new)) {
        let Ok(place) = OpenOptions::new().read(true).custom_flags(libc::O_PATH).open(path) else {
            continue;
        };
        let access = if place.metadata()?.is_dir() { all } else { file };
        allow(&rules, &place, access)?;
    }
    Ok(Some(rules))
}

fn allow(rules: &OwnedFd, place: &File, access: u64) -> io::Result<()> {
    let rule = Beneath {
        allowed: access,
        parent: place.as_raw_fd(),
    };
    // SAFETY: `rule` has the layout of this rule type and both descriptors are open.
    let done = unsafe {
        libc::syscall(
            libc::SYS_landlock_add_rule,
            rules.as_raw_fd(),
            PATH_BENEATH,
            &raw const rule,
            0,
        )
    };
    if done == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Only system calls, so it may run between fork and exec.
pub(super) fn restrict(rules: &OwnedFd) -> io::Result<()> {
    let (one, none): (libc::c_ulong, libc::c_ulong) = (1, 0);
    // SAFETY: neither call touches memory; the second takes an open rule set.
    let done = unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, one, none, none, none) == 0
            && libc::syscall(libc::SYS_landlock_restrict_self, rules.as_raw_fd(), 0) == 0
    };
    if done { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Folders whose opening would open the whole home are left out, however an environment variable came to name them.
pub(super) fn narrow(places: impl IntoIterator<Item = PathBuf>, home: &Path) -> Vec<PathBuf> {
    let home = home.canonicalize().unwrap_or_else(|_| home.to_owned());
    places
        .into_iter()
        .filter(|place| place.is_absolute() && place.canonicalize().is_ok_and(|real| !home.starts_with(real)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_kernel_is_not_said_to_hold_what_it_cannot() {
        assert!(Held::under(0).stopped.is_empty(), "no Landlock, nothing held");
        assert_eq!(Held::under(1).stopped, [Power::WriteFiles]);
        assert!(!Held::under(2).stops(Power::EmptyFiles), "Debian 12 has ABI 2");
        assert!(Held::under(3).stops(Power::EmptyFiles));
        assert!(Held::under(6).stops(Power::SignalPrograms));
        for abi in 0..=20 {
            assert!(
                Held::under(abi).open.contains(&Power::AskServices),
                "a request to a running service is never held, and the screen must be able to say so"
            );
        }
    }

    #[test]
    fn a_rule_set_can_be_built_for_every_older_kernel() {
        let newest = abi();
        for abi in 1..=newest.min(6) {
            assert!(build(abi, &[std::env::temp_dir()]).unwrap().is_some(), "ABI {abi}");
        }
        assert!(build(0, &[]).unwrap().is_none());
    }

    #[test]
    fn a_folder_that_holds_the_home_is_never_opened_for_writing() {
        let home = tempfile::tempdir().unwrap();
        let settings = home.path().join(".agent");
        std::fs::create_dir(&settings).unwrap();
        let places = [
            settings.clone(),
            home.path().to_owned(),
            home.path().parent().unwrap().to_owned(),
            "/".into(),
            home.path().join(".agent/.."),
            "relative".into(),
        ];
        assert_eq!(narrow(places, home.path()), [settings]);
    }
}
