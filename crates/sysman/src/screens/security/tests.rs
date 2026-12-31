use gpui::{Entity, TestAppContext, VisualTestContext};

use super::blocked;
use super::*;
use crate::data::logs::Query;
use crate::data::security::tests as logged;
use crate::ui::context::{Link, Subject};
use crate::ui::shell::{Shell, navigate, settle, test_window};
use crate::ui::views::View;
use crate::ui::widgets::range::{self, picked};
use crate::ui::widgets::table::Rows;

fn go(tab: Tab, view: View, link: Link, cx: &mut VisualTestContext) {
    cx.update(|_, cx| navigate(tab, view, link, cx));
    settle(cx);
}

fn group(part: Part, outcome: Outcome, network: Option<Network>, values: &[(Field, &str)], ago_s: &[u64]) -> Group {
    let mut times: Vec<_> = ago_s
        .iter()
        .map(|s| crate::data::security::Time {
            t_us: now_us() - s * SECOND,
            n: 1,
            wrong: 0,
        })
        .collect();
    times.sort_by_key(|t| t.t_us);
    Group {
        part,
        outcome,
        network,
        values: values.iter().map(|(f, v)| (*f, Text::from(*v))).collect(),
        times,
        query: "source:sshd".into(),
        line: None,
    }
}

fn sign_in(outcome: Outcome, network: Network, user: &str, from: &str, ago_s: &[u64]) -> Group {
    let result = if outcome == Outcome::Allowed {
        "Signed in"
    } else {
        "Wrong password"
    };
    let values = [
        (Field::User, user),
        (Field::From, from),
        (Field::How, "SSH password"),
        (Field::Result, result),
    ];
    group(Part::SignIns, outcome, Some(network), &values, ago_s)
}

fn right(outcome: Outcome, command: &str, ago_s: u64) -> Group {
    let values = [(Field::User, "alex"), (Field::Command, command), (Field::Result, "x")];
    group(Part::Rights, outcome, None, &values, &[ago_s])
}

fn list(part: Part, groups: Vec<Group>) -> List {
    let mut list = List {
        part,
        groups,
        ..List::default()
    };
    list.rebuild();
    list
}

fn shown(list: &List, field: Field) -> Vec<&str> {
    list.lines.iter().map(|l| l.get(field).map_or("", |v| v)).collect()
}

#[test]
fn the_internets_noise_is_one_line_with_its_total_below_the_people() {
    let mut l = list(
        Part::SignIns,
        vec![
            sign_in(Outcome::Failed, Network::Internet, "root", "203.0.113.1", &[1, 2, 3]),
            sign_in(Outcome::Failed, Network::Internet, "root", "203.0.113.2", &[4, 5]),
            sign_in(Outcome::Failed, Network::Local, "alex", "192.168.1.20", &[600]),
            sign_in(Outcome::Allowed, Network::Local, "alex", "192.168.1.20", &[900]),
        ],
    );
    let from = ["192.168.1.20", "192.168.1.20", "2 addresses on the internet"];
    assert_eq!(shown(&l, Field::From), from);
    assert_eq!(l.lines[2].count, 5);
    l.open = true;
    l.rebuild();
    assert_eq!(shown(&l, Field::From)[3..], ["203.0.113.1", "203.0.113.2"]);
}

#[test]
fn an_address_that_failed_and_then_got_in_is_never_folded_away() {
    let l = list(
        Part::SignIns,
        vec![
            sign_in(Outcome::Failed, Network::Internet, "root", "203.0.113.1", &[1]),
            sign_in(Outcome::Failed, Network::Internet, "root", "203.0.113.2", &[2]),
            sign_in(Outcome::Failed, Network::Internet, "sam", "203.0.113.9", &[3]),
            sign_in(Outcome::Allowed, Network::Internet, "sam", "203.0.113.9", &[4]),
        ],
    );
    let from = shown(&l, Field::From);
    assert_eq!(from.iter().filter(|a| **a == "203.0.113.9").count(), 2, "{from:?}");
}

#[test]
fn what_was_refused_comes_before_newer_use_that_was_allowed() {
    let l = list(
        Part::Rights,
        vec![
            right(Outcome::Allowed, "/usr/bin/ls", 1),
            right(Outcome::Refused, "/usr/bin/cat", 9000),
        ],
    );
    assert_eq!(shown(&l, Field::Command), ["/usr/bin/cat", "/usr/bin/ls"]);
}

#[test]
fn values_of_one_kind_widen_and_of_two_kinds_narrow() {
    let mut l = list(
        Part::SignIns,
        vec![
            sign_in(Outcome::Allowed, Network::Local, "alex", "192.168.1.20", &[1]),
            sign_in(Outcome::Allowed, Network::Local, "sam", "192.168.1.21", &[2]),
            sign_in(Outcome::Failed, Network::Local, "sam", "192.168.1.21", &[3]),
        ],
    );
    let mut with = |cond| {
        l.filters.toggle(cond);
        l.rebuild();
        l.lines.len()
    };
    assert_eq!(with(Cond::Value(Field::User, "sam".into())), 2);
    assert_eq!(with(Cond::Value(Field::User, "alex".into())), 3);
    assert_eq!(with(Cond::Outcome(Outcome::Failed)), 1);
}

#[test]
fn a_search_is_plain_text_so_a_hostile_name_is_no_pattern() {
    let mut l = list(
        Part::SignIns,
        vec![
            sign_in(Outcome::Failed, Network::Local, "a.*(", "192.168.1.20", &[1]),
            sign_in(Outcome::Failed, Network::Local, "abc", "192.168.1.21", &[2]),
        ],
    );
    l.words = search_words("A.*(");
    l.rebuild();
    assert_eq!(shown(&l, Field::User), ["a.*("]);
}

#[test]
fn a_narrowed_time_counts_only_what_is_in_it() {
    let mut l = list(
        Part::SignIns,
        vec![sign_in(
            Outcome::Allowed,
            Network::Local,
            "alex",
            "192.168.1.20",
            &[10, 5000, 9000],
        )],
    );
    l.filters.window = Some((now_us() - 6000 * SECOND, now_us() - 1000 * SECOND));
    l.rebuild();
    assert_eq!((l.lines[0].count, l.lines[0].first_us == l.lines[0].last_us), (1, true));
}

#[test]
fn saving_writes_every_folded_address_and_not_the_line_that_stands_for_them() {
    let groups = vec![
        sign_in(Outcome::Failed, Network::Internet, "root", "203.0.113.1", &[1]),
        sign_in(Outcome::Failed, Network::Internet, "root", "203.0.113.2", &[2]),
    ];
    let mut l = list(Part::SignIns, groups);
    assert_eq!(l.lines.len(), 1);
    let closed = l.export().rows;
    l.open = true;
    l.rebuild();
    assert_eq!(closed.len(), 2);
    assert_eq!(l.export().rows, closed);
}

#[test]
fn a_long_history_never_draws_more_bars_than_fit() {
    let now = now_us();
    for days in [1, 7, 30, 400] {
        let (bars, _) = bars(Part::SignIns, &[], now - days * DAY, now);
        assert!(
            (14..=BARS_MOST as usize).contains(&bars.len()),
            "{days}: {}",
            bars.len()
        );
    }
}

fn screen(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<Security> {
    shell.read_with(cx, |shell, _| shell.screen().expect("Security is open"))
}

#[gpui::test]
fn the_line_about_failed_sign_ins_shows_the_days_failures_and_moves_no_range(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    let before = cx.update(|_, cx| picked(range::Scope::Dashboard, cx));
    go(Tab::Logs, View::Main, Subject::SignIns.into(), cx);
    screen(&shell, cx).read_with(cx, |this, cx| {
        let list = this.list.read(cx);
        assert_eq!((list.part, this.since), (Part::SignIns, Since::Day));
        assert_eq!(list.filters.conds, [list::Cond::Outcome(Outcome::Failed)]);
    });
    cx.update(|_, cx| assert_eq!(picked(range::Scope::Dashboard, cx), before));
}

#[gpui::test]
fn a_recorded_change_opens_the_accounts_of_that_time(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    let link = Link::about(Subject::Accounts, 1_798_600_000 * SECOND);
    go(Tab::Logs, View::Main, link, cx);
    screen(&shell, cx).read_with(cx, |this, cx| {
        assert_eq!(this.list.read(cx).part, Part::Accounts);
        assert_eq!(this.since, Since::Exact(1_798_596_400, 1_798_603_600));
    });
}

#[gpui::test]
fn no_password_is_in_a_line_a_copy_a_file_or_a_way_to_logs(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    go(Tab::Logs, View::Security, Link::default(), cx);
    cx.run_until_parked();
    let s = screen(&shell, cx);
    s.update(cx, |this, cx| {
        let secret = "correct-horse-battery";
        let ran = format!("    alex : TTY=pts/1 ; PWD=/ ; USER=root ; COMMAND=/usr/bin/mysql --password={secret}");
        this.apply(Ok(logged::read(vec![logged::line(9, logged::SUDO, &ran)])), cx);
        this.set_part(Part::Rights, cx);
        let l = this.list.read(cx);
        assert_eq!(l.lines.len(), 1);
        let line = &l.lines[0];
        let all = format!(
            "{line:?} {} {} {}",
            list::details(line, l.part),
            l.logs_query(line),
            l.export().csv()
        );
        assert!(all.contains("mysql") && !all.contains(secret), "{all}");
    });
}

#[gpui::test]
fn every_line_opens_logs_with_a_question_logs_understands(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    go(Tab::Logs, View::Security, Link::default(), cx);
    cx.run_until_parked();
    let s = screen(&shell, cx);
    for part in [Part::SignIns, Part::Rights, Part::Accounts, Part::Blocked] {
        s.update(cx, |this, cx| {
            this.set_part(part, cx);
            let l = this.list.read(cx);
            assert!(!l.lines.is_empty());
            for line in &l.lines {
                let query = l.logs_query(line);
                assert!(
                    Query::parse(&query, now_us(), &TimeZone::UTC).problems.is_empty(),
                    "{query}"
                );
            }
        });
    }
}

#[gpui::test]
fn coming_back_keeps_the_part_its_filters_and_the_selection(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    go(Tab::Logs, View::Security, Link::default(), cx);
    cx.run_until_parked();
    screen(&shell, cx).update(cx, |this, cx| {
        this.set_part(Part::Rights, cx);
        this.filter(|f| f.only(Cond::Outcome(Outcome::Allowed)), cx);
        let first = this.list.read(cx).key(0);
        this.select(first, cx);
    });
    let kept = |cx: &VisualTestContext| screen(&shell, cx).read_with(cx, |this, cx| this.keep(cx));
    let left = kept(cx);
    assert!(left.selected.is_some());
    go(Tab::Gpu, View::Main, Link::default(), cx);
    go(Tab::Logs, View::Security, Link::default(), cx);
    cx.run_until_parked();
    assert_eq!(kept(cx), left);
}

#[gpui::test]
fn nothing_is_asked_once_the_view_is_left(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    go(Tab::Logs, View::Security, Link::default(), cx);
    cx.run_until_parked();
    let gone = screen(&shell, cx).downgrade();
    go(Tab::Gpu, View::Main, Link::default(), cx);
    cx.executor().advance_clock(SESSIONS_EVERY * 3);
    cx.run_until_parked();
    assert!(gone.upgrade().is_none(), "the poll ends with the screen");
}

#[gpui::test]
fn the_checks_are_read_when_they_are_opened_and_not_before(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    go(Tab::Logs, View::Security, Link::default(), cx);
    cx.run_until_parked();
    let s = screen(&shell, cx);
    assert!(!s.read_with(cx, |this, _| this.checks_ready()));
    s.update(cx, |this, cx| this.show_checks(cx));
    cx.run_until_parked();
    assert!(s.read_with(cx, |this, _| this.checks_ready()));
}

#[gpui::test]
fn an_ignored_check_goes_to_the_end_and_can_be_brought_back(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    go(Tab::Logs, View::Security, Link::default(), cx);
    let s = screen(&shell, cx);
    s.update(cx, |this, cx| this.show_checks(cx));
    cx.run_until_parked();
    let order = |cx: &VisualTestContext| -> Vec<Kind> {
        s.read_with(cx, |this, cx| {
            let l = this.checks.list.read(cx);
            (0..l.count()).filter_map(|i| l.key(i)).collect()
        })
    };
    let before = order(cx);
    s.update(cx, |this, cx| this.ignore(before[0], true, cx));
    assert_eq!(order(cx).last(), Some(&before[0]), "it stays in sight");
    s.update(cx, |this, cx| this.ignore(before[0], false, cx));
    assert_eq!(order(cx), before);
}

#[gpui::test]
fn coming_back_keeps_the_checks_open_with_the_one_that_was_read(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    go(Tab::Logs, View::Security, Link::default(), cx);
    let s = screen(&shell, cx);
    s.update(cx, |this, cx| this.show_checks(cx));
    cx.run_until_parked();
    s.update(cx, |this, cx| {
        this.checks.list.with(cx, |l| l.selected = Some(Kind::Firewall));
        this.sync(cx);
    });
    drop(s);
    go(Tab::Gpu, View::Main, Link::default(), cx);
    go(Tab::Logs, View::Security, Link::default(), cx);
    cx.run_until_parked();
    screen(&shell, cx).read_with(cx, |this, _| {
        assert!(this.on_checks);
        assert_eq!(this.shown, Some(Key::Check(Kind::Firewall)));
    });
}

#[gpui::test]
fn a_range_from_another_screen_is_shown_and_all_stays_its_own(cx: &mut TestAppContext) {
    use crate::ui::widgets::range::{Period, Range, Scope as Ranged, period, pick};

    let night = Period::Exact(1_798_574_400, 1_798_603_200);
    cx.update(|cx| pick(Ranged::Dashboard, night, cx));
    let (shell, cx) = test_window(cx);
    go(Tab::Logs, View::Security, Link::default(), cx);
    let s = screen(&shell, cx);
    let since = |cx: &VisualTestContext| s.read_with(cx, |this, _| this.since);
    assert_eq!(since(cx), Since::Exact(1_798_574_400, 1_798_603_200));
    s.update(cx, |this, cx| this.set_since(Since::Start, cx));
    settle(cx);
    cx.update(|_, cx| assert_eq!(period(Ranged::Dashboard, cx), night, "All has no start to give"));
    go(Tab::Gpu, View::Main, Link::default(), cx);
    go(Tab::Logs, View::Security, Link::default(), cx);
    let s = screen(&shell, cx);
    let since = |cx: &VisualTestContext| s.read_with(cx, |this, _| this.since);
    assert_eq!(since(cx), Since::Start);
    cx.update(|_, cx| pick(Ranged::Dashboard, Period::Last(Range::M5), cx));
    settle(cx);
    assert_eq!(since(cx), Since::Day, "the shortest it has");
    cx.update(|_, cx| assert_eq!(period(Ranged::Dashboard, cx), Period::Last(Range::M5)));
    s.update(cx, |this, cx| this.set_since(Since::Week, cx));
    cx.update(|_, cx| assert_eq!(period(Ranged::Dashboard, cx), Period::Last(Range::D7)));
}

// the sentence is what a person reads: one row a port, with every sender counted
#[test]
fn the_firewalls_senders_of_one_port_are_one_line_in_words() {
    let packet = |wanted: &str, from: &str, ago: &[u64]| {
        let values = [
            (Field::Guard, "Firewall"),
            (Field::Rule, "[UFW BLOCK]"),
            (Field::Wanted, wanted),
            (Field::From, from),
        ];
        group(Part::Blocked, Outcome::Refused, Some(Network::Internet), &values, ago)
    };
    let l = list(
        Part::Blocked,
        vec![
            packet("to reach port 22", "203.0.113.1", &[1, 2]),
            packet("to reach port 22", "203.0.113.2", &[3]),
            packet("to reach port 80", "203.0.113.2", &[9]),
        ],
    );
    let said: Vec<String> = l.lines.iter().map(|line| blocked::say(line, &l.groups)).collect();
    assert_eq!(
        said,
        [
            "The firewall blocked 3 tries to reach port 22 from 2 addresses",
            "The firewall blocked 1 try to reach port 80 from 1 address",
        ]
    );
    assert_eq!(l.export().rows.len(), 2);
    assert_eq!(l.logs_query(&l.lines[0]).split(' ').next(), Some("source:sshd"));
}

#[test]
fn what_apparmor_and_selinux_stopped_is_said_in_words() {
    let stopped = |guard: &str, program: &str, rule: &str, outcome| {
        let values = [
            (Field::Guard, guard),
            (Field::Program, program),
            (Field::Rule, rule),
            (Field::Wanted, "reading /etc/shadow"),
        ];
        group(Part::Blocked, outcome, None, &values, &[1])
    };
    let l = list(
        Part::Blocked,
        vec![
            stopped("AppArmor", "firefox", "firefox", Outcome::Refused),
            stopped("SELinux", "httpd", "httpd_t", Outcome::Changed),
        ],
    );
    let mut said: Vec<String> = l.lines.iter().map(|line| blocked::say(line, &l.groups)).collect();
    said.sort();
    assert_eq!(
        said,
        [
            "AppArmor stopped firefox from reading /etc/shadow",
            "SELinux would have stopped httpd_t (httpd) from reading /etc/shadow",
        ]
    );
}

#[test]
fn with_room_for_all_no_part_loses_a_column() {
    let kept = |part| {
        List {
            part,
            ..Default::default()
        }
        .cols(4000.)
    };
    assert_eq!(kept(Part::SignIns), signins::cols(4000.));
    assert_eq!(kept(Part::Rights), privileges::rights_cols(4000.));
    assert_eq!(kept(Part::Accounts), privileges::account_cols(4000.));
    assert_eq!(kept(Part::Blocked), blocked::cols(4000.));
}

#[gpui::test]
fn a_line_and_a_check_are_opened_and_copied_from_the_list(cx: &mut TestAppContext) {
    let (shell, cx) = test_window(cx);
    go(Tab::Logs, View::Security, Link::default(), cx);
    cx.run_until_parked();
    let s = screen(&shell, cx);
    let folded = |cx: &mut VisualTestContext| {
        s.update(cx, |this, cx| {
            if this.inspector_open() {
                this.toggle_inspector(cx);
            }
        });
    };
    let copied = |cx: &mut VisualTestContext| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
        cx.simulate_keystrokes("ctrl-c");
        cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default()
    };

    s.update(cx, |this, cx| {
        let ran = "    alex : TTY=pts/1 ; PWD=/ ; USER=root ; COMMAND=/usr/bin/mysql";
        this.apply(Ok(logged::read(vec![logged::line(9, logged::SUDO, ran)])), cx);
        this.set_part(Part::Rights, cx);
    });
    settle(cx);
    cx.simulate_keystrokes("home");
    settle(cx);
    folded(cx);
    cx.simulate_keystrokes("enter");
    s.read_with(cx, |this, _| assert!(this.inspector_open(), "Enter opens the details"));
    let line = copied(cx);
    assert!(line.contains("mysql"), "{line}");

    s.update(cx, |this, cx| this.show_checks(cx));
    settle(cx);
    cx.simulate_keystrokes("home");
    settle(cx);
    folded(cx);
    cx.simulate_keystrokes("enter");
    s.read_with(cx, |this, _| assert!(this.inspector_open()));
    let check = copied(cx);
    let chosen = s.read_with(cx, |this, cx| this.checks.list.read(cx).copied());
    assert_eq!(Some(check), chosen);
}
