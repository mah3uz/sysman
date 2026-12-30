use std::collections::{HashMap, HashSet};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use schema::helper::{ProcCounters, ProcSockets, Sockets};

/// Inodes in one `connections` answer, a shared one counted for each holder; about 1.5 MB of JSON at the very most.
const MAX_CONNECTIONS: usize = 20_000;

/// Counters of every process under `root/proc`; one that exits mid-read is skipped.
pub fn read(root: &Path, net: Option<&HashMap<u32, (u64, u64)>>) -> Vec<ProcCounters> {
    let proc = root.join("proc");
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&proc).into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let dir = entry.path();
        let Some(start_ticks) = std::fs::read_to_string(dir.join("stat"))
            .ok()
            .and_then(|s| parse_start_ticks(&s))
        else {
            continue;
        };
        let (read_bytes, write_bytes) = std::fs::read_to_string(dir.join("io"))
            .map(|s| parse_io(&s))
            .unwrap_or_default();
        let fds = std::fs::read_dir(dir.join("fd")).ok().map(|d| d.count() as u64);
        let net = net.map(|n| n.get(&pid).copied().unwrap_or_default());
        out.push(ProcCounters {
            pid,
            start_ticks,
            read_bytes,
            write_bytes,
            fds,
            net_rx_bytes: net.map(|n| n.0),
            net_tx_bytes: net.map(|n| n.1),
        });
    }
    out.sort_by_key(|p| p.pid);
    out
}

/// The listening sockets each process under `root/proc` holds, as inodes, and no connection. Fails rather than answer
/// unfiltered when the host's socket tables cannot be read.
pub fn sockets(root: &Path) -> Result<Vec<ProcSockets>, String> {
    // PID 1's tables, since PrivateNetwork gives the helper an empty network namespace of its own
    let listening: HashSet<u64> = schema::listeners::read_net(&root.join("proc/1/net"))
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|l| l.inode)
        .filter(|&n| n != 0)
        .collect();
    Ok(holders(root, &listening))
}

/// The connected TCP and UDP sockets each process under `root/proc` holds, and no listening one. Joined with the
/// world-readable tables they tie every user's peers to processes. Fails as [`sockets`] does.
pub fn connections(root: &Path) -> Result<Sockets, String> {
    let connected = schema::listeners::read_connected(&root.join("proc/1/net")).map_err(|e| e.to_string())?;
    Ok(cut(holders(root, &connected), MAX_CONNECTIONS))
}

/// At most `max` inodes, by pid. The largest holders lose theirs first, so one busy process cannot hide the others.
fn cut(mut processes: Vec<ProcSockets>, max: usize) -> Sockets {
    let total: usize = processes.iter().map(|p| p.inodes.len()).sum();
    if total <= max {
        return Sockets { processes, total: None };
    }
    processes.sort_by_key(|p| p.inodes.len());
    let mut left = max;
    for p in &mut processes {
        p.inodes.truncate(left);
        left -= p.inodes.len();
    }
    processes.retain(|p| !p.inodes.is_empty());
    processes.sort_by_key(|p| p.pid);
    Sockets {
        processes,
        total: Some(total as u64),
    }
}

/// The processes holding any of the `wanted` sockets, with those only; one that exits or is replaced mid-read is
/// skipped.
fn holders(root: &Path, wanted: &HashSet<u64>) -> Vec<ProcSockets> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(root.join("proc")).into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let dir = entry.path();
        let start = || {
            std::fs::read_to_string(dir.join("stat"))
                .ok()
                .and_then(|s| parse_start_ticks(&s))
        };
        let Some(start_ticks) = start() else {
            continue;
        };
        let mut inodes = socket_inodes(&dir.join("fd"));
        inodes.retain(|n| wanted.contains(n));
        // links are read by path, so a pid reused during the read would lend its sockets to the old instance
        if inodes.is_empty() || start() != Some(start_ticks) {
            continue;
        }
        out.push(ProcSockets {
            pid,
            start_ticks,
            inodes,
        });
    }
    out.sort_by_key(|p| p.pid);
    out
}

fn socket_inodes(fd_dir: &Path) -> Vec<u64> {
    let mut inodes: Vec<u64> = std::fs::read_dir(fd_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| socket_inode(std::fs::read_link(e.path()).ok()?.as_os_str().as_bytes()))
        .collect();
    inodes.sort_unstable();
    inodes.dedup();
    inodes
}

/// `N` from an fd link target `socket:[N]`.
fn socket_inode(target: &[u8]) -> Option<u64> {
    let digits = target.strip_prefix(b"socket:[")?.strip_suffix(b"]")?;
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// Field 22 of `/proc/<pid>/stat`.
fn parse_start_ticks(stat: &str) -> Option<u64> {
    // comm may contain spaces and parentheses, so fields are counted from the last ")"
    let (_, tail) = stat.rsplit_once(')')?;
    tail.split_whitespace().nth(19)?.parse().ok()
}

fn parse_io(text: &str) -> (Option<u64>, Option<u64>) {
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(": ")?.trim().parse().ok())
    };
    (field("read_bytes"), field("write_bytes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT: &str = "42 (Web (Content) x) S 1 42 42 0 -1 4194560 100 0 0 0 7 3 0 0 20 0 5 0 123456 1000 50 0\n";
    const IO: &str =
        "rchar: 10\nwchar: 20\nsyscr: 1\nsyscw: 2\nread_bytes: 4096\nwrite_bytes: 8192\ncancelled_write_bytes: 0\n";

    #[test]
    fn start_ticks_survive_a_comm_with_spaces_and_parentheses() {
        // with the wrong field the instance key changes and every rate restarts
        assert_eq!(parse_start_ticks(STAT), Some(123456));
        assert_eq!(parse_start_ticks("42 (x) S 1"), None);
    }

    #[test]
    fn io_takes_storage_bytes_not_rchar() {
        // rchar counts reads served from the page cache, which is not disk traffic
        assert_eq!(parse_io(IO), (Some(4096), Some(8192)));
        assert_eq!(parse_io("rchar: 10\n"), (None, None));
    }

    /// A `/proc/net/{tcp,udp}` row: local and remote address, state, inode.
    fn row(local: &str, remote: &str, state: &str, inode: u64) -> String {
        format!(
            "   0: {local} {remote} {state} 00000000:00000000 00:00000000 00000000  1000        0 {inode} 1 0000000000000000 100 0 0 10 0\n"
        )
    }

    /// PID 1's tables hold TCP listener 1001, TCP connection 2002, unconnected UDP 3003 and connected UDP 4004, and
    /// the same over IPv6 as 1006, 2006, 3006 and 4006.
    fn host_tables(root: &Path) {
        let net = root.join("proc/1/net");
        std::fs::create_dir_all(&net).unwrap();
        let head = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";
        std::fs::write(
            net.join("tcp"),
            format!(
                "{head}{}{}",
                row("00000000:0016", "00000000:0000", "0A", 1001),
                row("0F02000A:D2F0", "2A01A8C0:01BB", "01", 2002)
            ),
        )
        .unwrap();
        std::fs::write(
            net.join("udp"),
            format!(
                "{head}{}{}",
                row("3500007F:0035", "00000000:0000", "07", 3003),
                row("0F02000A:9C40", "08080808:0035", "01", 4004)
            ),
        )
        .unwrap();
        let (any, peer) = ("0".repeat(32), "B80D0120000000000000000001000000");
        for (table, unconnected, first) in [("tcp6", "0A", 1006), ("udp6", "07", 3006)] {
            std::fs::write(
                net.join(table),
                format!(
                    "{head}{}{}",
                    row(&format!("{any}:0016"), &format!("{any}:0000"), unconnected, first),
                    row(&format!("{peer}:9C40"), &format!("{peer}:01BB"), "01", first + 1000)
                ),
            )
            .unwrap();
        }
    }

    #[test]
    fn each_request_lists_only_its_own_kind_of_socket_of_processes_holding_any() {
        // other fd targets are file paths, and only `connections` may tie a user's peers to processes
        let root = tempfile::tempdir().unwrap();
        host_tables(root.path());
        let p = root.path().join("proc");
        for d in ["42/fd", "7/fd", "8"] {
            std::fs::create_dir_all(p.join(d)).unwrap();
        }
        std::fs::write(p.join("42/stat"), STAT).unwrap();
        std::fs::write(p.join("7/stat"), STAT.replacen("42 ", "7 ", 1)).unwrap();
        std::fs::write(p.join("8/stat"), STAT.replacen("42 ", "8 ", 1)).unwrap();
        let link = |pid: &str, fd: &str, target: &str| {
            std::os::unix::fs::symlink(target, p.join(format!("{pid}/fd/{fd}"))).unwrap();
        };
        link("42", "3", "socket:[1001]");
        link("42", "4", "/home/someone/secret.txt");
        link("42", "5", "pipe:[77]");
        link("42", "6", "anon_inode:[eventfd]");
        link("42", "7", "socket:[1001]");
        link("42", "8", "socket:[2002]");
        link("42", "9", "socket:[]");
        link("42", "10", "socket:[3003]");
        link("42", "11", "socket:[4004]");
        // a unix socket is in none of the tables
        link("42", "12", "socket:[5005]");
        for (fd, inode) in [("13", 1006), ("14", 2006), ("15", 3006), ("16", 4006)] {
            link("42", fd, &format!("socket:[{inode}]"));
        }
        link("7", "0", "/dev/null");
        link("7", "1", "socket:[2002]");
        link("7", "2", "socket:[5005]");

        assert_eq!(
            sockets(root.path()).unwrap(),
            vec![ProcSockets {
                pid: 42,
                start_ticks: 123456,
                inodes: vec![1001, 1006, 3003, 3006],
            }],
            "a duplicated fd is one socket; processes with no listening socket or no readable fd are left out"
        );
        let held = |pid, inodes| ProcSockets {
            pid,
            start_ticks: 123456,
            inodes,
        };
        assert_eq!(
            connections(root.path()).unwrap(),
            Sockets {
                processes: vec![held(7, vec![2002]), held(42, vec![2002, 2006, 4004, 4006])],
                total: None,
            },
            "every holder of a shared connection is named"
        );
    }

    #[test]
    fn a_cut_answer_says_so_and_keeps_the_small_holders() {
        // a server with a low pid and a full table must not leave every other process unnamed, or look complete
        let held = |pid, inodes: std::ops::Range<u64>| ProcSockets {
            pid,
            start_ticks: 1,
            inodes: inodes.collect(),
        };
        let all = vec![held(5, 100..200), held(6, 1..3), held(7, 3..4)];
        assert_eq!(
            cut(all.clone(), 10),
            Sockets {
                processes: vec![held(5, 100..107), held(6, 1..3), held(7, 3..4)],
                total: Some(103),
            }
        );
        assert_eq!(
            cut(all.clone(), 3).processes,
            all[1..],
            "a process left with none is dropped"
        );
        let whole = Sockets {
            processes: all.clone(),
            total: None,
        };
        assert_eq!(cut(all, 103), whole, "an answer that just fits is not called cut");
    }

    #[test]
    fn both_requests_fail_rather_than_answer_unfiltered_without_the_host_tables() {
        // with no tables to filter by, the only other answer would be every socket of every process
        let root = tempfile::tempdir().unwrap();
        let p = root.path().join("proc/42");
        std::fs::create_dir_all(p.join("fd")).unwrap();
        std::fs::write(p.join("stat"), STAT).unwrap();
        std::os::unix::fs::symlink("socket:[2002]", p.join("fd/3")).unwrap();
        let ask = || [sockets(root.path()).unwrap_err(), connections(root.path()).unwrap_err()];
        for missing in ask() {
            assert!(missing.contains("proc/1/net"), "{missing}");
        }

        host_tables(root.path());
        let tcp = root.path().join("proc/1/net/tcp");
        std::fs::remove_file(&tcp).unwrap();
        // a directory opens but cannot be read, like a table this process is refused, even when tests run as root
        std::fs::create_dir(&tcp).unwrap();
        for unreadable in ask() {
            assert!(unreadable.contains("proc/1/net/tcp"), "{unreadable}");
        }
    }

    #[test]
    fn reads_every_pid_and_leaves_unreadable_fields_absent() {
        let root = tempfile::tempdir().unwrap();
        let p = root.path().join("proc");
        for d in ["42/fd", "7"] {
            std::fs::create_dir_all(p.join(d)).unwrap();
        }
        std::fs::create_dir_all(p.join("self")).unwrap();
        std::fs::write(p.join("42/stat"), STAT).unwrap();
        std::fs::write(p.join("42/io"), IO).unwrap();
        std::fs::write(p.join("42/fd/0"), "").unwrap();
        std::fs::write(p.join("42/fd/1"), "").unwrap();
        std::fs::write(p.join("7/stat"), STAT.replacen("42 ", "7 ", 1)).unwrap();
        let net = HashMap::from([(42, (100, 200))]);

        let got = read(root.path(), Some(&net));
        assert_eq!(got.len(), 2, "non-numeric entries are not processes");
        let p42 = &got[1];
        assert_eq!((p42.pid, p42.start_ticks, p42.fds), (42, 123456, Some(2)));
        assert_eq!((p42.read_bytes, p42.write_bytes), (Some(4096), Some(8192)));
        assert_eq!((p42.net_rx_bytes, p42.net_tx_bytes), (Some(100), Some(200)));
        let p7 = &got[0];
        assert_eq!((p7.read_bytes, p7.fds), (None, None));
        // with the network source on, a process that sent nothing has zero, not unknown
        assert_eq!(p7.net_rx_bytes, Some(0));
        assert_eq!(read(root.path(), None)[1].net_rx_bytes, None);
    }
}
