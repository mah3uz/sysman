use std::io;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// A value started when first asked for and dropped once nobody has asked for `idle`.
pub struct OnDemand<T> {
    slot: Arc<Mutex<Option<Slot<T>>>>,
    idle: Duration,
}

struct Slot<T> {
    value: Arc<OnceLock<T>>,
    asked: Instant,
}

impl<T: Send + Sync + 'static> OnDemand<T> {
    pub fn new(idle: Duration) -> Self {
        Self {
            slot: Arc::default(),
            idle,
        }
    }

    pub fn running(&self) -> Option<Arc<OnceLock<T>>> {
        let slot = self.slot.lock().expect("slot lock");
        slot.as_ref().map(|s| s.value.clone())
    }

    /// The caller starts the value outside the lock, and its `Arc` keeps the value alive if it is dropped meanwhile.
    pub fn ask(&self) -> io::Result<Arc<OnceLock<T>>> {
        let mut slot = self.slot.lock().expect("slot lock");
        if let Some(s) = slot.as_mut() {
            s.asked = Instant::now();
            return Ok(s.value.clone());
        }
        let (shared, idle) = (self.slot.clone(), self.idle);
        thread::Builder::new()
            .name("idle".into())
            .spawn(move || drop_when_idle(&shared, idle))?;
        let value = Arc::default();
        *slot = Some(Slot {
            value: Arc::clone(&value),
            asked: Instant::now(),
        });
        Ok(value)
    }
}

fn drop_when_idle<T>(slot: &Mutex<Option<Slot<T>>>, idle: Duration) {
    let mut left = idle;
    loop {
        thread::sleep(left);
        let mut held = slot.lock().expect("slot lock");
        left = held
            .as_ref()
            .map_or(Duration::ZERO, |s| idle.saturating_sub(s.asked.elapsed()));
        if left.is_zero() {
            let dropped = held.take();
            // detaching can wait for the kernel, and `status` needs the lock
            drop(held);
            drop(dropped);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const IDLE: Duration = Duration::from_millis(200);

    struct Counted(Arc<AtomicUsize>);

    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "{what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn it_lasts_while_asked_for_then_is_dropped_and_starts_afresh() {
        let dropped = Arc::new(AtomicUsize::new(0));
        let on_demand = OnDemand::new(IDLE);
        assert!(on_demand.running().is_none(), "nothing runs before it is asked for");
        let start = || on_demand.ask().unwrap().get_or_init(|| Counted(dropped.clone())) as *const Counted as usize;
        let (first, began) = (start(), Instant::now());
        while began.elapsed() < IDLE * 3 {
            assert_eq!(start(), first, "asked for in time, so never restarted");
            thread::sleep(IDLE / 20);
        }
        assert_eq!(dropped.load(Ordering::SeqCst), 0);
        until("dropped when idle", || dropped.load(Ordering::SeqCst) == 1);
        assert!(on_demand.running().is_none());
        start();
        assert!(on_demand.running().is_some_and(|v| v.get().is_some()), "starts again");
        until("dropped again", || dropped.load(Ordering::SeqCst) == 2);
    }

    #[test]
    fn a_request_that_outlasts_the_idle_time_keeps_its_value() {
        let dropped = Arc::new(AtomicUsize::new(0));
        let on_demand = OnDemand::new(IDLE);
        let held = on_demand.ask().unwrap();
        held.get_or_init(|| Counted(dropped.clone()));
        until("let go of when idle", || on_demand.running().is_none());
        assert_eq!(dropped.load(Ordering::SeqCst), 0, "still being read");
        drop(held);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn requests_racing_the_drop_leave_nothing_running() {
        let (started, dropped) = (AtomicUsize::new(0), Arc::new(AtomicUsize::new(0)));
        let on_demand = OnDemand::new(Duration::from_millis(1));
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for i in 0..400 {
                        let value = on_demand.ask().unwrap();
                        value.get_or_init(|| {
                            started.fetch_add(1, Ordering::SeqCst);
                            Counted(dropped.clone())
                        });
                        thread::sleep(Duration::from_micros(i * 7 % 3000));
                    }
                });
            }
        });
        until("every one started is dropped", || {
            started.load(Ordering::SeqCst) == dropped.load(Ordering::SeqCst)
        });
    }
}
