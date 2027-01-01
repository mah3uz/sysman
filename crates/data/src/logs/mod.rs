//! Rows are answered from the [`Index`]; text, patterns and fields, which it does not hold, by [`Logs::search`].

pub mod accounts;
#[cfg(any(test, debug_assertions, feature = "test-support"))]
mod demo;
mod fetch;
pub mod files;
mod index;
mod journalctl;
pub mod names;
mod newest;
mod query;
mod scan;
pub mod session;
pub mod similar;
pub mod time;
mod walk;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::Result;
use journal::packages::{self, dnf};
use journal::reader::{self, Access, Backend, Journal};
use schema::helper::{self, Request, SOCKET};
use schema::zypper::Answer;

use crate::open_files::ask;

pub use accounts::{People, group_name, is_user, user_id, user_name};
pub use fetch::{Around, End, Fetcher, NEAR_MAX, Reach, Side, Stop};
pub use index::{
    BootEnd, BootSummary, Bucket, CategoryCounts, Count, Field, Index, Lane, Matches, Origin, PARTS, Row, Split, Tally,
    Top, Visible, bucket_span, buckets_in, end_note, same_value,
};
pub use journalctl::{Command, journalctl};
pub use newest::{boots_asked, fields, file_lines, narrowed, newest_first};
pub use query::{
    BootRef, Conditions, JOURNAL, KEYS, LEVELS, Moment, Near, Part, Pattern, Problem, Query, SearchSpec, Token,
    level_name, tokens, without_times, written,
};
#[cfg(any(test, feature = "test-support"))]
pub use scan::fake;
pub use scan::{Narrow, ROW_CAP, Scan, ScanState, Scope, Search, Span, booted_us, current_boot_id, entry_hash, now_us};
#[cfg(any(test, feature = "test-support"))]
pub use walk::made_up;
pub use walk::{Chosen, Of, Read, only, still_there};

/// What the page needs for its access and backend banners, and to tell "nothing happened" from "can't tell".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    /// `OwnOnly` means the system journal is unreadable: show the `systemd-journal` group banner.
    pub access: Access,
    /// `None` when neither libsystemd nor `journalctl` works.
    pub backend: Option<Backend>,
    /// No journal directory exists, as under WSL without systemd or in a container.
    pub no_journal: bool,
    /// systemd-coredump records crashes in the journal; without it a crash leaves no entry to find.
    pub crash_reports: bool,
    /// Why there is no package history, when no history that is read was found.
    pub unread_packages: Option<&'static str>,
}

/// Checks the journal permission and which reader opens. Cheap enough for page open, not for every frame.
pub fn status() -> Status {
    #[allow(unused_mut)]
    let mut s = Status {
        access: access(),
        backend: open_journal().ok().map(|j| j.backend()),
        no_journal: !["/var/log/journal", "/run/log/journal"]
            .iter()
            .any(|d| Path::new(d).is_dir()),
        crash_reports: crash_reports(),
        unread_packages: unread_packages(Path::new("/")),
    };
    #[cfg(debug_assertions)]
    {
        let var = |name: &str| std::env::var(format!("SYSMAN_DEV_LOGS_{name}")).ok();
        s.no_journal |= var("JOURNAL").as_deref() == Some("none");
        s.crash_reports &= var("COREDUMP").as_deref() != Some("missing");
        if let Some(p) = var("PACKAGES") {
            s.unread_packages = Some(if p == "zypper" {
                ZYPPER_CLOSED
            } else {
                "Package history from dnf isn't read yet"
            });
        }
    }
    s
}

/// The journal, or with `SYSMAN_DEV_LOGS_DEMO` the made-up week of [`demo`].
pub fn open_journal() -> Result<Journal> {
    #[cfg(any(test, feature = "test-support"))]
    anyhow::ensure!(!scan::fake::installed(), "the fake journal holds no messages");
    #[cfg(any(test, feature = "test-support"))]
    if let Some(paths) = walk::made_up::instead() {
        return Journal::open_files(&paths);
    }
    #[cfg(any(test, debug_assertions, feature = "test-support"))]
    if let Some(demo) = demo::get() {
        return Journal::open_files(std::slice::from_ref(&demo.journal));
    }
    Journal::open()
}

/// The message without terminal colour codes, which some programs write into the journal.
pub fn plain(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut chars = message.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                while chars.next().is_some_and(|c| !c.is_ascii_alphabetic()) {}
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// The journal permission; `SYSMAN_DEV_LOGS_ACCESS=own` pretends only the user's own journal is readable.
pub fn access() -> Access {
    #[cfg(debug_assertions)]
    if std::env::var("SYSMAN_DEV_LOGS_ACCESS").as_deref() == Ok("own") {
        return Access::OwnOnly;
    }
    reader::access()
}

fn crash_reports() -> bool {
    let on_path =
        std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("coredumpctl").is_file()));
    let piped = std::fs::read_to_string("/proc/sys/kernel/core_pattern")
        .map_or(true, |p| p.starts_with('|') && p.contains("systemd-coredump"));
    on_path && piped
}

pub const ZYPPER_CLOSED: &str =
    "zypper's history can only be read by an administrator, or by the privileged helper when it is on.";

pub fn zypper_closed() -> Option<&'static str> {
    closed_zypper(Path::new("/"))
}

fn closed_zypper(root: &Path) -> Option<&'static str> {
    let helps = || {
        let status = ask(&socket(root), &Request::Status, &AtomicBool::new(false));
        status.is_ok_and(|s: helper::Status| s.features.get("zypper") == Some(&true))
    };
    (packages::zypp_denied(root) && !helps()).then_some(ZYPPER_CLOSED)
}

pub(crate) fn ask_zypper(request: Request, cancel: &AtomicBool) -> Option<Answer> {
    ask(Path::new(SOCKET), &request, cancel).ok()
}

fn socket(root: &Path) -> PathBuf {
    root.join(SOCKET.trim_start_matches('/'))
}

fn unread_packages(root: &Path) -> Option<&'static str> {
    if packages::zypp_denied(root) {
        return closed_zypper(root);
    }
    let read = ["var/log/pacman.log", "var/log/dpkg.log", "var/log/apt/history.log"];
    let rpm = dnf::HISTORIES.map(|(path, _)| root.join(path));
    let opens = |p: &Path| std::fs::File::open(p).is_ok();
    if read.iter().any(|p| root.join(p).exists())
        || rpm.iter().any(|p| opens(p))
        || opens(&root.join("var/log/zypp/history"))
    {
        return None;
    }
    [
        ("usr/bin/dnf", "Package history from dnf isn't read yet"),
        ("usr/bin/zypper", "Package history from zypper isn't read yet"),
    ]
    .into_iter()
    .find(|(bin, _)| root.join(bin).exists())
    .map(|(_, why)| why)
}

/// Owns the current scan and search so a new one cancels the old.
#[derive(Default)]
pub struct Logs {
    scan: Option<Arc<Scan>>,
    search: Option<Arc<Search>>,
}

impl Logs {
    /// Starts scanning `scope`, cancelling the running scan and search first.
    pub fn scan(&mut self, scope: Scope) -> Arc<Scan> {
        self.cancel();
        let scan = Scan::start(scope);
        self.scan = Some(scan.clone());
        scan
    }

    pub fn current(&self) -> Option<&Arc<Scan>> {
        self.scan.as_ref()
    }

    /// `None` (and the old search cancelled) when the query needs none or there is no scan.
    pub fn search(&mut self, query: &Query) -> Option<Arc<Search>> {
        if let Some(old) = self.search.take() {
            old.cancel();
        }
        let spec = query.search()?;
        let search = Search::start(self.scan.clone()?, spec);
        self.search = Some(search.clone());
        Some(search)
    }

    /// A reader for whole entries over the current scan's index.
    pub fn fetcher(&self) -> Result<Fetcher> {
        match &self.scan {
            Some(scan) => Ok(Fetcher::new(scan.clone())),
            None => anyhow::bail!("no scan has been started"),
        }
    }

    pub fn cancel(&mut self) {
        if let Some(s) = self.search.take() {
            s.cancel();
        }
        if let Some(s) = &self.scan {
            s.cancel();
        }
    }
}

impl Drop for Logs {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod real;

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    use super::*;

    #[test]
    fn a_closed_zypper_history_is_said_to_need_an_administrator() {
        let dir = tempfile::tempdir().unwrap();
        let zypp = dir.path().join("var/log/zypp");
        fs::create_dir_all(&zypp).unwrap();
        fs::write(zypp.join("history"), "").unwrap();
        assert_eq!(unread_packages(dir.path()), None);
        fs::set_permissions(&zypp, fs::Permissions::from_mode(0o000)).unwrap();
        // root may open it all the same
        let closed = fs::read_dir(&zypp).is_err();
        let said = unread_packages(dir.path());
        fs::set_permissions(&zypp, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(said, closed.then_some(ZYPPER_CLOSED));
    }

    #[test]
    fn a_closed_zypper_history_is_not_said_to_be_closed_when_the_helper_reads_it() {
        let dir = tempfile::tempdir().unwrap();
        let zypp = dir.path().join("var/log/zypp");
        fs::create_dir_all(&zypp).unwrap();
        fs::set_permissions(&zypp, fs::Permissions::from_mode(0o000)).unwrap();
        let closed = packages::zypp_denied(dir.path());
        let socket = socket(dir.path());
        fs::create_dir_all(socket.parent().unwrap()).unwrap();
        let listener = UnixListener::bind(&socket).unwrap();
        let replies = [
            r#"{"version": "1", "features": {"zypper": true}}"#,
            r#"{"version": "1", "features": {"zypper": false}}"#,
            r#"{"version": "0.3.0", "features": {"rapl": true}}"#,
        ];
        std::thread::spawn(move || {
            for (reply, stream) in replies.iter().zip(listener.incoming().flatten()) {
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                assert_eq!(line, "{\"cmd\":\"status\"}\n");
                writeln!(&stream, "{reply}").unwrap();
            }
        });
        let said = [(); 3].map(|()| unread_packages(dir.path()));
        fs::set_permissions(&zypp, fs::Permissions::from_mode(0o755)).unwrap();
        // root may open it all the same
        if closed {
            assert_eq!(said, [None, Some(ZYPPER_CLOSED), Some(ZYPPER_CLOSED)]);
        }
    }
}
