use gpui::TestAppContext;

use super::super::UNFINISHED;
use super::super::tests::{machine, open, recorded};
use super::*;
use crate::data::boot::compare::made_up::case;
use crate::data::boot::said::usual_ones;
use crate::ui::places::Keep;
use crate::ui::shell::settle;

fn said(what: &str) -> String {
    headline(&case(what).unwrap())
}

#[test]
fn the_sentence_names_what_differs_most_and_never_a_cause() {
    assert_eq!(
        said("slow"),
        "This start took 57.8 s longer than the earlier one, most of it in \u{201c}Services\u{201d}."
    );
    assert_eq!(
        said("device"),
        "At this start Intel AX210 Bluetooth did not show up, and bluetooth and wireplumber failed."
    );
    assert_eq!(said("same"), "Nothing that matters differs between the two starts.");
    assert!(
        said("incomplete").starts_with("What can be compared"),
        "half a start must not be called the same"
    );
}

#[test]
fn a_firmware_that_kept_its_time_to_itself_once_makes_no_faster_start() {
    let mut c = case("same").unwrap();
    c.this.timed.as_mut().unwrap().firmware_us = None;
    assert_eq!(headline(&c), "Nothing that matters differs between the two starts.");
}

#[test]
fn a_usual_start_is_a_late_one_that_was_neither_slow_nor_fast() {
    let mut boots: Vec<Recorded> = (0..6).map(|n| recorded(n, 14, 4)).collect();
    boots[4].kernel_us = Some(90_000_000);
    boots[5].firmware_us = Some(60_000_000);
    let ids: Vec<&String> = [3, 2, 1, 0].map(|i: usize| &boots[i].id).into();
    assert_eq!(usual_ones(&boots).iter().collect::<Vec<_>>(), ids);
    assert!(usual_ones(&boots[..2]).is_empty(), "two starts make no habit");
}

#[gpui::test]
fn the_comparison_replaces_the_view_until_it_is_left_and_is_not_read_again(cx: &mut TestAppContext) {
    let boots = (0..5).map(|n| recorded(n, 14, 4)).collect();
    let (view, cx) = open(Ok(machine()), Ok(boots), Link::default(), cx);
    FOUND.with_borrow_mut(|f| *f = Some(Ok(case("slow").unwrap())));
    let with = With::Start("1".into());
    view.update_in(cx, |v, window, cx| v.compare(with.clone(), window, cx));
    settle(cx);
    FOUND.with_borrow_mut(|f| *f = Some(Err("read twice".into())));
    let kept = view.read_with(cx, |v, cx| v.keep(cx).compared.unwrap());
    view.update(cx, |v, cx| {
        v.comparing = None;
        v.resume(kept, cx);
    });
    settle(cx);
    view.read_with(cx, |v, _| {
        let found = v.comparing.as_ref().and_then(|c| c.found.clone()).unwrap();
        assert_eq!(found.expect("kept").units.len(), 4);
    });
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |v, _| assert!(v.comparing.is_none()));
}

#[gpui::test]
fn this_start_is_not_offered_to_be_compared_with_itself(cx: &mut TestAppContext) {
    let boots: Vec<Recorded> = (0..5).map(|n| recorded(n, 14, 4)).collect();
    let (view, cx) = open(Ok(machine()), Ok(boots.clone()), Link::default(), cx);
    view.update(cx, |v, _| {
        v.this_boot = boots[4].id.clone();
        assert_eq!(v.before(&boots).len(), 4);
        (v.this_boot, v.boot) = ("not finished".into(), None);
        assert_eq!(
            v.before(&boots).len(),
            5,
            "the last one that finished is an earlier one"
        );
    });
}

#[gpui::test]
fn a_start_that_did_not_finish_is_offered(cx: &mut TestAppContext) {
    UNFINISHED.with_borrow_mut(|u| {
        *u = vec![Unfinished {
            id: "cut".into(),
            began_us: 1_798_416_000_000_000,
        }]
    });
    let (view, cx) = open(Ok(machine()), Ok(Vec::new()), Link::default(), cx);
    view.update(cx, |v, cx| assert!(v.unfinished_button(cx).is_some()));
}
