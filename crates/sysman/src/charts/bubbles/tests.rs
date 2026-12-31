use super::*;

const W: f32 = 700.;
const H: f32 = 480.;

fn uneven() -> Vec<u64> {
    vec![
        2706, 1046, 666, 212, 136, 106, 103, 82, 56, 40, 39, 30, 28, 26, 12, 9, 7, 5, 60,
    ]
}

fn cases() -> Vec<(&'static str, Vec<u64>)> {
    vec![
        ("uneven", uneven()),
        ("one", vec![10]),
        ("two", vec![70, 30]),
        ("one huge", vec![95_000, 2_000, 900, 700, 500, 300, 200, 150, 120, 130]),
        ("equal", vec![40; 25]),
        ("equal beside a large rest", [vec![10; 24], vec![7_600]].concat()),
        ("slivers", vec![1_000_000, 1, 1, 1]),
    ]
}

fn sound(name: &str, placed: &Placed) {
    let edge = placed.frame;
    assert!(edge.r * 2. <= H, "{name}: the open folder's circle fits its area");
    for (i, a) in placed.circles.iter().enumerate() {
        assert!(a.apart(&edge) + a.r <= edge.r, "{name}: {i} leaves the folder it is in");
        for (j, b) in placed.circles[..i].iter().enumerate() {
            assert!(a.apart(b) >= a.r + b.r, "{name}: {i} covers part of {j}");
        }
    }
}

#[test]
fn circles_never_cover_each_other_or_leave_the_folder() {
    for (name, values) in cases() {
        sound(name, &place(&values, W, H));
        sound(name, &settle(&vec![None; values.len()], &values, W, H));
    }
}

#[test]
fn twice_the_size_is_twice_the_area() {
    let values = uneven();
    let circles = place(&values, W, H).circles;
    let per = |i: usize| circles[i].r.powi(2) / values[i] as f32;
    let total: u64 = values.iter().sum();
    let seen = |i: &usize| values[*i] as f64 >= total as f64 * LEAST_SHARE;
    for i in (1..values.len()).filter(seen) {
        let off = (per(i) / per(0) - 1.).abs();
        assert!(off < 0.01, "{i} is drawn {:.0} % off its size", off * 100.);
    }
}

#[test]
fn the_same_folder_always_looks_the_same() {
    assert_eq!(
        place(&uneven(), W, H),
        place(&uneven(), W, H),
        "or nobody could remember where something was"
    );
}

#[test]
fn a_larger_window_scales_the_same_picture() {
    let (small, large) = (place(&uneven(), W, H), place(&uneven(), W * 2., H * 2.));
    let scale = large.frame.r / small.frame.r;
    for (s, l) in small.circles.iter().zip(&large.circles) {
        let moved = s.carried(small.frame, large.frame);
        assert!(moved.apart(l) < 0.5, "a resize must not shuffle the bubbles");
        assert!((s.r * scale - l.r).abs() < 0.5);
    }
}

#[test]
fn the_largest_is_near_the_middle_and_the_space_is_used() {
    let placed = place(&uneven(), W, H);
    let first = placed.circles[0];
    assert!(
        first.apart(&placed.frame) < placed.frame.r * 0.5,
        "the eye starts in the middle"
    );
    let covered: f32 = placed.circles.iter().map(|c| c.r * c.r).sum::<f32>() / placed.frame.r.powi(2);
    assert!(covered > 0.55, "only {covered} of the folder is covered");
}

#[test]
fn what_is_too_small_shares_one_bubble() {
    assert_eq!(own(&[600, 300, 100]), 3, "nothing is left out, so there is no rest");
    assert_eq!(own(&[&[1_000_000u64][..], &[1; 40]].concat()), 1);
    assert_eq!(own(&[50; 300]), 24, "hundreds of equal ones: some, and the rest");
    assert_eq!(own(&[50; 25]), 25, "a rest of one would only hide its name");
    assert_eq!(own(&[1; 5_000]), 0, "each is a speck, so all of them are the rest");
    assert_eq!(own(&[]), 0);
}

#[test]
fn a_click_finds_the_circle_under_it_and_nothing_between_them() {
    let placed = place(&uneven(), W, H);
    for (i, c) in placed.circles.iter().enumerate() {
        assert_eq!(hit(&placed.circles, c.x, c.y), Some(i));
        let rim = c.r * 0.72;
        assert_eq!(
            hit(&placed.circles, c.x + rim, c.y + rim),
            None,
            "the corner of its square is not the circle"
        );
    }
}

#[test]
fn growing_sizes_leave_the_circles_where_they_were() {
    let values = uneven();
    let first = place(&values, W, H);
    let before: Vec<Option<Circle>> = first.circles.iter().copied().map(Some).collect();
    let mut grown = values.clone();
    grown[3] += grown[3] / 4;
    let next = settle(&before, &grown, W, H);
    for (a, b) in first.circles.iter().zip(&next.circles) {
        assert!(
            a.apart(b) < first.frame.r * 0.12,
            "a small change must not make a bubble jump"
        );
    }
}

#[test]
fn a_scan_that_grows_never_leaves_the_bubbles_far_smaller_than_they_could_be() {
    let largest = |p: &Placed| p.circles.iter().map(|c| c.r).fold(0., f32::max);
    let last: [u64; 10] = [270, 104, 66, 21, 14, 11, 10, 8, 5, 4];
    let mut before: Vec<Option<Circle>> = vec![None; last.len()];
    for step in 1..=8u64 {
        // the later a folder comes, the more of it is still to be read
        let sizes: Vec<u64> = last
            .iter()
            .rev()
            .map(|v| 1 + v.min(&(step * step * 5)) * 1000)
            .collect();
        let placed = settle(&before, &sizes, 700., 460.);
        assert!(largest(&placed) >= largest(&place(&sizes, 700., 460.)) * LOOSE);
        before = placed.circles.into_iter().map(Some).collect();
    }
}

mod moving {
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use super::super::label::Label;
    use super::super::stage::{Show, Stage, Way};
    use super::super::{Bubble, Bubbles, Circle};

    const ROOM: (f32, f32, f32) = (800., 500., 1.);
    const LONG: Duration = Duration::from_secs(5);

    fn items(values: &[u64]) -> Bubbles {
        let bubble = |(i, value): (usize, &u64)| Bubble {
            key: i as u32,
            value: *value,
            name: format!("item {i}").into(),
            size: "1 GB".into(),
            icon: "".into(),
            colour: None,
            many: 0,
            counting: false,
        };
        Rc::new(values.iter().enumerate().map(bubble).collect())
    }

    fn shown(folder: &str, items: &Bubbles, still: bool) -> Show {
        Show {
            folder: (PathBuf::from(folder), 0),
            items: items.clone(),
            growing: false,
            pointed: None,
            selected: None,
            ticked: Vec::new(),
            still,
        }
    }

    struct Play {
        stage: Stage,
        now: Instant,
        home: Bubbles,
        videos: Bubbles,
    }

    impl Play {
        fn new() -> Self {
            let mut play = Self {
                stage: Stage::default(),
                now: Instant::now(),
                home: items(&[50, 30, 20, 10]),
                videos: items(&[9, 4, 4]),
            };
            play.show("/home", false);
            play
        }

        fn show(&mut self, folder: &str, still: bool) {
            let of = if folder == "/home" { &self.home } else { &self.videos };
            self.stage
                .show(&shown(folder, of, still), ROOM, self.now, |_, _| Label::default());
        }

        fn drawn(&self) -> Vec<Circle> {
            self.stage.circles(self.now)
        }
    }

    #[test]
    fn going_in_and_out_again_ends_where_it_began() {
        let mut play = Play::new();
        let before = play.drawn();
        play.stage.go(Way::In(1));
        play.show("/home/videos", false);
        for c in play.drawn() {
            let (x, y) = (c.x - before[1].x, c.y - before[1].y);
            assert!(
                x.hypot(y) + c.r <= before[1].r + 0.1,
                "it does not begin in the bubble that was opened"
            );
        }
        play.now += LONG;
        assert!(
            !play.stage.moving(play.now),
            "a folder that has arrived asks for no more frames"
        );
        play.stage.go(Way::Out(1));
        play.show("/home", false);
        play.now += LONG;
        assert_eq!(play.drawn(), before);
    }

    #[test]
    fn turning_back_halfway_goes_on_from_there() {
        let mut play = Play::new();
        let before = play.drawn();
        play.stage.go(Way::In(1));
        play.show("/home/videos", false);
        play.now += Duration::from_millis(1);
        play.stage.go(Way::Out(1));
        play.show("/home", false);
        for (c, was) in play.drawn().iter().zip(&before) {
            assert!((c.r - was.r).abs() < was.r * 0.1, "it jumped from {} to {}", was.r, c.r);
        }
        play.now += LONG;
        assert_eq!(play.drawn(), before);
    }

    #[test]
    fn nothing_moves_where_the_desktop_asks_for_that() {
        let mut play = Play::new();
        play.stage.go(Way::In(1));
        play.show("/home/videos", true);
        assert!(!play.stage.moving(play.now));
    }
}
