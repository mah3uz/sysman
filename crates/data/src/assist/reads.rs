use super::shell::{Part, Script, Word};

/// Whatever they are given, they only show something, or change only the shell that they run in.
const SHOW: &str = ": [ acpi apropos arch atq b2sum base32 base64 basename bc blkid break bzcat cal case cat cd cksum clinfo cmp \
    column comm continue cut declare desktop-file-validate df diff dig dirname dirs disown dpkg-query du echo \
    eglinfo egrep env exec exit expac expand export expr factor false fc-conflist fc-list fc-match fc-pattern \
    fc-query fc-scan fgrep findmnt fmt fold for free getcap getent getfacl getfattr getopts glxinfo grep groups hash \
    head help hexdump host hostid id iostat ipcs iwgetid jobs join jq kreadconfig5 kreadconfig6 last lastlog ldd let \
    local locale locate lpstat ls lsattr lsblk lscpu lsipc lslocks lslogins lsmem lsmod lsns lsof lspci lsusb md5sum \
    modinfo mpstat namei netstat nl nproc nslookup numfmt od pacman-conf pactree paste pgrep pidof \
    pidstat ping ping6 popd printenv printf ps pstree pushd pw-dump pwd pwdx read readelf readlink readonly realpath \
    return rev select seq sha1sum sha224sum sha256sum sha384sum sha512sum shift size sleep stat strings systemd-cgls \
    systemd-delta systemd-detect-virt systemd-path tac tail test tput tr tracepath traceroute true tty type typeset \
    ulimit umask uname unexpand unset uptime users vainfo vdpauinfo vmstat w wait wayland-info wc whatis whereis \
    which who whoami whois xbps-query xdg-user-dir xdpyinfo xzcat zcat zgrep zipinfo";

/// With another value, a program that only looks starts another one or takes a part of itself from elsewhere.
const STEERS: &str = "PATH HOME PAGER EDITOR VISUAL BROWSER LESS PRELOAD OPTIONS _OPTS MANOPT EXEC COMMAND MODULE PLUGIN NULLCMD \
    ZDOTDIR PROMPT SSL GCONV PYTHON PERL RUBY NODE ALIASES";

/// Whether all that a command does is to look. What can't be followed is not.
pub(super) fn only_looks(script: &Script) -> bool {
    let steers = script.sets.iter().any(|(name, value)| steers(name, value));
    !script.unclear && !steers && script.writes.is_empty() && script.runs.iter().all(|run| looks(run, script))
}

fn steers(name: &str, value: &Word) -> bool {
    let name = name.to_ascii_uppercase();
    let plain = name.contains("PAGER") && !value.open && ["", "cat"].contains(&value.text.as_str());
    let known = among("ENV SHELL PS4 FUNCTIONS COMMANDS", name.as_str());
    let starts = ["LD_", "GIT_", "BASH"].iter().any(|start| name.starts_with(start));
    !plain && (known || starts || STEERS.split(' ').any(|part| name.contains(part)))
}

fn looks(run: &Part, script: &Script) -> bool {
    let program = run.program();
    let words = &run.words[1..];
    let args: Vec<_> = words.iter().map(|word| word.text.as_str()).collect();
    // In zsh a command can stand in such brackets right after a test.
    if args.contains(&"{") {
        return false;
    }
    if program == "[[" {
        return args.iter().position(|arg| *arg == "]]") == args.len().checked_sub(1);
    }
    if program == "[" && args.last() != Some(&"]") {
        return false;
    }
    if among(SHOW, program) || !program.contains('/') && !program.is_empty() && is_about_itself(&args) {
        return true;
    }
    let hides = |word: &Word| {
        let option = word.text.starts_with('-') && !word.text.contains('=');
        word.open && (option || !script.is_tame(word)) || word.glob && word.text.starts_with(['*', '?', '['])
    };
    if run.given || words.iter().any(hides) && !among("find fd fdfind", program) {
        return false;
    }
    match program {
        "awk" | "gawk" | "mawk" | "nawk" => awk(words),
        "sed" => sed(words),
        "find" => !words.iter().any(|word| hides(word) && !word.glob) && finds(&args),
        "fd" | "fdfind" => !words.iter().any(|word| hides(word) && !word.glob) && fd(&args),
        "git" => git(&args),
        "curl" => curl(&args),
        "gh" => gh(&args),
        "ip" => ip(&args),
        "tar" | "bsdtar" => tar(&args),
        _ => shows(program, &args) || options(program, &args) || state(program, &args) || packages(program, &args),
    }
}

fn is_about_itself(args: &[&str]) -> bool {
    matches!(args, ["--version" | "--help"])
}

fn among(words: &str, word: &str) -> bool {
    !word.is_empty() && words.split(' ').any(|one| one == word)
}

/// What is left without the options, or `None` when one is not known here: it could make something else of the rest.
fn only<'a>(args: &[&'a str], flags: &str, valued: &str) -> Option<Vec<&'a str>> {
    let mut left = vec![];
    let mut args = args.iter();
    while let Some(&arg) = args.next() {
        if arg == "--" {
            left.extend(args.by_ref());
        } else if among(flags, arg) {
            continue;
        } else if among(valued, arg) {
            args.next()?;
        } else if arg.starts_with("--") {
            let name = arg.split_once('=')?.0;
            if !among(valued, name) && !among(flags, name) {
                return None;
            }
        } else if arg.len() > 1 && arg.starts_with('-') {
            for (at, letter) in arg.char_indices().skip(1) {
                let option = format!("-{letter}");
                if among(valued, option.as_str()) {
                    if at + letter.len_utf8() == arg.len() {
                        args.next()?;
                    }
                    break;
                }
                if !among(flags, option.as_str()) {
                    return None;
                }
            }
        } else {
            left.push(arg);
        }
    }
    Some(left)
}

/// Whether one of these options is there. A long one can be cut short.
fn has(args: &[&str], letters: &str, long: &str) -> bool {
    args.iter().any(|arg| match arg.strip_prefix("--") {
        Some("") => false,
        Some(name) => {
            let name = name.split_once('=').map_or(name, |(name, _)| name);
            long.split(' ').any(|option| option.starts_with(name))
        }
        None => arg.starts_with('-') && arg.contains(|c| letters.contains(c)),
    })
}

/// Programs that look, as long as none of a few options is there.
fn shows(program: &str, args: &[&str]) -> bool {
    !match program {
        "sort" => has(args, "o", "output compress-program"),
        "file" => has(args, "C", "compile"),
        "tree" => has(args, "oR", ""),
        "rg" => args.iter().any(|arg| *arg == "--pre" || arg.starts_with("--pre=") || arg.starts_with("--hostname-bin")),
        "journalctl" => {
            let args: Vec<_> = args.iter().copied().filter(|arg| !arg.starts_with("--cursor=") && *arg != "--cursor").collect();
            let changes = "vacuum-size vacuum-time vacuum-files rotate flush sync relinquish-var \
                smart-relinquish-var setup-keys update-catalog cursor-file";
            has(&args, "", changes)
        }
        "dmesg" => has(
            args,
            "CcDEn",
            "clear read-clear console-on console-off console-level",
        ),
        "ss" => has(args, "KD", "kill diag"),
        "nm" | "objdump" => has(args, "", "plugin"),
        "sensors" => has(args, "s", "set"),
        "yq" => has(args, "is", "inplace in-place split-exp"),
        "man" => has(args, "PHC", "pager html browser config-file"),
        "inxi" => has(args, "U", "update output-file export"),
        "pkgfile" => has(args, "u", "update"),
        "lsinitcpio" => has(args, "x", "extract"),
        "top" => !has(args, "b", ""),
        "pw-top" => !has(args, "b", "batch-mode"),
        "sysmanctl" => {
            let first = args.iter().find(|arg| !arg.starts_with('-'));
            first.is_some_and(|word| among("agent first", word))
        }
        _ => true,
    }
}

/// Programs of which only these options are known to look.
fn options(program: &str, args: &[&str]) -> bool {
    let first = args.first().copied().unwrap_or_default();
    let alone = |flags: &str, valued: &str| only(args, flags, valued).is_some_and(|left| left.is_empty());
    let at_most = |most, flags: &str, valued: &str| only(args, flags, valued).is_some_and(|left| left.len() <= most);
    match program {
        "uniq" => at_most(1, "-c -d -D -i -u -z --count", "-f -s -w"),
        "xxd" => at_most(1, "-a -b -e -i -p -u", "-c -g -l -o -s -n"),
        "date" => {
            let args: Vec<_> = args.iter().copied().filter(|arg| !arg.starts_with("-I")).collect();
            let flags = "-u -R --utc --iso-8601 --rfc-3339 --rfc-email";
            only(&args, flags, "-d -r --date --reference")
                .is_some_and(|left| left.iter().all(|word| word.starts_with('+')))
        }
        "hostname" => alone("-f -s -i -I -d -A --fqdn --short", ""),
        "sysctl" => {
            let flags = "-a -A -n -N -e -q --all --values --names";
            only(args, flags, "-r --pattern").is_some_and(|left| !left.iter().any(|word| word.contains('=')))
        }
        "nvidia-smi" => args.iter().all(|arg| arg.starts_with("--query-")) || {
            let args: Vec<_> = args.iter().copied().filter(|arg| !arg.starts_with("--query-")).collect();
            let flags = "-q -L --query --list-gpus";
            only(&args, flags, "-i -d -l --id --display --format --loop")
                .is_some_and(|left| left.is_empty())
        },
        "ethtool" => {
            let shows = "-i -S -k -g -a -c -l -T -m -x -P -u -n";
            args.len() <= 2 && (!first.starts_with('-') && args.len() == 1 || among(shows, first))
        }
        "mount" => alone("-l", ""),
        "swapon" => !args.is_empty() && alone("-s --show --summary --noheadings --bytes", ""),
        "zramctl" => alone("-n --noheadings --raw --output-all -b --bytes", "-o --output"),
        "losetup" => alone("-a -l --all --list -n", "-O --output"),
        "efibootmgr" => alone("-v --verbose", ""),
        "ldconfig" => first == "-p" && args.len() == 1,
        "crontab" => first == "-l" && args.len() == 1,
        "kill" => among("-0 -l", first),
        "set" => args.iter().all(|arg| {
            *arg == "pipefail" || arg.starts_with(['-', '+']) && arg[1..].chars().all(|c| "euxo".contains(c))
        }),
        "stty" => args.len() < 2 && ["", "-a", "size", "speed"].contains(&first),
        "checkupdates" | "iwconfig" => args.is_empty(),
        "ifconfig" => args.len() < 2,
        "arp" | "route" => alone("-a -n -e", ""),
        "iw" => matches!(
            args,
            ["dev" | "list" | "phy"] | ["dev", _, "link" | "info"] | ["dev", _, "station", "dump"] | ["reg", "get"]
        ),
        "upower" => alone("-e -d -w --enumerate --dump --wakeups", "-i --show-info"),
        "smartctl" => {
            let flags = "-a -i -x -H -A -c --all --xall --info --health --attributes --scan";
            at_most(1, flags, "-l -d -n --log --device")
        }
        "dmidecode" => alone("-q", "-t -s --type --string"),
        "lshw" => alone("-short -businfo -sanitize -json -numeric", "-C -c -class"),
        "aplay" | "arecord" => !args.is_empty() && alone("-l -L --list-devices --list-pcms", ""),
        "pw-link" => !args.is_empty() && alone("-l -i -o -I -v -t", ""),
        "pw-metadata" => alone("", "-n --name"),
        "xrandr" => {
            let flags = "-q --query --verbose --current --prop --listmonitors --listproviders --listactivemonitors";
            alone(flags, "")
        }
        "wlr-randr" => alone("--json", ""),
        "kscreen-doctor" => alone("-o -j --outputs --json", ""),
        "vulkaninfo" => alone("--summary", ""),
        "setxkbmap" => !args.is_empty() && alone("-query -print", ""),
        "systemd-inhibit" | "systemd-tmpfiles" => args.len() == 1 && among("--list --cat-config", first),
        "update-alternatives" | "alternatives" => {
            among("--display --list --query --get-selections", first)
        }
        "mokutil" => among("--sb-state --list-enrolled", first),
        "unzip" => among("-l -v -Z", first),
        "gzip" | "xz" | "zstd" => {
            among("-l -dc -cd --list", first) && !args[1..].iter().any(|arg| arg.starts_with('-'))
        }
        "7z" => first == "l",
        _ => false,
    }
}

const SHARED: &str = "--no-pager --no-legend --all -a -l --full --json -j -q --quiet --user --system --value --list";

/// Programs of which a word says what to show.
fn state(program: &str, args: &[&str]) -> bool {
    let verb = |verbs: &str, flags: &str, valued: &str| {
        only(args, flags, valued).and_then(|left| left.first().copied()).is_some_and(|word| among(verbs, word))
    };
    // Without a word they show the most usual.
    let or_none = |verbs: &str, flags: &str, valued: &str| {
        only(args, flags, valued).is_some_and(|left| left.first().is_none_or(|word| among(verbs, word)))
    };
    match program {
        "systemctl" => {
            let flags = "--no-pager --failed --all -a -l --full --plain --no-legend --value --quiet -q --user \
                --system --reverse --recursive -r --after --before --no-ask-password";
            let valued = "-n --lines -p -P --property -t --type --state -o --output";
            let verbs = "status show cat help is-active is-enabled is-failed is-system-running get-default \
                list-units list-unit-files list-timers list-sockets list-paths list-jobs list-automounts \
                list-dependencies";
            or_none(verbs, flags, valued)
        }
        "coredumpctl" => {
            let flags = "-1 -r --reverse --no-pager --no-legend -q --all";
            or_none("list info", flags, "-n -F -S -U --since --until --field")
        }
        "systemd-analyze" => {
            let verbs = "time blame critical-chain verify security cat-config calendar timespan timestamp \
                unit-files unit-paths dump plot dot syscall-filter exit-status condition";
            or_none(verbs, SHARED, "--fuzz --iterations --base-time --from-pattern --to-pattern")
        }
        "bootctl" => or_none("status list is-installed", SHARED, ""),
        "loginctl" => {
            let verbs = "list-sessions list-users list-seats session-status user-status seat-status show-session \
                show-user show-seat";
            or_none(verbs, SHARED, "-p --property -n --lines")
        }
        "hostnamectl" | "localectl" => {
            or_none("status list-locales list-keymaps list-x11-keymap-layouts", SHARED, "")
        }
        "timedatectl" => {
            let verbs = "status show list-timezones timesync-status show-timesync";
            or_none(verbs, SHARED, "-p --property")
        }
        "networkctl" => or_none("list status lldp label cat", SHARED, "-n --lines"),
        "resolvectl" => {
            let set = args.len() > 1 && among("dns domain dnssec llmnr mdns default-route", args[0]);
            let verbs = "status query statistics service dns domain dnssec llmnr mdns";
            !set && or_none(verbs, SHARED, "-i --interface -t --type")
        }
        "busctl" => {
            or_none("list status tree introspect get-property", SHARED, "")
        }
        "udisksctl" => verb("status info dump", "", "-b -d -p"),
        "powerprofilesctl" => matches!(args, [] | ["list" | "get"]),
        "fwupdmgr" => verb("get-devices get-updates get-history get-topology", SHARED, ""),
        "bluetoothctl" => verb("show list devices info", "", "--timeout"),
        "nmcli" => nmcli(args),
        "pactl" => {
            let verbs = "info stat list get-default-sink get-default-source get-sink-volume get-sink-mute \
                get-source-volume get-source-mute";
            verb(verbs, "", "-f --format")
        }
        "wpctl" => verb("status inspect get-volume", "-n -k -r -a --nick --name", ""),
        "pw-cli" => verb("info i ls list-objects", "", ""),
        "amixer" => {
            let verbs = "info contents scontents controls scontrols sget cget get";
            or_none(verbs, "-M", "-c -D")
        }
        "gsettings" => args.first().is_some_and(|word| {
            among("get range describe writable", word) || word.starts_with("list-")
        }),
        "dconf" => args.first().is_some_and(|word| among("read list dump", word)),
        "gnome-extensions" => verb("list info show", "--enabled --disabled -d --details", ""),
        "hyprctl" => {
            let verbs = "activewindow activeworkspace animations binds clients configerrors cursorpos \
                decorations descriptions devices getoption globalshortcuts instances layers layouts monitors \
                rollinglog splash submap systeminfo version workspacerules workspaces";
            verb(verbs, "-j -f", "-i --instance")
        }
        "swaymsg" | "i3-msg" => matches!(args, [.., "-t", what] if what.starts_with("get_") && args.len() < 4),
        "niri" => {
            let verbs = "outputs workspaces windows layers version focused-window focused-output keyboard-layouts";
            args.first() == Some(&"msg")
                && only(&args[1..], SHARED, "").is_some_and(|left| left.len() == 1 && among(verbs, left[0]))
        }
        "xinput" => or_none("list list-props", "--list", ""),
        "xdg-mime" => args.first() == Some(&"query"),
        "xdg-settings" => args.first().is_some_and(|word| among("get check", word)),
        "gio" => match args {
            ["mime", _] => true,
            _ => verb("info list cat tree", "-l -h -d --long --hidden", "-a"),
        },
        "brightnessctl" => or_none("info i get g max m", "-m -l", "-d -c"),
        "rfkill" => or_none("list", "", ""),
        "dkms" => args.first() == Some(&"status"),
        "cpupower" => args.first().is_some_and(|word| among("frequency-info idle-info info", word)),
        "zpool" | "zfs" => args.first().is_some_and(|word| among("list status get", word)),
        "btrfs" => {
            let what = matches!(
                args,
                ["filesystem" | "fi", "show" | "usage" | "df" | "du", ..]
                    | ["subvolume", "list" | "show", ..]
                    | ["device", "stats" | "usage", ..]
                    | ["scrub", "status", ..]
            );
            what && !has(args, "z", "reset")
        }
        "docker" | "podman" => {
            let flags = "-a --all -q --quiet --no-trunc --no-stream -s --timestamps --details";
            let valued = "-f -n --filter --tail --since --until --format";
            only(args, flags, valued).is_some_and(|left| {
                matches!(
                    left[..],
                    ["ps" | "images" | "logs" | "info" | "version" | "stats" | "top" | "port" | "diff" | "history", ..]
                        | ["image" | "container" | "network" | "volume" | "compose", "ls"]
                        | ["compose", "ps" | "logs", ..]
                        | ["system", "df"]
                )
            })
        }
        _ => false,
    }
}

fn nmcli(args: &[&str]) -> bool {
    let flags = "-t -p --terse --pretty --active";
    let valued = "-f -g -e -m -c --fields --get-values --mode --colors";
    only(args, flags, valued).is_some_and(|left| {
        matches!(
            left[..],
            [] | ["general" | "g" | "connection" | "con" | "c" | "device" | "dev" | "d" | "radio" | "r" | "networking" | "n"]
                | ["general" | "g", "status"]
                | ["connection" | "con" | "c" | "device" | "dev" | "d", "show" | "status", ..]
                | ["device" | "dev" | "d", "wifi"]
                | ["device" | "dev" | "d", "wifi", "list", ..]
                | ["radio" | "r", "wifi" | "wwan" | "all"]
                | ["networking" | "n", "connectivity"]
        )
    })
}

fn packages(program: &str, args: &[&str]) -> bool {
    let first = args.first().copied().unwrap_or_default();
    let verb = |verbs: &str, flags: &str, valued: &str| {
        only(args, flags, valued).and_then(|left| left.first().copied()).is_some_and(|word| among(verbs, word))
    };
    match program {
        "pacman" | "yay" | "paru" => pacman(args),
        "dpkg" => {
            let shows = "-l -L -s -S -V --list --listfiles --status --search --verify";
            (among(shows, first) || among("--print-architecture --audit", first))
                && !args[1..].iter().any(|arg| arg.starts_with('-'))
        }
        "apt" | "apt-get" | "apt-cache" => {
            let verbs = "list show search policy depends rdepends madison showpkg stats pkgnames";
            let flags = "-a -i -n --installed --upgradable --all-versions --names-only --manual-installed";
            verb(verbs, flags, "")
        }
        "apt-mark" => first.starts_with("show"),
        "dnf" | "dnf5" | "yum" => {
            let verbs = "list info search repolist repoquery provides check-update whatprovides";
            let flags = "-q -C --installed --available --updates --upgrades --all --enabled --requires -l";
            verb(verbs, flags, "--whatrequires --whatprovides")
                || matches!(args, ["history"] | ["history", "list" | "info", ..])
        }
        "zypper" => {
            let verbs = "search se info if list-updates lu repos lr packages pa patches services";
            verb(verbs, "-i -s -d -u --installed-only --details", "-r --repo")
        }
        "rpm" => {
            let letters = |arg: &str| arg.starts_with('-') && arg[1..].chars().all(|c| "qailfpcdRv".contains(c));
            let long = "--all --info --list --requires --provides --changelog --scripts --last --file \
                --whatprovides --whatrequires --queryformat --qf --conflicts --query --state";
            (first.starts_with("-q") || first == "--query")
                && args.iter().all(|arg| {
                    let name = arg.split_once('=').map_or(*arg, |(name, _)| name);
                    !arg.contains("%(") && (!arg.starts_with('-') || letters(arg) || long.contains(&name))
                })
        }
        "apk" => verb("info list search policy stats", "-v -a -I -L -e -W -u", ""),
        "flatpak" => {
            let verbs = "list info search remotes ps history remote-ls remote-info";
            let flags = "--user --system --app --runtime -a -d -m -M -r --all --show-details --show-metadata \
                --show-permissions --show-ref --updates";
            verb(verbs, flags, "--columns --arch --installation")
        }
        "snap" => verb("list find info version connections changes services", "--all", ""),
        "pip" | "pip3" => verb("list show freeze check", "--outdated --user -o", "--format"),
        "npm" => verb("ls list view info", "-g --global --all --json", "--depth"),
        _ => false,
    }
}

/// Its letters count wherever they stand, so they are looked at together.
fn pacman(args: &[&str]) -> bool {
    let mut letters = String::new();
    for arg in args {
        match arg.strip_prefix("--") {
            Some(name) => {
                let known = [
                    "", "query", "info", "list", "owns", "search", "explicit", "deps", "native", "foreign", "unrequired",
                    "upgrades", "check", "groups", "quiet", "file", "files", "color", "regex", "verbose", "noconfirm",
                ];
                if !known.contains(&name) && !name.starts_with("color=") {
                    return false;
                }
                letters.extend(match name {
                    "query" => Some('Q'),
                    "files" => Some('F'),
                    _ => None,
                });
            }
            None => letters.extend(arg.strip_prefix('-').unwrap_or_default().chars()),
        }
    }
    let of = |all: &str| letters.chars().all(|c| all.contains(c));
    if letters.contains('Q') {
        of("Qacdegiklmnopqstuv")
    } else if letters.contains('F') {
        of("Floqvx")
    } else if letters.contains('S') {
        letters.contains(['s', 'i', 'l', 'g']) && of("Ssilgqva")
    } else {
        !letters.is_empty() && (of("Tq") || of("V"))
    }
}

fn finds(args: &[&str]) -> bool {
    !args.iter().any(|arg| *arg == "-delete" || arg.starts_with("-fprint") || *arg == "-fls")
}

fn fd(args: &[&str]) -> bool {
    !args.iter().any(|arg| {
        let short = arg.starts_with('-') && !arg.starts_with("--");
        short && arg.len() > 2 && arg.contains(['x', 'X']) || arg.starts_with("--exec") && arg.contains('=')
    })
}

fn ip(args: &[&str]) -> bool {
    let flags = "-4 -6 -br -brief -c -color -o -oneline -s -stats -d -details -j -json -p -pretty -h -human -r \
        -resolve";
    let left: Vec<_> = args.iter().copied().filter(|arg| !among(flags, arg) && !arg.starts_with("-color=")).collect();
    let objects = "a ad addr address l link r ro route ru rule n neigh neighbor neighbour maddr maddress netns \
        tunnel nexthop stats";
    let shows = |verb: &&str| among("show list ls sh lst get", verb);
    left.first().is_some_and(|object| among(objects, object)) && left.get(1).is_none_or(shows)
}

fn tar(args: &[&str]) -> bool {
    let Some((first, rest)) = args.split_first() else {
        return false;
    };
    let letters = first.strip_prefix('-').unwrap_or(first);
    let lists = letters.contains('t') && letters.chars().all(|c| "tvfzjJa".contains(c)) || *first == "--list";
    // With a colon the archive would be fetched from another computer.
    let plain = |arg: &&str| {
        let known = "--verbose --wildcards -v -f -z -j -J";
        (!arg.starts_with('-') || known.contains(arg)) && !arg.contains(':')
    };
    lists && rest.iter().all(plain)
}

fn git(args: &[&str]) -> bool {
    let mut args = args;
    let (what, args) = loop {
        match args {
            ["-C", _, rest @ ..] | ["--no-pager" | "-P" | "--no-optional-locks", rest @ ..] => args = rest,
            ["-c", setting, rest @ ..] if ["color.", "core.quotepath=", "safe.directory="].iter().any(|s| setting.starts_with(s)) => {
                args = rest;
            }
            [what, rest @ ..] => break (*what, rest),
            [] => return false,
        }
    };
    if has(args, "", "output ext-diff open-files-in-pager") {
        return false;
    }
    let only_list = |flags: &str, valued: &str| {
        let lists = args.contains(&"--list") || args.contains(&"-l");
        only(args, flags, valued).is_some_and(|left| lists || left.is_empty())
    };
    match what {
        "log" | "show" | "status" | "diff" | "blame" | "annotate" | "shortlog" | "describe" | "rev-parse" | "ls-files"
        | "ls-tree" | "cat-file" | "rev-list" | "name-rev" | "merge-base" | "count-objects" | "check-ignore"
        | "check-attr" | "for-each-ref" | "show-ref" | "whatchanged" | "diff-tree" | "diff-index" | "diff-files"
        | "cherry" | "range-diff" | "version" => true,
        "grep" => !has(args, "O", ""),
        "branch" => {
            let flags = "-a -r -v -l --all --remotes --list --show-current --verbose";
            only_list(flags, "--contains --no-contains --merged --no-merged --points-at --sort --format")
        }
        "tag" => only_list("-l --list", "--contains --points-at --sort --format"),
        "remote" => matches!(args, [] | ["-v" | "--verbose"] | ["show" | "get-url", ..]),
        "stash" => matches!(args, ["list" | "show", ..]),
        "worktree" | "submodule" | "notes" => matches!(args, ["list" | "status" | "show", ..]),
        "reflog" => matches!(args, [] | ["show", ..]),
        "config" => {
            let asks = "--get --get-all --get-regexp --list -l";
            only(args, "--get --get-all --get-regexp --list -l --global --system --local --show-origin \
                --show-scope --name-only -z", "-f --file --type").is_some_and(|left| {
                args.iter().any(|arg| among(asks, arg))
                    || matches!(left[..], ["get" | "list", ..])
                    || matches!(left[..], [name] if name.contains('.'))
            })
        }
        _ => false,
    }
}

/// Only what fetches a page and prints it.
fn curl(args: &[&str]) -> bool {
    let flags = "-s -S -f -L -I -i -v -4 -6 -k -g -N --silent --show-error --fail --location --head --include \
        --verbose --compressed --no-progress-meter --globoff";
    let valued = "-m -A -H -r -w -o --max-time --connect-timeout --user-agent --header --range --write-out \
        --output --retry";
    let is_short = |arg: &str| arg.starts_with('-') && !arg.starts_with("--");
    let to_file = args.windows(2).any(|two| {
        let named = two[0] == "--output" || is_short(two[0]) && two[0].ends_with('o');
        named && !among("/dev/null -", two[1])
    });
    let odd = |arg: &&str| {
        let attached = is_short(arg) && arg.trim_end_matches('o').contains('o');
        // It can be told there to write a file, or to take one in.
        attached || arg.starts_with("--output=") || arg.contains("%output") || arg.contains("=@") || arg.starts_with('@')
    };
    let page = |to: &&str| to.starts_with("http://") || to.starts_with("https://");
    let pages = only(args, flags, valued).is_some_and(|left| !left.is_empty() && left.iter().all(page));
    pages && !to_file && !args.iter().any(odd)
}

fn gh(args: &[&str]) -> bool {
    match args {
        ["api", rest @ ..] => !has(rest, "XfFw", "method field raw-field input web"),
        ["issue" | "pr" | "release" | "repo" | "run" | "workflow", "view" | "list" | "diff" | "status" | "checks", rest @ ..]
        | ["search", rest @ ..] => !has(rest, "w", "web"),
        _ => false,
    }
}

fn awk(words: &[Word]) -> bool {
    let mut words = words.iter();
    let text = loop {
        let Some(word) = words.next() else {
            return false;
        };
        match word.text.as_str() {
            "-F" | "-v" => _ = words.next(),
            "--" => break words.next(),
            text if text.starts_with("-F") || text.starts_with("-v") => {}
            text if text.starts_with('-') => return false,
            _ => break Some(word),
        }
    };
    text.is_some_and(|word| !word.open && awk_looks(&word.text))
}

/// It can start a program with `system` and `|`, write a file with `>`, and take in more code with `@`.
fn awk_looks(text: &str) -> bool {
    let calls = text.split("system").skip(1);
    let calls = calls.map(|after| after.trim_start_matches(|c: char| c.is_whitespace() || c == '\\'));
    let bars = text.replace("||", "");
    let printed = bars.find("print").map_or("", |at| &bars[at..]);
    !calls.into_iter().any(|after| after.starts_with('('))
        && !text.contains('@')
        && !printed.contains(['>', '|'])
        && !bars.contains("|&")
        && !(bars.contains('|') && bars.contains("getline"))
}

fn sed(words: &[Word]) -> bool {
    let mut texts = vec![];
    let mut first = None;
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let text = word.text.as_str();
        match text {
            "--expression" => texts.push((words.next(), None)),
            "--quiet" | "--silent" | "--regexp-extended" | "--null-data" | "--unbuffered" | "--separate" | "--debug" => {}
            "--" | "-" => {}
            _ if text.starts_with("--expression=") => texts.push((Some(word), text.split_once('='))),
            _ if text.starts_with("--") => return false,
            _ if text.starts_with('-') => match text[1..].split_once('e') {
                Some((before, after)) if before.chars().all(|c| "nErsuz".contains(c)) => {
                    let next = if after.is_empty() { words.next() } else { Some(word) };
                    texts.push((next, (!after.is_empty()).then_some(("", after))));
                }
                None if text[1..].chars().all(|c| "nErsuz".contains(c)) => {}
                _ => return false,
            },
            _ => first = first.or(Some(word)),
        }
    }
    if texts.is_empty() {
        texts.push((first, None));
    }
    texts.iter().all(|(word, part)| {
        word.is_some_and(|word| {
            let text = part.map_or(word.text.as_str(), |(_, text)| text);
            !word.open && Sed(text.chars().collect(), 0).looks()
        })
    })
}

/// The text of `sed`, which has commands to write files and to start programs among those to edit.
struct Sed(Vec<char>, usize);

impl Sed {
    fn peek(&self) -> Option<char> {
        self.0.get(self.1).copied()
    }

    fn skip(&mut self, of: impl Fn(char) -> bool) {
        while self.peek().is_some_and(&of) {
            self.1 += 1;
        }
    }

    fn looks(mut self) -> bool {
        loop {
            self.skip(|c| c.is_whitespace() || c == ';' || c == '}');
            if self.peek().is_none() {
                return true;
            }
            if !self.address() {
                return false;
            }
            self.skip(|c| c.is_whitespace() || c == '!');
            let Some(command) = self.peek() else {
                return false;
            };
            self.1 += 1;
            let whole = match command {
                '{' => continue,
                'p' | 'd' | '=' | 'n' | 'N' | 'g' | 'G' | 'h' | 'H' | 'x' | 'D' | 'P' | 'z' => true,
                'q' | 'Q' | 'l' => {
                    self.skip(|c| c.is_ascii_digit() || c == ' ');
                    true
                }
                'b' | 't' | 'T' | ':' => {
                    self.skip(|c| c.is_ascii_alphanumeric() || c == '_' || c == ' ');
                    true
                }
                's' | 'y' => {
                    let Some(end) = self.peek() else {
                        return false;
                    };
                    self.1 += 1;
                    let whole = self.up_to(end, true) && self.up_to(end, false);
                    if command == 's' {
                        self.skip(|c| c.is_ascii_digit() || "gpiIMm".contains(c));
                    }
                    whole
                }
                _ => false,
            };
            self.skip(|c| c == ' ' || c == '\t');
            if !whole || self.peek().is_some_and(|c| ![';', '\n', '}'].contains(&c)) {
                return false;
            }
        }
    }

    fn address(&mut self) -> bool {
        loop {
            match self.peek() {
                Some(c) if c.is_ascii_digit() || "$,~+ ".contains(c) => self.1 += 1,
                Some('/') => {
                    self.1 += 1;
                    if !self.up_to('/', true) {
                        return false;
                    }
                    self.skip(|c| c == 'I' || c == 'M');
                }
                Some('\\') => return false,
                _ => return true,
            }
        }
    }

    /// To the letter that ends it, which in a pattern can also stand in brackets.
    fn up_to(&mut self, end: char, pattern: bool) -> bool {
        while let Some(c) = self.peek() {
            self.1 += 1;
            match c {
                '\\' => self.1 += 1,
                _ if c == end => return true,
                '[' if pattern && !self.brackets() => return false,
                _ => {}
            }
        }
        false
    }

    fn brackets(&mut self) -> bool {
        self.1 += usize::from(self.peek() == Some('^'));
        self.1 += usize::from(self.peek() == Some(']'));
        while let Some(c) = self.peek() {
            self.1 += 1;
            match (c, self.peek()) {
                (']', _) => return true,
                // Not every version takes this in the same way.
                ('\\', Some(']')) => return false,
                ('[', Some(kind @ (':' | '.' | '='))) => {
                    self.1 += 1;
                    self.skip(|c| c != kind);
                    self.1 += 2;
                }
                _ => {}
            }
        }
        false
    }
}
