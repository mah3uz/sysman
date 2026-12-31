use std::path::{Path, PathBuf};

use super::card::Ground;
use super::rights::name;
use super::shell::{Part, SHELLS, Script, Word};
use super::source::{Places, from_home, interprets};

const TERMINAL: &str = "This runs by itself later, each time you open a terminal.";
const LOGIN: &str = "This runs by itself later, each time you log in.";
const START: &str = "This runs by itself later, each time you start the computer.";
const TIMES: &str = "This runs by itself later, at the times that are written in it.";
const APP: &str = "This runs by itself later, each time you open the app that it belongs to.";
const COMMAND: &str = "This runs by itself later, each time you use a command of this name.";
const GIT: &str = "This can run by itself later, each time you use git.";
const SSH: &str = "This can run by itself later, each time you use ssh.";
const KEYS: &str = "Whoever has the key that belongs to this can then log in to this computer at any time.";
const COPIES: &str = "This can copy files that the assistant wrote itself to another place, where sysman can't tell \
                      them from yours.";

/// With `/` at the end a folder, where everything in it counts.
const PLACES: &[(&str, &str)] = &[
    (".bashrc", TERMINAL),
    (".bash_profile", TERMINAL),
    (".bash_login", TERMINAL),
    (".bash_aliases", TERMINAL),
    (".bash_logout", TERMINAL),
    (".profile", TERMINAL),
    (".zshrc", TERMINAL),
    (".zshenv", TERMINAL),
    (".zprofile", TERMINAL),
    (".zlogin", TERMINAL),
    (".zlogout", TERMINAL),
    (".config/zsh/", TERMINAL),
    (".config/fish/", TERMINAL),
    (".config/autostart/", LOGIN),
    (".config/autostart-scripts/", LOGIN),
    (".config/plasma-workspace/", LOGIN),
    (".config/environment.d/", LOGIN),
    (".config/systemd/user/", LOGIN),
    (".local/share/systemd/user/", LOGIN),
    (".config/containers/systemd/", LOGIN),
    (".config/hypr/", LOGIN),
    (".config/sway/", LOGIN),
    (".config/i3/", LOGIN),
    (".config/niri/", LOGIN),
    (".xinitrc", LOGIN),
    (".xprofile", LOGIN),
    (".xsession", LOGIN),
    (".xsessionrc", LOGIN),
    (".ssh/authorized_keys", KEYS),
    (".ssh/authorized_keys2", KEYS),
    (".ssh/rc", KEYS),
    (".ssh/config", SSH),
    (".git/hooks/", GIT),
    (".git/config", GIT),
    (".config/git/", GIT),
    (".gitconfig", GIT),
    (".local/share/applications/", APP),
    (".local/share/dbus-1/services/", APP),
    (".local/bin/", COMMAND),
    ("/etc/profile", TERMINAL),
    ("/etc/profile.d/", TERMINAL),
    ("/etc/bash.bashrc", TERMINAL),
    ("/etc/bashrc", TERMINAL),
    ("/etc/zsh/", TERMINAL),
    ("/etc/xdg/autostart/", LOGIN),
    ("/etc/systemd/", START),
    ("/etc/crontab", TIMES),
    ("/etc/cron.d/", TIMES),
    ("/etc/cron.hourly/", TIMES),
    ("/etc/cron.daily/", TIMES),
    ("/etc/cron.weekly/", TIMES),
    ("/etc/cron.monthly/", TIMES),
    ("/var/spool/cron/", TIMES),
];

/// They count in every folder.
const GIT_FOLDERS: &[(&str, &str)] = &[(".git/hooks/", GIT), (".git/config", GIT)];

const RAISE: &[&str] = &["sudo", "doas", "pkexec", "run0"];
const COPY: &[&str] = &["cp", "mv", "ln", "install", "rsync", "scp"];
/// They write nothing into the files that they are given, or nothing that could run.
const HARMLESS: &[&str] = &[
    "cat",
    "bat",
    "less",
    "more",
    "head",
    "tail",
    "grep",
    "egrep",
    "fgrep",
    "rg",
    "ls",
    "eza",
    "tree",
    "stat",
    "file",
    "wc",
    "diff",
    "cmp",
    "md5sum",
    "sha256sum",
    "test",
    "[",
    "[[",
    "readlink",
    "realpath",
    "echo",
    "printf",
    "cut",
    "uniq",
    "tr",
    "rm",
    "rmdir",
    "unlink",
    "mkdir",
    "cd",
    "du",
    "find",
    "fd",
    "source",
    ".",
    "for",
    "chmod",
    "chown",
    "export",
    "kill",
    "pkill",
    "pgrep",
    "systemctl",
    "journalctl",
];
/// Settings of git that name a program.
const GIT_RUNS: &[&str] = &[
    "alias.",
    "hookspath",
    "pager",
    "editor",
    "fsmonitor",
    "command",
    "askpass",
    "helper",
    "external",
    "driver",
    "textconv",
    "program",
    "filter.",
    "include",
];

/// What a command would leave behind to run later, as far as its words show it.
pub(super) fn of_command(script: &Script, folder: Option<&PathBuf>, ground: &Ground) -> Vec<String> {
    let places = Places::of(script, folder, &ground.home);
    let mut all = vec![];
    for word in &script.writes {
        all.extend(leads(&word.text, &places, &ground.home));
    }
    for run in &script.runs {
        all.extend(of_run(run, &places, ground));
    }
    told(all)
}

/// What a change to this file makes run later. Its own name counts, and so does each link that leads to it.
pub(super) fn of_change(file: &Path, home: &Path) -> Vec<String> {
    let below = |inner: &str| home.join(inner).canonicalize();
    let linked = PLACES
        .iter()
        .filter(|(inner, _)| !inner.starts_with('/'))
        .find(|(inner, _)| {
            below(inner).is_ok_and(|real| {
                if inner.ends_with('/') {
                    file.starts_with(real)
                } else {
                    file == real
                }
            })
        });
    told(at(file, home).or(linked.map(|(_, says)| *says)).into_iter().collect())
}

fn told(mut all: Vec<&'static str>) -> Vec<String> {
    all.sort_unstable();
    all.dedup();
    all.into_iter().map(str::to_owned).collect()
}

fn of_run(run: &Part, places: &Places, ground: &Ground) -> Vec<&'static str> {
    let mut words = &run.words[..];
    if RAISE.contains(&name(&words[0].text)) {
        let program = words[1..]
            .iter()
            .position(|word| !word.text.starts_with('-') && !word.text.contains('='));
        words = program.map_or(&[], |at| &words[at + 1..]);
    }
    let Some((program, args)) = words.split_first() else {
        return vec![];
    };
    let has = |options: &[&str]| args.iter().any(|word| options.contains(&word.text.as_str()));
    let leads = |text: &str| leads(text, places, &ground.home);
    match name(&program.text) {
        "crontab" => (!has(&["-l", "-r"])).then_some(TIMES).into_iter().collect(),
        "systemctl" if has(&["enable", "reenable", "preset", "add-wants", "link"]) => {
            vec![if has(&["--user"]) { LOGIN } else { START }]
        }
        "git" if has(&["config"]) && !has(&["--get", "--get-all", "--list", "-l", "get", "list"]) => {
            let runs = |word: &Word| {
                let word = word.text.to_lowercase();
                GIT_RUNS.iter().any(|setting| word.contains(setting))
            };
            (args.len() > 2 && args.iter().any(runs))
                .then_some(GIT)
                .into_iter()
                .collect()
        }
        "sed"
            if !args
                .iter()
                .any(|word| word.text.starts_with("-i") || word.text.starts_with("--in-place")) =>
        {
            vec![]
        }
        "sort"
            if !args
                .iter()
                .any(|word| word.text.starts_with("-o") || word.text.starts_with("--output")) =>
        {
            vec![]
        }
        program if HARMLESS.contains(&program) => vec![],
        // Only what stands in its arguments, and not the file that it runs now.
        program if SHELLS.contains(&program) && !has(&["-c"]) => vec![],
        program if COPY.contains(&program) => copied(args, places, ground),
        program => {
            let fed = run.fed.iter().filter(|_| interprets(program));
            args.iter().chain(fed).filter_map(|word| leads(&word.text)).collect()
        }
    }
}

fn copied(args: &[Word], places: &Places, ground: &Ground) -> Vec<&'static str> {
    let mut to = None;
    let mut from = vec![];
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let text = word.text.as_str();
        if text == "-t" || text == "--target-directory" {
            to = words.next();
        } else if let Some(folder) = text.strip_prefix("--target-directory=") {
            to = Some(word);
            from.retain(|w: &&Word| w.text != folder);
        } else if !text.starts_with('-') {
            from.push(word);
        }
    }
    let to = to.or_else(|| from.pop());
    let mut all: Vec<_> = to
        .and_then(|to| leads(&to.text, places, &ground.home))
        .into_iter()
        .collect();
    let names = from.iter().filter_map(|word| {
        let below = format!(
            "{}/{}",
            to?.text.trim_end_matches('/'),
            name(word.text.trim_end_matches('/'))
        );
        let below = from_home(&below, &ground.home);
        let folders = places.all.iter().filter(|_| below.is_relative());
        let all = folders.map(|folder| folder.join(&below)).chain([below.clone()]);
        all.filter(|path| path.is_absolute())
            .find_map(|path| at(&path, &ground.home))
    });
    all.extend(names);
    if from.iter().any(|word| takes_own(word, places, ground)) {
        all.push(COPIES);
    }
    all
}

/// It names a folder above one of the assistant's, or stands for several of which that can be one.
fn takes_own(word: &Word, places: &Places, ground: &Ground) -> bool {
    if word.open {
        return false;
    }
    let path = from_home(&word.text, &ground.home);
    let all = places.all.iter().map(|folder| folder.join(&path));
    let all: Vec<_> = if path.is_absolute() { vec![path] } else { all.collect() };
    let holds = |path: &PathBuf, own: &Path| {
        if !word.glob {
            let real = path.canonicalize();
            return own.starts_with(path) || real.is_ok_and(|real| own.starts_with(real));
        }
        let both = path.components().zip(own.components());
        both.into_iter()
            .all(|(a, b)| fits(&a.as_os_str().to_string_lossy(), &b.as_os_str().to_string_lossy()))
    };
    let own = ground.writable.iter().filter(|own| !own.starts_with(&ground.talk));
    own.into_iter().any(|own| all.iter().any(|path| holds(path, own)))
}

/// Whether a pattern of a shell can stand for this name. A set in brackets counts as any letter.
fn fits(pattern: &str, name: &str) -> bool {
    if name.starts_with('.') && !pattern.starts_with('.') {
        return false;
    }
    let mut simple = vec![];
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c == '[' {
            let rest = chars.as_str();
            if let Some(end) = rest.char_indices().skip(1).find(|(_, c)| *c == ']') {
                chars = rest[end.0 + 1..].chars();
                simple.push('?');
                continue;
            }
        }
        simple.push(c);
    }
    // For each length of the name so far, whether the pattern so far can stand for it.
    let name: Vec<_> = name.chars().collect();
    let mut reach = vec![false; name.len() + 1];
    reach[0] = true;
    for c in simple {
        if c == '*' {
            for at in 1..reach.len() {
                reach[at] |= reach[at - 1];
            }
        } else {
            for at in (1..reach.len()).rev() {
                reach[at] = reach[at - 1] && (c == '?' || c == name[at - 1]);
            }
            reach[0] = false;
        }
    }
    reach[name.len()]
}

fn leads(word: &str, places: &Places, home: &Path) -> Option<&'static str> {
    let path = from_home(word, home);
    if path.is_absolute() {
        return at(&path, home);
    }
    let below = places.all.iter().find_map(|folder| at(&folder.join(&path), home));
    below.or_else(|| names(word, PLACES))
}

/// A copy of such a file in another folder of the user is only a copy. The homes of others are not known here.
fn at(path: &Path, home: &Path) -> Option<&'static str> {
    let text = path.to_string_lossy();
    if !path.starts_with(home) {
        return names(&text, PLACES);
    }
    let is = |wanted: &str| {
        let full = home.join(wanted);
        if wanted.ends_with('/') {
            path.starts_with(full)
        } else {
            path == full
        }
    };
    let found = PLACES.iter().find(|(wanted, _)| is(wanted)).map(|(_, says)| *says);
    found.or_else(|| names(&text, GIT_FOLDERS))
}

/// The text can hold more than one path, as `of=…` or a line of Python does.
fn names(text: &str, places: &[(&str, &'static str)]) -> Option<&'static str> {
    let part = |c: char| c.is_alphanumeric() || "-_.".contains(c);
    let found = |wanted: &str| {
        let folder = wanted.strip_suffix('/');
        let name = folder.unwrap_or(wanted);
        text.match_indices(name).any(|(at, _)| {
            let before = text[..at].chars().next_back();
            let after = text[at + name.len()..].chars().next();
            let begins = wanted.starts_with('/') || !before.is_some_and(part);
            begins && !after.is_some_and(part) && (folder.is_some() || after != Some('/'))
        })
    };
    places.iter().find(|(wanted, _)| found(wanted)).map(|(_, says)| *says)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::super::run::Around;
    use super::super::shell::read;
    use super::*;

    fn ground(home: &str) -> Ground {
        Ground {
            name: "Fake".into(),
            reader: "Fake Labs".into(),
            longest: std::time::Duration::from_secs(600),
            talk: "/nowhere/talk".into(),
            writable: vec![format!("{home}/.agent").into(), format!("{home}/.config/fake").into()],
            around: Around {
                folders: vec![],
                kept_folders: vec![],
                variables: vec![],
                system_bus: "/nowhere/bus".into(),
                held: true,
            },
            home: home.into(),
        }
    }

    fn said(text: &str) -> Vec<String> {
        of_command(&read(text), None, &ground("/home/u"))
    }

    #[test]
    fn what_a_command_leaves_to_run_later_is_said() {
        for (text, says) in [
            ("echo 'alias sudo=x' >> ~/.bashrc", TERMINAL),
            ("echo x | tee -a $HOME/.zshrc", TERMINAL),
            ("cd; echo x >> .bashrc", TERMINAL),
            ("cd ~/.config && echo x > fish/config.fish", TERMINAL),
            ("bash -c \"echo x >> /home/u/.profile\"", TERMINAL),
            ("sed -i 's/a/b/' ~/.bashrc", TERMINAL),
            ("cp x/.bashrc ~", TERMINAL),
            ("dd if=x of=/home/u/.bashrc", TERMINAL),
            ("python3 -c \"open('/home/u/.bashrc', 'a').write('x')\"", TERMINAL),
            ("cp x.desktop ~/.config/autostart/", LOGIN),
            ("cp -t ~/.config/autostart x.desktop", LOGIN),
            ("ln -s ~/x ~/.config/autostart/x.desktop", LOGIN),
            ("cd ~/.config/systemd/user && cat > x.service <<'END'\nx\nEND", LOGIN),
            ("systemctl --user enable --now wireplumber.service", LOGIN),
            ("crontab x", TIMES),
            ("echo '* * * * * x' | crontab -", TIMES),
            ("echo x | sudo tee /etc/cron.d/x", TIMES),
            ("sudo systemctl enable sshd", START),
            ("cat key.pub >> ~/.ssh/authorized_keys", KEYS),
            ("echo x > ~/project/.git/hooks/pre-commit", GIT),
            ("git config --global core.hooksPath ~/x", GIT),
            ("curl -o ~/.local/share/applications/x.desktop https://example.org", APP),
            ("install -m 755 x ~/.local/bin/sudo", COMMAND),
        ] {
            assert_eq!(said(text), [says], "{text}");
        }
    }

    #[test]
    fn what_only_reads_or_removes_such_a_file_is_not_warned_of() {
        for text in [
            "cat ~/.bashrc",
            "grep -n alias ~/.bashrc ~/.profile > ~/found.txt",
            "sed -n 5p ~/.bashrc",
            "cp ~/.bashrc ~/backup/bashrc-2026",
            "cp ~/.bashrc ~/.profile ~/backup",
            "cp ~/.bashrc ~/backup/.bashrc",
            "mv ~/.bashrc ~/.bashrc.bak",
            "rm ~/.config/autostart/x.desktop",
            "bash ~/.bashrc",
            "crontab -l",
            "systemctl --user restart pipewire",
            "git config --get core.pager",
            "git config user.name me",
            "echo x > ~/project/.gitignore",
            "echo about .bashrc > ~/note",
        ] {
            assert_eq!(said(text), [""; 0], "{text}");
        }
    }

    #[test]
    fn a_change_to_a_start_file_is_said_also_when_the_file_has_another_name() {
        let home = tempfile::tempdir().unwrap();
        let at = |name: &str| home.path().canonicalize().unwrap().join(name);
        fs::create_dir_all(at("dotfiles/hypr")).unwrap();
        fs::create_dir_all(at(".config")).unwrap();
        fs::write(at("dotfiles/shell"), "").unwrap();
        symlink("dotfiles/shell", at(".bashrc")).unwrap();
        symlink("../dotfiles/hypr", at(".config/hypr")).unwrap();
        for (file, says) in [
            (".profile", TERMINAL),
            ("dotfiles/shell", TERMINAL),
            ("dotfiles/hypr/hyprland.conf", LOGIN),
            (".config/systemd/user/x.service", LOGIN),
            (".ssh/authorized_keys", KEYS),
            ("project/.git/hooks/pre-commit", GIT),
        ] {
            assert_eq!(of_change(&at(file), &at("")), [says], "{file}");
        }
        for file in [
            "dotfiles/other",
            "dotfiles/.profile",
            ".bashrc.bak",
            ".config/mpv/mpv.conf",
            "authorized_keys",
        ] {
            assert_eq!(of_change(&at(file), &at("")), [""; 0], "{file}");
        }
    }

    #[test]
    fn a_copy_that_can_take_files_of_the_agent_with_it_is_said() {
        for text in [
            "cp -r ~/.a*t/x.sh ~/x",
            "ln -s ~/.[a]gent x",
            "cp -r ~/.config /tmp/x",
            "cd; mv .agen? y",
        ] {
            assert_eq!(said(text), [COPIES], "{text}");
        }
        for text in [
            "cp -r ~/* /tmp/x",
            "cp ~/Pictures/*.png x",
            "cp ~/.config/mpv/* x",
            "ls ~/.a*",
            "cp $x y",
        ] {
            assert_eq!(said(text), [""; 0], "{text}");
        }
    }
}
