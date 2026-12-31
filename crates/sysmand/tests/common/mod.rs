use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub struct Collector(pub Child);

impl Drop for Collector {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Without the programs that start on this machine, which are the user's.
pub fn sysmand(home: &Path) -> Command {
    with_activity(home, "enabled = false")
}

pub fn with_activity(home: &Path, activity: &str) -> Command {
    let dir = home.join("sysman");
    std::fs::create_dir_all(&dir).unwrap();
    let config = format!("[modules.gpu]\nenabled = false\n[activity]\n{activity}\n");
    std::fs::write(dir.join("config.toml"), config).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_sysmand"));
    for name in ["XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"] {
        command.env(name, home);
    }
    command.env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent");
    command
}

pub fn start(home: &Path) -> Collector {
    Collector(sysmand(home).stderr(Stdio::null()).spawn().unwrap())
}

pub fn connect(socket: &Path) -> UnixStream {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match UnixStream::connect(socket) {
            Ok(s) => return s,
            Err(e) => assert!(Instant::now() < deadline, "the collector does not answer: {e}"),
        }
        thread::sleep(Duration::from_millis(20));
    }
}
