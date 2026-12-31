use std::cell::RefCell;

use super::*;

#[derive(Default)]
struct Machine {
    events: Vec<Sender<Event>>,
    asked: Vec<(Verb, Id)>,
    answer: Option<ActError>,
}

thread_local! {
    static MACHINE: RefCell<Machine> = RefCell::default();
}

pub(super) fn subscribe() -> (Handle, Receiver<Event>) {
    let (tx, rx) = mpsc::channel();
    MACHINE.with_borrow_mut(|m| m.events.push(tx));
    let handle = Handle {
        system: mpsc::channel().0,
        user: mpsc::channel().0,
    };
    (handle, rx)
}

pub(super) fn act(verb: Verb, id: &Id) -> Result<(), ActError> {
    MACHINE.with_borrow_mut(|m| {
        m.asked.push((verb, id.clone()));
        m.answer.clone().map_or(Ok(()), Err)
    })
}

pub fn send(event: Event) {
    MACHINE.with_borrow_mut(|m| m.events.retain(|tx| tx.send(event.clone()).is_ok()));
}

pub fn answer(error: Option<ActError>) {
    MACHINE.with_borrow_mut(|m| m.answer = error);
}

pub fn asked() -> Vec<(Verb, Id)> {
    MACHINE.with_borrow(|m| m.asked.clone())
}

pub fn unit(name: &str, active: &str, sub: &str) -> Unit {
    Unit {
        description: format!("{name} description"),
        load: "loaded".into(),
        active: active.into(),
        sub: sub.into(),
        details: Details::Read,
        ..Unit::new(name, false)
    }
}

pub fn listed(units: Vec<Unit>) -> Event {
    Event::Listed {
        user: false,
        units,
        files_error: None,
    }
}
