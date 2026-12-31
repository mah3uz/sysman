use crate::data::agent::tests::{play_agent, play_keeper};

#[test]
fn keeper() {
    play_keeper();
}

#[test]
fn fake_agent() {
    play_agent();
}
