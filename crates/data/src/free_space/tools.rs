use std::collections::HashSet;
use std::fs;

use serde_json::Value;

use super::{Doubt, Env, Group, Item, Out, Removal};

/// "1.2 GB" or "7.613GB" as flatpak, docker and podman write sizes, in thousands.
fn size(text: &str) -> Option<u64> {
    let text = text.split('(').next()?;
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let at = text.find(|c: char| c.is_ascii_alphabetic())?;
    let (number, unit) = text.split_at(at);
    let scale: f64 = match unit.to_ascii_lowercase().as_str() {
        "b" | "bytes" => 1.0,
        "kb" => 1e3,
        "mb" => 1e6,
        "gb" => 1e9,
        "tb" => 1e12,
        _ => return None,
    };
    Some((number.parse::<f64>().ok()? * scale) as u64)
}

fn runtimes_item() -> Item {
    Item::new("flatpak", "App runtimes no app uses", Group::ComesBack)
        .of("flatpak")
        .says(
            "Shared parts that apps need, left behind after apps were updated or removed.",
            "They are downloaded again if an app needs them.",
        )
        .by(Removal::Command {
            line: "flatpak uninstall --unused".into(),
            root: false,
        })
}

pub(super) fn flatpak(env: &Env, out: &Out) {
    if !env.has("flatpak") {
        return;
    }
    let asked = env
        .ask("flatpak", &["list", "--app", "--columns=runtime"])
        .and_then(|apps| Ok((apps, env.ask("flatpak", &["list", "--runtime", "--columns=ref,size"])?)));
    let (apps, runtimes) = match asked {
        Ok(asked) => asked,
        Err(why) => return out.send(runtimes_item().cant_tell(why)),
    };
    let used: HashSet<&str> = apps.lines().map(str::trim).collect();
    let unused: Vec<u64> = runtimes
        .lines()
        .filter_map(|line| {
            let (name, bytes) = line.split_once('\t')?;
            let name = name.trim();
            // add-ons follow their runtime, and an app never names them
            let platform = name.split('/').next()?.ends_with(".Platform");
            (platform && !used.contains(name)).then(|| size(bytes))?
        })
        .collect();
    if unused.is_empty() {
        return;
    }
    let mut item = runtimes_item();
    item.bytes = Some(unused.iter().sum());
    item.doubts = vec![Doubt::Estimate, Doubt::SharedNames];
    out.send(item);
}

fn snap_item() -> Item {
    Item::new("snap", "Old versions of snap apps", Group::LosesPast)
        .of("snap")
        .says(
            "The versions from before the last updates.",
            "You can no longer go back to them.",
        )
        .by(Removal::ByItself {
            when: "By itself, as apps are updated".into(),
            text: "Snap keeps a set number of old versions; its refresh.retain option changes how many.".into(),
        })
}

pub(super) fn snap(env: &Env, out: &Out) {
    if !env.has("snap") {
        return;
    }
    let listed = match env.ask("snap", &["list", "--all"]) {
        Ok(listed) => listed,
        Err(why) => return out.send(snap_item().cant_tell(why)),
    };
    let mut item = snap_item();
    let mut bytes = 0;
    for line in listed.lines().skip(1) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let [name, _, revision, .., notes] = words[..] else {
            continue;
        };
        let plain = |w: &str| w.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if !notes.split(',').any(|n| n == "disabled") || !plain(name) || !plain(revision) {
            continue;
        }
        let file = env.root.join(format!("var/lib/snapd/snaps/{name}_{revision}.snap"));
        match fs::symlink_metadata(&file) {
            Ok(meta) if meta.is_file() => {
                bytes += meta.len();
                item.paths.push(file);
            }
            _ => item.doubts = vec![Doubt::Unread],
        }
    }
    if bytes > 0 {
        item.bytes = Some(bytes);
        out.send(item);
    }
}

fn containers_item(engine: &str) -> Item {
    Item::new(
        format!("containers:{}", engine.to_lowercase()),
        format!("Unused container data ({engine})"),
        Group::LookFirst,
    )
    .of(&engine.to_lowercase())
    .says(
        "Downloaded images, stopped containers and build leftovers that nothing running uses.",
        "Stopped containers and images you built yourself cannot be downloaded again. Networks that nothing uses go \
         too. Volumes are kept.",
    )
    .by(Removal::Command {
        line: format!("{} system prune -a", engine.to_lowercase()),
        root: false,
    })
}

pub(super) fn containers(env: &Env, out: &Out) {
    if env.has("docker") {
        docker(env, out);
    }
    if env.has("podman") {
        podman(env, out);
    }
}

fn send(out: &Out, engine: &str, bytes: u64) {
    if bytes > 0 {
        let mut item = containers_item(engine);
        item.bytes = Some(bytes);
        item.doubts = vec![Doubt::Estimate];
        out.send(item);
    }
}

fn docker(env: &Env, out: &Out) {
    let cant = |why: &str| out.send(containers_item("Docker").cant_tell(why));
    // asking a stopped Docker would start it through its socket
    match env.run("systemctl", &["is-active", "docker.service"]) {
        Ok(ran) if ran.stdout.trim() == "active" => {}
        Ok(_) => return cant("Docker is not running, so it was not asked"),
        Err(_) => return cant("It is not known whether Docker runs"),
    }
    let args = [
        "--host",
        "unix:///run/docker.sock",
        "system",
        "df",
        "--format",
        "{{json .}}",
    ];
    let said = match env.ask("docker", &args) {
        Ok(said) => said,
        Err(_) => return cant("Docker did not answer, which needs permission to use it"),
    };
    let bytes = said
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|row| row["Type"] != "Local Volumes")
        .filter_map(|row| size(row["Reclaimable"].as_str()?))
        .sum();
    send(out, "Docker", bytes);
}

fn podman(env: &Env, out: &Out) {
    // without its storage, asking would create it
    let Ok(Some(data)) = env.folder("XDG_DATA_HOME", ".local/share") else {
        return;
    };
    if !env.plain_folder(&data.join("containers/storage")) {
        return;
    }
    let rows = env
        .ask("podman", &["system", "df", "--format", "json"])
        .and_then(|said| serde_json::from_str::<Vec<Value>>(&said).map_err(|_| "podman could not answer".into()));
    match rows {
        Ok(rows) => {
            let bytes = rows
                .iter()
                .filter(|row| row["Type"] != "Local Volumes")
                .filter_map(|row| row["RawReclaimable"].as_u64())
                .sum();
            send(out, "Podman", bytes);
        }
        Err(why) => out.send(containers_item("Podman").cant_tell(why)),
    }
}
