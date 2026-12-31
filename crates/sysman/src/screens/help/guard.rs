use std::time::{Duration, Instant};

use gpui::{Bounds, Pixels};

/// A yes given sooner may have been meant for what was there before.
pub const REST: Duration = Duration::from_secs(1);

/// What a yes would be for: the card, and all that is said on it.
pub type Mark = (u64, u64);

/// Decides whether a yes can be meant for the card that is shown.
#[derive(Default)]
pub struct Guard {
    mark: Option<Mark>,
    at: Option<Bounds<Pixels>>,
    still_since: Option<Instant>,
    /// Its end was on the screen, since it says what it says now.
    read: bool,
    end_in_sight: bool,
    in_sight: bool,
}

impl Guard {
    /// With each drawing: where its button is, and whether all of that can be seen. True when the wait begins anew.
    pub fn drawn(&mut self, mark: Mark, at: Bounds<Pixels>, in_sight: bool, now: Instant) -> bool {
        self.turn_to(mark);
        let moved = self.at != Some(at) || in_sight != self.in_sight;
        (self.at, self.in_sight) = (Some(at), in_sight);
        if moved {
            self.still_since = Some(now);
            // it became smaller, and what is cut off now may never have been seen
            self.read &= self.end_in_sight;
        }
        moved
    }

    /// With each drawing: whether the end of the card is on the screen. True when it is for the first time.
    pub fn end(&mut self, mark: Mark, in_sight: bool, now: Instant) -> bool {
        self.turn_to(mark);
        // it was there only until the card took the size that the window has room for
        self.read &= in_sight || self.is_still(now);
        self.end_in_sight = in_sight;
        in_sight && !std::mem::replace(&mut self.read, true)
    }

    fn turn_to(&mut self, mark: Mark) {
        if self.mark != Some(mark) {
            *self = Self {
                mark: Some(mark),
                ..Self::default()
            };
        }
    }

    /// The window came up anew, maybe under a pointer that was about to click there.
    pub fn restart(&mut self) {
        (self.at, self.still_since) = (None, None);
    }

    pub fn is_read(&self, mark: Mark) -> bool {
        self.mark == Some(mark) && self.read
    }

    pub fn allows(&self, mark: Mark, now: Instant) -> bool {
        self.mark == Some(mark) && self.read && self.in_sight && self.is_still(now)
    }

    fn is_still(&self, now: Instant) -> bool {
        self.still_since
            .is_some_and(|since| now.saturating_duration_since(since) >= REST)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{point, px, size};

    use super::*;

    fn at(y: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(10.), px(y)), size(px(80.), px(24.)))
    }

    #[test]
    fn a_yes_counts_only_for_a_card_that_was_read_and_stood_still() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let (one, other) = ((1, 7), (1, 8));
        let mut guard = Guard::default();
        assert!(!guard.allows(one, after(9999)), "nothing was drawn");
        guard.drawn(one, at(5.), true, start);
        assert!(!guard.allows(one, after(5000)), "its end was not seen");
        guard.end(one, true, start);
        assert!(!guard.allows(one, after(999)) && guard.allows(one, after(1000)));
        guard.drawn(one, at(6.), true, after(2000));
        assert!(!guard.allows(one, after(2999)), "it moved under the pointer");
        assert!(guard.allows(one, after(3000)), "what was read stays read");
        assert!(!guard.allows(other, after(9000)), "it says something else now");
        guard.end(one, false, after(3000));
        assert!(guard.allows(one, after(3000)), "the user scrolled back");
        guard.drawn(one, at(7.), true, after(3000));
        assert!(
            !guard.is_read(one),
            "it became smaller, and what is cut off now may never have been seen"
        );
        guard.end(one, true, after(3000));
        guard.end(one, false, after(3500));
        assert!(!guard.is_read(one), "its end was there for a moment only");
        guard.drawn(other, at(6.), true, after(4000));
        assert!(!guard.is_read(other) && !guard.allows(other, after(9000)));
        guard.end(other, true, after(4000));
        guard.drawn(other, at(6.), false, after(5000));
        assert!(!guard.allows(other, after(9000)), "nobody can see the button");
    }
}
