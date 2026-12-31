use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use jiff::tz::TimeZone;
use schema::open_files::{Answer, Deleted, Kind, Process, Use};
use serde::Serialize;
use sysman_data::format::{bytes, plural};
use sysman_data::open_files::{self, Cancel, Found, Grouped, Target, Users};

use crate::common::{self, More, NotRead, Options, Report, named, outside, shorten, unit_named, word};
use crate::processes::{COMMAND_CHARS, command_line};

pub const HELP: &str = "sysmanctl files PATH|PID [--limit N] [--json]
sysmanctl files --deleted [--limit N] [--json]
PATH: a file, folder or mount point. Which programs use it now and how, so that \"device is busy\"
is answered. PID: the files that process has open, the deleted ones it still holds first.
A number is always a PID; for a file named 123 say ./123.
--deleted: all deleted files that still take space, largest first.
What other users' programs have open is only known with the privileged helper.
Example: sysmanctl files /mnt";

pub const PROGRAMS: usize = 15;
const FILES: usize = 30;
const EACH: usize = 5;
const HOLDERS: usize = 5;

#[derive(Debug, Serialize)]
pub struct File {
    pub path: String,
    pub kind: &'static str,
    pub uses: Vec<&'static str>,
    pub deleted: bool,
    /// Disk space it takes, told for files.
    pub held_bytes: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct Program {
    pub pid: u32,
    pub name: String,
    pub user: Option<String>,
    pub command: String,
    pub files: Vec<File>,
    pub more_files: u64,
    /// It reaches the files through another mount only, so it does not stop this one being unmounted.
    pub only_other_mount: bool,
}

#[derive(Debug, Serialize)]
pub struct Holder {
    pub pid: u32,
    pub name: String,
    pub user: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Gone {
    pub path: String,
    pub held_bytes: u64,
    pub size_bytes: u64,
    pub held_by: Vec<Holder>,
    pub more_holders: u64,
}

#[derive(Debug, Default, Serialize)]
pub struct Data {
    pub mode: &'static str,
    pub summary: String,
    /// False when something could not be looked at or was left out by whoever read it.
    pub complete: bool,
    pub programs: Vec<Program>,
    pub deleted_files: Vec<Gone>,
    pub deleted_bytes: Option<u64>,
    pub mounts_inside: Vec<String>,
    pub see: Option<String>,
    pub more: Option<More>,
    pub not_read: Vec<NotRead>,
}

pub struct Named {
    pub name: String,
    pub user: Option<String>,
    pub command: String,
}

trait Source {
    fn users(&self, path: &Path) -> Result<Users, String>;
    fn open_of(&self, pid: u32) -> Result<Found<Answer>, String>;
    fn deleted(&self) -> Result<Found<Deleted>, String>;
    fn program(&self, pid: u32, uid: Option<u32>) -> Named;
}

struct Live;

impl Source for Live {
    fn users(&self, path: &Path) -> Result<Users, String> {
        open_files::users_of(Target::Path(path.to_owned()), &Cancel::default())
    }

    fn open_of(&self, pid: u32) -> Result<Found<Answer>, String> {
        let start = open_files::start_time(pid).ok_or_else(|| format!("There is no process {pid}"))?;
        open_files::open_of(pid, start, &Cancel::default())
    }

    fn deleted(&self) -> Result<Found<Deleted>, String> {
        open_files::deleted_held(&Cancel::default())
    }

    fn program(&self, pid: u32, uid: Option<u32>) -> Named {
        let read = |file: &str| fs::read(format!("/proc/{pid}/{file}")).unwrap_or_default();
        Named {
            name: String::from_utf8_lossy(&read("comm")).trim().to_owned(),
            user: uid.map(|uid| sysman_data::logs::user_name(uid).unwrap_or_else(|| uid.to_string())),
            command: command_line(&String::from_utf8_lossy(&read("cmdline"))),
        }
    }
}

fn use_name(used: Use) -> &'static str {
    match used {
        Use::Read => "read",
        Use::Write => "write",
        Use::ReadWrite => "read_write",
        Use::Handle => "handle",
        Use::Cwd => "working_folder",
        Use::Root => "root_folder",
        Use::Program => "runs",
        Use::Mapped => "mapped",
    }
}

fn use_words(name: &str) -> &str {
    match name {
        "read" => "open for reading",
        "write" => "open for writing",
        "read_write" => "open for reading and writing",
        "handle" => "held open",
        "working_folder" => "working folder",
        "root_folder" => "its root folder",
        "runs" => "runs from it",
        other => other,
    }
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::File => "file",
        Kind::Folder => "folder",
        Kind::Device => "device",
        Kind::Pipe => "pipe",
        Kind::Socket => "socket",
        Kind::Memory => "memory",
        Kind::Anon => "anonymous",
    }
}

fn file(g: Grouped) -> File {
    File {
        path: outside(&g.path.to_string_lossy()),
        kind: kind_name(g.kind),
        uses: g.uses.into_iter().map(use_name).collect(),
        deleted: g.deleted == Some(true),
        held_bytes: g.held,
    }
}

fn program(source: &dyn Source, p: &Process, files: Vec<Grouped>, each: usize) -> Program {
    let named = source.program(p.pid, p.uid);
    let uncounted = p.total.map_or(0, |total| total.saturating_sub(p.entries.len() as u64));
    let more_files = files.len().saturating_sub(each) as u64 + uncounted;
    let name = outside(&named.name);
    Program {
        pid: p.pid,
        name: if name.is_empty() {
            format!("process {}", p.pid)
        } else {
            name
        },
        user: named.user.as_deref().map(outside),
        command: shorten(&outside(&named.command), COMMAND_CHARS),
        files: files.into_iter().take(each).map(file).collect(),
        more_files,
        only_other_mount: false,
    }
}

fn short(data: &mut Data, missed: &schema::open_files::Missed, others: Option<&str>) {
    let why = open_files::why_short(missed, others);
    data.not_read
        .extend(why.into_iter().map(|s| NotRead::new("open files", outside(&s.line))));
}

/// `alone`: programs outside a sandbox are not seen, and nothing else tells of them.
fn users(source: &dyn Source, typed: &str, limit: usize, alone: bool, data: &mut Data) -> bool {
    data.mode = "path";
    let path = std::path::absolute(typed).unwrap_or_else(|_| PathBuf::from(typed));
    let users = match source.users(&path) {
        Ok(users) => users,
        Err(why) => {
            data.not_read.push(NotRead::new("users of the path", outside(&why)));
            data.summary = "The path could not be looked up.".into();
            return false;
        }
    };
    let answer = &users.found.answer;
    let mut found: Vec<(&Process, Vec<Grouped>)> = answer
        .processes
        .iter()
        .map(|p| {
            let mut files = open_files::grouped(&p.entries);
            files.sort_by_key(|f| (open_files::rank(f.kind, &f.uses), f.path.clone()));
            (p, files)
        })
        .collect();
    let other = |p: &Process| open_files::elsewhere(&p.entries, users.mount, &users.mounts_inside);
    found.sort_by_key(|(p, files)| {
        let first = files.first().map(|f| open_files::rank(f.kind, &f.uses));
        (
            other(p),
            !files.iter().any(|f| f.uses.contains(&Use::Cwd)),
            first,
            p.pid,
        )
    });
    let count = found.len();
    data.complete = !alone && open_files::whole_answer(&answer.missed, answer.total);
    data.summary = format!("{}.", open_files::headline(count, false, data.complete));
    data.more = common::cut(
        &mut found,
        limit,
        "programs",
        &format!("sysmanctl files {}", word(typed)),
    );
    data.programs = found
        .into_iter()
        .map(|(p, files)| Program {
            only_other_mount: other(p),
            ..program(source, p, files, EACH)
        })
        .collect();
    data.mounts_inside = users
        .mounts_inside
        .iter()
        .map(|m| outside(&m.to_string_lossy()))
        .collect();
    data.see = data.programs.first().map(|p| format!("sysmanctl why {}", p.pid));
    short(data, &answer.missed, users.found.others.as_deref());
    true
}

fn of_process(source: &dyn Source, pid: u32, limit: Option<usize>, data: &mut Data) -> bool {
    data.mode = "process";
    let found = match source.open_of(pid) {
        Ok(found) => found,
        Err(why) => {
            let what = format!("open files of process {pid}");
            data.not_read.push(NotRead::new(&what, outside(&why)));
            data.summary = format!("The files of process {pid} could not be read.");
            return false;
        }
    };
    let answer = &found.answer;
    data.complete = open_files::whole_answer(&answer.missed, answer.total);
    if let Some(p) = answer.processes.first() {
        let mut files = open_files::grouped(&p.entries);
        files.sort_by_key(|f| {
            let deleted = f.deleted == Some(true);
            let size = if deleted { f.held.unwrap_or(0) } else { 0 };
            (
                !deleted,
                std::cmp::Reverse(size),
                open_files::rank(f.kind, &f.uses),
                f.path.clone(),
            )
        });
        let count = files.len();
        let gone = files.iter().filter(|f| f.deleted == Some(true)).count();
        data.more = common::cut(
            &mut files,
            limit.unwrap_or(FILES),
            "files",
            &format!("sysmanctl files {pid}"),
        );
        let mut shown = program(source, p, files, usize::MAX);
        shown.more_files = p.total.map_or(0, |total| total.saturating_sub(p.entries.len() as u64));
        let at_least = if data.complete && shown.more_files == 0 {
            ""
        } else {
            "at least "
        };
        data.summary = format!(
            "Process {pid} {} has {at_least}{} open, {gone} of them deleted.",
            named(&shown.name),
            plural(count, "file", "files")
        );
        data.programs.push(shown);
        data.see = Some(format!("sysmanctl why {pid}"));
    } else {
        data.summary = format!("Process {pid} has no file open.");
    }
    short(data, &answer.missed, found.others.as_deref());
    true
}

fn deleted(source: &dyn Source, limit: usize, alone: bool, data: &mut Data) -> bool {
    data.mode = "deleted";
    let found = match source.deleted() {
        Ok(found) => found,
        Err(why) => {
            data.not_read.push(NotRead::new("deleted files", outside(&why)));
            data.summary = "The deleted files could not be looked for.".into();
            return false;
        }
    };
    let answer = found.answer;
    data.complete = !alone && open_files::whole_answer(&answer.missed, answer.total);
    let (memory, mut files): (Vec<_>, Vec<_>) = answer.files.into_iter().partition(|f| f.memory);
    files.sort_by_key(|f| std::cmp::Reverse(f.held));
    data.deleted_bytes = Some(answer.bytes);
    let size = bytes(answer.bytes as f64);
    data.summary = match (files.is_empty(), data.complete) {
        (true, true) => "No deleted file still takes space.".into(),
        (true, false) => "The programs that could be read hold no deleted files.".into(),
        (false, true) => format!("Deleted files that are still open take {size}."),
        (false, false) => format!("Deleted files that are still open take at least {size}."),
    };
    data.more = common::cut(&mut files, limit, "files", "sysmanctl files --deleted");
    data.deleted_files = files
        .into_iter()
        .map(|f| {
            let left = f.holders.len().saturating_sub(HOLDERS) as u64;
            Gone {
                path: outside(&f.path.to_string_lossy()),
                held_bytes: f.held,
                size_bytes: f.size,
                held_by: f
                    .holders
                    .iter()
                    .take(HOLDERS)
                    .map(|h| {
                        let named = source.program(h.pid, h.uid);
                        Holder {
                            pid: h.pid,
                            name: outside(&named.name),
                            user: named.user.as_deref().map(outside),
                        }
                    })
                    .collect(),
                more_holders: f.more_holders + left,
            }
        })
        .collect();
    if !memory.is_empty() {
        data.not_read.push(NotRead::new(
            "not listed",
            plural(
                memory.len(),
                "deleted file that takes memory, not disk space",
                "deleted files that take memory, not disk space",
            ),
        ));
    }
    short(data, &answer.missed, found.others.as_deref());
    true
}

fn who(pid: u32, name: &str, user: Option<&str>) -> String {
    let user = user.map(|u| format!(" user {}", unit_named(u))).unwrap_or_default();
    format!("{pid} {}{user}", named(name))
}

fn text(data: &Data) -> String {
    let mut out = format!("{}\n", data.summary);
    for p in &data.programs {
        let other = if p.only_other_mount {
            ", through another mount only"
        } else {
            ""
        };
        let _ = writeln!(out, "- {}{other}", who(p.pid, &p.name, p.user.as_deref()));
        if !p.command.is_empty() {
            let _ = writeln!(out, "  command: \"{}\"", p.command.replace('"', "'"));
        }
        for f in &p.files {
            let how: Vec<&str> = f.uses.iter().map(|u| use_words(u)).collect();
            let kind = match f.kind {
                "file" | "folder" => String::new(),
                kind => format!(" ({kind})"),
            };
            let gone = match (f.deleted, f.held_bytes) {
                (true, Some(held)) => format!(" (deleted, still takes {})", bytes(held as f64)),
                (true, None) => " (deleted)".into(),
                _ => String::new(),
            };
            let _ = writeln!(out, "  {}: {}{kind}{gone}", how.join(", "), named(&f.path));
        }
        if p.more_files > 0 {
            let more = plural(p.more_files as usize, "more file", "more files");
            match data.mode {
                "path" => {
                    let _ = writeln!(out, "  {more}; {}", common::see(&format!("sysmanctl files {}", p.pid)));
                }
                _ => {
                    let _ = writeln!(out, "  {more} than could be listed");
                }
            }
        }
    }
    for f in &data.deleted_files {
        let _ = writeln!(out, "{}  {}", bytes(f.held_bytes as f64), named(&f.path));
        for h in &f.held_by {
            let _ = writeln!(out, "  held by {}", who(h.pid, &h.name, h.user.as_deref()));
        }
        if f.more_holders > 0 {
            let _ = writeln!(out, "  and {} more", f.more_holders);
        }
    }
    if !data.mounts_inside.is_empty() {
        let _ = writeln!(out, "Mounted inside it, and to be unmounted before it:");
        for m in &data.mounts_inside {
            let _ = writeln!(out, "  {}", named(m));
        }
    }
    if let Some(more) = &data.more {
        let _ = writeln!(out, "{}", more.line());
    }
    if let Some(see) = &data.see {
        let _ = writeln!(out, "{}", common::see(see));
    }
    common::not_read_text(&mut out, &data.not_read);
    out
}

#[derive(Debug)]
enum Asked<'a> {
    Deleted,
    Pid(u32),
    Path(&'a str),
}

fn asked(options: &Options) -> Result<Asked<'_>, String> {
    match (&options.words[..], options.deleted) {
        ([], true) => Ok(Asked::Deleted),
        (_, true) => Err("--deleted takes no path or PID.".into()),
        ([one], false) if !one.is_empty() => Ok(match one.parse() {
            Ok(pid) if one.bytes().all(|b| b.is_ascii_digit()) => Asked::Pid(pid),
            _ => Asked::Path(one),
        }),
        _ => Err("Name one path or PID, quoted if it holds spaces, or --deleted.".into()),
    }
}

fn report(source: &dyn Source, options: &Options, now_us: u64, tz: &TimeZone) -> Result<Report, String> {
    let mut data = Data::default();
    let alone = options.here.own_processes;
    let answered = match asked(options)? {
        Asked::Deleted => deleted(source, options.limit.unwrap_or(PROGRAMS), alone, &mut data),
        Asked::Pid(pid) => of_process(source, pid, options.limit, &mut data),
        Asked::Path(path) => users(source, path, options.limit.unwrap_or(PROGRAMS), alone, &mut data),
    };
    Ok(Report {
        answered,
        text: common::render(options, "files", (now_us, tz), &data, || text(&data)),
    })
}

pub fn run(options: &Options) -> Result<Report, String> {
    report(&Live, options, common::now_us(), &TimeZone::system())
}

#[cfg(test)]
mod tests {
    use crate::common::tests::{HOSTILE, only_quoted};
    use schema::open_files::{Dev, Entry, Held, Holder as Held_, Missed};

    use super::*;
    use crate::common::Format;
    use crate::moment::tests::understood;

    struct Fake {
        others: Option<String>,
        unread: u64,
    }

    fn entry(used: Use, path: &str, deleted: bool, held: u64) -> Entry {
        Entry {
            used,
            kind: if used == Use::Cwd { Kind::Folder } else { Kind::File },
            fd: None,
            path: path.into(),
            dev: Some(Dev(8, 1)),
            ino: Some(held + 1),
            rdev: None,
            deleted: Some(deleted),
            size: Some(held),
            held: Some(held),
            mount: Some(1),
        }
    }

    fn process(pid: u32) -> Process {
        Process {
            pid,
            start_ticks: 1,
            uid: Some(1000),
            entries: vec![
                entry(Use::Mapped, "/mnt/my disk/lib.so", false, 10),
                entry(Use::Cwd, "/mnt/my disk/\u{1b}[31mevil\nname", false, 0),
                entry(Use::Write, "/mnt/my disk/old.log", true, 5_000_000),
            ],
            total: None,
        }
    }

    impl Fake {
        fn missed(&self) -> Missed {
            Missed {
                unread: self.unread,
                ..Missed::default()
            }
        }
    }

    impl Source for Fake {
        fn users(&self, path: &Path) -> Result<Users, String> {
            assert_eq!(path, Path::new("/mnt/my disk"));
            Ok(Users {
                found: Found {
                    answer: Answer {
                        processes: vec![process(7), process(9)],
                        total: None,
                        missed: self.missed(),
                    },
                    others: self.others.clone(),
                },
                mount: Some(1),
                mounts_inside: vec!["/mnt/my disk/usb".into()],
            })
        }

        fn open_of(&self, pid: u32) -> Result<Found<Answer>, String> {
            match self.others.clone() {
                Some(why) => Err(why),
                None => Ok(Found {
                    answer: Answer {
                        processes: vec![process(pid)],
                        ..Answer::default()
                    },
                    others: None,
                }),
            }
        }

        fn deleted(&self) -> Result<Found<Deleted>, String> {
            let file = |path: &str, held, memory| Held {
                path: path.into(),
                dev: Dev(8, 1),
                ino: held,
                size: held,
                held,
                memory,
                holders: vec![Held_ {
                    pid: 7,
                    start_ticks: 1,
                    uid: None,
                }],
                more_holders: 0,
            };
            Ok(Found {
                answer: Deleted {
                    files: vec![
                        file("/var/log/small", 1_000, false),
                        file("/var/log/big", 9_000_000, false),
                        file("/memfd:x", 5, true),
                    ],
                    total: None,
                    bytes: 9_001_000,
                    missed: self.missed(),
                },
                others: self.others.clone(),
            })
        }

        fn program(&self, pid: u32, _: Option<u32>) -> Named {
            Named {
                name: "back\u{1b}[1mup".into(),
                user: Some("someone".into()),
                command: command_line(&format!("backup\0--password=hunter{pid}2\0/mnt/my disk")),
            }
        }
    }

    const ALL: Fake = Fake {
        others: None,
        unread: 0,
    };

    fn shown(source: &Fake, format: Format, words: &[&str], set: impl FnOnce(&mut Options)) -> Report {
        let mut options = Options {
            format,
            words: words.iter().map(|w| (*w).into()).collect(),
            ..Options::default()
        };
        set(&mut options);
        report(source, &options, 0, &TimeZone::UTC).unwrap()
    }

    #[test]
    fn a_busy_disk_names_who_holds_it_without_passwords_or_escapes_from_file_names() {
        let text = shown(&ALL, Format::Text, &["/mnt/my disk"], |_| {}).text;
        assert!(text.starts_with("2 programs use it.\n"), "{text}");
        assert!(text.contains("working folder: \"/mnt/my disk/evil name\""), "{text}");
        assert!(
            text.contains("open for writing: \"/mnt/my disk/old.log\" (deleted, still takes 4.8 MB)"),
            "{text}"
        );
        assert!(text.contains("Mounted inside it"), "{text}");
        assert!(!text.contains("hunter") && !text.contains('\u{1b}'), "{text}");
        let json: serde_json::Value =
            serde_json::from_str(&shown(&ALL, Format::Json, &["/mnt/my disk"], |_| {}).text).unwrap();
        assert_eq!(
            json["programs"][0]["files"][1]["uses"],
            serde_json::json!(["working_folder"])
        );
        assert_eq!(json["complete"], true);
        let command = json["programs"][0]["command"].as_str().unwrap();
        assert!(text.contains(command), "text and JSON say the same: {command}");
        understood(json["see"].as_str().unwrap());
    }

    #[test]
    fn programs_that_could_not_be_looked_at_are_said_and_the_answer_is_not_whole() {
        let fake = Fake {
            others: Some("The privileged helper is not running".into()),
            unread: 40,
        };
        let text = shown(&fake, Format::Text, &["/mnt/my disk"], |_| {}).text;
        assert!(text.starts_with("At least 2 programs use it."), "{text}");
        assert!(
            text.contains(
                "40 programs of the system or of other users could not be read. The privileged helper is not running."
            ),
            "{text}"
        );
        let other = shown(&fake, Format::Text, &["7"], |_| {});
        assert!(!other.answered);
        assert!(
            other
                .text
                .contains("open files of process 7: The privileged helper is not running"),
            "{}",
            other.text
        );
        let gone = shown(&fake, Format::Text, &[], |o| o.deleted = true).text;
        assert!(
            gone.starts_with("Deleted files that are still open take at least 8.6 MB."),
            "{gone}"
        );
    }

    #[test]
    fn in_a_sandbox_no_answer_about_all_programs_is_whole() {
        for words in [&["/mnt/my disk"][..], &[]] {
            for own_processes in [false, true] {
                let out = shown(&ALL, Format::Json, words, |o| {
                    o.deleted = words.is_empty();
                    o.here.own_processes = own_processes;
                });
                let json: serde_json::Value = serde_json::from_str(&out.text).unwrap();
                assert_eq!(json["complete"], !own_processes, "{json}");
                let hedged = json["summary"].as_str().unwrap().to_lowercase().contains("at least");
                assert_eq!(hedged, own_processes, "{json}");
            }
        }
    }

    #[test]
    fn a_process_lists_what_it_still_holds_of_deleted_files_first() {
        let text = shown(&ALL, Format::Text, &["7"], |_| {}).text;
        assert!(
            text.starts_with("Process 7 \"backup\" has 3 files open, 1 of them deleted."),
            "{text}"
        );
        let first = text.lines().find(|l| l.starts_with("  open")).unwrap();
        assert!(first.contains("old.log"), "{text}");
    }

    #[test]
    fn deleted_files_come_largest_first_and_those_in_memory_take_no_disk() {
        let text = shown(&ALL, Format::Text, &[], |o| o.deleted = true).text;
        let (big, small) = (text.find("/var/log/big"), text.find("/var/log/small"));
        assert!(big < small && big.is_some(), "{text}");
        assert!(
            !text.contains("memfd") && text.contains("1 deleted file that takes memory"),
            "{text}"
        );
    }

    #[test]
    fn a_cut_list_names_a_command_that_is_understood_and_a_number_is_a_pid() {
        let text = shown(&ALL, Format::Text, &["/mnt/my disk"], |o| o.limit = Some(1)).text;
        let more = text.lines().find(|l| l.contains("Show all: ")).unwrap();
        let again = more.split_once("Show all: ").unwrap().1;
        assert_eq!(again, "sysmanctl files '/mnt/my disk' --limit 2");
        understood(again);
        let options = |word: &str| Options {
            words: vec![word.into()],
            ..Options::default()
        };
        assert!(matches!(asked(&options("123")), Ok(Asked::Pid(123))));
        assert!(matches!(asked(&options("./123")), Ok(Asked::Path("./123"))));
        assert!(asked(&Options::default()).is_err());
    }

    struct Hostile;

    impl Source for Hostile {
        fn users(&self, _: &Path) -> Result<Users, String> {
            let mut one = process(7);
            one.entries = vec![entry(Use::Write, HOSTILE, true, 5)];
            Ok(Users {
                found: Found {
                    answer: Answer {
                        processes: vec![one],
                        ..Answer::default()
                    },
                    others: None,
                },
                mount: Some(1),
                mounts_inside: vec![HOSTILE.into()],
            })
        }

        fn open_of(&self, pid: u32) -> Result<Found<Answer>, String> {
            Ok(Found {
                answer: self
                    .users(Path::new("/"))
                    .map(|u| u.found.answer)
                    .inspect(|_| assert!(pid > 0))?,
                others: None,
            })
        }

        fn deleted(&self) -> Result<Found<Deleted>, String> {
            let file = Held {
                path: HOSTILE.into(),
                dev: Dev(8, 1),
                ino: 1,
                size: 1,
                held: 1,
                memory: false,
                holders: vec![Held_ {
                    pid: 7,
                    start_ticks: 0,
                    uid: Some(1000),
                }],
                more_holders: 0,
            };
            Ok(Found {
                answer: Deleted {
                    files: vec![file],
                    ..Deleted::default()
                },
                others: None,
            })
        }

        fn program(&self, _: u32, _: Option<u32>) -> Named {
            Named {
                name: HOSTILE.into(),
                user: Some(HOSTILE.into()),
                command: HOSTILE.into(),
            }
        }
    }

    #[test]
    fn a_hostile_name_stays_inside_its_quotes() {
        for (path, deleted) in [(Some(HOSTILE), false), (Some("7"), false), (None, true)] {
            let options = Options {
                words: path.iter().map(|p| (*p).to_owned()).collect(),
                deleted,
                limit: Some(1),
                ..Options::default()
            };
            only_quoted(&report(&Hostile, &options, 0, &TimeZone::UTC).unwrap().text);
        }
    }
}
