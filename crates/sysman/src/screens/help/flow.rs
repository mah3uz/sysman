use std::time::{Duration, Instant};

/// How long what came at once takes to be shown.
const TAKES: f64 = 0.4;
pub(super) const EVERY: Duration = Duration::from_millis(33);

/// The text that is being written comes in pieces of any size and is shown at a steady pace.
#[derive(Default)]
pub(super) struct Flow {
    talk: Option<u64>,
    key: Option<u64>,
    all: usize,
    shown: f64,
    /// In bytes a second.
    rate: f64,
    at: Option<Instant>,
    /// More of it can still come.
    open: bool,
}

impl Flow {
    /// `text` is the last that was written in `talk`.
    pub fn step(&mut self, talk: u64, text: Option<(u64, usize)>, open: bool, at_once: bool, now: Instant) {
        let first = self.talk != Some(talk);
        if first {
            *self = Self {
                talk: Some(talk),
                ..Self::default()
            };
        }
        self.open = open;
        let Some((key, all)) = text else { return };
        if self.key != Some(key) {
            self.key = Some(key);
            // what was there before this was opened is not written again
            self.all = if first { all } else { 0 };
            (self.shown, self.rate) = (self.all as f64, 0.);
        }
        let took = self.at.map_or(0., |at| (now - at).as_secs_f64());
        self.at = Some(now);
        self.shown = (self.shown + self.rate * took).min(self.all as f64);
        if self.all != all {
            let rate = if self.waits() { self.rate } else { 0. };
            self.all = all;
            self.shown = self.shown.min(all as f64);
            self.rate = rate.max((all as f64 - self.shown) / TAKES);
        }
        if at_once || !open {
            self.shown = all as f64;
        }
    }

    pub fn waits(&self) -> bool {
        self.shown < self.all as f64
    }

    pub fn of<'a>(&self, key: u64, text: &'a str) -> &'a str {
        match self.key == Some(key) && self.waits() {
            true => &text[..text.floor_char_boundary(self.shown as usize)],
            false => text,
        }
    }

    pub fn grows(&self, key: u64) -> bool {
        self.open && self.key == Some(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_flows_in_and_is_never_half_a_second_behind() {
        let (mut flow, start) = (Flow::default(), Instant::now());
        let at = |ms| start + Duration::from_millis(ms);
        flow.step(1, None, true, false, at(0));
        let (mut came, mut before) = (vec![], 0);
        for ms in (0..4000).step_by(33) {
            if ms < 2000 && ms % 5 == 0 {
                let last: usize = came.last().map_or(0, |c: &(u64, usize)| c.1);
                came.push((ms, last + 40 + (ms as usize * 7) % 900));
            }
            let all = came.last().unwrap().1;
            flow.step(1, Some((7, all)), true, false, at(ms));
            let shown = flow.of(7, &"a".repeat(all)).len();
            assert!(shown >= before, "it never goes back");
            let old = came.iter().rev().find(|c| c.0 + 500 <= ms).map_or(0, |c| c.1);
            assert!(shown >= old, "at {ms} ms {shown} of {old} are shown");
            before = shown;
        }
        assert!(!flow.waits(), "nothing is drawn again once all is there");
    }

    #[test]
    fn what_was_there_before_and_what_ends_is_shown_at_once() {
        let (mut flow, now) = (Flow::default(), Instant::now());
        flow.step(1, Some((7, 900)), true, false, now);
        assert!(!flow.waits());
        flow.step(1, Some((7, 2000)), true, false, now);
        assert_eq!(flow.of(7, &"a".repeat(2000)).len(), 900);
        flow.step(1, Some((7, 2100)), false, false, now);
        assert!(!flow.waits(), "stopped");
        flow.step(1, Some((8, 50)), true, true, now);
        assert!(!flow.waits(), "with less motion");
    }
}
