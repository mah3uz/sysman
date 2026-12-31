use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

const ROOT: &str = "/sys/fs/cgroup";
const TICK: Duration = Duration::from_millis(20);

/// A control group of its own. The kernel ends it as a whole, also what forks faster than it can be counted.
pub(super) struct Group {
    folder: PathBuf,
    kill: File,
    /// Opened beforehand, since an agent can take the right to open files from another process of its user.
    events: File,
}

impl Group {
    /// `None` where this process may not make one, or the kernel cannot end one.
    pub fn make() -> Option<Self> {
        let own = fs::read_to_string("/proc/self/cgroup").ok()?;
        let own = own.lines().find_map(|line| line.strip_prefix("0::/"))?;
        let name = format!("sysman-agent-{}", std::process::id());
        let folder = Path::new(ROOT).join(own).join(name);
        fs::create_dir(&folder).ok()?;
        Self::open(&folder).inspect_err(|_| _ = fs::remove_dir(&folder)).ok()
    }

    pub fn open(folder: &Path) -> io::Result<Self> {
        Ok(Self {
            folder: folder.to_owned(),
            kill: OpenOptions::new().write(true).open(folder.join("cgroup.kill"))?,
            events: File::open(folder.join("cgroup.events"))?,
        })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// A process that writes `0` to it is in the group from then on.
    pub fn entrance(&self) -> io::Result<File> {
        OpenOptions::new().write(true).open(self.folder.join("cgroup.procs"))
    }

    pub fn empty(&self) -> bool {
        let mut text = [0; 256];
        let read = self.events.read_at(&mut text, 0).unwrap_or(0);
        text[..read].split(|&b| b == b'\n').any(|line| line == b"populated 0")
    }

    pub fn kill(&self) {
        (&self.kill).write_all(b"1").ok();
    }

    pub fn end(&self, within: Duration) -> bool {
        let start = Instant::now();
        while !self.empty() && start.elapsed() < within {
            self.kill();
            thread::sleep(TICK);
        }
        self.empty()
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        fs::remove_dir(&self.folder).ok();
    }
}
