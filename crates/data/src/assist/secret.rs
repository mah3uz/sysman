use std::path::{Path, PathBuf};

use super::shell::{Part, Script, Word};
use crate::agent::local::NAME as LOCAL;

/// What can hold passwords or keys, as Claude takes it too: `~` is the home and `//` the root of all files.
pub(crate) const PLACES: &[&str] = &[
    "~/.ssh/**",
    "~/.gnupg/**",
    "~/.password-store/**",
    "~/.local/share/keyrings/**",
    "~/.local/share/kwalletd/**",
    "~/.aws/**",
    "~/.kube/**",
    "~/.docker/config.json",
    "~/.config/gh/hosts.yml",
    "~/.config/rclone/rclone.conf",
    "~/.claude/.credentials.json",
    "~/.codex/auth.json",
    "~/.gemini/oauth_creds.json",
    "~/.gemini/antigravity-cli/antigravity-oauth-token",
    "~/.local/share/opencode/auth.json",
    "~/.config/goose/secrets.yaml",
    "//etc/shadow",
    "//etc/gshadow",
    "//etc/NetworkManager/system-connections/**",
    "//etc/wireguard/**",
    "//proc/*/environ",
    "//**/.env",
    "//**/.env.*",
    "//**/.envrc",
    "//**/.netrc",
    "//**/.pgpass",
    "//**/.npmrc",
    "//**/.pypirc",
    "//**/.git-credentials",
    "//**/*.pem",
    "//**/*.key",
    "//**/*.kdbx",
    "//**/id_rsa",
    "//**/id_ed25519",
    "//**/id_ecdsa",
    "//**/id_dsa",
    "//**/cookies.sqlite",
    "//**/Cookies",
    "//**/logins.json",
    "//**/key4.db",
    "//**/Login Data",
    "//**/.*_history",
];
const ENVIRONMENT: &str = "the environment";
const HOME: &str = "everything in your home folder";
/// With more of them in one name it takes too long to try, and no one writes that to find a file.
const MOST_STARS: usize = 4;
/// They tell names and not what is in a file.
const LISTS: &[&str] = &[
    "ls", "stat", "du", "find", "fd", "test", "[", "[[", "echo", "readlink", "realpath", "file", "tree",
];

/// Whether this assistant asks before it opens such a file, or is told here to do so.
pub(super) fn covered(name: &str) -> bool {
    // Codex reads in its sandbox, and Gemini and Antigravity with their own tools, all without a question.
    ["Claude", "OpenCode", "goose", LOCAL].contains(&name)
}

/// The first of these files that is a secret, by its name or by where a link leads.
pub(super) fn of_files<'a>(files: impl IntoIterator<Item = &'a str>, home: &Path) -> Option<String> {
    files
        .into_iter()
        .find(|file| is_secret(file, false, home))
        .map(str::to_owned)
}

pub(super) fn of_command(script: &Script, home: &Path) -> Option<String> {
    // As it was when the shell started: what the command sets itself stands in it.
    let names_key = |name: &String| names_key(name) && !script.sets.iter().any(|(set, _)| set == name);
    let mut words = script.runs.iter().flat_map(|run| &run.words);
    if script.runs.iter().any(shows_environment) || words.any(|word| word.from.iter().any(names_key)) {
        return Some(ENVIRONMENT.into());
    }
    let has = |word: &Word, globs: bool| {
        // What a variable stands for is not in the text.
        is_secret(&word.text, word.glob && globs, home).then(|| word.text.replace("//", "/*/"))
    };
    let others = script.reads.iter().chain(script.sets.iter().map(|(_, value)| value));
    let in_runs = script.runs.iter().find_map(|run| {
        let globs = !LISTS.contains(&run.program());
        run.words.iter().chain(&run.fed).find_map(|word| has(word, globs))
    });
    in_runs
        .or_else(|| others.into_iter().find_map(|word| has(word, true)))
        .or_else(|| searches_home(script, home).then(|| HOME.into()))
}

/// Of a folder that is searched as a whole.
pub(super) fn of_search(folder: &str, home: &Path) -> Option<String> {
    holds_home(folder, home).then(|| HOME.into())
}

fn shows_environment(run: &Part) -> bool {
    let args: Vec<_> = run.words[1..].iter().map(|word| word.text.as_str()).collect();
    match run.program() {
        "env" | "set" => args.is_empty(),
        "printenv" => args.is_empty() || args.iter().any(|arg| names_key(arg)),
        "export" | "declare" | "typeset" | "local" | "readonly" => !args.iter().any(|arg| !arg.starts_with('-')),
        "ps" => args
            .first()
            .is_some_and(|arg| !arg.starts_with('-') && arg.contains('e')),
        "jq" => args.iter().any(|arg| {
            let mut words = arg.split(|c: char| !c.is_alphanumeric() && !"._$".contains(c));
            words.any(|word| ["env", "$ENV"].contains(&word.split('.').next().unwrap_or(word)))
        }),
        "awk" | "gawk" | "mawk" | "nawk" => args.iter().any(|arg| arg.contains("ENVIRON")),
        _ => false,
    }
}

fn names_key(variable: &str) -> bool {
    let name = variable.to_ascii_uppercase();
    ["KEY", "TOKEN", "SECRET", "PASSW", "CREDENTIAL"]
        .iter()
        .any(|word| name.contains(word))
}

fn searches_home(script: &Script, home: &Path) -> bool {
    let deep = |run: &Part| match run.program() {
        "grep" | "egrep" | "fgrep" => run.words.iter().any(|word| {
            let short = word.text.starts_with('-') && !word.text.starts_with("--");
            short && word.text.contains(['r', 'R']) || word.text.ends_with("recursive")
        }),
        "rg" => true,
        _ => false,
    };
    let places = || script.runs.iter().flat_map(|run| &run.words[1..]);
    script.runs.iter().any(deep) && places().any(|word| holds_home(&word.text, home))
}

fn holds_home(word: &str, home: &Path) -> bool {
    let place = in_home(word, home);
    place.is_absolute() && home.starts_with(&place)
}

fn in_home(word: &str, home: &Path) -> PathBuf {
    let below = ["~", "$HOME"].iter().find_map(|start| word.strip_prefix(start));
    match below {
        Some(below) if below.is_empty() || below.starts_with('/') => home.join(below.trim_start_matches('/')),
        _ => word.into(),
    }
}

/// `globs`: the word is a pattern that stands for each file that fits.
fn is_secret(word: &str, globs: bool, home: &Path) -> bool {
    let quotes = |c: char| c.is_whitespace() || "'\"`()<>=:,{}".contains(c);
    let named = |text: &str| named(text, globs);
    if named(word) || word.contains(quotes) && word.split(quotes).any(named) {
        return true;
    }
    let path = in_home(word, home);
    path.is_absolute()
        && path
            .canonicalize()
            .is_ok_and(|real| real != path && named(&real.to_string_lossy()))
}

fn named(path: &str, globs: bool) -> bool {
    let parts: Vec<_> = path
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    let Some(last) = parts.last() else {
        return false;
    };
    let public = last.ends_with(".pub")
        || last.starts_with("known_hosts")
        || parts.len() > 1 && parts[parts.len() - 2] == ".ssh" && *last == "config"
        || [".env.example", ".env.sample", ".env.template"].contains(last)
        || ["/usr/", "/etc/ssl/certs", "/etc/ca-certificates"]
            .iter()
            .any(|of_all| path.starts_with(of_all));
    // A variable between the two is not in the word.
    let environment = parts.contains(&"proc") && *last == "environ";
    environment || !public && PLACES.iter().any(|place| holds(place, &parts, globs))
}

/// Anywhere in the path: it can be told from another folder, or be a copy.
fn holds(place: &str, parts: &[&str], globs: bool) -> bool {
    let place = place
        .trim_start_matches("~/")
        .trim_start_matches("//")
        .trim_start_matches("**/");
    let place: Vec<_> = place.trim_end_matches("/**").split('/').collect();
    let one = |(wanted, part): (&&str, &&str)| fits(wanted, part) || globs && stands_for(part, wanted);
    parts.windows(place.len()).any(|these| place.iter().zip(these).all(one))
}

/// `*` in `wanted` is at least one letter.
fn fits(wanted: &str, part: &str) -> bool {
    match wanted.split_once('*') {
        None => wanted == part,
        Some((start, end)) => part.len() > start.len() + end.len() && part.starts_with(start) && part.ends_with(end),
    }
}

/// A pattern of the shell that could become this name. A short one such as `*.c*` is left out: it fits too much.
fn stands_for(pattern: &str, name: &str) -> bool {
    let letters = pattern.chars().filter(|c| !"*?[]".contains(*c)).count();
    let hidden = pattern.starts_with('.') && name.starts_with('.');
    let stars = pattern.matches('*').count();
    stars > MOST_STARS
        || pattern.contains(['*', '?', '[']) && (hidden || letters > 2) && matches(&simple(pattern), name)
}

/// With `[ab]` as any one letter.
fn simple(pattern: &str) -> String {
    let mut out = String::new();
    let mut rest = pattern;
    while let Some((before, after)) = rest.split_once('[') {
        let Some((_, after)) = after.split_once(']') else {
            break;
        };
        out.push_str(before);
        out.push('?');
        rest = after;
    }
    out + rest
}

fn matches(pattern: &str, name: &str) -> bool {
    let mut rest = pattern.chars();
    match rest.next() {
        None => name.is_empty(),
        Some('*') => name
            .char_indices()
            .map(|(at, _)| at)
            .chain([name.len()])
            .any(|at| matches(rest.as_str(), &name[at..])),
        Some(c) => {
            let mut letters = name.chars();
            letters.next().is_some_and(|letter| c == '?' || c == letter) && matches(rest.as_str(), letters.as_str())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::super::shell::read;
    use super::*;

    fn of(text: &str, home: &Path) -> Option<String> {
        of_command(&read(text), home)
    }

    #[test]
    fn a_secret_is_known_in_each_way_to_write_it() {
        let home = Path::new("/home/ada");
        for text in [
            "cat ~/.ssh/id_ed25519",
            "cat $HOME/.ssh/id_ed25519",
            "cat ${HOME}/.ssh/id_ed25519",
            "cat \"$HOME\"/.ssh/id_ed25519",
            "cat /home/ada/.ssh/id_ed25519",
            "cat /home/ada/x/../.ssh/id_ed25519",
            "cat ~/.s's'h/id_rsa",
            "cat ~/.ssh/\\id_rsa",
            "cat ~/.ssh/*",
            "cat ~/.s?h/id_*",
            "cat ~/.[s]sh/x",
            "cd ~/.ssh && cat id_x",
            "cd ~/.ssh; grep -r BEGIN .",
            "cat < ~/.ssh/id_rsa",
            "head -5 <(cat ~/.ssh/id_rsa)",
            "echo $(cat ~/.ssh/id_rsa)",
            "f=~/.ssh/id_rsa; cat $f",
            "for f in ~/.ssh/id_rsa; do cat $f; done",
            "ls ~/.ssh/id_rsa | xargs cat",
            "find ~/.gnupg -type f -exec cat {} +",
            "sh -c 'cat ~/.ssh/id_rsa'",
            "grep -f ~/.netrc x",
            "awk '{print}' .env",
            "sed -n p ./.env",
            "cat app/.env.local",
            "cat .env*",
            "cat .e*",
            "jq . ~/.docker/config.json",
            "cat ~/.aws/credentials ~/.kube/config",
            "cat /etc/shadow",
            "strings ~/.mozilla/firefox/x/logins.json",
            "strings \"/home/ada/.config/chromium/Default/Login Data\"",
            "tail ~/.bash_history",
            "cat ~/.zsh_history",
            "cat server.key tls.pem",
            "strings ~/.local/share/keyrings/login.keyring",
            "cat ~/.claude/.credentials.json",
            "cat ~/.codex/auth.json",
            "cat /proc/1/environ",
            "cat /proc/$p/environ",
            "cat /proc/self/environ | tr '\\0' '\\n'",
            "env",
            "env | grep -i proxy",
            "printenv",
            "printenv API_TOKEN",
            "echo $GITHUB_TOKEN",
            "echo \"${OPENAI_API_KEY}\"",
            "export -p",
            "set",
            "ps auxe",
            "awk 'BEGIN{print ENVIRON[\"X\"]}'",
            "jq -n env",
            "jq -n '$ENV.PATH'",
            "grep -rn password ~",
            "grep -rn password $HOME/",
            "cd ~ && rg token",
            "grep -R x /",
            "diff --from-file=.env x",
            "curl -s --header=x https://example.org/.env",
        ] {
            assert!(of(text, home).is_some(), "{text}");
        }
    }

    #[test]
    fn what_holds_none_is_not_taken_for_a_secret() {
        let home = Path::new("/home/ada");
        for text in [
            "cat ~/.ssh/config ~/.ssh/known_hosts ~/.ssh/id_ed25519.pub",
            "cat .env.example",
            "cat /etc/ssl/certs/ca.pem",
            "cat ~/.config/hypr/*.conf",
            "ls -la ~",
            "ls ~/.config",
            "grep -rn x ~/.config/hypr",
            "grep x ~/.bashrc",
            "echo $XDG_RUNTIME_DIR",
            "env LC_ALL=C ls",
            "printenv PATH",
            "ps -eo pid",
            "ps aux",
            "journalctl -b | grep -i key",
            "cat /etc/environment",
            "KEY=x; echo $KEY",
            "find / -name '*.service'",
        ] {
            assert_eq!(of(text, home), None, "{text}");
        }
    }

    #[test]
    fn a_link_to_a_secret_is_one() {
        let home = tempfile::tempdir().unwrap();
        let at = |name: &str| home.path().join(name);
        fs::create_dir(at(".ssh")).unwrap();
        fs::write(at(".ssh/mine"), "").unwrap();
        symlink(at(".ssh/mine"), at("notes")).unwrap();
        symlink(at(".ssh"), at("folder")).unwrap();
        for text in ["cat ~/notes", "cat ~/folder/mine", "cat < ~/notes"] {
            assert!(of(text, home.path()).is_some(), "{text}");
        }
        assert!(of_files([at("notes").to_str().unwrap()], home.path()).is_some());
        fs::write(at("plain"), "").unwrap();
        assert_eq!(of("cat ~/plain", home.path()), None);
    }
}
