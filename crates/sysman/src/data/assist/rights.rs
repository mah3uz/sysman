/// Programs that give more rights, ask for a password, or have another program carry out what they are told.
const RAISE: &[&str] = &[
    "sudo",
    "sudo-rs",
    "sudoedit",
    "doas",
    "pkexec",
    "run0",
    "su",
    "runuser",
    "machinectl",
    "systemd-run",
    "passwd",
    "chsh",
    "chfn",
    "mount",
    "umount",
    "modprobe",
    "rmmod",
    "at",
    "batch",
];
/// They ask a service of the system, which may answer with a password window.
const ASK_SYSTEM: &[&str] = &[
    "systemctl",
    "busctl",
    "loginctl",
    "hostnamectl",
    "timedatectl",
    "localectl",
    "networkctl",
    "resolvectl",
    "udisksctl",
    "powerprofilesctl",
    "nmcli",
    "nmtui",
    "bluetoothctl",
    "firewall-cmd",
    "fwupdmgr",
    "pkcon",
    "pkcheck",
    "snap",
    "homectl",
    "bootctl",
];
/// Only root can install with these; some ask for the password themselves.
const PACKAGES: &[&str] = &[
    "apt",
    "apt-get",
    "aptitude",
    "dpkg",
    "dnf",
    "dnf5",
    "yum",
    "zypper",
    "rpm",
    "rpm-ostree",
    "pacman",
    "yay",
    "paru",
    "pamac",
    "apk",
    "xbps-install",
    "xbps-remove",
    "emerge",
    "nixos-rebuild",
];
const LOOKS: &[&str] = &[
    "status",
    "show",
    "cat",
    "is-active",
    "is-enabled",
    "is-failed",
    "list-units",
    "list-unit-files",
    "list-timers",
    "list-sockets",
    "list-dependencies",
];
const WITH_VALUE: &[&str] = &["-n", "-p", "-t", "-o"];
const READERS: &[&str] = &["head", "tail", "grep", "wc", "sort", "echo", "true"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rights {
    Own,
    /// It only reads the state of system services, for which nobody is asked a password.
    LooksAtSystem,
    /// It needs the administrator's rights or may ask for a password.
    More,
}

/// Which rights a command takes, going by its words. A guess on the safe side: also a quoted `sudo` counts. What slips
/// through runs without a way to more rights.
pub(super) fn needed(text: &str) -> Rights {
    let parts = parts(text);
    let looks = |part: &Vec<String>| {
        let program = name(&part[0]);
        program == "systemctl" && looks(part) || READERS.contains(&program)
    };
    let asks = |part: &Vec<String>| {
        let asks = part.iter().any(|word| ASK_SYSTEM.contains(&name(word)));
        asks && !part.iter().any(|word| word == "--user")
    };
    let raises = |word: &String| {
        [RAISE, PACKAGES].iter().any(|list| list.contains(&name(word)))
            || word == "--system"
            || word.contains("DBUS_SYSTEM_BUS_ADDRESS")
            || word.contains("system_bus_socket")
    };
    if parts.iter().flatten().any(raises) {
        Rights::More
    } else if !parts.iter().any(asks) {
        Rights::Own
    } else if !text.contains(['$', '`', '<', '>']) && parts.iter().all(looks) {
        Rights::LooksAtSystem
    } else {
        Rights::More
    }
}

fn looks(systemctl: &[String]) -> bool {
    let mut words = systemctl[1..].iter();
    while let Some(word) = words.next() {
        if WITH_VALUE.contains(&word.as_str()) {
            words.next();
        } else if !word.starts_with('-') {
            return LOOKS.contains(&word.as_str());
        }
    }
    true
}

pub(super) fn name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// The words of each simple command. Quotes only fall away, so what stands in them is looked at too.
pub(super) fn parts(text: &str) -> Vec<Vec<String>> {
    text.replace("\\\n", "")
        .replace(['\'', '"', '\\'], "")
        .split([';', '|', '&', '\n', '(', ')', '`', '{', '}', '<', '>'])
        .map(|part| part.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
        .filter(|part| !part.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_may_lead_to_a_password_is_left_to_the_user() {
        for text in [
            "sudo pacman -Syu",
            "/usr/bin/sudo ls",
            "ls; sudo ls",
            "ls\nsudo ls",
            "bash -c 'sudo ls'",
            "echo $(pkexec ls)",
            "su''do ls",
            "s\\udo ls",
            "su\\\ndo ls",
            "env A=1 run0 ls",
            "xargs sudo <list",
            "systemctl restart bluetooth",
            "systemctl --user restart a; systemctl restart b",
            "systemctl -n 5 restart bluetooth",
            "systemctl -n status restart bluetooth",
            "systemctl status a; nmcli con up b",
            "systemctl status a; python3 -c x",
            "systemctl status $(sh x)",
            "systemd-run --user sh x",
            "busctl call org.freedesktop.systemd1 / x y",
            "gdbus call --system x",
            "env -u DBUS_SYSTEM_BUS_ADDRESS x",
            "flatpak update --system",
            "apt install x",
            "machinectl shell .host",
        ] {
            assert_eq!(needed(text), Rights::More, "{text}");
        }
    }

    #[test]
    fn what_the_user_may_do_is_not_sent_to_a_terminal() {
        for text in [
            "systemctl --user restart pipewire",
            "rm -r ~/.cache/thumbnails",
            "kill 48213",
            "pactl set-sink-mute @DEFAULT_SINK@ 0",
            "flatpak update --user",
        ] {
            assert_eq!(needed(text), Rights::Own, "{text}");
        }
        for text in [
            "systemctl status bluetooth",
            "systemctl --failed",
            "systemctl -n 20 status 'a.service' | head -5",
            "systemctl show -p ActiveState a",
        ] {
            assert_eq!(needed(text), Rights::LooksAtSystem, "{text}");
        }
    }
}
