use super::{Check, Family, Guard, Kind, Machine, State, count, why};

enum Wall {
    Filters(&'static str, String),
    /// Set up, and still lets everything in.
    Open(&'static str, String),
    Unsure(&'static str, String),
    Nothing(&'static str, String),
}

fn ufw(m: &Machine) -> Option<Wall> {
    let conf = match m.text("etc/ufw/ufw.conf") {
        Ok(conf) => conf,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => return Some(Wall::Unsure("ufw", format!("/etc/ufw/ufw.conf: {}", why(&e)))),
    };
    let set = |text: &str, key: &str| {
        let line = text.lines().find_map(|l| l.trim().strip_prefix(key)?.strip_prefix('='));
        line.map(|v| v.trim_matches(['"', '\'', ' ']).to_lowercase())
    };
    if set(&conf, "ENABLED").as_deref() != Some("yes") {
        return Some(Wall::Nothing("ufw", "switched off".into()));
    }
    let policy = m
        .text("etc/default/ufw")
        .ok()
        .and_then(|t| set(&t, "DEFAULT_INPUT_POLICY"));
    Some(match (m.on("ufw.service"), policy.as_deref()) {
        (_, Some("accept")) => Wall::Open(
            "ufw",
            "switched on, and lets everything in unless a rule says no".into(),
        ),
        (Some(true), Some(_)) => Wall::Filters("ufw", "switched on; keeps out what no rule allows".into()),
        (Some(true), None) => Wall::Filters("ufw", "switched on".into()),
        (Some(false), _) => Wall::Open("ufw", "switched on, but its service is not running".into()),
        (None, _) => Wall::Unsure("ufw", "switched on; whether it was started is not known".into()),
    })
}

/// Whether what comes in is refused unless a rule allows it; `None` when the rules would have to be followed.
fn nft_refuses(text: &str) -> Option<bool> {
    let lines = text.lines().map(|l| l.split('#').next().unwrap_or_default().trim());
    let text = lines.collect::<Vec<_>>().join("\n");
    let inputs = text.split("chain ").filter(|c| c.contains("hook input"));
    let ends = |l: &str| {
        ["drop", "reject", "counter drop", "counter reject"]
            .iter()
            .any(|w| l.starts_with(w))
    };
    if inputs.clone().any(|c| c.contains("policy drop") || c.lines().any(ends)) {
        return Some(true);
    }
    let depends = ["include", "drop", "reject", "jump", "goto"];
    (!text.split(|c: char| !c.is_alphanumeric()).any(|w| depends.contains(&w))).then_some(false)
}

fn iptables_refuses(text: &str) -> Option<bool> {
    let rules = || text.lines().map(str::trim);
    let last = |l: &str| l.starts_with("-A INPUT -j DROP") || l.starts_with("-A INPUT -j REJECT");
    if rules().any(|l| l.starts_with(":INPUT DROP") || last(l)) {
        return Some(true);
    }
    (!rules().any(|l| l.starts_with("-A INPUT"))).then_some(false)
}

fn from_file(
    m: &Machine,
    name: &'static str,
    services: &[&str],
    files: &[&str],
    refuses: fn(&str) -> Option<bool>,
) -> Option<Wall> {
    if !services.iter().any(|s| m.on(s) == Some(true)) {
        return None;
    }
    let unsure = |why: String| Some(Wall::Unsure(name, why));
    let Some(file) = files.iter().find(|f| m.root.join(f).symlink_metadata().is_ok()) else {
        return unsure("running; its rules were not found".into());
    };
    match m.text(file).map(|t| refuses(&t)) {
        Ok(Some(true)) => Some(Wall::Filters(
            name,
            format!("running; /{file} keeps out what no rule allows"),
        )),
        Ok(Some(false)) => Some(Wall::Nothing(
            name,
            format!("running without a rule that keeps anything out, in /{file}"),
        )),
        Ok(None) => unsure(format!("running; what /{file} keeps out depends on its rules")),
        Err(e) => unsure(format!("running; /{file}: {}", why(&e))),
    }
}

/// NixOS gives nft its rules as a file of the store, named only by the unit.
fn nixos_nft(m: &Machine) -> Option<Wall> {
    let unit = m.text("etc/systemd/system/nftables.service").unwrap_or_default();
    let rules = unit
        .lines()
        .filter_map(|l| l.strip_prefix("ExecStart=/"))
        .find(|path| path.ends_with("-nftables-rules"));
    from_file(
        m,
        "nftables",
        &["nftables.service"],
        &[rules.unwrap_or("etc/nftables.conf")],
        nft_refuses,
    )
}

fn walls(m: &Machine) -> Vec<Wall> {
    let firewalld = (m.on("firewalld.service") == Some(true))
        .then(|| Wall::Filters("firewalld", "running; keeps out what its zone does not allow".into()));
    let nft = from_file(
        m,
        "nftables",
        &["nftables.service"],
        &["etc/sysconfig/nftables.conf", "etc/nftables.conf"],
        nft_refuses,
    );
    let iptables = from_file(
        m,
        "iptables",
        &["iptables.service", "netfilter-persistent.service"],
        &[
            "etc/iptables/iptables.rules",
            "etc/iptables/rules.v4",
            "etc/sysconfig/iptables",
        ],
        iptables_refuses,
    );
    let (nft, nixos) = if m.has("etc/NIXOS") {
        let own = (m.on("firewall.service") == Some(true))
            .then(|| Wall::Filters("NixOS firewall", "running; keeps out what no rule allows".into()));
        (nixos_nft(m), own)
    } else {
        (nft, None)
    };
    [ufw(m), firewalld, nft, iptables, nixos]
        .into_iter()
        .flatten()
        .collect()
}

fn logs(m: &Machine, name: &str) -> Option<bool> {
    let lines = |file: &str| -> Option<Vec<String>> {
        let text = m.text(file).ok()?;
        let lines = text
            .lines()
            .map(|l| l.split('#').next().unwrap_or_default().trim().to_owned());
        Some(lines.collect())
    };
    let value = |file: &str, key: &str| {
        let lines = lines(file)?;
        let found = lines
            .iter()
            .find_map(|l| l.strip_prefix(key)?.trim_start().strip_prefix('='));
        Some(found.map(|v| v.trim_matches(['"', '\'', ' ']).to_lowercase()))
    };
    match name {
        "ufw" => Some(value("etc/ufw/ufw.conf", "LOGLEVEL")?.as_deref() != Some("off")),
        "firewalld" => Some(value("etc/firewalld/firewalld.conf", "LogDenied")?.is_some_and(|v| v != "off")),
        _ => {
            let files: &[&str] = match name {
                "nftables" => &["etc/sysconfig/nftables.conf", "etc/nftables.conf"],
                _ => &[
                    "etc/iptables/iptables.rules",
                    "etc/iptables/rules.v4",
                    "etc/sysconfig/iptables",
                ],
            };
            let rules = files.iter().find_map(|f| lines(f))?;
            // rules taken from other files are not followed
            if rules.iter().any(|l| l.starts_with("include ")) {
                return None;
            }
            let logs = |l: &String| match name {
                "nftables" => l.split_whitespace().any(|w| w == "log"),
                _ => l.contains("-j LOG"),
            };
            Some(rules.iter().any(logs))
        }
    }
}

pub(super) fn guard(m: &Machine) -> Guard {
    let walls = walls(m);
    let running = walls.iter().find_map(|w| match w {
        Wall::Filters(name, _) | Wall::Open(name, _) => Some(*name),
        // the others are unsure only about what their rules keep out, ufw also about whether it runs
        Wall::Unsure(name, _) if *name != "ufw" => Some(*name),
        _ => None,
    });
    let unsure = walls.iter().any(|w| matches!(w, Wall::Unsure(..)));
    match running {
        Some(name) => Guard::On {
            name,
            logging: logs(m, name),
        },
        None if m.container || unsure || m.services.is_err() => Guard::Unknown,
        None => Guard::Off,
    }
}

pub(super) fn check(m: &Machine) -> Check {
    let new = |state, found: String| Check::new(Kind::Firewall, state, found);
    if m.container {
        return new(
            State::Unknown,
            "This is a container, whose firewall is the computer's around it".into(),
        );
    }
    let walls = walls(m);
    let filters = walls.iter().find_map(|w| match w {
        Wall::Filters(name, _) => Some(*name),
        _ => None,
    });
    let open = walls.iter().find_map(|w| match w {
        Wall::Open(name, what) => Some((*name, what)),
        _ => None,
    });
    let unsure = walls.iter().find_map(|w| match w {
        Wall::Unsure(name, _) => Some(*name),
        _ => None,
    });
    let idle = walls.iter().find_map(|w| match w {
        Wall::Nothing(name, what) => Some(format!("{name} is {}", what.split(", in ").next().unwrap_or(what))),
        _ => None,
    });
    let look = |c: Check| match m.reachable() {
        _ if m.has("etc/NIXOS") => c
            .say("In your NixOS configuration, then rebuild the system:")
            .run("networking.firewall.enable = true;"),
        _ if m.has("usr/bin/firewall-cmd") => c.run("sudo systemctl enable --now firewalld"),
        _ if m.has("etc/ufw/ufw.conf") => {
            let c = c
                .say("If you sign in to this computer over SSH, allow that first, or you lock yourself out:")
                .run("sudo ufw allow ssh")
                .say("Then switch it on:")
                .run("sudo ufw enable");
            if m.os.family == Family::Arch {
                c.run("sudo systemctl enable --now ufw")
            } else {
                c
            }
        }
        _ => c.say(
            "Install ufw or firewalld from this system's packages and switch it on. If you sign in over SSH, allow \
             that first, or you lock yourself out.",
        ),
    };
    let by_hand = |c: Check| {
        c.say("An administrator can list the rules in force:")
            .run("sudo nft list ruleset")
    };
    let mut check = match (filters, open, unsure, m.reachable()) {
        (Some(name), ..) => new(State::Fine, format!("{name} is on"))
            .note("Which ports it lets through was not read: that needs administrator rights."),
        (_, Some((name, what)), ..) => {
            let c = new(State::Look, format!("{name} is {what}"));
            if what.contains("service") {
                c.say(
                    "Unless it was switched on by hand since the computer started, it keeps nothing out. To start \
                       it now and with the computer:",
                )
                .run(format!("sudo systemctl enable --now {name}"))
            } else {
                c.run("sudo ufw default deny incoming")
            }
        }
        (_, _, Some(name), _) => by_hand(new(
            State::Unknown,
            format!("{name} is set up; what it keeps out is not known"),
        )),
        _ if m.services.is_err() => by_hand(new(State::Unknown, "Which services run could not be asked".into())),
        (.., Some(0)) => new(
            State::Fine,
            "None is on, and no program here accepts connections".into(),
        ),
        (.., Some(n)) => look(new(
            State::Look,
            format!(
                "{}, and {} open",
                idle.as_deref().unwrap_or("None was found"),
                count(n, "port is", "ports are")
            ),
        )),
        (.., None) => by_hand(new(
            State::Unknown,
            "None was found, and the open ports are not known".into(),
        )),
    };
    if let Some((name, _)) = open.filter(|_| filters.is_none()) {
        check.print = format!("{name} open");
    } else if check.state == State::Look {
        check.print = "none".into();
    }
    for wall in walls {
        let (Wall::Filters(name, what) | Wall::Open(name, what) | Wall::Unsure(name, what) | Wall::Nothing(name, what)) =
            wall;
        check = check.fact(name, what);
    }
    if filters.is_none() {
        check = check.note(
            "Looked for ufw, firewalld, nftables and iptables services. Rules set by another program are not seen \
             without administrator rights.",
        );
    }
    check
}
