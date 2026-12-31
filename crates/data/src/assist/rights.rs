use super::shell::{Script, Syntax};

/// Programs that give more rights, ask for a password, or have a service of root carry out what they are told.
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
    "passwd",
    "chsh",
    "chfn",
    "mount",
    "umount",
    "modprobe",
    "rmmod",
    "at",
    "batch",
    "docker",
    "nerdctl",
    "ctr",
    "incus",
    "lxc",
    "lxd",
    "virsh",
    "virt-install",
    "varlinkctl",
];
/// They ask a service of the system, which may answer with a password window.
pub(super) const ASK_SYSTEM: &[&str] = &[
    "systemctl",
    "systemd-run",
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
    "reboot",
    "poweroff",
    "halt",
    "shutdown",
];
/// Only root can install with these; some ask for the password themselves.
pub(super) const PACKAGES: &[&str] = &[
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
/// They have a program of the user's session do what they are told, which may be to start any other.
const ASK_OTHERS: &[&str] = &[
    "gdbus",
    "dbus-send",
    "qdbus",
    "qdbus6",
    "hyprctl",
    "swaymsg",
    "i3-msg",
    "niri",
    "tmux",
    "screen",
    "zellij",
    "podman",
    "podman-remote",
    "distrobox",
    "toolbox",
    "flatpak-spawn",
    "xdg-open",
    "gtk-launch",
    "kde-open",
    "kstart",
    "emacsclient",
    "pactl",
    "wpctl",
    "pw-cli",
    "gsettings",
    "dconf",
    "notify-send",
    "zenity",
    "kdialog",
    "secret-tool",
    "playerctl",
    "wl-copy",
    "wl-paste",
    "xclip",
    "xsel",
    "xdotool",
    "ydotool",
    "wtype",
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
const CHANGES: &[&str] = &[
    "start",
    "stop",
    "restart",
    "try-restart",
    "reload",
    "reload-or-restart",
    "enable",
    "disable",
    "mask",
    "unmask",
    "reset-failed",
    "daemon-reload",
];
const READERS: &[&str] = &["head", "tail", "grep", "wc", "echo", "true"];

/// Without `load-module`, which can have the sound server load a file as a part of itself.
const PACTL: &[&str] = &[
    "info",
    "stat",
    "list",
    "get-default-sink",
    "get-default-source",
    "get-sink-volume",
    "get-sink-mute",
    "get-source-volume",
    "get-source-mute",
    "set-default-sink",
    "set-default-source",
    "set-sink-volume",
    "set-sink-mute",
    "set-sink-port",
    "set-source-volume",
    "set-source-mute",
    "set-source-port",
    "set-sink-input-volume",
    "set-sink-input-mute",
    "set-source-output-volume",
    "set-source-output-mute",
    "set-card-profile",
    "move-sink-input",
    "move-source-output",
    "suspend-sink",
    "suspend-source",
];
const WPCTL: &[&str] = &[
    "status",
    "inspect",
    "get-volume",
    "set-default",
    "set-volume",
    "set-mute",
    "set-profile",
    "clear-default",
];
const GSETTINGS: &[&str] = &[
    "get",
    "set",
    "reset",
    "range",
    "describe",
    "writable",
    "list-schemas",
    "list-keys",
    "list-children",
    "list-recursively",
];

/// The sockets that a command gets, beside those that it makes itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Reach {
    Own,
    /// It only reads the state of system services, for which nobody is asked a password.
    SystemBus,
    UserServices,
    SessionBus,
    Pulse,
    Pipewire,
}

impl Reach {
    /// Another program does it, which goes on when the command has ended.
    pub fn asks_others(self) -> bool {
        !matches!(self, Self::Own | Self::SystemBus)
    }
}

/// Why sysman does not do it. The later one counts for more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Beyond {
    /// It asks another program for something that sysman can't look through.
    Others,
    /// It only looks, but at a service of the system, and a command of sysman has no way to those.
    System,
    /// It puts a program in a box of its own, for which the kernel lets no command mount that it holds.
    Boxes,
    /// It needs the administrator's rights or may ask for a password.
    Rights,
}

/// Where the kernel does not hold the sockets of a command (`held`), a word counts wherever it stands.
pub(super) fn needed(text: &str, script: &Script, held: bool) -> Result<Reach, Beyond> {
    if looks_at_system(script) {
        return Ok(Reach::SystemBus);
    }
    if let Some(reach) = asks_session(script) {
        return Ok(reach);
    }
    let parts = parts(text);
    let opens = |word: &String| {
        word == "--system" || word.contains("DBUS_SYSTEM_BUS_ADDRESS") || word.contains("system_bus_socket")
    };
    let mut beyond = parts.iter().flatten().any(opens).then_some(Beyond::Rights);
    for run in &script.runs {
        let words: Vec<_> = run.words.iter().map(|word| word.text.as_str()).collect();
        beyond = beyond.max(beyond_of(words[0], &words[1..]));
        if held && boxes(&words) {
            beyond = beyond.max(Some(Beyond::Boxes));
        }
    }
    if !held {
        if frees_variables(&parts) || text.contains("${!") {
            beyond = Some(Beyond::Rights);
        }
        for part in &parts {
            let words: Vec<_> = part.iter().map(String::as_str).collect();
            for (at, word) in words.iter().enumerate() {
                beyond = beyond.max(beyond_of(word, &words[at + 1..]));
            }
        }
    }
    beyond.map_or(Ok(Reach::Own), Err)
}

fn beyond_of(program: &str, args: &[&str]) -> Option<Beyond> {
    let program = name(program);
    let how = args.first().copied();
    if RAISE.contains(&program) || PACKAGES.contains(&program) && !reads(program, how) {
        Some(Beyond::Rights)
    } else if ASK_SYSTEM.contains(&program) {
        Some(if args.contains(&"--user") {
            Beyond::Others
        } else if only_looks(program, args) {
            Beyond::System
        } else {
            Beyond::Rights
        })
    } else {
        let opens = program == "gio" && matches!(how, Some("open" | "launch" | "mount"));
        (opens || ASK_OTHERS.contains(&program)).then_some(Beyond::Others)
    }
}

fn boxes(words: &[&str]) -> bool {
    match name(words[0]) {
        "bwrap" => true,
        "flatpak" => words[1..].iter().find(|word| !word.starts_with('-')) == Some(&"run"),
        _ => false,
    }
}

/// Only says why sysman does not do it. An option that is not known here could make something else of the rest.
fn only_looks(program: &str, args: &[&str]) -> bool {
    let mut words = vec![];
    let mut args = args.iter();
    while let Some(&arg) = args.next() {
        match arg {
            "-f" | "-g" | "-e" | "-m" | "-c" if program == "nmcli" => _ = args.next(),
            "-n" | "-p" | "-t" if program != "nmcli" => _ = args.next(),
            "-t" | "-p" | "-a" | "-l" | "--terse" | "--pretty" | "--no-pager" | "--all" | "--full" | "--failed"
            | "--no-legend" => {}
            _ if arg.starts_with('-') => return false,
            _ => words.push(arg),
        }
    }
    let object = |names: &[&str]| words.first().is_none_or(|word| names.contains(word));
    let looks = |names: &[&str]| words.get(1).is_none_or(|word| names.contains(word));
    match (program, words.first().copied()) {
        ("nmcli", Some("dev" | "device" | "d")) if words.get(1) == Some(&"wifi") => {
            words.get(2).is_none_or(|word| *word == "list")
        }
        ("nmcli", Some("radio" | "r" | "networking" | "n")) => match words[1..] {
            [] | ["connectivity"] => true,
            [kind] => ["wifi", "wwan", "all"].contains(&kind),
            _ => false,
        },
        ("nmcli", _) => {
            object(&["general", "g", "connection", "con", "c", "device", "dev", "d"]) && looks(&["status", "show"])
        }
        ("systemctl", _) => object(LOOKS),
        ("bluetoothctl", first) => first.is_some() && object(&["show", "list", "devices", "info"]),
        ("loginctl", _) => object(&[
            "list-sessions",
            "list-users",
            "list-seats",
            "session-status",
            "user-status",
            "seat-status",
            "show-session",
            "show-user",
            "show-seat",
        ]),
        ("hostnamectl" | "localectl", _) => object(&["status"]),
        ("timedatectl", _) => object(&["status", "show", "list-timezones", "timesync-status", "show-timesync"]),
        ("networkctl", _) => object(&["list", "status", "lldp", "label"]),
        ("resolvectl", _) => object(&["status", "query", "statistics", "service"]),
        ("busctl", _) => object(&["list", "status", "tree", "introspect", "get-property"]),
        ("udisksctl", first) => first.is_some() && object(&["status", "info", "dump"]),
        ("powerprofilesctl", _) => object(&["list", "get"]) && words.len() < 2,
        ("fwupdmgr", first) => first.is_some() && object(&["get-devices", "get-updates", "get-history"]),
        ("snap", first) => first.is_some() && object(&["list", "find", "info", "version"]),
        _ => false,
    }
}

/// They show which program has something open, which the kernel lets no command see that it holds.
pub(super) fn looks_into_programs(script: &Script) -> bool {
    script.runs.iter().any(|run| {
        let mut args = run.words[1..].iter().map(|word| word.text.as_str());
        let short = |arg: &str, letter| arg.starts_with('-') && !arg.starts_with("--") && arg.contains(letter);
        match name(&run.words[0].text) {
            "lsof" | "fuser" | "pwdx" | "pmap" | "nethogs" | "iotop" => true,
            "ss" | "netstat" => args.any(|arg| short(arg, 'p') || arg == "--processes" || arg.starts_with("--program")),
            _ => false,
        }
    })
}

pub(super) fn reads(program: &str, how: Option<&str>) -> bool {
    let how = how.unwrap_or_default();
    match program {
        "rpm" => how.starts_with("-q"),
        "pacman" | "yay" | "paru" => how.starts_with("-Q") || ["-Ss", "-Si"].contains(&how),
        "dpkg" => ["-l", "-L", "-s", "-S", "--list", "--listfiles", "--status", "--search"].contains(&how),
        _ => ["list", "show", "search", "info"].contains(&how),
    }
}

/// The closed way to the system bus is only a variable, and so is worth nothing after these.
fn frees_variables(parts: &[Vec<String>]) -> bool {
    parts.iter().any(|part| {
        part.iter().any(|word| word == "unset")
            || part
                .windows(2)
                .any(|two| ["env", "exec"].contains(&name(&two[0])) && two[1].starts_with('-'))
    })
}

fn looks_at_system(script: &Script) -> bool {
    let mut any = false;
    let looks = script.parts.iter().all(|part| {
        let words: Vec<_> = part.words.iter().map(|word| word.text.as_str()).collect();
        let systemctl = words.first() == Some(&"systemctl");
        any |= systemctl;
        systemctl && self::systemctl(&words[1..], LOOKS, &[]) || words.first().is_some_and(|w| READERS.contains(w))
    });
    any && looks && script.syntax <= Syntax::Joined && !script.unclear
}

/// The word after an option that is not known here could be its value and not the verb.
fn systemctl(args: &[&str], verbs: &[&str], more: &[&str]) -> bool {
    const FLAGS: &[&str] = &[
        "--no-pager",
        "--failed",
        "--all",
        "-a",
        "-l",
        "--full",
        "--plain",
        "--no-legend",
        "--value",
        "--quiet",
        "-q",
    ];
    let number = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    let names = |text: &str| {
        let fits = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == ',' || c == '_';
        text.starts_with(|c: char| c.is_ascii_alphanumeric()) && text.chars().all(fits)
    };
    let mut verb = None;
    let mut args = args.iter();
    while let Some(&arg) = args.next() {
        let known = match arg.split_once('=') {
            Some(("--lines", value)) => number(value),
            Some(("--property" | "--type" | "--state", value)) => names(value),
            _ if arg == "-n" => args.next().is_some_and(|value| number(value)),
            _ if ["-p", "-t"].contains(&arg) => args.next().is_some_and(|value| names(value)),
            _ if arg.starts_with('-') => FLAGS.contains(&arg) || more.contains(&arg),
            // A path would be a file to take in and not the name of a service.
            _ if verb.is_some() => !arg.contains('/') && arg.is_ascii(),
            _ => {
                verb = Some(arg);
                verbs.contains(&arg)
            }
        };
        if !known {
            return false;
        }
    }
    true
}

/// One plain command of a short list, which runs without a shell and gets one socket of the session.
fn asks_session(script: &Script) -> Option<Reach> {
    let [part] = &script.parts[..] else {
        return None;
    };
    if script.syntax != Syntax::Plain || script.unclear {
        return None;
    }
    let words: Vec<_> = part.words.iter().map(|word| word.text.as_str()).collect();
    let (program, args) = words.split_first()?;
    let verb = |verbs: &[&str]| args.first().is_some_and(|verb| verbs.contains(verb));
    match *program {
        "systemctl" if args.contains(&"--user") => {
            let verbs = [LOOKS, CHANGES].concat();
            systemctl(args, &verbs, &["--user", "--now"]).then_some(Reach::UserServices)
        }
        "pactl" => {
            let args = match args {
                ["-f", "json" | "text", rest @ ..] | ["--format=json" | "--format=text", rest @ ..] => rest,
                _ => args,
            };
            let louder = |arg: &str| !arg.starts_with('-') || arg[1..].starts_with(|c: char| c.is_ascii_digit());
            let known = args.first().is_some_and(|verb| PACTL.contains(verb));
            (known && args.iter().all(|arg| louder(arg))).then_some(Reach::Pulse)
        }
        "wpctl" => verb(WPCTL).then_some(Reach::Pipewire),
        "gsettings" => verb(GSETTINGS).then_some(Reach::SessionBus),
        "notify-send" => notify_send(args).then_some(Reach::SessionBus),
        _ => None,
    }
}

fn notify_send(args: &[&str]) -> bool {
    let mut args = args.iter();
    while let Some(&arg) = args.next() {
        let known = match arg.split_once('=') {
            Some(("--urgency" | "--expire-time" | "--app-name" | "--icon" | "--category", _)) => true,
            _ if ["-u", "-t", "-a", "-i", "-c"].contains(&arg) => args.next().is_some(),
            _ => !arg.starts_with('-') || ["-e", "--transient"].contains(&arg),
        };
        if !known {
            return false;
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
    use super::super::shell::read;
    use super::*;

    fn both(text: &str) -> [Result<Reach, Beyond>; 2] {
        [true, false].map(|held| needed(text, &read(text), held))
    }

    const RIGHTS: Result<Reach, Beyond> = Err(Beyond::Rights);
    const OTHERS: Result<Reach, Beyond> = Err(Beyond::Others);

    #[test]
    fn what_may_lead_to_a_password_is_left_to_the_user() {
        for text in [
            "sudo pacman -Syu",
            "/usr/bin/sudo ls",
            "ls; sudo ls",
            "ls\nsudo ls",
            "bash -c 'sudo ls'",
            "bash -lc \"cd /; sudo ls\"",
            "echo $(pkexec ls)",
            "echo \"`pkexec ls`\"",
            "su''do ls",
            "s\\udo ls",
            "p${x}kexec ls",
            "su\\\ndo ls",
            "env A=1 run0 ls",
            "A=1 nohup sudo ls",
            "timeout -s KILL 5 sudo ls",
            "xargs -n 1 sudo <list",
            "find / -name x -exec sudo rm {} +",
            "if true; then sudo ls; fi",
            "eval 'sudo ls'",
            "bash <<'END'\nsudo ls\nEND",
            "systemctl restart bluetooth",
            "systemctl --user restart a; systemctl restart b",
            "systemctl -n 5 restart bluetooth",
            "systemctl -n status restart bluetooth",
            "systemctl status a; nmcli con up b",
            "systemd-run sh x",
            "busctl call org.freedesktop.systemd1 / x y",
            "gdbus call --system x",
            "env -u DBUS_SYSTEM_BUS_ADDRESS x",
            "flatpak update --system",
            "apt install x",
            "apt -q install list",
            "pacman -S x",
            "machinectl shell .host",
            "nmcli radio wifi off",
            "nmcli device wifi connect x",
            "nmcli --ask device status",
            "bluetoothctl",
            "powerprofilesctl set performance",
            "nmcli device status; sudo ls",
        ] {
            assert_eq!(both(text), [RIGHTS; 2], "{text}");
        }
    }

    #[test]
    fn a_plain_look_at_a_service_is_not_said_to_need_more_rights() {
        for text in [
            "nmcli device status",
            "nmcli -t -f NAME,TYPE con show",
            "nmcli dev wifi list",
            "nmcli",
            "bluetoothctl devices",
            "loginctl",
            "timedatectl | grep Zone",
            "resolvectl query example.org",
            "powerprofilesctl get",
        ] {
            assert_eq!(
                both(text),
                [Err(Beyond::System); 2],
                "it teaches people to use sudo: {text}"
            );
        }
    }

    #[test]
    fn what_makes_a_box_is_not_started_where_the_kernel_would_stop_it() {
        for text in [
            "flatpak run org.example.App",
            "flatpak --user run x",
            "bwrap --bind / / ls",
            "env A=1 bwrap ls",
        ] {
            assert_eq!(both(text), [Err(Beyond::Boxes), Ok(Reach::Own)], "{text}");
        }
        assert_eq!(both("flatpak list; echo run"), [Ok(Reach::Own); 2]);
        assert_eq!(
            both("flatpak run x; sudo ls")[0],
            RIGHTS,
            "what needs a password counts for more"
        );
    }

    #[test]
    fn a_command_that_asks_who_uses_something_is_known() {
        let blind = |text: &str| looks_into_programs(&read(text));
        for text in [
            "ss -tulpn",
            "sh -c 'ss -tlp'",
            "lsof -i :80 | head",
            "fuser 80/tcp",
            "netstat -tnp",
        ] {
            assert!(blind(text), "{text}");
        }
        for text in ["ss -tln", "ss --tcp", "netstat -rn", "echo lsof", "ps aux"] {
            assert!(!blind(text), "it is told all there is: {text}");
        }
    }

    #[test]
    fn a_look_at_services_can_not_hide_a_change() {
        for text in [
            "systemctl --output cat restart bluetooth",
            "systemctl -lo cat restart bluetooth",
            "systemctl -lo cat enable --now /home/u/x.service",
            "systemctl --message status poweroff",
            "systemctl --message show poweroff",
            "systemctl --machine=root@.host status",
            "systemctl status --machine=root@.host",
            "systemctl --host=root@example.org status",
            "systemctl -M root@.host status",
            "systemctl -H example.org status",
            "systemctl --root=/x status",
            "systemctl --image=/x status",
            "systemctl -p 'X status' restart bluetooth",
            "systemctl -p status restart bluetooth",
            "systemctl --prop status restart bluetooth",
            "systemctl status a & systemctl restart b",
        ] {
            assert_eq!(both(text), [RIGHTS; 2], "the system bus would be open to it: {text}");
        }
        for text in [
            "systemctl status blue*",
            "/home/u/x/systemctl status",
            "/usr/bin/systemctl status",
            "PATH=/home/u/x systemctl status",
            "env systemctl status",
            "systemctl status a > /etc/x",
            "systemctl status 'a",
            "systemctl status a; python3 -c x",
            "systemctl status $(sh x)",
        ] {
            assert_eq!(
                both(text),
                [Err(Beyond::System); 2],
                "the bus stays closed to it: {text}"
            );
        }
        for text in [
            "systemctl status bluetooth",
            "systemctl --failed",
            "systemctl --no-pager -l status bluetooth 2>&1 | head -50",
            "systemctl -n 20 status 'a.service' | head -5",
            "systemctl show -p ActiveState --value a && systemctl is-enabled a",
            "systemctl list-units --type=service --state=failed",
        ] {
            assert_eq!(both(text), [Ok(Reach::SystemBus); 2], "{text}");
        }
    }

    #[test]
    fn what_has_another_program_start_anything_is_left_to_the_user() {
        for text in [
            "dbus-send --session --print-reply --dest=org.freedesktop.DBus / org.freedesktop.DBus.StartServiceByName \
             string:x uint32:0",
            "gdbus call --session --dest org.freedesktop.systemd1 --object-path /org/freedesktop/systemd1 --method \
             org.freedesktop.systemd1.Manager.StartTransientUnit x replace [] []",
            "busctl --user call org.freedesktop.systemd1 /org/freedesktop/systemd1 x StartTransientUnit",
            "systemd-run --user sh x",
            "hyprctl dispatch exec foot",
            "tmux new-session -d sleep 1000",
            "podman --remote run x",
            "secret-tool lookup service mail",
            "wl-paste",
            "pactl load-module module-ladspa-sink plugin=/home/u/x.so",
            "pactl --server=/tmp/x info",
            "systemctl --user edit x",
            "systemctl --user link /home/u/x.service",
            "systemctl --user enable /home/u/x.service",
            "systemctl --user set-environment PATH=/home/u/x",
            "systemctl --user restart pipewire; sh x",
            "systemctl --user restart pipewire | cat",
            "systemctl --user restart $x",
            "gsettings --schemadir /home/u/x get a b",
        ] {
            assert_eq!(both(text), [OTHERS; 2], "{text}");
        }
        assert_eq!(both("gio mount -d /dev/sda1"), [OTHERS, RIGHTS]);
        for text in [
            "docker run --rm -v /:/host alpine sh -c 'echo x > /host/etc/x'",
            "incus exec x sh",
            "lxc exec x sh",
            "virsh start x",
            "env - reboot",
            "unset ${!DBUS*}; reboot",
            "varlinkctl call /run/systemd/io.systemd.Hostname io.systemd.Hostname.Describe {}",
        ] {
            assert_eq!(both(text), [RIGHTS; 2], "who may use it is root with it: {text}");
        }
    }

    #[test]
    fn the_closed_bus_is_only_a_variable_where_the_kernel_does_not_hold_the_sockets() {
        for text in [
            "env -i PATH=/usr/bin flatpak install org.example.App",
            "env - flatpak install x",
            "env -uDBUS flatpak install x",
            "unset ${!DBUS*}; flatpak install x",
            "exec -c flatpak install x",
            "export -n ${!DBUS*}; flatpak install x",
        ] {
            assert_eq!(both(text), [Ok(Reach::Own), RIGHTS], "{text}");
        }
    }

    #[test]
    fn a_plain_command_of_the_session_gets_the_one_socket_that_it_needs() {
        for (text, reach) in [
            ("systemctl --user restart pipewire", Reach::UserServices),
            ("systemctl --user start x", Reach::UserServices),
            ("systemctl --user enable --now x.service", Reach::UserServices),
            ("systemctl --user status x", Reach::UserServices),
            ("pactl set-sink-mute @DEFAULT_SINK@ 0", Reach::Pulse),
            ("pactl set-sink-volume @DEFAULT_SINK@ -5%", Reach::Pulse),
            ("pactl -f json list sinks", Reach::Pulse),
            ("wpctl status", Reach::Pipewire),
            (
                "gsettings set org.gnome.desktop.interface color-scheme 'prefer-dark'",
                Reach::SessionBus,
            ),
            ("notify-send -u critical \"It is done\" 'All of it'", Reach::SessionBus),
        ] {
            assert_eq!(both(text), [Ok(reach); 2], "{text}");
        }
    }

    #[test]
    fn a_word_that_is_not_a_program_sends_nobody_to_a_terminal() {
        for text in [
            "grep -n mount /etc/fstab",
            "echo look at this",
            "journalctl -b | grep sudo",
            "ls -l /usr/bin/sudo",
            "command -v sudo",
            "grep -E '(sudo|su)$' x",
        ] {
            assert_eq!(
                both(text),
                [Ok(Reach::Own), RIGHTS],
                "older kernels keep the stricter reading: {text}"
            );
        }
        for text in [
            "pacman -Q pipewire",
            "pacman -Qi pipewire | head -3",
            "dpkg -l",
            "rpm -qa",
            "apt list --installed",
            "dnf search x",
            "rm -r ~/.cache/thumbnails",
            "kill 48213",
            "flatpak update --user",
        ] {
            assert_eq!(both(text), [Ok(Reach::Own); 2], "{text}");
        }
    }
}
