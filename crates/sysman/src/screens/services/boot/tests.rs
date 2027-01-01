use gpui::{Entity, TestAppContext, VisualTestContext};
use journal::packages::{Action, Change};

use super::inspector::sentence;
use super::said::is_last;
use super::*;
use crate::data::boot::{Activation, Link as Chained, Phase};
use crate::ui::shell::{settle, test_window};

const S: u64 = 1_000_000;

fn unit(name: &str, start_us: i64, length_us: Option<u64>) -> Activation {
    Activation {
        name: name.into(),
        start_us,
        length_us,
        waited_for: None,
    }
}

fn phases(lengths: &[(PhaseKind, u64)]) -> Vec<Phase> {
    let before = lengths
        .iter()
        .filter(|(k, _)| matches!(k, PhaseKind::Firmware | PhaseKind::Loader));
    let mut at = -(before.map(|(_, s)| (s * S) as i64).sum::<i64>());
    lengths
        .iter()
        .map(|&(kind, s)| {
            let start_us = at;
            at += (s * S) as i64;
            Phase {
                kind,
                start_us,
                length_us: Some(s * S),
            }
        })
        .collect()
}

pub(super) fn machine() -> boot::Boot {
    let s = S as i64;
    boot::Boot {
        phases: phases(&[
            (PhaseKind::Firmware, 14),
            (PhaseKind::Loader, 5),
            (PhaseKind::Kernel, 4),
            (PhaseKind::Userspace, 10),
        ]),
        starting: false,
        units: vec![
            unit("disk.device", 4 * s, Some(8 * S)),
            unit("early.service", 5 * s, Some(S / 2)),
            Activation {
                waited_for: Some("early.service".into()),
                ..unit("net.service", 6 * s, Some(6 * S))
            },
            unit("later.service", 13 * s, Some(60 * S)),
            unit("multi.target", 14 * s, Some(0)),
        ],
        chain: ["multi.target", "net.service"]
            .map(|name| Chained {
                name: name.into(),
                active_us: 12 * s,
                length_us: None,
                waited_for: None,
            })
            .into(),
    }
}

fn starting() -> boot::Boot {
    let mut boot = machine();
    boot.starting = true;
    boot.phases.last_mut().unwrap().length_us = None;
    boot.units[2].length_us = None;
    boot.chain.clear();
    boot
}

pub(super) fn recorded(n: u64, firmware: u64, kernel: u64) -> Recorded {
    Recorded {
        id: n.to_string(),
        finished_us: (1_798_416_000 + n * 86_400) * S,
        firmware_us: Some(firmware * S),
        loader_us: Some(5 * S),
        kernel_us: Some(kernel * S),
        initrd_us: None,
        userspace_us: 10 * S,
        changes: Vec::new(),
    }
}

fn change(name: &str) -> Change {
    Change {
        action: Action::Upgraded,
        name: name.into(),
        old: None,
        new: None,
    }
}

#[test]
fn the_sentence_names_the_time_and_what_took_longest() {
    let said = headline(&machine());
    assert!(
        said.contains("33.0 s") && said.contains("firmware took longest: 14.0 s"),
        "{said}"
    );
    let said = slowest(&machine()).unwrap();
    assert!(
        said.contains("net took longest: 6.0 s, in the critical chain"),
        "a disk's wait is no service's work, and later.service was ready only after the start had ended: {said}"
    );
}

#[test]
fn a_machine_still_starting_gets_no_total_and_says_what_is_not_finished() {
    let boot = starting();
    assert_eq!(total(&boot), None);
    assert!(headline(&boot).contains("still starting"));
    assert_eq!(slowest(&boot).unwrap(), "Not finished yet: net.");
    assert_eq!(compared(&[recorded(1, 14, 4)], &boot), None);
    let axis = Axis::new(&boot, true);
    assert_eq!(axis.bar(6 * S as i64, None).1, 1., "it goes on to the end");
}

#[test]
fn times_that_are_not_known_are_said_to_be_missing_not_zero() {
    let with = |lengths: &[(PhaseKind, u64)]| boot::Boot {
        phases: phases(lengths),
        ..machine()
    };
    assert_eq!(missing(&machine()), None);
    let old = with(&[(PhaseKind::Kernel, 4), (PhaseKind::Userspace, 10)]);
    assert!(missing(&old).unwrap().contains("longer than shown"));
    let container = with(&[(PhaseKind::Userspace, 10)]);
    assert!(missing(&container).unwrap().contains("container"));
    assert_eq!(headline(&container), "Starting the services took 10.0 s.");
}

#[test]
fn a_start_is_compared_only_with_enough_others_timed_in_the_same_parts() {
    let mut boots: Vec<_> = (0..4).map(|n| recorded(n, 14, 4)).collect();
    assert_eq!(usual(&boots[..3]), None, "two say nothing of what is usual");
    let same = usual(&boots).unwrap();
    assert_eq!((same.total_us, same.of, same.grew), (33 * S, 3, None));
    boots[0].firmware_us = None;
    assert_eq!(usual(&boots), None, "one without firmware time would look faster");
}

#[test]
fn a_longer_start_names_the_part_that_grew() {
    let mut boots: Vec<_> = (0..5).map(|n| recorded(n, 14, 4)).collect();
    boots.push(recorded(5, 14, 7));
    assert_eq!(usual(&boots).unwrap().grew, None, "3 s more may be chance");
    boots.push(recorded(6, 15, 64));
    assert_eq!(usual(&boots).unwrap().grew, Some((PhaseKind::Kernel, 64 * S, 4 * S)));
}

#[test]
fn a_change_of_months_ago_does_not_hide_one_of_today() {
    let mut boots: Vec<_> = (0..100).map(|n| recorded(n, 14, 4)).collect();
    boots.extend((100..131).map(|n| recorded(n, 14, 30)));
    assert_eq!(usual(&boots).unwrap().total_us, 59 * S);
}

#[test]
fn a_start_the_log_does_not_hold_is_not_compared() {
    let boots: Vec<_> = (0..6).map(|n| recorded(n, 14, 4)).collect();
    assert!(is_last(&boots, &machine()));
    assert!(compared(&boots, &machine()).unwrap().contains("33.0 s"));
    let soft = boot::Boot {
        phases: phases(&[(PhaseKind::Userspace, 10)]),
        ..machine()
    };
    assert_eq!(compared(&boots, &soft), None, "the log's last start had a firmware");
}

#[test]
fn the_trend_says_why_it_is_empty() {
    assert!(trend(None, None).contains("Reading"));
    assert_eq!(trend(Some(&Err("Not allowed.".into())), None), "Not allowed.");
    assert!(trend(Some(&Ok(vec![recorded(1, 14, 4)])), None).contains("nothing to compare"));
    let mut two = vec![recorded(1, 14, 4), recorded(2, 14, 4)];
    assert!(trend(Some(&Ok(two.clone())), None).contains("no package change"));
    let closed = trend(Some(&Ok(two.clone())), Some("Closed."));
    assert!(closed.ends_with("starts. Closed."), "{closed}");
    two[1].changes = ["a", "a", "b", "c", "d\u{1b}[31m"].map(change).into();
    assert!(trend(Some(&Ok(two.clone())), None).contains("before 1 of them"));
    let said = changed(&two[1]).unwrap();
    assert!(
        said.starts_with("4 packages") && said.ends_with("a, b, c and 1 more"),
        "{said}"
    );
}

#[test]
fn a_unit_that_waited_is_said_to_have_started_after_the_other() {
    let boot = machine();
    let axis = Axis::new(&boot, true);
    assert_eq!(
        sentence(&boot.units[2], &axis),
        "Began 25.0 s into the start and took 6.0 s. Started right after early.service."
    );
    assert!(!sentence(&boot.units[1], &axis).contains("right after"));
}

#[test]
fn the_bar_of_the_start_and_those_of_the_units_share_an_axis() {
    let boot = machine();
    let whole = Axis::new(&boot, true);
    assert_eq!(whole.bar(boot.phases[0].start_us, boot.phases[0].length_us).0, 0.);
    let services = Axis::new(&boot, false);
    assert_eq!(services.at(4 * S as i64), 0.);
    assert_eq!(
        whole.since(4 * S as i64),
        services.since(4 * S as i64),
        "the times shown stay the same"
    );
    let userspace = &boot.phases[3];
    for axis in [whole, services] {
        assert_eq!(axis.bar(userspace.start_us, userspace.length_us).1, 1.);
        assert_eq!(
            axis.bar(13 * S as i64, Some(60 * S)).1,
            1.,
            "one that ended later is cut off"
        );
    }
}

#[test]
fn a_narrow_window_keeps_how_long_each_took() {
    assert_eq!(Col::fitting(100.), [Col::Name, Col::Took]);
    assert_eq!(Col::fitting(2000.).len(), 4);
}

pub(super) fn open(
    boot: ReadBoot,
    trend: ReadTrend,
    link: Link,
    cx: &mut TestAppContext,
) -> (Entity<Boot>, &mut VisualTestContext) {
    MACHINE.with_borrow_mut(|m| *m = Some((boot, trend)));
    let (shell, cx) = test_window(cx);
    cx.update(|_, cx| navigate(Tab::Services, View::Boot, link, cx));
    settle(cx);
    let view = shell.read_with(cx, |shell, _| shell.screen().expect("Boot is open"));
    (view, cx)
}

#[gpui::test]
fn a_unit_opened_from_the_view_leads_to_its_log_at_that_moment(cx: &mut TestAppContext) {
    let boots: Vec<_> = (0..4).map(|n| recorded(n, 14, 4)).collect();
    let finished = boots[3].finished_us;
    let (view, cx) = open(Ok(machine()), Ok(boots), Link::default(), cx);
    view.update_in(cx, |v, window, cx| {
        let rows = v.rows(cx);
        let first = rows.row(0).unwrap().name.clone();
        assert_eq!(first, "later.service", "the longest comes first");
        v.set_filter(|f| f.show = Show::Chain, cx);
        assert_eq!(v.rows(cx).shown.len(), 2);
        v.go_to("early.service".into(), window, cx);
        assert!(
            v.rows(cx).row_of("early.service").is_some(),
            "a filter must not hide it"
        );
        let u = v.rows(cx).get("early.service").cloned().unwrap();
        assert_eq!(v.logs(&u).at_us, Some(finished - 9 * S));
        v.trend = Some(Err("Not allowed.".into()));
        assert_eq!(
            v.logs(&u).at_us,
            None,
            "without the log's times its place there is not known"
        );
    });
}

#[gpui::test]
fn reading_again_keeps_the_selection_and_drops_a_filter_that_no_longer_applies(cx: &mut TestAppContext) {
    let (view, cx) = open(Ok(starting()), Ok(Vec::new()), Link::default(), cx);
    view.update(cx, |v, cx| {
        v.set_filter(|f| f.show = Show::Unfinished, cx);
        v.step(1, cx);
        assert_eq!(v.rows(cx).selected.as_deref(), Some("net.service"));
        MACHINE.with_borrow_mut(|m| *m = Some((Ok(machine()), Ok(Vec::new()))));
        v.read(cx);
    });
    settle(cx);
    view.read_with(cx, |v, cx| {
        let rows = v.rows(cx);
        assert_eq!(
            rows.shown.len(),
            5,
            "an empty list would look like a machine that started nothing"
        );
        assert_eq!(rows.selected.as_deref(), Some("net.service"));
    });
}

#[gpui::test]
fn a_system_without_systemd_says_so_and_draws_no_times(cx: &mut TestAppContext) {
    let (view, cx) = open(Err("No systemd.".into()), Err("No log.".into()), Link::default(), cx);
    view.read_with(cx, |v, cx| {
        assert!(v.rows(cx).units.is_empty());
        assert_eq!(v.axis(), Axis::default());
    });
}

#[gpui::test]
fn the_keys_reach_the_list_when_the_view_opens(cx: &mut TestAppContext) {
    let (view, cx) = open(Ok(machine()), Ok(Vec::new()), Link::default(), cx);
    let selected = |cx: &mut VisualTestContext| view.read_with(cx, |v, cx| v.rows(cx).selected.clone());
    cx.simulate_keystrokes("down");
    assert_eq!(selected(cx).as_deref(), Some("later.service"));
    cx.simulate_keystrokes("escape");
    assert_eq!(selected(cx), None);
}
