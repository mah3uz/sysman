#![cfg(target_env = "gnu")]

mod common;

use std::io::{BufRead, BufReader, Write};
use std::sync::{Arc, Barrier};
use std::thread;

use common::{connect, start};

const CONNECTIONS: usize = 40;
/// Every pool glibc adds to the first starts on a boundary of this size.
const POOL: u64 = 64 << 20;

fn pools(pid: u32) -> usize {
    let maps = std::fs::read_to_string(format!("/proc/{pid}/maps")).unwrap();
    maps.lines()
        .filter(|l| l.contains(" rw-p ") && l.split_whitespace().count() == 5)
        .filter(|l| u64::from_str_radix(l.split('-').next().unwrap(), 16).unwrap() % POOL == 0)
        .count()
}

#[test]
fn connections_do_not_each_leave_a_pool_of_memory_behind() {
    let home = tempfile::tempdir().unwrap();
    let collector = start(home.path());
    let socket = home.path().join("sysman.sock");
    connect(&socket);
    let all_open = Arc::new(Barrier::new(CONNECTIONS));
    let clients: Vec<_> = (0..CONNECTIONS)
        .map(|_| {
            let (stream, all_open) = (connect(&socket), all_open.clone());
            thread::spawn(move || {
                let mut reply = String::new();
                writeln!(&stream, r#"{{"cmd":"listeners"}}"#).unwrap();
                BufReader::new(&stream).read_line(&mut reply).unwrap();
                all_open.wait();
                reply
            })
        })
        .collect();
    for c in clients {
        assert!(c.join().unwrap().contains("listeners"));
    }
    let pools = pools(collector.0.id());
    assert!(
        pools <= 1,
        "{pools} pools for {CONNECTIONS} connections that have ended"
    );
}
