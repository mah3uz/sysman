use std::time::{Duration, Instant};

use journal::categories::INDEX_FIELDS;

use super::*;

fn timed<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let t = Instant::now();
    let out = f();
    println!("  {label}: {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
    out
}

#[test]
#[ignore = "scans this machine's journal; run with --release and --nocapture"]
fn measure_scans_queries_and_fetches_on_the_local_journal() {
    println!("status: {:?}", status());
    let week = 7 * 86_400 * 1_000_000;
    for (name, scope) in [
        ("this boot", Scope::this_boot()),
        ("7 days", Scope::since(now_us() - week)),
        ("everything", Scope::since(0)),
    ] {
        let mut logs = Logs::default();
        let t = Instant::now();
        let scan = logs.scan(scope);
        let mut first_rows = None;
        while scan.state().is_running() {
            std::thread::sleep(Duration::from_millis(10));
            if first_rows.is_none() && !scan.index().is_empty() {
                first_rows = Some(t.elapsed());
            }
        }
        assert!(matches!(scan.state(), ScanState::Done | ScanState::Following));
        let index = scan.index();
        println!(
            "{name}: {} entries, {} rows in {:.2} s (first rows after {:?}), {:.0} KiB, {} findings, backend {:?}",
            scan.entries_read(),
            index.len(),
            t.elapsed().as_secs_f64(),
            first_rows,
            index.memory_bytes() as f64 / 1024.0,
            index.findings().len(),
            scan.backend()
        );
        let now = now_us();
        let parse = |s: &str| Query::parse(s, now, &jiff::tz::TimeZone::system());
        let (from, to) = (index.rows().first().map_or(0, |r| r.t_us), now);
        let empty = parse("");
        let warn = parse("prio:warning cat:kernel");
        let m = timed("matching, no filter", || index.matching(&empty, None));
        println!("    {} visible of {} entries", m.rows.len(), m.entries);
        timed("matching, prio:warning cat:kernel", || index.matching(&warn, None));
        timed("category_counts", || index.category_counts(&warn, None));
        timed("histogram, 200 buckets", || index.histogram(&warn, None, from, to, 200));
        timed("lanes, 200 buckets", || index.lanes(&empty, None, from, to, 200));
        timed("boot_summaries", || index.boot_summaries());
        drop(index);

        let mut fetcher = logs.fetcher().unwrap();
        let visible: Vec<u32> = scan
            .index()
            .matching(&empty, None)
            .rows
            .iter()
            .rev()
            .take(60)
            .map(|v| v.row)
            .collect();
        timed("fetch 60 rows cold", || {
            visible.iter().for_each(|r| drop(fetcher.entry(*r).unwrap()))
        });
        timed("fetch 60 rows cached", || {
            visible.iter().for_each(|r| drop(fetcher.entry(*r).unwrap()))
        });
        let around = timed("around(6)", || {
            let read = fetcher.around(visible[30], Reach::Entries(6), &Stop::default());
            read.unwrap().unwrap()
        });
        assert_eq!((around.before.entries.len(), around.after.entries.len()), (6, 6));
        for r in visible.iter().take(20) {
            let index = scan.index();
            let row = index.row(*r).unwrap();
            if !row.package {
                let e = fetcher.entry(*r).unwrap().unwrap();
                assert_eq!(e.t_us, row.t_us, "the fetched entry is the row's");
                assert_eq!(super::scan::entry_hash(&e), row.hash);
            }
        }

        for field in [
            Field::Unit,
            Field::App,
            Field::Exe,
            Field::User,
            Field::Group,
            Field::Source,
            Field::Priority,
        ] {
            let index = scan.index();
            let top = timed(&format!("top by {field:?}"), || {
                index.top(field, &empty, None, usize::MAX)
            });
            println!("    {} different", top.distinct);
        }

        let q = parse("error");
        let t = Instant::now();
        let search = logs.search(&q).unwrap();
        while search.state().is_running() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let hits = search.hits().clone();
        println!(
            "  search \"error\": {:?} in {:.2} s, {} hits over {} rows",
            search.state(),
            t.elapsed().as_secs_f64(),
            hits.len(),
            search.rows_done()
        );
        let shown = timed("matching with hits", || scan.index().matching(&q, Some(&hits)));
        println!("    {} visible", shown.rows.len());
    }
}

#[test]
#[ignore = "runs journalctl on this machine's journal"]
fn an_exact_journalctl_command_finds_the_same_entries() {
    let tz = jiff::tz::TimeZone::system();
    let now = now_us();
    // set times, as relative ones would move between the two readings
    let [from, to] = [86_400, 120].map(|ago| time::write(&Moment::at(now - ago * 1_000_000), &tz));
    let mut exact = 0;
    for text in [
        "source:sudo",
        "app:systemd prio:notice",
        "user:0 app:systemd",
        "user:0 app:sudo prio:notice",
        "exe:sudo",
        "session:2",
        "pid:1",
        "started",
        "started service",
        "started -service",
        "-started",
        "_TRANSPORT=kernel usb",
        "user:0 pid:1 started",
    ] {
        let text =
            format!("{text} since:{from} until:{to} source:sudo source:systemd source:kernel source:systemd-logind");
        let q = Query::parse(&text, now, &tz);
        assert_eq!(q.problems, [], "{text}");
        let (from, to) = q.window().unwrap();
        let mut logs = Logs::default();
        let scan = logs.scan(Scope::range(from, to.unwrap()));
        while scan.state().is_running() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let search = logs.search(&q);
        while search.as_ref().is_some_and(|s| s.state().is_running()) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let hits = search.map(|s| s.hits().clone());
        let ours = scan.index().matching(&q, hits.as_deref()).entries as usize;
        let asked = journalctl(&q, &text, (None, None), &scan.index(), &tz);
        let line = format!("{} -q -o json --output-fields=_PID | wc -l", asked.line);
        let out = std::process::Command::new("sh").args(["-c", &line]).output().unwrap();
        let theirs: usize = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
        println!("{ours} {theirs} exact={} {}", asked.is_exact(), asked.line);
        assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
        if asked.is_exact() {
            exact += 1;
            assert_eq!(ours, theirs, "{}", asked.line);
        }
    }
    assert!(exact > 8, "most of these need no note");
}

#[test]
#[ignore = "reads this machine's journal"]
fn both_readers_give_the_same_rows_and_origins() {
    let to = now_us() - 60_000_000;
    let [a, b] = [Backend::Libsystemd, Backend::Journalctl].map(|backend| {
        let mut j = Journal::open_with(backend).unwrap();
        j.set_data_threshold(2048).unwrap();
        j.seek(reader::Seek::Realtime(to - 6 * 3600 * 1_000_000)).unwrap();
        let mut b = super::scan::Builder::default();
        while let Some(e) = j
            .next(reader::Fields::Only(INDEX_FIELDS))
            .unwrap()
            .filter(|e| e.t_us <= to)
        {
            b.add_entry(&e);
        }
        b.take()
    });
    println!(
        "{} rows, {} origins, {} names",
        a.rows.len(),
        a.origins.len(),
        a.names.len()
    );
    assert!(!a.rows.is_empty());
    assert!(a.rows == b.rows && a.origins == b.origins && a.names == b.names);
}

#[test]
#[ignore = "follows this machine's journal for up to two minutes"]
fn a_search_keeps_up_with_the_rows_added_while_following() {
    let mut logs = Logs::default();
    let scan = logs.scan(Scope::since(now_us() - 3600 * 1_000_000));
    let q = Query::parse("-\"a phrase nothing logs\"", now_us(), &jiff::tz::TimeZone::system());
    let search = logs.search(&q).unwrap();
    let deadline = Instant::now() + Duration::from_secs(120);
    while search.state().is_running() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(search.state(), ScanState::Following);
    let first = scan.index().len();
    while scan.index().len() < first + 3 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    scan.set_follow(false);
    std::thread::sleep(Duration::from_secs(3));
    let (rows, hits) = (scan.index().len(), search.hits().len());
    println!("{first} rows at first, {rows} in the end, {hits} hits");
    assert!(rows > first, "nothing was logged meanwhile");
    assert_eq!(hits, rows);
    logs.cancel();
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(search.state(), ScanState::Cancelled, "its thread ends with the scan");
}
