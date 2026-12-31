use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::super::keep::Hold;
use super::catalogue::Packages;
use super::held::{self, Ended};
use super::unpack::size;
use super::{Halt, Phase, Problem, Work, disk};

pub(super) const REGISTRY: &str = "https://registry.npmjs.org/";
pub(super) const HOST: &str = "registry.npmjs.org";
/// npm itself gives up on a silent server long before.
const AT_MOST: Duration = Duration::from_secs(3600);

/// All that npm learns of the environment besides its own folders: how to reach the network, and whom to trust there.
pub(super) const NETWORK: &[&str] = &[
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
];

/// Puts exactly the packages of the list into `new`. npm checks the hash of each, and none of them may run anything.
pub(super) fn packages(
    packages: &Packages,
    whole: bool,
    node: &Path,
    (new, build): (&Path, &Path),
    what: &'static str,
    work: &Work,
) -> Result<(), Halt> {
    let place = build.join("npm");
    fs::create_dir_all(&place).map_err(disk)?;
    let [user, global, cache] = ["user.npmrc", "global.npmrc", "cache"].map(|name| place.join(name));
    for (file, text) in [
        (&new.join("package.json"), packages.list),
        (&new.join("package-lock.json"), packages.lock),
        (&user, ""),
        (&global, ""),
    ] {
        fs::write(file, text).map_err(disk)?;
    }
    let mut args: Vec<String> = ["ci", "--ignore-scripts", "--omit=dev"].map(str::to_owned).into();
    if !whole {
        args.push("--omit=optional".into());
    }
    args.extend(["--no-audit", "--no-fund", "--no-update-notifier", "--loglevel=error"].map(str::to_owned));
    args.push(format!("--registry={REGISTRY}"));
    args.push(format!("--userconfig={}", user.display()));
    args.push(format!("--globalconfig={}", global.display()));
    args.push(format!("--cache={}", cache.display()));
    let mut env: BTreeMap<_, _> = env::vars()
        .filter(|(name, _)| NETWORK.contains(&name.as_str()))
        .collect();
    let folders = [node.to_owned(), PathBuf::from("/usr/bin"), PathBuf::from("/bin")];
    env.insert("PATH".into(), held::paths(&folders));
    env.insert("NODE_USE_SYSTEM_CA".into(), "1".into());
    let mut job = held::job(&node.join("npm"), args, env, &place)?;
    job.folder = new.to_owned();
    if let Hold::All(writable) = &mut job.hold {
        writable.push(new.to_owned());
    }
    let (bytes, _) = packages.size(whole);
    work.tell(Phase::Fetching(what), 0, bytes);
    let ended = held::run(
        &job,
        None,
        |_, _| false,
        AT_MOST,
        || work.go_on(),
        |_| {
            work.tell(Phase::Fetching(what), size(&cache).min(bytes), bytes);
        },
    )?;
    if ended.well {
        Ok(())
    } else {
        Err(problem(&ended).into())
    }
}

fn problem(ended: &Ended) -> Problem {
    let said = |codes: &[&str]| codes.iter().any(|code| ended.said.contains(code));
    if said(&["EINTEGRITY"]) {
        Problem::WrongContent
    } else if said(&["ENOSPC", "EDQUOT"]) {
        Problem::DiskFull
    } else if said(&["ENOTFOUND", "EAI_AGAIN", "ENETUNREACH", "EHOSTUNREACH", "ECONNREFUSED"]) {
        Problem::NoNetwork
    } else if said(&["E401", "E403", "E407", "E451"]) {
        Problem::Blocked(HOST.into())
    } else if said(&["CERT", "certificate"]) {
        Problem::NotSafe(HOST.into())
    } else if ended.late || said(&["ETIMEDOUT", "ECONNRESET", "ERR_SOCKET", "EIDLETIMEOUT", "network"]) {
        Problem::Broken(HOST.into())
    } else {
        Problem::Unexpected(ended.said.clone())
    }
}
