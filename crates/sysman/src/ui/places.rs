use std::any::Any;
use std::collections::VecDeque;
use std::rc::Rc;

use gpui::{AnyView, App, Entity, FocusHandle, NavigationDirection, Render};

use crate::ui::shell::Tab;
use crate::ui::views::View;

const LIMIT: usize = 50;

pub trait Keep: Render {
    type State: Clone + 'static;

    fn keep(&self, cx: &App) -> Self::State;

    /// What takes the keys when the screen opens.
    fn keys(&self) -> Option<FocusHandle> {
        None
    }
}

pub type Kept = Rc<dyn Any>;

/// A stray paste longer than this would otherwise be held once for every place.
const TEXT_MAX: usize = 4096;

pub fn text(text: &str) -> String {
    if text.len() > TEXT_MAX {
        String::new()
    } else {
        text.to_owned()
    }
}

pub fn restored<S: Keep>(kept: Option<&Kept>) -> Option<S::State> {
    kept?.downcast_ref::<S::State>().cloned()
}

type Read = Box<dyn Fn(&App) -> Kept>;

pub struct Mounted {
    pub view: AnyView,
    pub keys: Option<FocusHandle>,
    keep: Option<Read>,
}

impl Mounted {
    pub fn plain(view: Entity<impl Render>) -> Self {
        Self {
            view: view.into(),
            keys: None,
            keep: None,
        }
    }

    pub fn keeping<S: Keep>(view: Entity<S>, cx: &App) -> Self {
        Self {
            keys: view.read(cx).keys(),
            view: view.clone().into(),
            keep: Some(Box::new(move |cx| Rc::new(view.read(cx).keep(cx)))),
        }
    }

    pub fn keep(&self, cx: &App) -> Option<Kept> {
        self.keep.as_ref().map(|keep| keep(cx))
    }
}

#[derive(Clone)]
pub struct Place {
    pub tab: Tab,
    pub view: View,
    pub kept: Option<Kept>,
}

#[derive(Default)]
pub struct Places {
    back: VecDeque<Place>,
    forward: VecDeque<Place>,
}

impl Places {
    pub fn leave(&mut self, from: Place) {
        self.forward.clear();
        self.back.push_back(from);
        if self.back.len() > LIMIT {
            self.back.pop_front();
        }
    }

    pub fn has(&self, direction: NavigationDirection) -> bool {
        !match direction {
            NavigationDirection::Back => &self.back,
            NavigationDirection::Forward => &self.forward,
        }
        .is_empty()
    }

    pub fn step(&mut self, direction: NavigationDirection, from: Place) -> Option<Place> {
        let (there, behind) = match direction {
            NavigationDirection::Back => (&mut self.back, &mut self.forward),
            NavigationDirection::Forward => (&mut self.forward, &mut self.back),
        };
        let to = there.pop_back()?;
        behind.push_back(from);
        Some(to)
    }
}

#[cfg(test)]
mod tests {
    use NavigationDirection::{Back, Forward};

    use super::*;

    fn place(n: usize) -> Place {
        Place {
            tab: Tab::Logs,
            view: View::Main,
            kept: Some(Rc::new(n)),
        }
    }

    fn number(place: Option<Place>) -> Option<usize> {
        place?.kept?.downcast_ref().copied()
    }

    #[test]
    fn back_and_forward_walk_the_same_places() {
        let mut places = Places::default();
        places.leave(place(1));
        places.leave(place(2));
        assert_eq!(number(places.step(Back, place(3))), Some(2));
        assert_eq!(number(places.step(Back, place(2))), Some(1));
        assert_eq!(number(places.step(Back, place(1))), None, "nothing before the first");
        assert_eq!(number(places.step(Forward, place(1))), Some(2));
        assert_eq!(number(places.step(Forward, place(2))), Some(3));
        assert_eq!(number(places.step(Forward, place(3))), None);
    }

    #[test]
    fn going_somewhere_new_forgets_what_was_ahead() {
        let mut places = Places::default();
        places.leave(place(1));
        places.step(Back, place(2));
        places.leave(place(1));
        assert_eq!(number(places.step(Forward, place(3))), None);
        assert_eq!(number(places.step(Back, place(3))), Some(1));
    }

    #[test]
    fn only_the_last_fifty_places_are_kept() {
        let mut places = Places::default();
        (0..60).for_each(|n| places.leave(place(n)));
        let mut at = place(60);
        let mut seen = vec![];
        while let Some(to) = places.step(Back, at.clone()) {
            seen.extend(number(Some(to.clone())));
            at = to;
        }
        assert_eq!(seen, (10..60).rev().collect::<Vec<_>>());
        assert_eq!(places.forward.len(), LIMIT);
    }

    #[test]
    fn a_stray_paste_is_not_held_for_every_place() {
        assert_eq!(text("unit:sshd.service"), "unit:sshd.service");
        assert_eq!(text(&"x".repeat(1 << 20)), "");
    }
}
