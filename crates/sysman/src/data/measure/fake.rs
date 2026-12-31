use std::cell::RefCell;

use super::*;

/// A command that a view started. Nothing runs: the test says what happens to it.
pub struct Started {
    pub command: String,
    pub folder: PathBuf,
    pub options: Options,
    events: async_channel::Sender<Event>,
    output: Arc<Output>,
    asks: mpsc::Receiver<Msg>,
}

thread_local! {
    static STARTED: RefCell<Vec<Started>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn start(command: &str, folder: &Path, options: Options) -> Result<Run, String> {
    let output = Arc::new(Output::default());
    let (asks, inbox) = mpsc::channel();
    let (events, receiver) = async_channel::unbounded();
    let started = Started {
        command: command.to_owned(),
        folder: folder.to_owned(),
        options,
        events,
        output: output.clone(),
        asks: inbox,
    };
    STARTED.with(|all| all.borrow_mut().push(started));
    Ok(Run {
        events: receiver,
        output,
        asks,
    })
}

/// Those that were started since this was asked last.
pub fn started() -> Vec<Started> {
    STARTED.take()
}

impl Started {
    pub fn tell(&self, event: Event) {
        self.events.try_send(event).ok();
    }

    pub fn print(&self, text: &str) {
        self.output.push(text.as_bytes());
        self.tell(Event::Output);
    }

    /// What was asked of it since the last time.
    pub fn asked(&self) -> Vec<&'static str> {
        let word = |ask| match ask {
            Msg::Stop => "stop",
            Msg::StopNow => "stop now",
            Msg::Dropped => "dropped",
            _ => "other",
        };
        self.asks.try_iter().map(word).collect()
    }
}

pub fn numbers() -> Numbers {
    Numbers {
        user_us: Ok(6_000_000),
        system_us: Ok(800_000),
        memory: Ok(300 << 20),
        files: Ok(20 << 20),
        read: Ok(0),
        written: Ok(12 << 20),
    }
}

pub fn unknown(why: Missing) -> Numbers {
    Numbers {
        user_us: Err(why),
        system_us: Err(why),
        memory: Err(why),
        files: Err(why),
        read: Err(why),
        written: Err(why),
    }
}

pub fn measured(at_us: u64, ms: u64) -> Measured {
    Measured {
        at_us,
        time: Duration::from_millis(ms),
        slept: Duration::ZERO,
        ended: Ended::Code(0),
        numbers: numbers(),
    }
}
