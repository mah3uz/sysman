use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use schema::listeners::{Holder, Listener, Listeners, Protocol};

use super::{Check, DAY, Machine, Os, SECOND, UPDATES_US, assess, now_us};
#[cfg(any(test, feature = "test-support"))]
use super::{Guards, guards_of};
use crate::changes::{self, Change, Changes, PackageChange, Source, Subject, When};
use crate::systemd::{Ran, Runner};

const SECURE_BOOT: &str = "sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";
const UP_S: u64 = 5 * 3600;

struct NoPrograms;

impl Runner for NoPrograms {
    fn run(&self, _: &str, _: &[&str]) -> io::Result<Ran> {
        Err(io::ErrorKind::NotFound.into())
    }
}

/// A computer made of files in a folder, for tests and for pictures in debug builds.
#[derive(Clone, Default)]
pub struct Made {
    files: Vec<(String, Vec<u8>)>,
    links: Vec<(String, String)>,
    closed: Vec<String>,
    services: Option<Vec<String>>,
    ports: Option<Vec<Listener>>,
    updated_days_ago: Option<u64>,
}

impl Made {
    pub fn on(id: &str, like: &str, name: &str) -> Self {
        Self {
            services: Some(vec![]),
            ports: Some(vec![]),
            updated_days_ago: Some(2),
            ..Self::default()
        }
        .file(
            "etc/os-release",
            &format!("NAME=\"{name}\"\nID={id}\nID_LIKE=\"{like}\"\n"),
        )
        .file(
            "etc/passwd",
            "root:x:0:0::/root:/bin/bash\nhttp:x:33:33::/srv:/usr/bin/nologin\nalex:x:1000:1000::/home/alex:/bin/zsh\n",
        )
        .file(
            "etc/group",
            "root:x:0:\nwheel:x:998:alex\nsudo:x:27:\ndocker:x:970:\nalex:x:1000:\n",
        )
        .file("proc/uptime", &format!("{UP_S}.00 100.00\n"))
        .file("proc/sys/kernel/osrelease", "6.12.1\n")
        .file("usr/lib/modules/6.12.1/modules.dep", "")
        .program(1, "systemd", "/usr/lib/systemd/systemd", 0, UP_S)
        .program(900, "firefox", "/usr/lib/firefox/firefox", 0, 4000)
        .plain_disk()
    }

    pub fn file(self, path: &str, text: &str) -> Self {
        self.bytes(path, text.as_bytes())
    }

    fn bytes(mut self, path: &str, bytes: &[u8]) -> Self {
        self.files.retain(|(p, _)| p != path);
        self.files.push((path.to_owned(), bytes.to_owned()));
        self
    }

    pub fn link(mut self, path: &str, to: &str) -> Self {
        self.links.retain(|(p, _)| p != path);
        self.links.push((path.to_owned(), to.to_owned()));
        self
    }

    /// There, and not to be read by an ordinary user.
    pub fn closed(mut self, path: &str) -> Self {
        self.closed.push(path.to_owned());
        self
    }

    pub fn service(mut self, name: &str) -> Self {
        self.services.get_or_insert_default().push(name.to_owned());
        self
    }

    pub fn services_unknown(mut self) -> Self {
        self.services = None;
        self
    }

    pub fn ports_unknown(mut self) -> Self {
        self.ports = None;
        self
    }

    pub fn updated(mut self, days_ago: Option<u64>) -> Self {
        self.updated_days_ago = days_ago;
        self
    }

    pub fn port(mut self, port: u16, address: &str, by: Option<&str>) -> Self {
        let started = (now_us() / SECOND).saturating_sub(UP_S);
        let holder = |name: &str| Holder {
            pid: u32::from(port),
            start_time: started,
            comm: name.to_owned(),
        };
        let address = address.parse().expect("an address");
        self.ports.get_or_insert_default().push(Listener {
            protocol: Protocol::Tcp,
            address,
            port,
            uid: 0,
            inode: 1 + u64::from(port),
            holders: by.map(holder).into_iter().collect(),
        });
        self
    }

    pub fn program(self, pid: u32, name: &str, exe: &str, terminal: u32, age_s: u64) -> Self {
        // SAFETY: sysconf has no preconditions.
        let per_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
        let start = (UP_S - age_s) * per_second;
        let stat = format!("{pid} ({name}) S 1 1 1 {terminal} -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 {start} 0 0\n");
        self.file(&format!("proc/{pid}/stat"), &stat)
            .link(&format!("proc/{pid}/exe"), exe)
    }

    pub fn mounts(self, lines: &[&str]) -> Self {
        self.file("proc/self/mountinfo", &(lines.join("\n") + "\n"))
    }

    pub fn plain_disk(self) -> Self {
        self.mounts(&["30 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw"])
            .link("sys/dev/block/259:2", "../../class/block/nvme0n1p2")
            .file("sys/class/block/nvme0n1p2/partition", "2\n")
    }

    pub fn encrypted_disk(self) -> Self {
        self.mounts(&["30 1 254:0 / / rw,relatime shared:1 - ext4 /dev/mapper/root rw"])
            .link("sys/dev/block/254:0", "../../class/block/dm-0")
            .file("sys/class/block/dm-0/dm/uuid", "CRYPT-LUKS2-0123-root\n")
            .file("sys/class/block/dm-0/dm/name", "root\n")
            .file("sys/class/block/dm-0/slaves/nvme0n1p2/partition", "2\n")
            .file("sys/class/block/nvme0n1p2/partition", "2\n")
    }

    pub fn secure_boot(self, on: bool) -> Self {
        self.bytes(SECURE_BOOT, &[6, 0, 0, 0, u8::from(on)])
    }

    pub fn build(&self, root: &Path) -> io::Result<()> {
        let parent = |path: &Path| path.parent().map_or(Ok(()), fs::create_dir_all);
        for (path, bytes) in &self.files {
            let path = root.join(path);
            parent(&path)?;
            fs::write(path, bytes)?;
        }
        for (path, to) in &self.links {
            let path = root.join(path);
            parent(&path)?;
            symlink(to, path)?;
        }
        let mut closed = self.closed.iter();
        closed.try_for_each(|p| fs::set_permissions(root.join(p), fs::Permissions::from_mode(0o000)))
    }

    pub fn checks(&self, root: &Path) -> Vec<Check> {
        let now_us = now_us();
        let update = |days: u64| Change {
            when: When::at(now_us - days * DAY),
            kind: changes::Kind::Package(PackageChange::Upgraded),
            name: "openssl".into(),
            before: None,
            after: None,
            role: None,
            touches: vec![],
            more: 0,
            with_packages: false,
            source: Source::PacmanLog,
        };
        let days = self.updated_days_ago.filter(|d| d * DAY < UPDATES_US);
        let unread = days
            .is_none()
            .then(|| "the package log begins after the start of this time".to_owned());
        assess(&Machine {
            packages: Changes {
                changes: days.map(update).into_iter().collect(),
                checked: vec![changes::Check {
                    subject: Subject::Packages,
                    unread,
                }],
                ..Changes::default()
            },
            now_us,
            ..self.machine(root)
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn guards(&self, root: &Path) -> Guards {
        guards_of(&self.machine(root))
    }

    fn machine<'a>(&self, root: &'a Path) -> Machine<'a> {
        Machine {
            root,
            home: Path::new("/home/alex"),
            now_us: now_us(),
            os: Os::read(root),
            container: crate::now::in_container(root),
            services: self
                .services
                .clone()
                .map(|s| s.into_iter().collect())
                .ok_or("no systemd or OpenRC to ask".into()),
            ports: self
                .ports
                .clone()
                .map(|listeners| Listeners {
                    listeners,
                    holders_error: None,
                })
                .ok_or("/proc/net could not be read".into()),
            packages: Changes::default(),
            runner: &NoPrograms,
        }
    }
}

pub fn desktop() -> Made {
    Made::on("arch", "", "Arch Linux")
        .encrypted_disk()
        .secure_boot(false)
        .file("etc/ufw/ufw.conf", "ENABLED=yes\nLOGLEVEL=low\n")
        .file("etc/default/ufw", "DEFAULT_INPUT_POLICY=\"DROP\"\n")
        .service("ufw.service")
        .port(1716, "::", Some("kdeconnectd"))
        .port(631, "127.0.0.1", Some("cupsd"))
        .program(910, "krita", "/tmp/.mount_kritaXy12/usr/bin/krita", 0, 3000)
        .program(911, "cargo-test", "/tmp/build/deps/cargo-test", 34816, 3000)
        .program(912, "kate", "/usr/bin/kate (deleted)", 0, 4000)
        .program(913, "plasmashell", "/usr/bin/plasmashell (deleted)", 0, 4000)
        .mounts(&[
            "30 1 254:0 / / rw,relatime shared:1 - ext4 /dev/mapper/root rw",
            "90 30 0:70 / /tmp/.mount_kritaXy12 ro,nosuid - fuse.krita.AppImage krita.AppImage ro",
        ])
        .file("var/lib/pacman/local/ALPM_DB_VERSION", "9\n")
}

pub fn server() -> Made {
    Made::on("ubuntu", "debian", "Ubuntu")
        .file(
            "etc/passwd",
            "root:x:0:0::/root:/bin/bash\nbackup-admin:x:0:0::/root:/bin/bash\nwww-data:x:33:33::/var/www:/usr/sbin/nologin\n\
             alex:x:1000:1000::/home/alex:/bin/bash\nsam:x:1001:1001::/home/sam:/bin/bash\n",
        )
        .file("etc/group", "root:x:0:\nsudo:x:27:alex\ndocker:x:970:alex,sam\nalex:x:1000:\nsam:x:1001:\n")
        .file("etc/ufw/ufw.conf", "ENABLED=no\n")
        .service("ufw.service")
        .service("ssh.service")
        .service("apparmor.service")
        .file("sys/module/apparmor/parameters/enabled", "Y\n")
        .file("etc/ssh/sshd_config", "Include /etc/ssh/sshd_config.d/*.conf\nKbdInteractiveAuthentication no\nUsePAM yes\n")
        .file("etc/ssh/sshd_config.d/50-cloud.conf", "PasswordAuthentication yes\nPermitRootLogin yes\n")
        .file("etc/ld.so.preload", "/usr/local/lib/libmonitoring-agent-with-a-long-name.so\n")
        .file("run/reboot-required", "")
        .file("run/reboot-required.pkgs", "linux-image-6.8.0-52-generic\nlibssl3\n")
        .program(2210, "worker", "/var/tmp/.cache/worker (deleted)", 0, 9000)
        .port(22, "0.0.0.0", Some("sshd"))
        .port(80, "0.0.0.0", Some("nginx"))
        .port(443, "0.0.0.0", Some("nginx"))
        .port(5432, "0.0.0.0", Some("docker-proxy"))
        .port(6379, "::", Some("redis-server"))
        .port(9090, "10.0.0.4", Some("prometheus"))
        .port(3306, "127.0.0.1", Some("mariadbd"))
        .secure_boot(true)
        .updated(Some(74))
}

pub fn unsure() -> Made {
    Made::on("void", "", "Void Linux")
        .services_unknown()
        .file("etc/ufw/ufw.conf", "ENABLED=yes\n")
        .file("etc/ssh/sshd_config", "PasswordAuthentication no\n")
        .closed("etc/ssh/sshd_config")
        .file(
            "proc/800/cmdline",
            "sshd: /usr/bin/sshd [listener] 0 of 10-100 startups",
        )
        .program(800, "sshd", "/usr/bin/sshd", 0, 9000)
        .mounts(&["30 1 0:32 / / rw,relatime shared:1 - zfs tank/root rw"])
        .port(22, "0.0.0.0", None)
        .port(8443, "0.0.0.0", None)
        .file("sys/firmware/efi/fw_platform_size", "64\n")
        .updated(None)
}

fn folder() -> PathBuf {
    std::env::temp_dir().join(format!("sysman-checks-{}", std::process::id()))
}

pub fn chosen() -> Option<Vec<Check>> {
    let none = || cfg!(any(test, feature = "test-support")).then(|| "server".to_owned());
    let made = match std::env::var("SYSMAN_DEV_CHECKS").ok().or_else(none)?.as_str() {
        "server" => server(),
        "unsure" => unsure(),
        _ => desktop(),
    };
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE_AT_A_TIME.lock();
    let root = folder();
    fs::remove_dir_all(&root).ok();
    let built = made.build(&root);
    let checks = made.checks(&root);
    fs::remove_dir_all(&root).ok();
    built.is_ok().then_some(checks)
}
