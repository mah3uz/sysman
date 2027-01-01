use super::demo::{Made, desktop, server, unsure};
use super::*;

fn arch() -> Made {
    Made::on("arch", "", "Arch Linux")
}

fn ubuntu() -> Made {
    Made::on("ubuntu", "debian", "Ubuntu")
}

fn fedora() -> Made {
    Made::on("fedora", "", "Fedora Linux")
}

fn suse() -> Made {
    Made::on("opensuse-tumbleweed", "opensuse suse", "openSUSE Tumbleweed")
}

fn checks(made: Made) -> Vec<Check> {
    let root = tempfile::tempdir().unwrap();
    made.build(root.path()).unwrap();
    made.checks(root.path())
}

fn find(made: Made, kind: Kind) -> Option<Check> {
    checks(made).into_iter().find(|c| c.kind == kind)
}

fn state(made: Made, kind: Kind) -> State {
    find(made, kind).unwrap_or_else(|| panic!("{kind:?} is there")).state
}

fn ssh(made: Made, config: &str) -> Made {
    made.service("sshd.service").file("etc/ssh/sshd_config", config)
}

fn commands(c: &Check) -> Vec<&str> {
    let run = |h: &'_ How| matches!(h, How::Run(_));
    let all = c.how.iter().filter(|h| run(h));
    all.map(|h| match h {
        How::Run(t) | How::Say(t) => t.as_str(),
    })
    .collect()
}

#[test]
fn an_ordinary_desktop_has_nothing_to_look_at() {
    let looks: Vec<Check> = checks(desktop())
        .into_iter()
        .filter(|c| c.state != State::Fine)
        .collect();
    assert_eq!(
        looks,
        [],
        "a warning on a healthy computer teaches people to ignore warnings"
    );
}

#[test]
fn a_computer_without_an_ssh_server_is_told_nothing_about_ssh() {
    // Arch and Fedora put the server's settings on every desktop
    let installed = arch().file("etc/ssh/sshd_config", "PermitRootLogin yes\n");
    for kind in [Kind::SshPassword, Kind::SshRoot] {
        assert_eq!(find(installed.clone(), kind), None);
    }
    let by_socket = ubuntu().service("ssh.socket").file("etc/ssh/sshd_config", "");
    assert!(
        find(by_socket, Kind::SshPassword).is_some(),
        "Ubuntu starts it from a socket, with no service running"
    );
}

#[test]
fn what_cannot_be_read_is_never_called_fine() {
    for check in checks(unsure()) {
        let known = [
            Kind::RootAccounts,
            Kind::Administrators,
            Kind::Preload,
            Kind::Programs,
            Kind::Restart,
            Kind::Confinement,
        ];
        assert!(
            check.state == State::Unknown || known.contains(&check.kind),
            "{check:?}"
        );
    }
    let blind = arch().closed("etc/passwd").closed("etc/group");
    assert_eq!(state(blind.clone(), Kind::RootAccounts), State::Unknown);
    assert_eq!(state(blind, Kind::Administrators), State::Unknown);
    let preload = arch().file("etc/ld.so.preload", "").closed("etc/ld.so.preload");
    assert_eq!(state(preload, Kind::Preload), State::Unknown);
}

#[test]
fn the_first_value_sshd_meets_counts_and_not_the_last() {
    let config = "Include sshd_config.d/*.conf\nPasswordAuthentication yes\nKbdInteractiveAuthentication no\n";
    let key_only = ssh(arch(), config)
        .file("etc/ssh/sshd_config.d/10-a.conf", "passwordauthentication = no\n")
        .file("etc/ssh/sshd_config.d/20-b.conf", "PasswordAuthentication yes\n")
        .file("etc/ssh/sshd_config.d/00-off.conf.bak", "PasswordAuthentication yes\n");
    let check = find(key_only, Kind::SshPassword).unwrap();
    assert_eq!(check.state, State::Fine);
    assert!(
        check.evidence[0].1.ends_with("/etc/ssh/sshd_config.d/10-a.conf"),
        "the file to edit is named: {:?}",
        check.evidence
    );
    let empty = ssh(arch(), "# PasswordAuthentication no\n");
    assert_eq!(
        state(empty, Kind::SshPassword),
        State::Look,
        "sshd's default allows passwords"
    );
}

#[test]
fn passwords_asked_for_by_pam_are_passwords_too() {
    let half = "PasswordAuthentication no\nUsePAM yes\n";
    let check = find(ssh(arch(), half), Kind::SshPassword).unwrap();
    assert_eq!(check.state, State::Look);
    let whole = format!("{half}ChallengeResponseAuthentication no\n");
    assert_eq!(
        state(ssh(arch(), &whole), Kind::SshPassword),
        State::Fine,
        "its older name"
    );
}

#[test]
fn a_file_only_root_may_read_makes_unsure_what_it_could_have_decided() {
    // Ubuntu's cloud images: mode 600, and read first
    let cloud = ssh(
        ubuntu(),
        "Include /etc/ssh/sshd_config.d/*.conf\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n",
    )
    .file(
        "etc/ssh/sshd_config.d/50-cloud-init.conf",
        "PasswordAuthentication yes\n",
    )
    .closed("etc/ssh/sshd_config.d/50-cloud-init.conf");
    assert_eq!(state(cloud, Kind::SshPassword), State::Unknown);
    let settled_before = ssh(
        ubuntu(),
        "PasswordAuthentication no\nKbdInteractiveAuthentication no\nAuthenticationMethods publickey\nInclude \
         /etc/ssh/sshd_config.d/*.conf\n",
    )
    .file("etc/ssh/sshd_config.d/50-cloud-init.conf", "")
    .closed("etc/ssh/sshd_config.d/50-cloud-init.conf");
    assert_eq!(state(settled_before, Kind::SshPassword), State::Fine);
    // Fedora and RHEL keep the whole of it from others
    let closed = ssh(fedora(), "PermitRootLogin no\n").closed("etc/ssh/sshd_config");
    assert_eq!(state(closed, Kind::SshRoot), State::Unknown);
}

#[test]
fn opensuse_keeps_its_settings_below_usr() {
    let made = suse().service("sshd.service").file(
        "usr/etc/ssh/sshd_config",
        "Include /etc/ssh/sshd_config.d/*.conf\nPermitRootLogin yes\nUsePAM yes\n",
    );
    let root = find(made, Kind::SshRoot).unwrap();
    assert_eq!(root.state, State::Look);
    assert!(root.evidence[0].1.contains("/usr/etc/ssh/sshd_config"));
    assert!(
        commands(&root)[0].contains("/etc/ssh/sshd_config.d/"),
        "the copy below /usr is replaced by every update"
    );
}

#[test]
fn what_holds_for_some_users_only_is_not_taken_for_everybody() {
    let config = "PasswordAuthentication no\nKbdInteractiveAuthentication no\nPermitRootLogin no\n";
    let guests = format!("{config}Match User guest\n  PasswordAuthentication yes\n");
    assert_eq!(state(ssh(arch(), &guests), Kind::SshPassword), State::Unknown);
    assert_eq!(state(ssh(arch(), &guests), Kind::SshRoot), State::Fine);
    let in_file = ssh(
        arch(),
        "Include sshd_config.d/*\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n",
    )
    .file("etc/ssh/sshd_config.d/a", "Match User guest\n  X11Forwarding no\n");
    assert_eq!(
        state(in_file, Kind::SshPassword),
        State::Fine,
        "a Match ends with the file it is in"
    );
}

#[test]
fn root_with_a_key_only_is_fine_and_with_a_password_is_not() {
    let keys = "KbdInteractiveAuthentication no\nPasswordAuthentication no\nPermitRootLogin yes\n";
    assert_eq!(state(ssh(arch(), keys), Kind::SshRoot), State::Fine);
    assert_eq!(state(ssh(arch(), "PermitRootLogin yes\n"), Kind::SshRoot), State::Look);
    assert_eq!(
        state(ssh(arch(), ""), Kind::SshRoot),
        State::Fine,
        "the default is a key only"
    );
}

#[test]
fn settings_given_when_the_server_was_started_win_over_its_files() {
    let made = ssh(arch(), "PasswordAuthentication no\nKbdInteractiveAuthentication no\n")
        .program(800, "sshd", "/usr/bin/sshd", 0, 9000)
        .file(
            "proc/800/cmdline",
            "sshd: /usr/bin/sshd -D -oPasswordAuthentication=yes [listener] 0 of 10-100",
        );
    assert_eq!(state(made, Kind::SshPassword), State::Unknown);
}

#[test]
fn ubuntus_firewall_service_runs_even_when_the_firewall_is_off() {
    let off = ubuntu().service("ufw.service").file("etc/ufw/ufw.conf", "ENABLED=no\n");
    let quiet = find(off.clone(), Kind::Firewall).unwrap();
    assert_eq!(
        quiet.state,
        State::Fine,
        "nothing accepts connections, so nothing is let in"
    );
    let check = find(off.port(8080, "0.0.0.0", Some("python3")), Kind::Firewall).unwrap();
    assert_eq!(check.state, State::Look);
    let order = commands(&check);
    let at = |w: &str| order.iter().position(|c| c.contains(w)).unwrap();
    assert!(
        at("allow ssh") < at("ufw enable"),
        "whoever signs in over SSH must not be locked out by following this"
    );
}

#[test]
fn a_firewall_that_is_on_but_was_not_started_is_not_called_on() {
    let made = arch()
        .file("etc/ufw/ufw.conf", "ENABLED=yes\n")
        .file("etc/default/ufw", "DEFAULT_INPUT_POLICY=\"DROP\"\n");
    let check = find(made.clone(), Kind::Firewall).unwrap();
    assert_eq!(check.state, State::Look);
    assert_eq!(commands(&check), ["sudo systemctl enable --now ufw"]);
    assert_eq!(state(made.clone().services_unknown(), Kind::Firewall), State::Unknown);
    assert_eq!(state(made.service("ufw.service"), Kind::Firewall), State::Fine);
}

#[test]
fn rules_that_keep_nothing_out_are_no_firewall() {
    // Debian's own file, loaded once the service is switched on
    let debians = "table inet filter {\n\tchain input {\n\t\ttype filter hook input priority filter;\n\t}\n}\n";
    let nft = |rules: &str| {
        arch()
            .service("nftables.service")
            .file("etc/nftables.conf", rules)
            .port(8080, "0.0.0.0", Some("python3"))
    };
    assert_eq!(state(nft(debians), Kind::Firewall), State::Look);
    let refuses = debians.replace("priority filter;", "priority filter; policy drop;");
    assert_eq!(state(nft(&refuses), Kind::Firewall), State::Fine);
    let one_rule = debians.replace("filter;\n", "filter;\n\t\tip saddr 192.0.2.1 drop\n");
    assert_eq!(
        state(nft(&one_rule), Kind::Firewall),
        State::Unknown,
        "one address is not everybody"
    );
    let closed = nft(&refuses).closed("etc/nftables.conf");
    assert_eq!(state(closed, Kind::Firewall), State::Unknown);
}

#[test]
fn a_database_open_to_the_network_is_worth_a_look_and_one_for_this_computer_is_not() {
    let all = |address| arch().port(5432, address, Some("postgres"));
    let check = find(all("0.0.0.0"), Kind::Ports).unwrap();
    assert_eq!(check.state, State::Look);
    assert!(
        check.evidence[0].1.starts_with("postgres · every address · since"),
        "{check:?}"
    );
    for private in ["127.0.0.1", "::1", "::ffff:127.0.0.1"] {
        let check = find(all(private), Kind::Ports).unwrap();
        assert_eq!(check.state, State::Fine, "{private}");
        assert!(check.found.starts_with("No program"));
    }
    assert_eq!(
        state(all("10.0.0.4"), Kind::Ports),
        State::Fine,
        "someone chose this one address on purpose"
    );
}

#[test]
fn a_port_whose_program_is_not_known_is_not_called_fine() {
    let made = arch().port(8443, "0.0.0.0", None);
    assert_eq!(state(made, Kind::Ports), State::Unknown);
    assert_eq!(state(arch().ports_unknown(), Kind::Ports), State::Unknown);
}

#[test]
fn being_an_administrator_is_normal_and_being_one_unlisted_is_not() {
    let groups = |text: &str| arch().file("etc/group", text);
    let check = find(groups("wheel:x:998:alex\ndocker:x:970:alex\n"), Kind::Administrators).unwrap();
    assert_eq!(
        (check.state, check.found.as_str()),
        (State::Fine, "alex is an administrator")
    );
    let hidden = find(groups("sudo:x:27:\ndocker:x:970:alex\n"), Kind::Administrators).unwrap();
    assert_eq!(hidden.state, State::Look, "docker lets alex change any file");
    let service = groups("wheel:x:998:alex,http\n");
    assert_eq!(state(service, Kind::Administrators), State::Look);
    let by_first_group = groups("wheel:x:1000:\n");
    assert_eq!(
        find(by_first_group, Kind::Administrators).unwrap().found,
        "alex is an administrator",
        "/etc/group does not list who has it as first group"
    );
}

#[test]
fn a_second_account_with_the_number_of_root_is_named() {
    let made = arch().file("etc/passwd", "root:x:0:0::/root:/bin/sh\ntoor:x:0:0::/root:/bin/sh\n");
    let check = find(made, Kind::RootAccounts).unwrap();
    assert_eq!(check.state, State::Look);
    assert!(check.found.starts_with("toor"));
}

#[test]
fn a_program_in_a_temporary_folder_counts_only_when_nobody_put_it_there_on_purpose() {
    let temporary = |terminal, age| arch().program(950, "helper", "/tmp/x/helper", terminal, age);
    assert_eq!(state(temporary(0, 3600), Kind::Programs), State::Look);
    assert_eq!(
        state(temporary(34816, 3600), Kind::Programs),
        State::Fine,
        "a build in a terminal"
    );
    assert_eq!(
        state(temporary(0, 30), Kind::Programs),
        State::Fine,
        "a test an editor started"
    );
    let named_like_one = arch().program(950, "helper", "/tmp/.mount_abc/helper", 0, 3600);
    assert_eq!(
        state(named_like_one, Kind::Programs),
        State::Look,
        "anyone can give a folder the name of an AppImage's"
    );
    let left_out = find(temporary(34816, 3600), Kind::Programs).unwrap();
    assert!(
        left_out.notes.iter().any(|n| n.contains("helper")),
        "what was left out is still named"
    );
}

#[test]
fn files_replaced_by_an_update_are_one_line_and_no_finding() {
    let mut made = arch().file("var/lib/pacman/local/ALPM_DB_VERSION", "9\n");
    for i in 0..40 {
        made = made.program(1000 + i, "app", &format!("/usr/bin/app{i} (deleted)"), 0, 4000);
    }
    assert_eq!(state(made.clone(), Kind::Programs), State::Fine);
    let check = find(made.clone(), Kind::Restart).unwrap();
    assert_eq!(check.state, State::Fine);
    assert_eq!(check.found, "40 programs still run an older version");
    let flagged = made
        .file("run/reboot-required", "")
        .file("run/reboot-required.pkgs", "libc6\n");
    let check = find(flagged, Kind::Restart).unwrap();
    assert_eq!(check.state, State::Look);
    assert_eq!(check.found, "A restart is needed to finish updating libc6");
}

#[test]
fn encryption_is_found_below_volumes_and_missed_on_no_disk() {
    let lvm = arch()
        .encrypted_disk()
        .mounts(&["30 1 254:1 / / rw - ext4 /dev/mapper/vg-root rw"])
        .link("sys/dev/block/254:1", "../../class/block/dm-1")
        .file("sys/class/block/dm-1/dm/uuid", "LVM-abc\n")
        .file("sys/class/block/dm-1/slaves/dm-0/x", "");
    assert_eq!(state(lvm, Kind::Disk), State::Fine);
    let btrfs = |second: &str| {
        arch()
            .encrypted_disk()
            .mounts(&["30 1 0:25 /@ / rw - btrfs /dev/mapper/root rw"])
            .file("sys/fs/btrfs/1234/devices/dm-0/x", "")
            .file(&format!("sys/fs/btrfs/1234/devices/{second}/x"), "")
            .file("sys/class/block/sdb1/partition", "1\n")
    };
    assert_eq!(state(btrfs("dm-0"), Kind::Disk), State::Fine);
    assert_eq!(
        state(btrfs("sdb1"), Kind::Disk),
        State::Look,
        "half of the files are readable"
    );
    let verity = arch()
        .encrypted_disk()
        .file("sys/class/block/dm-0/dm/uuid", "CRYPT-VERITY-1-root\n");
    assert_eq!(
        state(verity, Kind::Disk),
        State::Look,
        "it checks the data and hides nothing"
    );
}

#[test]
fn encryption_that_the_kernel_does_not_show_is_not_denied() {
    let zfs = arch().mounts(&["30 1 0:32 / / rw - zfs tank/root rw"]);
    assert_eq!(state(zfs, Kind::Disk), State::Unknown);
    let fscrypt = arch().file(".fscrypt/policies/x", "");
    assert_eq!(state(fscrypt, Kind::Disk), State::Unknown);
    let guest = arch().file("proc/cpuinfo", "flags\t\t: fpu hypervisor lm\n");
    assert_eq!(state(guest, Kind::Disk), State::Unknown, "the host may encrypt it");
    let homed = arch().encrypted_disk().plain_disk().mounts(&[
        "30 1 259:2 / / rw - ext4 /dev/nvme0n1p2 rw",
        "31 30 254:0 / /home/alex rw - ext4 /dev/mapper/root rw",
    ]);
    let check = find(homed, Kind::Disk).unwrap();
    assert_eq!(check.state, State::Fine, "{check:?}");
    let silverblue = fedora().encrypted_disk().mounts(&[
        "30 1 0:40 / / ro - overlay composefs ro",
        "31 30 254:0 / /sysroot rw - ext4 /dev/mapper/root rw",
    ]);
    assert_eq!(state(silverblue, Kind::Disk), State::Fine);
}

#[test]
fn a_protection_is_missed_only_where_the_distribution_brings_it() {
    assert_eq!(state(arch(), Kind::Confinement), State::Fine);
    assert_eq!(
        state(
            fedora().file("etc/selinux/config", "SELINUX=disabled\n"),
            Kind::Confinement
        ),
        State::Look
    );
    let selinux = |mode| fedora().file("sys/fs/selinux/enforce", mode);
    assert_eq!(state(selinux("1"), Kind::Confinement), State::Fine);
    assert_eq!(state(selinux("0"), Kind::Confinement), State::Look);
    let apparmor = suse().file("sys/module/apparmor/parameters/enabled", "Y\n");
    assert_eq!(
        state(apparmor, Kind::Confinement),
        State::Unknown,
        "no profile was loaded"
    );
}

#[test]
fn secure_boot_is_not_asked_for_where_it_would_stop_the_computer_from_starting() {
    assert_eq!(state(ubuntu().secure_boot(false), Kind::SecureBoot), State::Look);
    assert_eq!(state(arch().secure_boot(false), Kind::SecureBoot), State::Fine);
    assert_eq!(state(arch().secure_boot(true), Kind::SecureBoot), State::Fine);
    assert_eq!(
        find(arch(), Kind::SecureBoot),
        None,
        "a computer without EFI cannot have it"
    );
    let silent = arch().file("sys/firmware/efi/fw_platform_size", "64\n");
    assert_eq!(state(silent, Kind::SecureBoot), State::Unknown);
}

#[test]
fn updates_are_told_with_the_command_of_this_distribution_only() {
    let old = |made: Made| find(made.updated(Some(70)), Kind::Updates).unwrap();
    assert_eq!(commands(&old(ubuntu())), ["sudo apt update && sudo apt upgrade"]);
    assert_eq!(commands(&old(suse())), ["sudo zypper dup"]);
    let unknown = old(Made::on("void", "", "Void Linux"));
    assert_eq!((unknown.state, commands(&unknown).len()), (State::Look, 0));
    assert_eq!(state(arch().updated(None), Kind::Updates), State::Unknown);
}

#[test]
fn a_library_in_every_program_is_fine_only_when_a_package_brought_it() {
    let made = arch()
        .file("etc/ld.so.preload", "/usr/lib/libhard.so\n")
        .file("var/lib/pacman/local/hard-1-1/files", "%FILES%\nusr/lib/libhard.so\n")
        .file("var/lib/pacman/local/hard-1-1/desc", "%NAME%\nhard\n");
    let check = find(made.clone(), Kind::Preload).unwrap();
    assert_eq!(check.state, State::Fine, "{check:?}");
    let own = made.file("etc/ld.so.preload", "/usr/local/lib/x.so\n");
    assert_eq!(state(own, Kind::Preload), State::Look);
}

#[test]
fn a_container_does_not_answer_for_the_computer_around_it() {
    let inside = checks(fedora().file("run/.containerenv", ""));
    for kind in [Kind::Firewall, Kind::Disk, Kind::Confinement] {
        let check = inside.iter().find(|c| c.kind == kind).unwrap();
        assert_eq!(check.state, State::Unknown, "{kind:?}");
    }
}

#[test]
fn nothing_frightens_and_every_finding_says_what_to_do() {
    let words = [
        "threat",
        "attack",
        "compromis",
        "malware",
        "danger",
        "unsafe",
        "insecure",
        "risk",
        "score",
    ];
    for check in [desktop(), server(), unsure()].into_iter().flat_map(checks) {
        let how = check.how.iter().map(|h| match h {
            How::Say(t) | How::Run(t) => t.clone(),
        });
        let all = [check.found.clone(), check.kind.why().to_owned()]
            .into_iter()
            .chain(how);
        let all = all
            .chain(check.notes.clone())
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        assert!(!words.iter().any(|w| all.contains(w)), "{all}");
        assert!(check.state != State::Look || !check.how.is_empty(), "{check:?}");
    }
}

#[test]
fn the_worst_comes_first() {
    let states: Vec<State> = checks(server()).iter().map(|c| c.state).collect();
    assert!(states.is_sorted() && states[0] == State::Look, "{states:?}");
}

#[test]
fn an_ignored_check_comes_back_when_something_else_is_found() {
    let ports = |made: Made| find(made, Kind::Ports).unwrap();
    let one = arch().port(5432, "0.0.0.0", Some("postgres"));
    let mut ignored = Ignored::default();
    ignored.set(&ports(one.clone()), true);
    assert!(ignored.holds(&ports(one.clone())));
    assert!(!ignored.holds(&ports(one.clone().port(6379, "0.0.0.0", Some("redis-server")))));
    assert!(!ignored.holds(&ports(arch())), "what became fine is shown as fine");
    ignored.set(&ports(one.clone()), false);
    assert!(!ignored.holds(&ports(one)));
}

// "0 blocked" from a firewall that logs nothing would be read as safety
#[test]
fn whether_the_firewall_logs_is_read_from_its_own_settings() {
    let logging = |made: Made| {
        let root = tempfile::tempdir().unwrap();
        made.build(root.path()).unwrap();
        match made.guards(root.path()).firewall {
            Guard::On { logging, .. } => logging,
            other => panic!("{other:?}"),
        }
    };
    let ufw = |level: &str| {
        let conf = format!("ENABLED=yes\nLOGLEVEL={level}\n");
        ubuntu().service("ufw.service").file("etc/ufw/ufw.conf", &conf)
    };
    assert_eq!(logging(ufw("low")), Some(true));
    assert_eq!(logging(ufw("off")), Some(false));
    let firewalld = |text: &str| {
        let made = fedora().service("firewalld.service");
        made.file("etc/firewalld/firewalld.conf", text)
    };
    assert_eq!(logging(firewalld("LogDenied=off\n")), Some(false));
    assert_eq!(logging(firewalld("# LogDenied=all\n")), Some(false), "off unless set");
    assert_eq!(logging(firewalld("LogDenied=all\n")), Some(true));
    let closed = firewalld("").closed("etc/firewalld/firewalld.conf");
    assert_eq!(logging(closed), None, "not known is not off");
    let nft = |rules: &str| arch().service("nftables.service").file("etc/nftables.conf", rules);
    assert_eq!(
        logging(nft("chain input { type filter hook input priority 0; policy drop; }")),
        Some(false)
    );
    assert_eq!(logging(nft("log prefix \"nft-drop: \" drop")), Some(true));
    assert_eq!(logging(nft("include \"/etc/nftables.d/*.nft\"")), None);
}

#[test]
fn nixos_has_its_own_firewall_and_is_told_how_to_switch_it_on() {
    let nixos = || arch().file("etc/NIXOS", "").port(8080, "0.0.0.0", Some("python3"));
    assert_eq!(state(nixos().service("firewall.service"), Kind::Firewall), State::Fine);
    let check = find(nixos(), Kind::Firewall).unwrap();
    assert_eq!(check.state, State::Look);
    assert_eq!(commands(&check), ["networking.firewall.enable = true;"]);
    // the name of the service means nothing elsewhere
    let other = arch()
        .service("firewall.service")
        .port(8080, "0.0.0.0", Some("python3"));
    assert_eq!(state(other, Kind::Firewall), State::Look);

    let unit = "[Service]\nExecStart=/nix/store/a-nftables-ensure-deletions\nExecStart=/nix/store/b-nftables-rules\n";
    let rules =
        "table inet nixos-fw {\n chain input {\n  type filter hook input priority filter; policy drop;\n }\n}\n";
    let nft = nixos()
        .service("nftables.service")
        .file("etc/systemd/system/nftables.service", unit)
        .file("nix/store/b-nftables-rules", rules);
    assert_eq!(state(nft, Kind::Firewall), State::Fine);
}
