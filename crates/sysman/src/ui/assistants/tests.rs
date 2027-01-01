use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::connect::EVERY;
use super::*;
use crate::data::agent::local::{Chosen, Server};
use crate::data::agent::need::made_up;

/// No test ever looks for a real assistant.
pub fn nothing() -> Ways {
    Ways {
        look: Arc::new(Vec::new),
        there: Arc::new(|_| unreachable!("a test waits only for its own")),
        local: Arc::new(|_| scene::local("none", None)),
    }
}

/// Claude is on the computer and not connected, the others are not there.
#[derive(Clone)]
pub struct Fake {
    pub found: Arc<Mutex<Vec<Assistant>>>,
    pub there: Arc<AtomicBool>,
    /// How often that was asked.
    pub asked: Arc<AtomicUsize>,
    pub looked: Arc<AtomicUsize>,
    /// With OpenCode, unless it is `None`.
    pub servers: Arc<Mutex<Option<Vec<Server>>>>,
    /// The choice that each look for the local model was given.
    pub chosen: Arc<Mutex<Vec<Option<Chosen>>>>,
}

impl Fake {
    pub fn new(cx: &mut App) -> Self {
        let fake = Self {
            found: Arc::new(Mutex::new(scene::found("connect"))),
            there: Arc::default(),
            asked: Arc::default(),
            looked: Arc::default(),
            servers: Arc::default(),
            chosen: Arc::default(),
        };
        let (found, there, servers) = (fake.found.clone(), fake.there.clone(), fake.servers.clone());
        let chosen_by = fake.chosen.clone();
        let (asked, looked) = (fake.asked.clone(), fake.looked.clone());
        assistants(cx).update(cx, |all, cx| {
            all.ways = Ways {
                look: Arc::new(move || {
                    looked.fetch_add(1, Ordering::Relaxed);
                    found.lock().unwrap().clone()
                }),
                there: Arc::new(move |_| {
                    asked.fetch_add(1, Ordering::Relaxed);
                    there.load(Ordering::Relaxed)
                }),
                local: Arc::new(move |chosen| {
                    chosen_by.lock().unwrap().push(chosen.cloned());
                    match servers.lock().unwrap().clone() {
                        Some(servers) => scene::with(servers, chosen),
                        None => scene::local("none", None),
                    }
                }),
            };
            all.look(cx);
        });
        fake
    }

    pub fn is(&self, name: &str, state: State) {
        let mut found = self.found.lock().unwrap();
        let place = found.iter_mut().find(|a| a.name == name).unwrap();
        *place = made_up(name, state, true);
    }

    /// As if the user ran the command and nobody told sysman.
    pub fn runs_the_command(&self) {
        self.is("Claude", State::Connected);
        self.there.store(true, Ordering::Relaxed);
    }

    /// The models of a server that runs here.
    pub fn serves(&self, servers: Vec<Server>) {
        *self.servers.lock().unwrap() = Some(servers);
    }

    pub fn counts(&self) -> [usize; 2] {
        [&self.asked, &self.looked].map(|n| n.load(Ordering::Relaxed))
    }

    /// Whether anything is looked for while time goes by.
    pub fn is_quiet(&self, cx: &mut gpui::VisualTestContext) -> bool {
        let before = self.counts();
        for _ in 0..3 {
            cx.executor().advance_clock(EVERY);
            cx.run_until_parked();
        }
        self.counts() == before
    }

    pub fn wait(cx: &mut gpui::VisualTestContext) {
        cx.executor().advance_clock(EVERY);
        crate::ui::shell::settle(cx);
    }
}
