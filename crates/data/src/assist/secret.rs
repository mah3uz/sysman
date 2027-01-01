use std::collections::{HashMap, HashSet};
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
    "~/.config/git/credentials",
    "~/.config/gcloud/**",
    "~/.config/containers/auth.json",
    "~/.config/rclone/rclone.conf",
    "~/.claude/.credentials.json",
    "~/.codex/auth.json",
    "~/.gemini/oauth_creds.json",
    "~/.gemini/antigravity-cli/antigravity-oauth-token",
    "~/.local/share/opencode/auth.json",
    "~/.config/goose/secrets.yaml",
    "~/.local/share/fish/fish_history",
    "~/.cargo/credentials.toml",
    "~/.terraform.d/credentials.tfrc.json",
    "~/.my.cnf",
    "//etc/shadow",
    "//etc/gshadow",
    "//etc/NetworkManager/system-connections/**",
    "//etc/wireguard/**",
    "//etc/ssh/ssh_host_*_key",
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
    "//**/*.p12",
    "//**/*.pfx",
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
/// A longer or deeper folder takes too long to try with each word, so it counts as a secret.
const LONGEST: usize = 512;
const DEEPEST: usize = 32;
/// They tell names and not what is in a file.
const LISTS: &str = "ls stat du find fd fdfind test [ [[ echo printf readlink realpath basename dirname namei file tree \
    getfacl lsattr ssh-keygen for select";
const KEYS: &str = "KEY TOKEN SECRET PASSW CREDENTIAL";
/// More that a variable with a key in it can be named after, or that can be a part of an address with a password.
const TOPICS: &str = "API AUTH PASS PROXY URL DATABASE DB_ POSTGRES MYSQL REDIS ACCESS GITHUB GH_ GITLAB OPENAI ANTHROPIC CLAUDE GEMINI AWS HF_";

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

/// `folder`: where the command is started, if that is known.
pub(super) fn of_command(script: &Script, folder: Option<&str>, home: &Path) -> Option<String> {
    let runs = &script.runs;
    let set: HashMap<_, _> = script.sets.iter().map(|(name, value)| (name.as_str(), value)).collect();
    // As it was when the shell started: what the command sets itself stands in it.
    let names_key = |name: &String| names_key(name) && !set.contains_key(name.as_str());
    let shown = |(at, run)| shows_environment(run) && !(run.piped && runs.get(at + 1).is_some_and(sifts));
    let mut words = runs
        .iter()
        .filter(|run| !["test", "[", "[["].contains(&run.program()))
        .flat_map(|run| run.words.iter().chain(&run.fed));
    if runs.iter().enumerate().any(shown) || words.any(|word| word.from.iter().any(names_key)) {
        return Some(ENVIRONMENT.into());
    }

    let lists = |run: &&Part| {
        // The names that they look for can stand in a file, and what is in it is shown then.
        let from_file = |word: &Word| {
            let short = run.program() == "file" && word.text.starts_with('-') && word.text.contains('f');
            short || ["--files", "-files0"].iter().any(|start| word.text.starts_with(start))
        };
        LISTS.split_whitespace().any(|one| one == run.program()) && !run.words.iter().any(from_file)
    };
    let readers = || runs.iter().filter(|run| !lists(run));
    let filled = script.sets.iter().filter(|(_, value)| value.made || value.open);
    let filled: HashSet<_> = filled.map(|(name, _)| name.as_str()).chain(["_"]).collect();
    let printed = |word: &Word| {
        let from_names = word.from.is_empty() && !word.text.contains('{')
            || word.from.iter().any(|name| filled.contains(name.as_str()));
        word.open && (word.made || from_names) || word.text.contains("{}") || word.text.starts_with("--files")
    };
    // What a program lists becomes the files that another one opens.
    let passed_on = readers().any(|run| run.given || run.words.iter().any(printed)) || script.reads.iter().any(printed);
    let mut opened = readers().flat_map(|run| &run.words).chain(&script.reads);
    let from_sets = passed_on || opened.any(|word| word.open);

    let mut place = Place {
        folder: folder.map(str::to_owned),
        home,
        set,
    };
    for run in runs {
        let args = &run.words[1..];
        if ["cd", "pushd"].contains(&run.program()) {
            place.enter(args);
            match &place.folder {
                Some(folder) if is_endless(folder) => return place.folder,
                _ => continue,
            }
        }
        let listed = lists(&run);
        if listed && !passed_on {
            continue;
        }
        let skipped = pattern(run);
        let named = args.iter().enumerate();
        let named = named.filter(|(at, word)| Some(*at) != skipped && !word.text.starts_with("--exclude"));
        let found = named
            .map(|(_, word)| word)
            .chain(&run.fed)
            .find_map(|word| place.secret(word, word.glob));
        let looked_for = || found_names(run).into_iter().find_map(|word| place.secret(&word, true));
        let deep = || if listed { passes_all(run) } else { searches(run) };
        let whole = || if deep() { place.searched(run, skipped) } else { None };
        if let Some(what) = found.or_else(looked_for).or_else(whole) {
            return Some(what);
        }
    }
    let sets = script.sets.iter().filter(|_| from_sets).map(|(_, value)| value);
    script
        .reads
        .iter()
        .chain(sets)
        .find_map(|word| place.secret(word, word.glob))
}

/// Of a folder that is searched as a whole.
pub(super) fn of_search(folder: &str, home: &Path) -> Option<String> {
    let whole = folder.trim_end_matches(['*', '/']);
    let place = if whole.is_empty() && folder.starts_with('/') {
        "/".into()
    } else {
        in_home(whole, home)
    };
    if !place.is_absolute() {
        return None;
    }
    if home.starts_with(&place) {
        return Some(HOME.into());
    }
    let place = place.strip_prefix(home).ok()?;
    let mut fixed = PLACES.iter().filter_map(|secret| secret.strip_prefix("~/"));
    fixed
        .any(|secret| Path::new(secret).starts_with(place))
        .then(|| format!("everything in {whole}"))
}

/// Where a command looks.
struct Place<'a> {
    folder: Option<String>,
    home: &'a Path,
    set: HashMap<&'a str, &'a Word>,
}

impl Place<'_> {
    fn enter(&mut self, args: &[Word]) {
        let to = args.iter().find(|word| !word.text.starts_with('-'));
        self.folder = Some(to.map_or("~".into(), |word| self.at(word)));
    }

    /// The whole name, as far as the command tells it.
    fn at(&self, word: &Word) -> String {
        let first = word.from.first();
        let first = first.filter(|_| word.text.is_empty() || word.text.starts_with('/'));
        let start = first.and_then(|name| self.set.get(name.as_str()));
        let start = start.filter(|value| !is_endless(&value.text));
        let name = start.map_or("", |value| &value.text).to_owned() + &word.text;
        match &self.folder {
            Some(folder) if !name.starts_with(['/', '~', '$']) => format!("{}/{name}", folder.trim_end_matches('/')),
            _ => name,
        }
    }

    fn secret(&self, word: &Word, globs: bool) -> Option<String> {
        // What a variable stands for is not in the text.
        let alone = is_secret(&word.text, globs, self.home).then(|| word.text.replace("//", "/*/"));
        alone.or_else(|| {
            let whole = Some(self.at(word)).filter(|whole| *whole != word.text && !word.text.starts_with('-'));
            whole.filter(|whole| is_secret(whole, globs, self.home))
        })
    }

    /// Of a program that goes through folders, and without one through the folder that it is in.
    fn searched(&self, run: &Part, skipped: Option<usize>) -> Option<String> {
        let words = run.words[1..].iter().enumerate();
        let words = words.filter(|(at, word)| Some(*at) != skipped && !word.text.starts_with('-'));
        let known = |word: &Word| {
            let start = word.from.first().and_then(|name| self.set.get(name.as_str()));
            let bare = word.text.trim_matches(['/', '*']).is_empty();
            !word.open || !bare || start.is_some_and(|value| !value.open)
        };
        let mut told = words.clone().filter(|(_, word)| known(word));
        let named = told.find_map(|(_, word)| of_search(&self.at(word), self.home));
        let number = |word: &Word| word.text.bytes().all(|b| b.is_ascii_digit());
        // One of them can still be the pattern.
        let here = words.filter(|(_, word)| word.open || !number(word)).count() <= usize::from(skipped.is_none());
        named.or_else(|| of_search(self.folder.as_deref().filter(|_| here)?, self.home))
    }
}

const SEARCHES: [&str; 5] = ["grep", "egrep", "fgrep", "zgrep", "rg"];

/// Where the pattern of `grep` and the like stands, if it can be told from the files.
fn pattern(run: &Part) -> Option<usize> {
    let flags = match run.program() {
        "jq" => "rcnsSaCMj",
        "rg" => "FHILNPSUVacilnoqsuvwxz",
        program if SEARCHES.contains(&program) => "EFGHILPRTUVZabchilnoqrsvwxyz",
        _ => return None,
    };
    let args = &run.words[1..];
    let at = args
        .iter()
        .position(|word| !word.text.starts_with('-') || word.text.len() < 2)?;
    let end = args[..at].iter().position(|word| word.text == "--");
    let at = end.map_or(at, |end| end + 1);
    let plain = |word: &Word| {
        let letters = &word.text[1..];
        let long = [
            "--",
            "--color",
            "--hidden",
            "--recursive",
            "--ignore-case",
            "--line-number",
            "--no-heading",
        ];
        word.text.contains('=') || long.contains(&word.text.as_str()) || letters.chars().all(|c| flags.contains(c))
    };
    // Here the pattern comes from elsewhere, so all the others are files.
    let elsewhere = |word: &Word| {
        let short = word.text.starts_with('-') && !word.text.starts_with("--");
        short && word.text.contains(['e', 'f']) || ["--reg", "--f"].iter().any(|start| word.text.starts_with(start))
    };
    (args[..at].iter().all(plain) && !args.iter().any(elsewhere)).then_some(at)
}

/// What `find` or `fd` looks for, as patterns of the shell.
fn found_names(run: &Part) -> Vec<Word> {
    let args = &run.words[1..];
    let after = |options: &[&str]| -> Vec<&str> {
        let pairs = args.windows(2).filter(|two| options.contains(&two[0].text.as_str()));
        pairs.map(|two| two[1].text.as_str()).collect()
    };
    let names: Vec<String> = match run.program() {
        "find" => {
            let any_case = after(&["-iname", "-ipath", "-iwholename"])
                .into_iter()
                .map(str::to_lowercase);
            let exact = after(&["-name", "-path", "-wholename"]).into_iter().map(str::to_owned);
            let regex = after(&["-regex", "-iregex"]).into_iter();
            let regex = regex.map(|text| text.replace(".*", "*").replace('\\', ""));
            exact.chain(any_case).chain(regex).collect()
        }
        "fd" | "fdfind" => {
            let ends = after(&["-e", "--extension"]).into_iter().map(|end| format!("*.{end}"));
            let first = args.iter().find(|word| !word.text.starts_with('-'));
            let part =
                first.map(|word| format!("*{}*", word.text.trim_matches(['^', '$', '*', '.']).replace('\\', "")));
            ends.chain(part).collect()
        }
        _ => vec![],
    };
    let word = |text| Word {
        text,
        ..Word::default()
    };
    names.into_iter().map(word).collect()
}

/// Of `find` and `fd`: whether nothing that they are given leaves out most files.
fn passes_all(run: &Part) -> bool {
    let args: Vec<_> = run.words[1..].iter().map(|word| word.text.as_str()).collect();
    let letters = |text: &str| text.chars().filter(|c| !"*?[].^$".contains(*c)).count();
    match run.program() {
        "find" => {
            let named = |at: &usize| {
                let ends = ["name", "path", "regex"];
                let option = args[*at].starts_with('-') && ends.iter().any(|end| args[*at].ends_with(end));
                let not = *at > 0 && ["!", "-not"].contains(&args[at - 1]);
                option && !not && args.get(at + 1).is_some_and(|text| letters(text) > 2)
            };
            let others = args.iter().filter(|arg| ["-o", "-or", ","].contains(arg)).count();
            (0..args.len()).filter(named).count() <= others
        }
        "fd" | "fdfind" => {
            let first = args.iter().find(|arg| !arg.starts_with('-'));
            !args.contains(&"-e") && first.is_none_or(|text| letters(text) < 3)
        }
        _ => false,
    }
}

/// `grep` with a pattern that leaves only variables of which the name has nothing to do with a key.
fn sifts(run: &Part) -> bool {
    let args = &run.words[1..];
    let fits = |part: &str| {
        let part = part.replace(['(', ')'], "").to_ascii_uppercase();
        let part = part.trim_matches(['^', '$', '\\', '.', '*', '=']);
        let plain = part.len() > 2 && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        let mut keys = KEYS.split(' ').chain(TOPICS.split_whitespace());
        plain && !keys.any(|key| key.contains(part) || part.contains(key))
    };
    let allowed = |word: &Word| match word.text.strip_prefix('-') {
        Some(letters) => letters.starts_with("-color") || letters.chars().all(|c| "iEFPwnoqe".contains(c)),
        None => !word.open && word.text.split('|').all(fits),
    };
    let grep = ["grep", "egrep", "fgrep", "rg"].contains(&run.program());
    grep && !run.given && args.iter().all(allowed) && args.iter().any(|word| !word.text.starts_with('-'))
}

fn shows_environment(run: &Part) -> bool {
    let args: Vec<_> = run.words[1..].iter().map(|word| word.text.as_str()).collect();
    match run.program() {
        "env" => true,
        "set" => args.is_empty(),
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
    KEYS.split(' ').any(|word| name.contains(word))
}

/// Whether it reads all that is below a folder.
fn searches(run: &Part) -> bool {
    let program = run.program();
    let option = |word: &Word| {
        let short = word.text.starts_with('-') && !word.text.starts_with("--");
        short && word.text.contains(['r', 'R']) || word.text.starts_with("--rec") || word.text.ends_with("recurse")
    };
    let asks = program == "diff" || SEARCHES.contains(&program);
    program == "rg" || asks && run.words.iter().any(option)
}

fn is_endless(folder: &str) -> bool {
    folder.len() > LONGEST || folder.matches('/').count() > DEEPEST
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
        || last.starts_with("authorized_keys")
        || parts.len() > 1 && parts[parts.len() - 2] == ".ssh" && *last == "config"
        || [".env.example", ".env.sample", ".env.template"].contains(last)
        || ["/usr/", "/nix/store/", "/etc/ssl/certs", "/etc/ca-certificates"]
            .iter()
            .any(|of_all| path.starts_with(of_all));
    // A variable between the two is not in the word.
    let environment = parts.contains(&"proc") && *last == "environ";
    environment || !public && PLACES.iter().any(|place| holds(place, &parts, globs))
}

/// Anywhere in the path: it can be told from another folder, or be a copy.
fn holds(place: &str, parts: &[&str], globs: bool) -> bool {
    let at_home = place.starts_with("~/");
    let browser = parts
        .iter()
        .any(|part| part.contains("mozilla") || part.contains("firefox"));
    let place = place
        .trim_start_matches("~/")
        .trim_start_matches("//")
        .trim_start_matches("**/");
    let place: Vec<_> = place.trim_end_matches("/**").split('/').collect();
    let one = |at: usize, wanted: &str, part: &str| {
        // In such a folder any name will do, but for the hidden ones.
        let any = at_home && at > 0 && part == "*" && !wanted.starts_with('.');
        // Files that only end in the same way are in every project.
        let common =
            place.len() == 1 && !browser && !wanted.contains('*') && !wanted.starts_with('.') && part.starts_with("*.");
        fits(wanted, part) || globs && (any || !common && stands_for(part, wanted))
    };
    parts.windows(place.len()).any(|these| {
        place
            .iter()
            .zip(these)
            .enumerate()
            .all(|(at, (wanted, part))| one(at, wanted, part))
    })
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
        of_command(&read(text), None, home)
    }

    #[test]
    fn a_secret_is_known_in_each_way_to_write_it() {
        let home = Path::new("/home/ada");
        for text in [
            "xargs grep -I netrc ~/.netrc",
            "cat < \"$(ls ~/.ssh/id_rsa)\"",
            "grep -- -l .env",
            "env | grep -i access",
            "env | grep -i db_",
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
            "grep -rn password ~/.config",
            "rg token ~/.config",
            "grep -r token ~/.local/share",
            "cd ~/.config && rg -A 3 token",
            "grep -r x ~/.config/*",
            "P=~/.config; grep -r x $P/",
            "diff -r ~/.config /srv/x",
            "find ~ -type f -exec grep -l password {} +",
            "find ~ -type f | xargs grep -l password",
            "find ~/.config -type f -not -name x.log | xargs grep x",
            "find ~ -name 'id_*' -exec cat {} +",
            "find ~ -name '.env*' | xargs cat",
            "find ~ -iname 'ID_RSA' -exec cat {} +",
            "find / -name '*.pem' -exec cat {} +",
            "find / -name '*.pem' | xargs cat",
            "for f in $(find / -name '*.pem'); do cat $f; done",
            "find / -name '*.pem' | while read -r f; do cat \"$f\"; done",
            "fd -H '^\\.env$' ~ -x cat",
            "fd -e pem -x cat",
            "cat ~/.config/gh/*",
            "cat ~/.codex/*",
            "cat ~/.docker/*",
            "cd ~/.config/gh && cat hosts.yml",
            "cd ~/.codex; cat auth.json",
            "cd ~/.config/gh && cat *",
            "cd ~/.config && cat gh/hosts.yml",
            "cd ~/.codex && cat < auth.json",
            "d=~/.config/gh; cat $d/hosts.yml",
            "f=~/.netrc; cat < $f",
            "cat $'/home/me/.ssh/id_rsa'",
            "echo ${GITHUB_TOKEN:-none}",
            "echo ${OPENAI_API_KEY:0:5}",
            "cat <<< $GITHUB_TOKEN",
            "cat <<E\n${GITHUB_TOKEN}\nE",
            "env -0",
            "env LC_ALL=C",
            "env -u X",
            "env -u X LC_ALL=C",
            "cat ~/.config/git/credentials",
            "cat ~/.cargo/credentials.toml",
            "cat ~/.local/share/fish/fish_history",
            "cat ~/.config/gcloud/credentials.db",
            "cat ~/.my.cnf",
            "cat ~/.config/containers/auth.json",
            "cat ~/.terraform.d/credentials.tfrc.json",
            "cat server.p12 x.pfx",
            "cat /etc/ssh/ssh_host_rsa_key",
            "env | grep -i openai",
            "env | grep -v XDG",
            "env | grep .",
            "env | grep -E 'XDG|'",
            "env | grep -i token",
            "env | cat; grep XDG x",
            "env | cat $(grep XDG x)",
            "env | { grep -q XDG; cat; }",
            "env | (grep -q XDG; cat)",
            "env || grep XDG x",
            "ls -la ~/.ssh && cat ~/.ssh/id_rsa",
            "grep -e x .env",
            "rg -g .env x",
            "jq . .env",
            "ls ~/.ssh/id_rsa | xargs -I% cat %",
            "file -f ~/.ssh/id_rsa",
            "du --files0-from=.env",
            "rg --glob .env x",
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
            "ls -la ~/.ssh",
            "stat -c '%a' ~/.ssh/id_ed25519",
            "stat ~/.ssh/id_ed25519",
            "test -f .env",
            "test -f .env && echo yes",
            "find / -name '*.pem'",
            "find / -name '*.pem' 2>/dev/null | head",
            "du -sh ~/.gnupg",
            "ls -la ~/.ssh | grep id_",
            "cd ~/.ssh && ls -la",
            "find ~ -type f -size +1G -exec ls -lh {} +",
            "ssh-keygen -lf ~/.ssh/id_ed25519",
            "cat ~/.ssh/authorized_keys",
            "[ -n \"$GITHUB_TOKEN\" ] && echo set",
            "echo ${GITHUB_TOKEN:+set}",
            "env | grep -i wayland",
            "printenv | grep WAYLAND",
            "env | grep -E '^(XDG|WAYLAND)_'",
            "jq '.env' package.json",
            "journalctl -b | grep Cookies",
            "grep -rn x . --exclude=.env",
            "grep -rn password ~/Projects/app",
            "cd ~/Projects/app && grep -rn password",
            "cd ~ && grep -rn password Projects/app",
            "find . -type f -exec grep -l x {} +",
            "find ~ -name '*.log' -exec grep -l x {} +",
            "grep -rn x ~/.local/share/applications",
            "d=$(ls | head -1); grep -rn x $d/",
            "grep -rn x /etc",
            "cat src/*.json",
            "cat /etc/*",
            "cat <<< $XDG_SESSION_TYPE",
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

    #[test]
    fn the_nix_store_is_everybodys_to_read() {
        let home = Path::new("/home/ada");
        assert_eq!(of("cat /nix/store/abc-openssl/etc/ssl/private.key", home), None);
        assert!(of("cat /srv/nix/store/private.key", home).is_some());
    }
}
