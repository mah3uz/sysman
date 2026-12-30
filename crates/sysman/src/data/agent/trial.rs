use std::time::{Duration, Instant};

use super::{Answer, Event, Message, Talk, find};

#[test]
fn trial() {
    let Ok(name) = std::env::var("TRIAL") else { return };
    let t = Instant::now();
    let all = find();
    for a in &all {
        println!(
            "FOUND {} {:?} {:?} {}",
            a.name,
            a.version,
            a.program,
            match &a.hosting {
                Ok(l) => format!("hosted by {:?} {:?} own {:?}", l.program, l.args, l.own),
                Err(m) => format!("{m:?}"),
            }
        );
    }
    println!("find took {:?}", t.elapsed());
    if name == "find" {
        return;
    }
    let agent = all.iter().find(|a| a.name == name).unwrap();
    let mut answers: Vec<_> = std::env::var("ANSWERS")
        .unwrap_or_default()
        .split(',')
        .map(|a| if a == "yes" { Answer::AllowOnce } else { Answer::No })
        .collect();
    let (talk, events) = Talk::start(agent.hosting.as_ref().unwrap()).unwrap();
    let start = Instant::now();
    let mut talk = Some(talk);
    let end = Instant::now() + Duration::from_secs(std::env::var("FOR").map_or(60, |s| s.parse().unwrap()));
    while Instant::now() < end {
        let Ok(event) = events.recv_timeout(Duration::from_secs(1)) else {
            continue;
        };
        println!("{:>6.1?} {event:?}", start.elapsed());
        match event {
            Event::Ready(_) => {
                std::thread::sleep(Duration::from_secs(1));
                println!("USE ready {:?}", talk.as_ref().unwrap().usage());
                if std::env::var_os("QUIET").is_some() {
                    talk = None;
                } else {
                    talk.as_ref().unwrap().say(Message::new("Reply with the word ready."));
                }
            }
            Event::Ask(a) => talk.as_ref().unwrap().answer(
                a.id,
                if answers.is_empty() {
                    Answer::No
                } else {
                    answers.remove(0)
                },
            ),
            Event::TurnOver(_) | Event::TurnFailed(_) => {
                println!("USE after {:?}", talk.as_ref().unwrap().usage());
                talk = None;
            }
            Event::Ended(_) => return,
            _ => {}
        }
    }
    println!("TIME OVER, use {:?}", talk.as_ref().and_then(|t| t.usage()));
}
