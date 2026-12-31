use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

use super::super::hold::CHANGED;
use super::{Clearing, Did, Does, Done, Measured, NotAgreed, Plan, Progress, Removed, Step, Summary, Yes, not_begun};
use crate::data::free_space::made_up::disk;

/// What a clearing that touches nothing tells, one step at a time.
pub struct Teller {
    pub events: Sender<Progress>,
    pub now: Arc<AtomicBool>,
    pub after: Arc<AtomicBool>,
}

/// Asks for the same yes as a real one, and then does nothing at all.
pub fn by_hand(plan: Plan, yes: Vec<Yes>) -> Result<(Clearing, Teller), Box<NotAgreed>> {
    if !plan.agreed(yes) {
        let why = "Nothing was begun: what is to be removed was not agreed to as it is now.";
        return Err(Box::new(NotAgreed { plan, why }));
    }
    let (tx, events) = mpsc::channel();
    let (now, after) = (Arc::<AtomicBool>::default(), Arc::<AtomicBool>::default());
    let teller = Teller {
        events: tx,
        now: now.clone(),
        after: after.clone(),
    };
    let plan = Arc::new(plan);
    Ok((
        Clearing {
            events,
            plan,
            now,
            after,
        },
        teller,
    ))
}

/// `harbour-maps` changed meanwhile, and the Trash can't take the previews after all.
pub fn done(step: &Step) -> Done {
    let (some, freed) = (Removed::Some, step.bytes / 100 * 92);
    let path = &step.paths[0];
    let did = match &step.does {
        _ if step.id == "maps" => Did::left(path, CHANGED.into()),
        Does::Trash if step.id == "previews" => {
            let mut did = Did::left(path, super::super::hold::ELSEWHERE.into());
            did.refused = vec![(path.clone(), step.seen[0].clone(), step.bytes)];
            did
        }
        Does::Trash => Did {
            removed: some,
            in_trash: step.bytes,
            ..Did::default()
        },
        _ => Did {
            removed: some,
            gone: 1204,
            ..Did::default()
        },
    };
    let freed = (did.removed == some && !step.undo()).then_some(freed);
    did.done(step, freed)
}

pub fn summary(done: &[Done]) -> Summary {
    let freed = done.iter().filter_map(|d| d.freed).sum::<u64>();
    let disk = disk(18.4);
    let before = disk.space.expect("a made-up size");
    let mut after = before;
    after.free += freed;
    let measured = Measured {
        disk,
        before,
        after,
        expected: freed,
        so_far: false,
    };
    Summary {
        disks: if freed > 0 { vec![measured] } else { vec![] },
        in_trash: done.iter().map(|d| d.in_trash).sum(),
        unknown: false,
    }
}

/// `SYSMAN_DEV_FREE_SPACE_STEP=<ms>`: how long a step seems to take.
pub fn begin(plan: Plan, yes: Vec<Yes>) -> Result<Clearing, Box<NotAgreed>> {
    let pace = std::env::var("SYSMAN_DEV_FREE_SPACE_STEP").ok();
    let pace = pace.and_then(|ms| ms.parse().ok()).unwrap_or(1500);
    let (clearing, teller) = by_hand(plan, yes)?;
    let plan = clearing.plan.clone();
    thread::spawn(move || {
        let mut all = Vec::new();
        for (i, step) in plan.steps.iter().enumerate() {
            let over = teller.after.load(Ordering::Relaxed);
            if !over {
                teller.events.send(Progress::Started(i)).ok();
                for _ in 0..pace / 50 {
                    if teller.now.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
            all.push(if over { not_begun() } else { done(step) });
            teller.events.send(Progress::Done(i, all[i].clone())).ok();
        }
        teller.events.send(Progress::Finished(summary(&all))).ok();
    });
    Ok(clearing)
}
