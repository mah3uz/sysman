use jiff::tz::Offset;

use super::*;

fn tz() -> TimeZone {
    TimeZone::fixed(Offset::UTC)
}

fn at(text: &str) -> u64 {
    text.parse::<jiff::Timestamp>().unwrap().as_microsecond() as u64
}

fn lines(text: &str) -> Vec<Line> {
    let mut from = 0;
    let line = |l: &str| {
        let line = Line {
            at: from,
            text: l.to_string(),
            cut: false,
        };
        from += l.len() as u64 + 1;
        line
    };
    text.lines().map(line).collect()
}

fn read(text: &str, hint: Option<Format>, modified: &str) -> Vec<Record> {
    let whole = Records::new(hint, at(modified), tz()).back(lines(text), true);
    for step in [1, 2, 3, 7] {
        let mut r = Records::new(hint, at(modified), tz());
        let all = lines(text);
        r.learn(&all);
        let mut end = all.len();
        let mut out = Vec::new();
        while end > 0 {
            let from = end.saturating_sub(step);
            let mut older = r.back(all[from..end].to_vec(), from == 0);
            older.append(&mut out);
            out = older;
            end = from;
        }
        assert_eq!(out, whole, "read {step} lines at a time");
    }
    whole
}

fn shown(r: &[Record]) -> Vec<(u64, Clock, &str)> {
    r.iter().map(|r| (r.t_us, r.clock, r.message.as_str())).collect()
}

const END: &str = "2026-12-30T12:00:00Z";

#[test]
fn a_line_that_fits_no_reader_belongs_to_the_entry_before() {
    let r = read(
        "2026-12-30 10:00:00 ERROR boom\n\tat a.b.C\nCaused by: x\n\n2026-12-30 10:00:05 INFO fine\n",
        None,
        END,
    );
    let ten = at("2026-12-30T10:00:00Z");
    assert_eq!(
        shown(&r),
        [
            (ten, Clock::Local, "boom\n\tat a.b.C\nCaused by: x"),
            (ten + 5_000_000, Clock::Local, "fine")
        ]
    );
    assert_eq!((r[0].at, r[0].level), (0, Some(3)));
}

#[test]
fn formats_mixed_in_one_file_are_each_read() {
    let r = read(
        concat!(
            "2026-12-30 10:00:00 INFO start\n",
            "{\"level\":\"error\",\"ts\":1798624801,\"msg\":\"boom\"}\n",
            "Dec 30 10:00:02 box cron[7]: ran\n",
            "1.2.3.4 - - [30/Dec/2026:10:00:03 +0000] \"GET / HTTP/1.1\" 200 1\n",
        ),
        None,
        END,
    );
    let ten = at("2026-12-30T10:00:00Z");
    let times: Vec<u64> = r.iter().map(|r| (r.t_us - ten) / 1_000_000).collect();
    assert_eq!(times, [0, 1, 2, 3]);
    assert_eq!(r[1].level, Some(3));
    assert_eq!(r[2].program.as_deref(), Some("cron"));
}

#[test]
fn a_session_log_gives_untimed_lines_the_time_before_them_and_says_so() {
    let r = read(
        "first\n2026-12-30 10:00:00 INFO a\nsecond\nthird\n2026-12-30 10:00:05 INFO b\nlast\n",
        Some(Format::Plain),
        END,
    );
    let ten = at("2026-12-30T10:00:00Z");
    assert_eq!(
        shown(&r),
        [
            (ten, Clock::Nearest, "first"),
            (ten, Clock::Local, "a"),
            (ten, Clock::Nearest, "second"),
            (ten, Clock::Nearest, "third"),
            (ten + 5_000_000, Clock::Local, "b"),
            (ten + 5_000_000, Clock::Nearest, "last"),
        ]
    );
    let r = read("one\ntwo\n", None, END);
    assert_eq!(
        shown(&r),
        [(at(END), Clock::LastWrite, "one"), (at(END), Clock::LastWrite, "two")]
    );
    assert!(r[0].clock.is_estimate() && !Clock::Local.is_estimate());
}

#[test]
fn a_year_change_inside_a_file_without_years_is_followed() {
    let r = read(
        "Dec 31 23:59:59 box a: old\nJan  1 00:00:01 box a: new\nJan  2 00:00:00 box a: newer\n",
        None,
        "2027-01-02T00:00:00Z",
    );
    let want = [
        at("2026-12-31T23:59:59Z"),
        at("2027-01-01T00:00:01Z"),
        at("2027-01-02T00:00:00Z"),
    ];
    assert_eq!(r.iter().map(|r| r.t_us).collect::<Vec<_>>(), want);
    assert!(r.iter().all(|r| r.clock == Clock::Completed));
}

#[test]
fn a_clock_that_went_back_keeps_the_order_of_the_file_and_the_times_as_written() {
    let r = read(
        "2026-12-30 10:00:00 INFO a\n2026-12-30 09:30:00 INFO b\n2026-12-30 09:31:00 INFO c\n",
        None,
        END,
    );
    let ten = at("2026-12-30T10:00:00Z");
    assert_eq!(r.iter().map(|r| r.message.as_str()).collect::<String>(), "abc");
    assert_eq!((r[0].t_us, r[1].t_us), (ten, ten - 1_800_000_000));
    let r = read(
        "Dec 30 10:00:00 x a: 1\nDec 30 09:30:00 x a: 2\n",
        None,
        "2026-12-30T09:30:00Z",
    );
    assert_eq!(r[0].t_us, ten, "not a year earlier");
}

#[test]
fn times_since_a_start_are_placed_by_the_last_write() {
    let r = read(
        "[    10.000] (II) a\n[    40.000] (II) b\n[     5.000] (II) again\n[    20.500] (EE) c\n",
        None,
        END,
    );
    let end = at(END);
    let ago: Vec<u64> = r.iter().map(|r| (end - r.t_us) / 100_000).collect();
    assert_eq!(
        ago,
        [155 + 300, 155, 155, 0],
        "a second start in the same file counts from its own beginning"
    );
    assert!(r.iter().all(|r| r.clock == Clock::Uptime));
}

#[test]
fn records_of_several_lines_are_one_entry() {
    let apt = read(
        "Start-Date: 2026-12-30  10:00:00\nCommandline: apt install vim\nRequested-By: bob (1000)\nInstall: vim:amd64 (9.1)\nEnd-Date: 2026-12-30  10:00:09\n\nStart-Date: 2026-12-30  11:00:00\nRemove: vim:amd64 (9.1)\nEnd-Date: 2026-12-30  11:00:01\n",
        None,
        END,
    );
    assert_eq!(apt.len(), 2);
    assert!(apt[0].message.starts_with("apt install vim\n") && !apt[0].message.contains("End-Date"));
    assert!(apt[0].fields.contains(&("INSTALL".into(), "vim:amd64 (9.1)".into())));

    let slow = read(
        "# Time: 2026-12-30T10:00:00.000000Z\n# User@Host: shop[shop] @ localhost []\n# Query_time: 3.5  Lock_time: 0.0 Rows_sent: 1  Rows_examined: 90\nSET timestamp=1798624800;\nSELECT 1;\n# User@Host: b[b] @ x []\n# Query_time: 1.0\nSET timestamp=1798624801;\nSELECT 2;\n",
        None,
        END,
    );
    assert_eq!(slow.len(), 2);
    assert_eq!(
        (slow[0].message.as_str(), slow[1].message.as_str()),
        ("SELECT 1;", "SELECT 2;")
    );
    assert!(slow[0].fields.contains(&("ROWS_EXAMINED".into(), "90".into())));
    assert_eq!(
        slow[1].t_us,
        at("2026-12-30T10:00:01Z"),
        "MySQL leaves out the time of a query in the same second"
    );
}

#[test]
fn split_and_related_lines_are_put_together() {
    let docker = read(
        "{\"log\":\"one \",\"stream\":\"stdout\",\"time\":\"2026-12-30T10:00:00Z\"}\n{\"log\":\"line\\n\",\"stream\":\"stdout\",\"time\":\"2026-12-30T10:00:01Z\"}\n{\"log\":\"next\\n\",\"stream\":\"stdout\",\"time\":\"2026-12-30T10:00:02Z\"}\n",
        None,
        END,
    );
    assert_eq!(
        docker.iter().map(|r| r.message.as_str()).collect::<Vec<_>>(),
        ["oneline", "next"]
    );
    let cri = read(
        "2026-12-30T10:00:00Z stdout P one \n2026-12-30T10:00:00Z stdout F line\n2026-12-30T10:00:01Z stdout F next\n",
        None,
        END,
    );
    assert_eq!(cri[0].message, "one line");
    assert_eq!(cri.len(), 2);
    let pg = read(
        "2026-12-30 10:00:00 UTC [8] ERROR:  no\n2026-12-30 10:00:00 UTC [8] STATEMENT:  select 1\n2026-12-30 10:00:01 UTC [8] LOG:  ok\n",
        None,
        END,
    );
    assert_eq!(pg[0].message, "no\nSTATEMENT:  select 1");
    let audit = read(
        "type=SYSCALL msg=audit(1798624800.1:5): pid=8 comm=\"x\"\ntype=CWD msg=audit(1798624800.1:5): cwd=\"/\"\ntype=CWD msg=audit(1798624800.1:6): cwd=\"/a\"\n",
        None,
        END,
    );
    assert_eq!(audit.len(), 2, "one event for each serial");
    assert_eq!((audit[0].pid, audit[0].fields.len()), (Some(8), 4));
}

#[test]
fn secrets_are_taken_out_of_messages_and_fields() {
    let r = read(
        concat!(
            "1.2.3.4 - - [30/Dec/2026:10:00:00 +0000] \"GET /cb?token=s3cret&code=s3cret&page=2 HTTP/1.1\" 200 1 \"https://x/?session_id=s3cret\" \"curl\"\n",
            "{\"ts\":1798624801,\"msg\":\"login\",\"password\":\"s3cret\",\"url\":\"https://bob:s3cret@db/\"}\n",
            "2026-12-30 10:00:02 INFO connect password=s3cret\n",
        ),
        None,
        END,
    );
    assert_eq!(r.len(), 3);
    let all = format!("{r:?}");
    assert!(!all.contains("s3cret"), "{all}");
    assert!(r[0].message.contains("page=2") && r[0].message.contains("code=***"));
}

#[test]
fn a_long_json_line_that_was_cut_is_still_an_entry() {
    let mut l = lines(
        "{\"ts\":1798624801,\"msg\":\"a\"}\n{\"ts\":1798624802,\"msg\":\"bbb\n{\"ts\":1798624803,\"msg\":\"c\"}\n",
    );
    l[1].cut = true;
    let r = Records::new(None, at(END), tz()).back(l, true);
    assert_eq!(r.len(), 3);
    assert!(r[1].cut && r[1].clock == Clock::Nearest);
}

#[test]
fn an_endless_trace_is_not_held_for_ever() {
    let mut r = Records::new(None, at(END), tz());
    r.learn(&lines("2026-12-30 10:00:00 INFO a\n"));
    let trace = lines(&"  at x\n".repeat(HELD_LINES + 1));
    let out = r.back(trace, false);
    assert_eq!(out.len(), 1);
    assert!(r.held.is_empty() && out[0].message.len() < LINE_CAP);
}

#[test]
fn following_gives_a_trace_whole_and_then_the_next_entry() {
    let mut r = Records::new(None, at(END), tz());
    r.back(lines("2026-12-30 10:00:00 INFO a\n"), true);
    let now = at(END);
    assert_eq!(r.forward(lines("2026-12-30 10:00:01 ERROR boom\n"), now), []);
    assert_eq!(r.forward(lines("\tat one\n"), now), []);
    let out = r.forward(lines("\tat two\n2026-12-30 10:00:02 INFO b\n"), now);
    assert_eq!(out[0].message, "boom\n\tat one\n\tat two");
    let out = r.forward(vec![], now);
    assert_eq!(out[0].message, "b", "nothing more came, so it is whole");
    r.forward(lines("  late\n"), now);
    let late = r.forward(vec![], now);
    assert_eq!(
        (late[0].t_us, late[0].clock),
        (at("2026-12-30T10:00:02Z"), Clock::Nearest)
    );
}

#[test]
fn following_an_uptime_log_goes_on_from_the_times_already_given() {
    let mut r = Records::new(None, at(END), tz());
    r.back(lines("[    10.000] (II) a\n[    20.000] (II) b\n"), true);
    let mut out = r.forward(lines("[    25.000] (II) c\n"), at(END) + 9_000_000);
    out.extend(r.forward(vec![], at(END) + 9_000_000));
    assert_eq!(out[0].t_us, at(END) + 5_000_000);
}

const KEY: &str = "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\n\nMIIEmadeup1\nMIIEmadeup2+/=\n\
                   -----END RSA PRIVATE KEY-----\n";

#[test]
fn no_line_of_a_private_key_is_shown_however_few_lines_are_read_at_once() {
    // each line is an entry of its own, and only the first tells that the others are secret
    let r = read(&format!("listening\n{KEY}ready\n"), None, END);
    let texts: Vec<&str> = r.iter().map(|r| r.message.as_str()).collect();
    assert_eq!((texts[0], texts[6]), ("listening", "ready"));
    assert_eq!(texts[2..5], ["***"; 3]);

    let stamped: String = (0..)
        .zip(KEY.lines().filter(|l| !l.is_empty()))
        .map(|(s, l)| format!("2026-12-30 10:00:0{s} INFO out: {l}\n"))
        .collect();
    for text in [
        stamped,
        KEY.replace("RSA PRIVATE KEY", "PGP PRIVATE KEY BLOCK"),
        KEY.split_once("-----END").unwrap().0.to_owned(),
        KEY.split_once("4,ENCRYPTED\n").unwrap().1.to_owned(),
    ] {
        let r = read(&text, None, END);
        assert!(r.iter().all(|r| !r.message.contains("madeup")), "{:?}", shown(&r));
    }
}

#[test]
fn a_message_about_a_key_does_not_hide_the_lines_around_it() {
    // else whoever can write one line could hide what comes after it
    let text = "one line\nno start line, expected -----BEGIN PRIVATE KEY-----\ntwo lines\nshort\n\
                missing -----END PRIVATE KEY-----\nthree lines\n";
    let around = text.replace("two lines\nshort\n", &"many lines\n".repeat(KEY_LINES));
    let r = read(&around, None, END);
    assert_eq!(r.iter().filter(|r| r.message == HIDDEN).count(), 0);
    assert_eq!(r.len(), KEY_LINES + 4);
    let certificate = KEY.replace("RSA PRIVATE KEY", "CERTIFICATE");
    let r = read(&certificate, None, END);
    assert!(r.iter().any(|r| r.message == "MIIEmadeup1"), "a certificate is public");
}

#[test]
fn a_key_written_while_the_file_is_followed_is_hidden_too() {
    let mut r = Records::new(None, at(END), tz());
    r.learn(&lines("listening\n"));
    let mut out = Vec::new();
    for line in lines(&format!("{KEY}ready\n")) {
        out.extend(r.forward(vec![line], at(END)));
    }
    out.extend(r.forward(Vec::new(), at(END)));
    assert!(out.iter().all(|r| !r.message.contains("madeup")), "{:?}", shown(&out));
    assert_eq!(out.last().unwrap().message, "ready");
}
