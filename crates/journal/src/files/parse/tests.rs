use jiff::tz::Offset;

use super::*;

fn tz() -> TimeZone {
    TimeZone::fixed(Offset::from_seconds(6 * 3600).unwrap())
}

const UTC: u64 = 1_798_625_472_000_000;
const LOCAL: u64 = UTC - 6 * 3_600_000_000;

fn zoned(us: u64) -> Option<Stamp> {
    Some(Stamp::At { us, zoned: true })
}

fn local(us: u64) -> Option<Stamp> {
    Some(Stamp::At { us, zoned: false })
}

struct Want<'a> {
    source: &'a str,
    format: Format,
    lines: &'a str,
    stamp: Option<Stamp>,
    level: Option<u8>,
    pid: Option<u32>,
    message: &'a str,
    fields: &'a [(&'a str, &'a str)],
}

fn no_year() -> Option<Stamp> {
    Some(Stamp::NoYear {
        month: 12,
        day: 30,
        time: jiff::civil::Time::new(10, 11, 12, 0).unwrap(),
    })
}

fn wants() -> Vec<Want<'static>> {
    let w = |source, format, lines, stamp, level, pid, message, fields| Want {
        source,
        format,
        lines,
        stamp,
        level,
        pid,
        message,
        fields,
    };
    use Format::*;
    vec![
        w(
            "pacman",
            Stamped,
            "[2026-12-30T10:11:12+0000] [ALPM] warning: /etc/x installed as /etc/x.pacnew",
            zoned(UTC),
            Some(4),
            None,
            "[ALPM] warning: /etc/x installed as /etc/x.pacnew",
            &[],
        ),
        w(
            "dpkg",
            Stamped,
            "2026-12-30 10:11:12 status installed vim:amd64 2:9.1",
            local(LOCAL),
            None,
            None,
            "status installed vim:amd64 2:9.1",
            &[],
        ),
        w(
            "dnf5",
            Stamped,
            "2026-12-30T10:11:12+0000 [812] INFO Loaded",
            zoned(UTC),
            Some(6),
            Some(812),
            "Loaded",
            &[],
        ),
        w(
            "dnf",
            Stamped,
            "2026-12-30T10:11:12+0000 WARNING Failed: x",
            zoned(UTC),
            Some(4),
            None,
            "Failed: x",
            &[],
        ),
        w(
            "zypper",
            Stamped,
            "2026-12-30 10:11:12|install|vim|9.1|x86_64|",
            local(LOCAL),
            None,
            None,
            "install vim 9.1 x86_64",
            &[],
        ),
        w(
            "syslog",
            Stamped,
            "2026-12-30T10:11:12.000000+00:00 box sshd[812]: Server listening",
            zoned(UTC),
            None,
            Some(812),
            "Server listening",
            &[("HOST", "box")],
        ),
        w(
            "messages",
            Syslog,
            "Dec 30 10:11:12 box NetworkManager[812]: <warn> link down",
            no_year(),
            Some(4),
            Some(812),
            "<warn> link down",
            &[("HOST", "box")],
        ),
        w(
            "auth.log",
            Syslog,
            "Dec 30 10:11:12 box sudo: alice : COMMAND=/usr/bin/true",
            no_year(),
            None,
            None,
            "alice : COMMAND=/usr/bin/true",
            &[],
        ),
        w(
            "nginx access",
            Access,
            r#"203.0.113.7 - - [30/Dec/2026:10:11:12 +0000] "GET /a?x=1 HTTP/1.1" 502 512 "-" "curl/8.0""#,
            zoned(UTC),
            Some(3),
            None,
            r#"203.0.113.7 "GET /a?x=1 HTTP/1.1" 502 512 "-" "curl/8.0""#,
            &[
                ("CLIENT", "203.0.113.7"),
                ("METHOD", "GET"),
                ("PATH", "/a?x=1"),
                ("STATUS", "502"),
                ("BYTES", "512"),
                ("AGENT", "curl/8.0"),
            ],
        ),
        w(
            "nginx error",
            Stamped,
            "2026/12/30 10:11:12 [error] 812#815: *41 open() \"/srv/x\" failed",
            local(LOCAL),
            Some(3),
            Some(812),
            "*41 open() \"/srv/x\" failed",
            &[],
        ),
        w(
            "Apache access with a virtual host",
            Access,
            r#"shop.example:80 ::1 - bob [30/Dec/2026:10:11:12 +0000] "POST /\"q HTTP/1.1" 404 9"#,
            zoned(UTC),
            Some(4),
            None,
            r#"::1 "POST /\"q HTTP/1.1" 404 9"#,
            &[("VHOST", "shop.example:80"), ("USER", "bob"), ("STATUS", "404")],
        ),
        w(
            "Apache error",
            Dated,
            "[Wed Dec 30 10:11:12.000000 2026] [core:error] [pid 812:tid 43] [client ::1:58619] AH00124: too many",
            local(LOCAL),
            Some(3),
            Some(812),
            "AH00124: too many",
            &[("MODULE", "core"), ("CLIENT", "::1:58619")],
        ),
        w(
            "Docker",
            Json,
            r#"{"log":"ERROR: boom\n","stream":"stderr","time":"2026-12-30T10:11:12.000000000Z"}"#,
            zoned(UTC),
            Some(3),
            None,
            "ERROR: boom",
            &[("STREAM", "stderr")],
        ),
        w(
            "Xorg 21",
            Dated,
            "[    12.345] (EE) modeset(0): failed",
            Some(Stamp::Uptime(12_345_000)),
            Some(3),
            None,
            "modeset(0): failed",
            &[],
        ),
        w(
            "Xorg, newer",
            Stamped,
            "[2026-12-30 10:11:12] (WW) modeset(0): odd",
            local(LOCAL),
            Some(4),
            None,
            "modeset(0): odd",
            &[],
        ),
        w(
            "SDDM session",
            Plain,
            "kwin: started",
            None,
            None,
            None,
            "kwin: started",
            &[],
        ),
        w(
            "SDDM session running sway",
            Dated,
            "00:00:01.204 [ERROR] [wlr] [backend/drm] Failed",
            Some(Stamp::Uptime(1_204_000)),
            Some(3),
            None,
            "[wlr] [backend/drm] Failed",
            &[],
        ),
        w(
            "X session, GTK program",
            Dated,
            "(files:812): Gtk-WARNING **: 10:11:12.000: no theme",
            Some(Stamp::NoDate(jiff::civil::Time::new(10, 11, 12, 0).unwrap())),
            Some(4),
            Some(812),
            "Gtk-WARNING **: no theme",
            &[],
        ),
        w(
            "X session and Electron, Chromium line",
            Dated,
            "[812:4:1230/101112.000000:ERROR:gl.cc(12)] lost context",
            no_year(),
            Some(3),
            Some(812),
            "lost context",
            &[("CODE", "gl.cc(12)")],
        ),
        w(
            "Hyprland",
            Plain,
            "ERR ]: [aquamarine] failed to commit",
            None,
            Some(3),
            None,
            "ERR ]: [aquamarine] failed to commit",
            &[],
        ),
        w(
            "Quickshell",
            Stamped,
            "2026-12-30 10:11:12.000  WARN qml: x is undefined",
            local(LOCAL),
            Some(4),
            None,
            "qml: x is undefined",
            &[],
        ),
        w(
            "PostgreSQL",
            Stamped,
            "2026-12-30 10:11:12.000 UTC [812] ERROR:  relation \"x\" does not exist",
            zoned(UTC),
            Some(3),
            Some(812),
            "relation \"x\" does not exist",
            &[],
        ),
        w(
            "MySQL",
            Stamped,
            "2026-12-30T10:11:12.000000Z 0 [Warning] [MY-010068] [Server] CA is self signed",
            zoned(UTC),
            Some(4),
            None,
            "[MY-010068] [Server] CA is self signed",
            &[("THREAD", "0")],
        ),
        w(
            "MariaDB",
            Stamped,
            "2026-12-30 10:11:12 0 [Note] Starting MariaDB",
            local(LOCAL),
            Some(5),
            None,
            "Starting MariaDB",
            &[],
        ),
        w(
            "Laravel",
            Stamped,
            "[2026-12-30 10:11:12] local.ERROR: boom {\"a\":1}",
            local(LOCAL),
            Some(3),
            None,
            "local.ERROR: boom {\"a\":1}",
            &[],
        ),
        w(
            "VS Code",
            Stamped,
            "2026-12-30 10:11:12.000 [info] Started",
            local(LOCAL),
            Some(6),
            None,
            "Started",
            &[],
        ),
        w(
            "JetBrains",
            Stamped,
            "2026-12-30 10:11:12,000 [1234567]   WARN - #c.i.Indexing - slow",
            local(LOCAL),
            Some(4),
            None,
            "#c.i.Indexing - slow",
            &[("THREAD", "1234567")],
        ),
        w(
            "Tomcat",
            Dated,
            "30-Dec-2026 10:11:12.000 SEVERE [main] o.a.c.Catalina x",
            local(LOCAL),
            Some(3),
            None,
            "[main] o.a.c.Catalina x",
            &[],
        ),
        w(
            "Java, time only",
            Dated,
            "10:11:12.000 [main] WARN  c.e.App - x",
            Some(Stamp::NoDate(jiff::civil::Time::new(10, 11, 12, 0).unwrap())),
            Some(4),
            None,
            "[main] WARN  c.e.App - x",
            &[],
        ),
        w(
            "Redis",
            Dated,
            "812:M 30 Dec 2026 10:11:12.000 # Out of memory",
            local(LOCAL),
            Some(4),
            Some(812),
            "Out of memory",
            &[],
        ),
        w(
            "fail2ban",
            Stamped,
            "2026-12-30 10:11:12,000 fail2ban.actions        [812]: NOTICE  [sshd] Ban 203.0.113.7",
            local(LOCAL),
            Some(5),
            None,
            "fail2ban.actions        [812]: NOTICE  [sshd] Ban 203.0.113.7",
            &[],
        ),
        w(
            "ufw",
            Syslog,
            "Dec 30 10:11:12 box kernel: [ 1.0] [UFW BLOCK] IN=eth0 OUT= SRC=203.0.113.7",
            no_year(),
            None,
            None,
            "[ 1.0] [UFW BLOCK] IN=eth0 OUT= SRC=203.0.113.7",
            &[],
        ),
        w(
            "CUPS error",
            Dated,
            "E [30/Dec/2026:10:11:12 +0000] [Job 1] Stopped",
            zoned(UTC),
            Some(3),
            None,
            "[Job 1] Stopped",
            &[],
        ),
        w(
            "CUPS access",
            Access,
            r#"localhost - - [30/Dec/2026:10:11:12 +0000] "POST / HTTP/1.1" 200 360 Create-Job successful-ok"#,
            zoned(UTC),
            Some(6),
            None,
            r#"localhost "POST / HTTP/1.1" 200 360 Create-Job successful-ok"#,
            &[("BYTES", "360")],
        ),
        w(
            "Kubernetes and Podman",
            Stamped,
            "2026-12-30T10:11:12.000000000Z stdout F level=x WARN: msg",
            zoned(UTC),
            Some(4),
            None,
            "level=x WARN: msg",
            &[("STREAM", "stdout")],
        ),
        w(
            "Lutris",
            Dated,
            "[WARNING:2026-12-30 10:11:12,000:runner]: missing",
            local(LOCAL),
            Some(4),
            None,
            "missing",
            &[("TARGET", "runner")],
        ),
        w(
            "Caddy",
            Json,
            r#"{"level":"info","ts":1798625472.0,"msg":"handled request","request":{"method":"GET","uri":"/x"},"status":503}"#,
            zoned(UTC),
            Some(3),
            None,
            "handled request GET /x 503",
            &[("REQUEST_URI", "/x"), ("STATUS", "503")],
        ),
        w(
            "MongoDB",
            Json,
            r#"{"t":{"$date":"2026-12-30T10:11:12.000+00:00"},"s":"W","c":"NETWORK","ctx":"listener","msg":"Slow"}"#,
            zoned(UTC),
            Some(4),
            None,
            "Slow",
            &[("C", "NETWORK"), ("CTX", "listener")],
        ),
        w(
            "Samba",
            Stamped,
            "[2026/12/30 10:11:12.000000,  0, pid=812] smbd.c:12(main)",
            local(LOCAL),
            Some(3),
            Some(812),
            "smbd.c:12(main)",
            &[],
        ),
        w(
            "audit",
            Audit,
            r#"type=SYSCALL msg=audit(1798625472.000:24287): arch=c000003e pid=812 comm="cat" exe="/usr/bin/cat""#,
            zoned(UTC),
            None,
            Some(812),
            "SYSCALL arch=c000003e pid=812 comm=cat exe=/usr/bin/cat",
            &[("TYPE", "SYSCALL"), ("EXE", "/usr/bin/cat")],
        ),
        w(
            "cloud-init",
            Stamped,
            "2026-12-30 10:11:12,000 - util.py[WARNING]: failed",
            local(LOCAL),
            Some(4),
            None,
            "- util.py[WARNING]: failed",
            &[],
        ),
        w(
            "eww",
            Stamped,
            "[2026-12-30T10:11:12Z ERROR eww::server] gone",
            zoned(UTC),
            Some(3),
            None,
            "gone",
            &[("TARGET", "eww::server")],
        ),
    ]
}

#[test]
fn each_known_program_gives_time_level_process_and_text() {
    assert_eq!(Cursor::new("2026-12-30T10:11:12Z").stamp(&tz()), zoned(UTC));
    for w in wants() {
        let p = match w.format {
            Format::Plain => Parsed::plain(w.lines),
            f => read(f, w.lines, &tz()).unwrap_or_else(|| panic!("{}: not read", w.source)),
        };
        assert_eq!(
            (p.stamp, p.level, p.pid, p.message.as_str()),
            (w.stamp, w.level, w.pid, w.message),
            "{}",
            w.source
        );
        for (k, v) in w.fields {
            assert!(
                p.fields.contains(&(k.to_string(), v.to_string())),
                "{}: {k} in {:?}",
                w.source,
                p.fields
            );
        }
    }
}

#[test]
fn the_right_reader_is_chosen_without_knowing_the_program() {
    for w in wants() {
        let lines = [w.lines, "\tat a.b.C", w.lines, w.lines];
        assert_eq!(detect(lines.into_iter(), None, &tz()), w.format, "{}", w.source);
    }
}

#[test]
fn one_time_above_a_long_trace_is_enough_but_a_stray_one_is_not() {
    let start = "[2026-12-30 10:11:12] local.ERROR: boom";
    let trace: Vec<&str> = std::iter::once(start)
        .chain(std::iter::repeat_n("#1 /srv/a.php(12): b()", 50))
        .collect();
    assert_eq!(detect(trace.iter().copied(), None, &tz()), Format::Stamped);
    let stray = trace.iter().rev().copied();
    assert_eq!(detect(stray, None, &tz()), Format::Plain);
    assert_eq!(
        detect(trace.iter().copied(), Some(Format::Plain), &tz()),
        Format::Plain,
        "a session's log is mixed"
    );
    assert_eq!(detect([].into_iter(), Some(Format::Json), &tz()), Format::Json);
}

#[test]
fn text_that_only_looks_like_a_log_is_not_read_as_one() {
    for text in [
        "",
        " 2026-12-30 10:11:12 indented",
        "{\"a\":1}",
        "{\"msg\":",
        "[1] first footnote",
        "12:30 lunch",
        "type=x",
        "# Time to go",
        "a [b] \"c\" 200",
        "日本語のログ",
        "[é",
        "E [",
        "E [é]",
        "(é:1): x",
        "[1:éééééééééééé:x]",
    ] {
        assert_eq!(read_any(Format::Plain, text, &tz()), None, "{text}");
    }
}

#[test]
fn npm_levels_come_after_a_counter() {
    assert_eq!(Parsed::plain("12 verbose cwd /x").level, Some(7));
    assert_eq!(Parsed::plain("13 error code E404").level, Some(3));
}

#[test]
fn audit_values_are_decoded_before_passwords_are_looked_for() {
    let hex = |s: &str| s.bytes().map(|b| format!("{b:02X}")).collect::<String>();
    let title = hex("mysql\0--password=hunter2");
    let line = format!("type=PROCTITLE msg=audit(1798625472.000:1): proctitle={title}");
    let p = read(Format::Audit, &line, &tz()).unwrap();
    assert_eq!(p.message, "PROCTITLE proctitle=mysql --password=***");
    let line = format!(
        "type=EXECVE msg=audit(1798625472.000:1): argc=2 a0=\"mysql\" a1={}",
        hex("--password=hunter2")
    );
    assert!(
        read(Format::Audit, &line, &tz())
            .unwrap()
            .message
            .ends_with("mysql --password=***")
    );
    let line = "type=TTY msg=audit(1798625472.000:1): pid=1 data=68756E74657232";
    assert_eq!(
        read(Format::Audit, line, &tz()).unwrap().message,
        "TTY pid=1 data=***",
        "typed keys"
    );
    let line = "type=USER_AUTH msg=audit(1798625472.000:1): pid=9 msg='op=PAM acct=\"bob\" res=failed'";
    let p = read(Format::Audit, line, &tz()).unwrap();
    assert!(p.fields.contains(&("ACCT".into(), "bob".into())) && p.fields.contains(&("RES".into(), "failed".into())));
}

#[test]
fn json_text_cannot_bring_in_colour_codes() {
    let line = r#"{"log":"\u001b[31mred\u001b[0m\u0007\n","stream":"stdout","time":"2026-12-30T10:11:12Z"}"#;
    assert_eq!(read(Format::Json, line, &tz()).unwrap().message, "red");
}
