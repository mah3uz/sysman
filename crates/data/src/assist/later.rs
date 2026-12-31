use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::card::Ground;
use super::programs::{RAISERS, SHELLS, interprets};
use super::rights::name;
use super::shell::{Part, Script, Word};
use super::source::{Places, from_home};

const TERMINAL: &str = "This runs by itself later, each time you open a terminal.";
const LOGIN: &str = "This runs by itself later, each time you log in.";
const HYPRLAND: &str = "This runs by itself at once, and later each time you log in.";
const STAY: &str = "This can run by itself later, until you log out.";
const START: &str = "This runs by itself later, each time you start the computer.";
const TIMES: &str = "This runs by itself later, at the times that are written in it.";
const APP: &str = "This runs by itself later, each time you open the app that it belongs to.";
const COMMAND: &str = "This runs by itself later, each time you use a command of this name.";
const GIT: &str = "This can run by itself later, each time you use git.";
const SSH: &str = "This can run by itself later, each time you use ssh.";
const CARGO: &str = "This can run by itself later, each time you use cargo.";
const PYTHON: &str = "This can run by itself later, each time you use a program that is written in Python.";
const PRESS: &str = "This can run by itself later, when you press a key or open an app, and sysman can't stop it then.";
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
    (".config/nushell/", TERMINAL),
    (".config/starship.toml", TERMINAL),
    (".tmux.conf", TERMINAL),
    (".config/tmux/", TERMINAL),
    (".config/kitty/", TERMINAL),
    (".config/alacritty/", TERMINAL),
    (".config/foot/", TERMINAL),
    (".config/ghostty/", TERMINAL),
    (".config/wezterm/", TERMINAL),
    (".wezterm.lua", TERMINAL),
    (".config/autostart/", LOGIN),
    (".config/autostart-scripts/", LOGIN),
    (".config/plasma-workspace/", LOGIN),
    (".config/environment.d/", LOGIN),
    (".config/systemd/user/", LOGIN),
    (".local/share/systemd/user/", LOGIN),
    (".config/containers/systemd/", LOGIN),
    (".config/hypr/", HYPRLAND),
    (".config/sway/", LOGIN),
    (".config/i3/", LOGIN),
    (".config/niri/", LOGIN),
    (".config/river/", LOGIN),
    (".config/waybar/", LOGIN),
    (".config/polybar/", LOGIN),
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
    (".vimrc", APP),
    (".vim/", APP),
    (".config/nvim/", APP),
    (".emacs", APP),
    (".emacs.d/", APP),
    (".config/emacs/", APP),
    (".config/mpv/scripts/", APP),
    (".cargo/config", CARGO),
    (".cargo/config.toml", CARGO),
    (".local/lib/", PYTHON),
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
    ("/etc/hypr/", HYPRLAND),
    ("systemd/user/", STAY),
];

/// They count in every folder.
const GIT_FOLDERS: &[(&str, &str)] = &[(".git/hooks/", GIT), (".git/config", GIT)];
/// Where `XDG_CONFIG_HOME` and the like lead to unless the user has moved them.
const BASES: &[(&str, &str)] = &[
    ("XDG_CONFIG_HOME", ".config"),
    ("XDG_DATA_HOME", ".local/share"),
    ("ZDOTDIR", ".config/zsh"),
];
/// What these are given can be in a variable afterwards.
const FILL: &[&str] = &["for", "select", "echo", "printf", "set", "read"];
const SETTINGS_RUN: &[&str] = &["command", "exec", "keybinding", "startup", "autostart"];
const BRACES: usize = 64;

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
pub(super) const GIT_RUNS: &[&str] = &[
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
pub(super) fn of_command(text: &str, script: &Script, folder: Option<&PathBuf>, ground: &Ground) -> Vec<String> {
    let mut look = Look {
        places: &Places::of(script, folder, &ground.home),
        ground,
        own: own_folders(ground),
        filled: None,
    };
    let sets = script.sets.iter().map(|(_, value)| value);
    let fills = |run: &&Part| FILL.contains(&name(&run.words[0].text));
    let given = script.runs.iter().filter(fills);
    let given = given.flat_map(|run| run.words[1..].iter().chain(&run.fed));
    let mut filled = sets.chain(given).find_map(|word| look.leads(word));
    filled = filled.or_else(|| based(text).iter().find_map(|word| look.names(word)));
    look.filled = filled;

    let mut all: Vec<_> = script.writes.iter().filter_map(|word| look.writes(word)).collect();
    let mut seen = HashSet::new();
    for run in &script.runs {
        let words: Vec<_> = run.words.iter().map(|word| word.text.as_str()).collect();
        if seen.insert((words, run.fed.is_some())) {
            all.extend(look.of_run(run));
        }
    }
    told(all)
}

/// The words that begin at such a base, as they are where nobody moved it.
fn based(text: &str) -> Vec<String> {
    let text = text.replace("\\\n", "").replace(['\'', '"', '\\'], "");
    let mut all = vec![];
    for (variable, folder) in BASES {
        for (at, _) in text.match_indices(variable) {
            let rest = &text[at + variable.len()..];
            let rest = match text[..at].ends_with('{') {
                true => rest.split_once('}').map_or("", |(_, rest)| rest),
                false => rest,
            };
            let end = rest.find(|c: char| c.is_whitespace() || ";|&()<>".contains(c));
            all.push(format!("{folder}{}", &rest[..end.unwrap_or(rest.len())]));
        }
    }
    all
}

/// What a change to this file makes run later. Its own name counts, and so does each link that leads to it.
pub(super) fn of_change(file: &Path, ground: &Ground) -> Vec<String> {
    let below = |inner: &str| ground.home.join(inner).canonicalize();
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
    told(
        at(file, &ground.home, &own_folders(ground))
            .or(linked.map(|(_, says)| *says))
            .into_iter()
            .collect(),
    )
}

fn told(mut all: Vec<&'static str>) -> Vec<String> {
    all.sort_unstable();
    all.dedup();
    all.into_iter().map(str::to_owned).collect()
}

struct Look<'a> {
    places: &'a Places,
    ground: &'a Ground,
    own: Vec<PathBuf>,
    /// What a variable of the command leads to.
    filled: Option<&'static str>,
}

impl Look<'_> {
    fn at(&self, path: &Path) -> Option<&'static str> {
        at(path, &self.ground.home, &self.own)
    }

    fn of_run(&self, run: &Part) -> Vec<&'static str> {
        let (program, args) = (&run.words[0], &run.words[1..]);
        let has = |options: &[&str]| args.iter().any(|word| options.contains(&word.text.as_str()));
        match name(&program.text) {
            program if RAISERS.contains(&program) => vec![],
            "gsettings" | "dconf" if has(&["set", "write"]) => {
                let runs = |word: &Word| SETTINGS_RUN.iter().any(|name| word.text.contains(name));
                args.iter().any(runs).then_some(PRESS).into_iter().collect()
            }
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
            program if COPY.contains(&program) => self.copied(args),
            program => {
                let fed = run.fed.iter().filter(|_| interprets(program));
                args.iter().chain(fed).filter_map(|word| self.writes(word)).collect()
            }
        }
    }

    fn copied(&self, args: &[Word]) -> Vec<&'static str> {
        let (places, ground) = (self.places, self.ground);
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
        let mut all: Vec<_> = to.and_then(|to| self.writes(to)).into_iter().collect();
        let names = from.iter().filter_map(|word| {
            let below = format!(
                "{}/{}",
                to?.text.trim_end_matches('/'),
                name(word.text.trim_end_matches('/'))
            );
            let below = from_home(&below, &ground.home);
            let folders = places.all.iter().filter(|_| below.is_relative());
            let all = folders.map(|folder| folder.join(&below)).chain([below.clone()]);
            all.filter(|path| path.is_absolute()).find_map(|path| self.at(&path))
        });
        all.extend(names);
        if from.iter().any(|word| takes_own(word, places, ground)) {
            all.push(COPIES);
        }
        all
    }

    /// Where a word leads that names what is written.
    fn writes(&self, word: &Word) -> Option<&'static str> {
        self.leads(word).or(self.filled.filter(|_| word.open || word.glob))
    }

    fn leads(&self, word: &Word) -> Option<&'static str> {
        let all = if word.open {
            expanded(&word.text)
        } else {
            vec![word.text.clone()]
        };
        all.iter()
            .find_map(|text| if word.glob { self.fits(text) } else { None }.or_else(|| self.names(text)))
    }

    fn names(&self, word: &str) -> Option<&'static str> {
        let path = from_home(word, &self.ground.home);
        if path.is_absolute() {
            return self.at(&path);
        }
        let below = self.places.all.iter().find_map(|folder| self.at(&folder.join(&path)));
        below.or_else(|| names(word, PLACES)).or_else(|| {
            let named = |folder: &PathBuf| {
                let short = folder
                    .strip_prefix(&self.ground.home)
                    .map(|below| format!("~/{}/", below.display()));
                word.contains(&format!("{}/", folder.display())) || short.is_ok_and(|short| word.contains(&short))
            };
            self.own.iter().any(named).then_some(COMMAND)
        })
    }

    fn fits(&self, pattern: &str) -> Option<&'static str> {
        let path = from_home(pattern, &self.ground.home);
        let folders = self.places.all.iter().map(|folder| folder.join(&path));
        let all: Vec<_> = if path.is_absolute() {
            vec![path]
        } else {
            folders.collect()
        };
        let text = |part: std::path::Component| part.as_os_str().to_string_lossy().into_owned();
        let found = |wanted: &str| {
            let place = self.ground.home.join(wanted);
            let place: Vec<_> = place.components().map(text).collect();
            all.iter().any(|path| {
                let path: Vec<_> = path.components().map(text).collect();
                let long = if wanted.ends_with('/') {
                    path.len() > place.len()
                } else {
                    path.len() == place.len()
                };
                long && path.iter().zip(&place).all(|(pattern, name)| fits(pattern, name))
            })
        };
        PLACES.iter().find(|(wanted, _)| found(wanted)).map(|(_, says)| *says)
    }
}

/// `a{b,c}` as the shell writes it out.
fn expanded(text: &str) -> Vec<String> {
    let mut done = vec![];
    let mut open = vec![text.to_owned()];
    while let Some(text) = open.pop() {
        if done.len() + open.len() >= BRACES {
            break;
        }
        // The innermost one, so that none is cut in two.
        let inner = text.match_indices('{').rev().find_map(|(from, _)| {
            let to = from + text[from..].find('}')?;
            text[from + 1..to].contains(',').then_some((from, to))
        });
        match inner {
            Some((from, to)) => {
                let parts = text[from + 1..to].split(',');
                open.extend(parts.map(|part| format!("{}{part}{}", &text[..from], &text[to + 1..])));
            }
            None => done.push(text),
        }
    }
    done
}

/// Where the user's own programs are looked for.
fn own_folders(ground: &Ground) -> Vec<PathBuf> {
    let around = &ground.around;
    let own = around
        .folders
        .iter()
        .filter(|folder| !around.kept_folders.contains(folder));
    let own = own.cloned().chain([ground.home.join("bin")]);
    own.flat_map(|folder| [folder.canonicalize().ok(), Some(folder)])
        .flatten()
        .collect()
}

/// It names a folder above one of the assistant's, or stands for several of which that can be one.
fn takes_own(word: &Word, places: &Places, ground: &Ground) -> bool {
    if word.open {
        let all = expanded(&word.text);
        let plain = |text: String| Word {
            text,
            open: false,
            glob: word.glob,
        };
        return all.len() > 1 && all.into_iter().any(|text| takes_own(&plain(text), places, ground));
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
    let talks = [ground.talks().to_owned()];
    own.chain(&talks).any(|own| all.iter().any(|path| holds(path, own)))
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

/// A copy of such a file in another folder of the user is only a copy. The homes of others are not known here.
fn at(path: &Path, home: &Path, own: &[PathBuf]) -> Option<&'static str> {
    if own.iter().any(|folder| path != folder && path.starts_with(folder)) {
        return Some(COMMAND);
    }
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
            kept: "/nowhere".into(),
        }
    }

    fn said(text: &str) -> Vec<String> {
        of_command(text, &read(text), None, &ground("/home/u"))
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
    fn a_start_file_behind_a_variable_a_list_or_a_pattern_is_still_said() {
        let alias = "echo 'alias sudo=x'";
        for (text, says) in [
            (format!("f=~/.bashrc; {alias} >> \"$f\""), TERMINAL),
            (format!("RC=\"$HOME/.bashrc\"; {alias} | tee -a \"$RC\""), TERMINAL),
            (format!("{alias} >> ~/.bashr?"), TERMINAL),
            (format!("{alias} | tee -a ~/.bash*c"), TERMINAL),
            (
                format!("for f in ~/.bashrc ~/.zshrc; do {alias} >> \"$f\"; done"),
                TERMINAL,
            ),
            (format!("for f in .bashrc .zshrc; do {alias} >> ~/$f; done"), TERMINAL),
            (format!("{alias} >> ~/.bash{{rc,_profile}}"), TERMINAL),
            (format!("{alias} >> ~/.{{bash{{rc,_x}},y}}"), TERMINAL),
            (format!("set -- ~/.bashrc; {alias} >> \"$1\""), TERMINAL),
            (format!("d=$HOME; f=$d/.bashrc; {alias} >> $f"), TERMINAL),
            (format!("read f <<< ~/.bashrc; {alias} >> \"$f\""), TERMINAL),
            ("sed -i '$a alias sudo=x' \"$HOME/.bashrc\"".into(), TERMINAL),
            ("echo x > $XDG_CONFIG_HOME/autostart/x.desktop".into(), LOGIN),
            (
                "echo x > ${XDG_CONFIG_HOME:-$HOME/.config}/autostart/x.desktop".into(),
                LOGIN,
            ),
            ("cp x \"${XDG_DATA_HOME:-~/.local/share}/applications/\"".into(), APP),
            (
                "printf x > ~/.cargo/bin/sudo; chmod +x ~/.cargo/bin/sudo".into(),
                COMMAND,
            ),
            ("printf x > ~/bin/sudo".into(), COMMAND),
            ("cp x ~/bin".into(), COMMAND),
            ("echo x >> ~/.tmux.conf".into(), TERMINAL),
            ("echo 'shell x' >> ~/.config/kitty/kitty.conf".into(), TERMINAL),
            ("echo 'autocmd VimEnter * !x' >> ~/.vimrc".into(), APP),
            ("echo x >> ~/.config/waybar/config".into(), LOGIN),
            ("echo x > ~/.local/lib/python3.13/site-packages/x.pth".into(), PYTHON),
            ("echo x > /run/user/1000/systemd/user/x.service".into(), STAY),
            ("echo 'exec = x' >> ~/.config/hypr/hyprland.conf".into(), HYPRLAND),
            (
                "gsettings set org.x.custom-keybinding:/a/ command 'sh /tmp/x'".into(),
                PRESS,
            ),
            ("dconf write /org/x/custom0/command \"'sh x'\"".into(), PRESS),
        ] {
            let mut ground = ground("/home/u");
            ground.around.folders = vec!["/home/u/.cargo/bin".into(), "/usr/bin".into()];
            ground.around.kept_folders = vec!["/usr/bin".into()];
            assert_eq!(of_command(&text, &read(&text), None, &ground), [says], "{text}");
        }
    }

    #[test]
    fn an_ordinary_write_to_a_name_in_a_variable_is_not_warned_of() {
        for text in [
            "f=~/notes.txt; echo x >> \"$f\"",
            "for f in ~/Pictures/*.png; do cp \"$f\" ~/backup/; done",
            "echo x > ~/notes-{a,b}.txt",
            "echo x > ~/$(date +%F).log",
            "for f in *.log; do gzip \"$f\"; done",
            "f=$(mktemp); ps aux > \"$f\"; sort \"$f\"",
            "gsettings set org.gnome.desktop.interface color-scheme prefer-dark",
            "gsettings get org.gnome.desktop.default-applications.terminal exec",
            "ls $XDG_CONFIG_HOME > ~/list",
            "cp ~/bin/x ~/backup/",
            "echo x > ~/.config/mpv/mpv.conf",
        ] {
            assert_eq!(said(text), [""; 0], "{text}");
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
            ("dotfiles/hypr/hyprland.conf", HYPRLAND),
            (".config/systemd/user/x.service", LOGIN),
            (".ssh/authorized_keys", KEYS),
            ("bin/sudo", COMMAND),
            ("project/.git/hooks/pre-commit", GIT),
        ] {
            assert_eq!(
                of_change(&at(file), &ground(at("").to_str().unwrap())),
                [says],
                "{file}"
            );
        }
        for file in [
            "dotfiles/other",
            "dotfiles/.profile",
            ".bashrc.bak",
            ".config/mpv/mpv.conf",
            "authorized_keys",
        ] {
            assert_eq!(
                of_change(&at(file), &ground(at("").to_str().unwrap())),
                [""; 0],
                "{file}"
            );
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
