use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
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
const RESOLVE_UNIX: u64 = 1 << 16;
const SCOPE_ABSTRACT_SOCKET: u64 = 1 << 0;
const SCOPE_SIGNAL: u64 = 1 << 1;

/// The first with which requests to other programs are held. Below it one of those can be asked to do anything.
const WHOLE: i64 = 9;

const DEVICES: [&str; 6] = [
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/tty",
    "/dev/ptmx",
    "/dev/pts",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    WriteFiles,
    /// Cutting off what is in a file, which older kernels count apart from writing.
    EmptyFiles,
    SignalPrograms,
    /// Over their sockets: services, a terminal, Docker. The system bus too, which can put up a real password window.
    AskPrograms,
    ChangeModes,
    ReadFiles,
    /// Programs on this computer that listen there included.
    UseNetwork,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub stopped: Vec<Power>,
    pub open: Vec<Power>,
}

impl Held {
    pub(crate) fn under(abi: i64) -> Self {
        let mut stopped = vec![
            Power::WriteFiles,
            Power::EmptyFiles,
            Power::SignalPrograms,
            Power::AskPrograms,
        ];
        let mut open = vec![Power::ChangeModes, Power::ReadFiles, Power::UseNetwork];
        if abi < WHOLE {
            open.splice(..0, stopped.drain(..));
        }
        Self { stopped, open }
    }

    pub fn stops(&self, power: Power) -> bool {
        self.stopped.contains(&power)
    }
}

pub fn held() -> Held {
    Held::under(abi())
}

/// An older kernel still refuses what an agent does directly, which is worth having although [`Held`] can't count on it.
pub(super) fn helps() -> bool {
    abi() >= 1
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
    let ask = if abi >= WHOLE { RESOLVE_UNIX } else { 0 };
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
    let scoped = if abi >= 6 {
        SCOPE_SIGNAL | SCOPE_ABSTRACT_SOCKET
    } else {
        0
    };
    let rules = create(all | ask, scoped)?;
    for path in allowed.iter().map(PathBuf::as_path).chain(DEVICES.map(Path::new)) {
        let Some(place) = find(path) else {
            continue;
        };
        let access = if place.metadata()?.is_dir() { all } else { file };
        allow(&rules, &place, access)?;
    }
    Ok(Some(rules))
}

/// Holds nothing but the way to sockets that others made, except `open`. `None` where the kernel can't.
pub(super) fn sockets(open: &[PathBuf]) -> io::Result<Option<OwnedFd>> {
    if abi() < WHOLE {
        return Ok(None);
    }
    // Every rule set stops moving files between folders unless it says otherwise.
    let rules = create(RESOLVE_UNIX | REFER, SCOPE_ABSTRACT_SOCKET)?;
    let root = File::open("/")?;
    allow(&rules, &root, REFER)?;
    for socket in open.iter().filter_map(|path| find(path)) {
        if socket.metadata()?.file_type().is_socket() {
            allow(&rules, &socket, RESOLVE_UNIX)?;
        }
    }
    Ok(Some(rules))
}

fn find(path: &Path) -> Option<File> {
    OpenOptions::new().read(true).custom_flags(libc::O_PATH).open(path).ok()
}

fn create(fs: u64, scoped: u64) -> io::Result<OwnedFd> {
    let attributes = Ruleset { fs, net: 0, scoped };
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
    Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) })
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

/// The kernel takes it only after [`no_more_rights`]. Only system calls, so both may run between fork and exec.
pub(super) fn restrict(rules: &OwnedFd) -> io::Result<()> {
    // SAFETY: takes an open rule set and no memory.
    if unsafe { libc::syscall(libc::SYS_landlock_restrict_self, rules.as_raw_fd(), 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// From here on `sudo` and the like give nothing, whether the rest is held or not.
pub(super) fn no_more_rights() -> io::Result<()> {
    let (one, none): (libc::c_ulong, libc::c_ulong) = (1, 0);
    // SAFETY: only changes this process.
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, one, none, none, none) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Leaves out what would open the whole home or `programs`, however an environment variable came to name it.
pub(crate) fn narrow(places: impl IntoIterator<Item = PathBuf>, home: &Path, programs: &Path) -> Vec<PathBuf> {
    let [home, programs] = [home, programs].map(|kept| kept.canonicalize().unwrap_or_else(|_| kept.to_owned()));
    places
        .into_iter()
        .filter(|place| {
            place.is_absolute()
                && place.canonicalize().is_ok_and(|real| {
                    !home.starts_with(&real) && !programs.starts_with(&real) && !real.starts_with(&programs)
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_said_to_be_held_where_another_program_can_be_asked_to_do_it() {
        for abi in 0..WHOLE {
            assert!(
                Held::under(abi).stopped.is_empty(),
                "ABI {abi}: a request to the user's own services writes anywhere"
            );
        }
        let whole = Held::under(WHOLE);
        assert!(whole.stops(Power::WriteFiles) && whole.stops(Power::AskPrograms));
        for power in [Power::ChangeModes, Power::ReadFiles, Power::UseNetwork] {
            assert!(Held::under(20).open.contains(&power), "{power:?} is never held");
        }
    }

    #[test]
    fn a_rule_set_can_be_built_for_every_older_kernel() {
        let newest = abi();
        for abi in 1..=newest.min(WHOLE) {
            assert!(build(abi, &[std::env::temp_dir()]).unwrap().is_some(), "ABI {abi}");
        }
        assert!(build(0, &[]).unwrap().is_none());
    }

    #[test]
    fn a_folder_that_holds_the_home_is_never_opened_for_writing() {
        let home = tempfile::tempdir().unwrap();
        let settings = home.path().join(".agent");
        let data = home.path().join(".data");
        let programs = data.join("assistants");
        std::fs::create_dir(&settings).unwrap();
        std::fs::create_dir_all(programs.join("claude")).unwrap();
        let places = [
            settings.clone(),
            home.path().to_owned(),
            home.path().parent().unwrap().to_owned(),
            "/".into(),
            home.path().join(".agent/.."),
            "relative".into(),
            data,
            programs.clone(),
            programs.join("claude"),
        ];
        assert_eq!(narrow(places, home.path(), &programs), [settings]);
    }
}
