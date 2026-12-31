use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::{Access, access};

use super::card::Ground;
use super::rights::{self, name};
use super::shell::{Part, Script, Word};
use super::source::{Places, from_home, without_links};
use super::text::short;
use crate::data::agent::message::revealed;

const NAME_BYTES: usize = 200;
const FILES_SAID: usize = 4;
const FOLDERS: usize = 16;

pub(super) const RAISERS: &[&str] = &["sudo", "sudo-rs", "doas", "pkexec", "run0"];
pub(super) const SHELLS: &[&str] = &[
    "sh", "bash", "dash", "zsh", "ksh", "mksh", "ash", "fish", "csh", "tcsh", "yash", "rbash", "oksh", "elvish", "nu",
    "xonsh",
];
/// Endings of files that a shell or an interpreter is given.
pub(super) const SCRIPTS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "py", "pl", "rb", "js", "mjs", "ts", "lua", "php", "tcl", "run", "AppImage",
];
/// Of those the ones that no other program is given to only read them.
const PROGRAMS: &[&str] = &["sh", "bash", "zsh", "run", "AppImage"];
const PACKAGE_FILES: &[&str] = &["deb", "rpm", "apk", "zst", "xz", "snap"];

struct Interpreter {
    names: &'static [&'static str],
    /// The letters of options whose value is the code itself.
    code: &'static str,
    /// The value of these is a file that runs.
    files: &'static [&'static str],
    valued: &'static [&'static str],
    /// The first word that is no option is a file that runs, and not the code.
    first: bool,
}

const fn interpreter(
    names: &'static [&'static str],
    code: &'static str,
    files: &'static [&'static str],
    valued: &'static [&'static str],
) -> Interpreter {
    Interpreter {
        names,
        code,
        files,
        valued,
        first: true,
    }
}

const PYTHON: Interpreter = interpreter(&[], "cm", &[], &["-W", "-X", "--check-hash-based-pycs"]);
const LUA: Interpreter = interpreter(&[], "e", &["-l"], &[]);
const SHELL: Interpreter = interpreter(&[], "c", &[], &["-o", "+o", "-O", "+O"]);
const INTERPRETERS: &[Interpreter] = &[
    interpreter(&["source", "."], "", &[], &[]),
    interpreter(&["perl"], "eE", &[], &["-I"]),
    interpreter(&["ruby"], "e", &["-r"], &["-I", "-C", "-E"]),
    interpreter(
        &["node", "nodejs", "deno", "bun", "tsx"],
        "ep",
        &["-r", "--require", "--import", "--loader", "--preload"],
        &["-C", "--conditions"],
    ),
    interpreter(&["php"], "r", &["-f"], &["-d", "-c"]),
    interpreter(&["tclsh", "wish"], "", &[], &[]),
    interpreter(&["expect"], "c", &["-f"], &[]),
    interpreter(&["Rscript"], "e", &[], &[]),
    interpreter(&["pwsh"], "c", &["-f", "-File"], &[]),
    interpreter(&["java"], "", &["-jar", "-cp", "-classpath", "--class-path"], &[]),
    Interpreter {
        first: false,
        ..interpreter(&["awk", "gawk", "mawk", "nawk", "sed"], "", &["-f", "--file"], &[])
    },
];

/// Their value can also be the name of a part of the language.
const MODULES: &[&str] = &["-r", "--require", "--import", "-l"];

/// They take what they run from files that they find by themselves, or from the internet.
const BUILDERS: &[&str] = &[
    "make",
    "gmake",
    "ninja",
    "just",
    "task",
    "cmake",
    "ctest",
    "meson",
    "scons",
    "bazel",
    "gradle",
    "mvn",
    "ant",
    "rake",
    "npm",
    "npx",
    "pnpm",
    "pnpx",
    "yarn",
    "bunx",
    "pip",
    "pip3",
    "pipx",
    "uv",
    "uvx",
    "poetry",
    "conda",
    "mamba",
    "cargo",
    "go",
    "gem",
    "bundle",
    "composer",
    "mix",
    "cabal",
    "stack",
    "dotnet",
    "swift",
    "nix",
    "nix-shell",
    "nix-build",
    "makepkg",
    "pre-commit",
    "tox",
    "ansible-playbook",
];
/// They already do it when they are given nothing else.
const BUILD_ALONE: &[&str] = &[
    "make",
    "gmake",
    "ninja",
    "just",
    "scons",
    "gradle",
    "ant",
    "rake",
    "yarn",
    "bundle",
    "nix-shell",
    "nix-build",
    "makepkg",
    "tox",
];
const BUILDER_LOOKS: &[&str] = &[
    "list", "ls", "show", "info", "view", "search", "outdated", "freeze", "tree", "metadata", "version", "help", "why",
    "doctor", "root", "env",
];
const ABOUT_ITSELF: &[&str] = &["--version", "-version", "-V", "-v", "--help", "-h"];

/// They only read, show, copy or remove what they are given, or are told the name of a program and do not start it.
const QUIET: &[&str] = &[
    "7z",
    "alias",
    "apropos",
    "aria2c",
    "arch",
    "awk",
    "b2sum",
    "base32",
    "base64",
    "basename",
    "bat",
    "bc",
    "brightnessctl",
    "bzip2",
    "cal",
    "cat",
    "cd",
    "chattr",
    "chgrp",
    "chmod",
    "chown",
    "cksum",
    "clear",
    "cmp",
    "column",
    "comm",
    "convert",
    "coredumpctl",
    "cp",
    "crontab",
    "curl",
    "cut",
    "date",
    "dd",
    "declare",
    "df",
    "diff",
    "dig",
    "dirname",
    "dmesg",
    "du",
    "echo",
    "egrep",
    "exiftool",
    "exit",
    "export",
    "eza",
    "false",
    "fc-list",
    "fd",
    "fdfind",
    "ffmpeg",
    "ffprobe",
    "fgrep",
    "file",
    "find",
    "flatpak",
    "for",
    "free",
    "fuser",
    "gawk",
    "getent",
    "getfacl",
    "git",
    "gpg",
    "grep",
    "groups",
    "gunzip",
    "gzip",
    "hash",
    "hdparm",
    "head",
    "help",
    "hexdump",
    "host",
    "htop",
    "http",
    "id",
    "identify",
    "info",
    "install",
    "inxi",
    "ip",
    "journalctl",
    "jq",
    "kill",
    "killall",
    "last",
    "ldconfig",
    "less",
    "ln",
    "local",
    "locate",
    "ls",
    "lsattr",
    "lsblk",
    "lscpu",
    "lsd",
    "lsmod",
    "lsof",
    "lspci",
    "lsusb",
    "magick",
    "man",
    "mawk",
    "md5sum",
    "mkdir",
    "mktemp",
    "modinfo",
    "more",
    "mv",
    "nawk",
    "ncdu",
    "neofetch",
    "netstat",
    "nl",
    "notify-send",
    "nslookup",
    "nvidia-smi",
    "objdump",
    "od",
    "openssl",
    "paste",
    "patch",
    "pgrep",
    "pidof",
    "ping",
    "pkill",
    "popd",
    "printenv",
    "printf",
    "ps",
    "pushd",
    "pwd",
    "read",
    "readelf",
    "readlink",
    "realpath",
    "return",
    "rg",
    "rm",
    "rmdir",
    "rsync",
    "scp",
    "sed",
    "select",
    "sensors",
    "seq",
    "set",
    "setfacl",
    "sha1sum",
    "sha256sum",
    "sha512sum",
    "shellcheck",
    "shred",
    "sleep",
    "smartctl",
    "sort",
    "ss",
    "ssh-keygen",
    "stat",
    "strings",
    "strip",
    "tac",
    "tail",
    "tar",
    "tee",
    "test",
    "touch",
    "tr",
    "tree",
    "true",
    "truncate",
    "type",
    "typeset",
    "umask",
    "uname",
    "uniq",
    "unlink",
    "unset",
    "unxz",
    "unzip",
    "uptime",
    "wc",
    "wget",
    "whatis",
    "whereis",
    "which",
    "who",
    "whoami",
    "whois",
    "xh",
    "xxd",
    "xz",
    "yq",
    "zcat",
    "zip",
    "zstd",
    "[",
    "[[",
];
/// Of the quiet ones, those that can be told a command in one of their words.
const TAKE_TEXTS: &[&str] = &[
    "awk", "gawk", "mawk", "nawk", "sed", "rsync", "scp", "tar", "man", "git",
];
/// They write what they are given the name of.
const WRITERS: &[&str] = &[
    "tee", "dd", "curl", "wget", "aria2c", "touch", "truncate", "gcc", "cc", "g++", "clang", "rustc", "ld", "patch",
    "gunzip", "unxz", "zstd", "openssl", "sed", "http", "xh",
];
const COPIERS: &[&str] = &["cp", "mv", "ln", "install", "rsync", "scp"];
/// They make files that only what they are given names.
const MAKERS: &[&str] = &["tar", "bsdtar", "unzip", "7z", "cpio", "git", "split"];

pub(super) fn is_quiet(program: &str) -> bool {
    let told = rights::PACKAGES.contains(&program) || rights::ASK_SYSTEM.contains(&program) && program != "systemd-run";
    told || QUIET.contains(&program)
}

/// A pattern in a text that another program could take for a command.
pub(super) fn told_pattern(run: &Part) -> bool {
    let program = name(&run.words[0].text);
    let names_files = |word: &str| {
        let path = ["/", "~/", "$HOME/"].iter().any(|start| word.starts_with(start));
        path && word.contains(['*', '?']) && !word.contains("://")
    };
    let codes = |word: &Word| {
        word.text.contains(char::is_whitespace) && rights::parts(&word.text).iter().flatten().any(|w| names_files(w))
    };
    takes_texts(program) && of(program).is_none() && run.words[1..].iter().any(codes)
}

pub(super) fn takes_texts(program: &str) -> bool {
    !is_quiet(program) || TAKE_TEXTS.contains(&program)
}

fn of(program: &str) -> Option<&'static Interpreter> {
    match program {
        _ if program.starts_with("python") || program.starts_with("pypy") => Some(&PYTHON),
        _ if program.starts_with("lua") => Some(&LUA),
        _ if SHELLS.contains(&program) => Some(&SHELL),
        _ => INTERPRETERS.iter().find(|i| i.names.contains(&program)),
    }
}

/// It runs what a file holds that it is given as its first word.
pub(super) fn interprets(program: &str) -> bool {
    of(program).is_some_and(|i| i.first)
}

/// As a word among others it stands for the program, which `.` and `source` don't.
pub(super) fn looks_run(program: &str) -> bool {
    interprets(program) && !["source", "."].contains(&program)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    Runs,
    /// Another program is given it and may start it.
    Can,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Started {
    file: String,
    how: How,
    made: bool,
}

/// What a command starts that does not belong to root.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Starts {
    files: Vec<Started>,
    /// Programs that find by themselves what they run.
    builders: Vec<String>,
    /// Found under their name in a folder of the user, by that name and the whole path.
    own: Vec<(String, String)>,
}

impl Starts {
    pub fn warnings(&self) -> Vec<String> {
        let mut all: Vec<_> = self.files.iter().take(FILES_SAID).map(Started::says).collect();
        match self.files.len().saturating_sub(FILES_SAID) {
            0 => {}
            1 => all.push("It runs one more file that is not shown here.".to_owned()),
            more => all.push(format!("It runs {more} more files that are not shown here.")),
        }
        all.extend(self.builders.iter().map(|program| {
            format!("sysman can't tell what {program} runs. It takes that from files or from the internet.")
        }));
        all
    }

    /// Whether each file in it was said before, in the same way.
    pub fn is_no_more_than(&self, before: &Self) -> bool {
        let known = |file: &Started| before.files.iter().any(|f| f.file == file.file && f.how == file.how);
        self.files.iter().all(known) && self.own.iter().all(|own| before.own.contains(own))
    }

    pub fn facts(&self) -> impl Iterator<Item = String> {
        let own = self.own.iter().take(FILES_SAID);
        own.map(|(name, path)| format!("{name} is a program in your own folders: {path}."))
    }

    fn add(&mut self, file: &str, how: How, made: bool) {
        let file = revealed(&short(file, NAME_BYTES));
        match self.files.iter_mut().find(|started| started.file == file) {
            Some(known) => {
                known.made |= made;
                if how == How::Runs {
                    known.how = how;
                }
            }
            None => self.files.push(Started { file, how, made }),
        }
    }
}

impl Started {
    fn says(&self) -> String {
        let Self { file, how, made } = self;
        let runs = if *how == How::Runs { "runs" } else { "can run" };
        let made = if *made { ", and it is made by this command" } else { "" };
        format!("This {runs} {file}. What is in it is not shown here{made}.")
    }
}

struct Look<'a> {
    places: &'a Places,
    ground: &'a Ground,
    /// Of the command itself, before those that are always looked in.
    folders: Vec<PathBuf>,
    /// The files that the command writes, as far as its words name them.
    made: HashSet<PathBuf>,
    /// It makes files that its words don't name.
    makes_more: bool,
    outside: RefCell<HashMap<String, bool>>,
}

pub(super) fn starts(script: &Script, places: &Places, ground: &Ground) -> Starts {
    let paths = script.sets.iter().filter(|(name, _)| name == "PATH");
    let folders = paths
        .flat_map(|(_, value)| value.text.split(':'))
        .filter(|folder| !folder.is_empty() && *folder != "$PATH")
        .map(|folder| from_home(folder, &ground.home));
    let mut look = Look {
        places,
        ground,
        folders: folders
            .filter(|folder| !ground.around.folders.contains(folder))
            .take(FOLDERS)
            .collect(),
        made: HashSet::new(),
        makes_more: !script.writes.is_empty(),
        outside: RefCell::default(),
    };
    let mut made: Vec<String> = script.writes.iter().map(|word| word.text.clone()).collect();
    for run in &script.runs {
        let program = name(&run.words[0].text);
        look.makes_more |= MAKERS.contains(&program) || WRITERS.contains(&program) || COPIERS.contains(&program);
        look.makes_more |= BUILDERS.contains(&program);
        made.extend(written(program, &run.words[1..]));
    }
    look.made = made.iter().flat_map(|text| look.paths(text)).collect();
    let mut all = Starts::default();
    let mut seen = HashSet::new();
    for run in &script.runs {
        let words: Vec<_> = run.words.iter().map(|word| word.text.as_str()).collect();
        if seen.insert((words, run.maybe)) {
            look.at(run, &mut all);
        }
    }
    for (_, value) in script.sets.iter().filter(|(_, value)| !value.open) {
        for part in value.text.split([':', ' ', '|']) {
            if look.is_program(part) {
                all.add(part, How::Can, look.makes(part));
            }
        }
    }
    all
}

/// The names of the files that a program is told to write.
fn written(program: &str, args: &[Word]) -> Vec<String> {
    let words: Vec<_> = args.iter().map(|word| word.text.as_str()).collect();
    if COPIERS.contains(&program) {
        let into = words
            .iter()
            .position(|word| ["-t", "--target-directory"].contains(word));
        let plain: Vec<_> = words.iter().filter(|word| !word.starts_with('-')).collect();
        let to = into.and_then(|at| words.get(at + 1)).or(plain.last().copied());
        let to = words
            .iter()
            .find_map(|word| word.strip_prefix("--target-directory="))
            .or(to.copied());
        let Some(to) = to else { return vec![] };
        let below = plain
            .iter()
            .map(|from| format!("{}/{}", to.trim_end_matches('/'), name(from.trim_end_matches('/'))));
        return below.chain([to.to_owned()]).collect();
    }
    let in_place = |word: &&str| word.starts_with("-i") || word.starts_with("--in-place");
    if !WRITERS.contains(&program) || program == "sed" && !words.iter().any(in_place) {
        return vec![];
    }
    let named = |word: &&str| {
        if word.contains("://") {
            let end = word.split(['?', '#']).next().unwrap_or_default();
            return name(end).to_owned();
        }
        // An option can stand before the name without a gap, as in `-o~/x`.
        let value = word.split_once('=').map(|(_, value)| value);
        value.or(word.strip_prefix("-o")).unwrap_or(word).to_owned()
    };
    words.iter().map(named).filter(|word| !word.is_empty()).collect()
}

impl Look<'_> {
    fn at(&self, run: &Part, all: &mut Starts) {
        let (program, args) = (&run.words[0], &run.words[1..]);
        let how = if run.maybe { How::Can } else { How::Runs };
        if program.open || program.glob {
            return;
        }
        if program.text.contains('/') {
            self.started(&program.text, how, all);
        } else {
            self.by_name(&program.text, how, all);
        }
        let program = name(&program.text);
        if RAISERS.contains(&program) || matches!(args, [only] if ABOUT_ITSELF.contains(&only.text.as_str())) {
            return;
        }
        if let Some(interpreter) = of(program) {
            for file in its_files(interpreter, args) {
                self.started(&file, how, all);
            }
            if !SHELLS.contains(&program) {
                for text in args.iter().skip(1).chain(&run.fed).filter(|word| !word.glob) {
                    self.in_code(&text.text, all);
                }
            }
            if let Some((module, rest)) = module(program, args) {
                self.module(module, rest, how, all);
            }
            let does = |word: &Word| ["install", "add", "x", "create", "test", "task"].contains(&word.text.as_str());
            if ["deno", "bun"].contains(&program) && args.first().is_some_and(does) {
                all.build(program);
            }
            return;
        }
        if BUILDERS.contains(&program) {
            if builds(program, args) {
                all.build(program);
            }
            return;
        }
        let packages =
            rights::PACKAGES.contains(&program) && !rights::reads(program, args.first().map(|word| word.text.as_str()));
        for word in args.iter().filter(|word| !word.open && !word.glob) {
            let (option, text) = word.text.split_once('=').unwrap_or(("", &word.text));
            let starts = if option.contains("script") && has_end(text, SCRIPTS) {
                self.outside(text)
            } else if packages {
                has_end(text, PACKAGE_FILES) && self.outside(text)
            } else {
                !is_quiet(program) && self.is_program(text)
            };
            if starts {
                all.add(text, How::Can, self.makes(text));
            }
        }
    }

    fn started(&self, file: &str, how: How, all: &mut Starts) {
        let made = self.makes(file);
        if made || self.outside(file) {
            all.add(file, how, made);
        }
    }

    /// Scripts that are named in a text that is code itself, as in `python3 -c "exec(open('/x.py').read())"`.
    fn in_code(&self, code: &str, all: &mut Starts) {
        if !code.contains(['(', '\n', ';', ' ']) {
            return;
        }
        let names = code.split(|c: char| c.is_whitespace() || "'\"()[],;`".contains(c));
        for name in names.filter(|name| name.contains('/') && has_end(name, SCRIPTS)) {
            self.started(name, How::Can, all);
        }
    }

    fn by_name(&self, program: &str, how: How, all: &mut Starts) {
        let always = &self.ground.around.folders;
        for (at, folder) in self.folders.iter().chain(always).enumerate() {
            let file = folder.join(program);
            let text = file.to_string_lossy();
            let made = self.made.contains(&file);
            if !made && !file.is_file() {
                continue;
            }
            if !made && of_root(&file) {
                return;
            }
            let hides_another = is_quiet(program) || RAISERS.contains(&program) || SHELLS.contains(&program);
            if made || at < self.folders.len() || hides_another && self.root_has(program) {
                all.add(&text, how, made);
            } else {
                let own = (program.to_owned(), revealed(&short(&text, NAME_BYTES)));
                if !all.own.contains(&own) {
                    all.own.push(own);
                }
            }
            return;
        }
    }

    fn root_has(&self, program: &str) -> bool {
        let mut folders = self.ground.around.folders.iter();
        folders.any(|folder| folder.join(program).is_file() && of_root(&folder.join(program)))
    }

    /// Python takes a module from the folder that it runs in before its own.
    fn module(&self, module: &str, rest: &[Word], how: How, all: &mut Starts) {
        let program = module.split('.').next().unwrap_or(module);
        if BUILDERS.contains(&program) {
            if builds(program, rest) {
                all.build(program);
            }
            return;
        }
        let below = module.replace('.', "/");
        let is_there = |folder: &Path| {
            folder.join(program).is_dir()
                || folder.join(format!("{program}.py")).is_file()
                || folder.join(&below).is_dir()
        };
        let here = self
            .places
            .all
            .iter()
            .find(|folder| !of_root(folder) && is_there(folder));
        let of_python = ["/usr/lib", "/usr/lib64", "/usr/local/lib"].iter().any(|lib| {
            let versions = fs::read_dir(lib).into_iter().flatten().flatten();
            versions
                .filter(|version| version.file_name().to_string_lossy().starts_with("python3"))
                .any(|version| {
                    let folder = version.path();
                    is_there(&folder)
                        || is_there(&folder.join("site-packages"))
                        || is_there(&folder.join("dist-packages"))
                })
        });
        match here {
            Some(folder) => all.add(&folder.join(program).to_string_lossy(), how, false),
            None if !of_python => all.add(&format!("the Python module {module}"), how, false),
            None => {}
        }
    }

    /// Without a folder that is known it stays as it is written.
    fn paths(&self, text: &str) -> Vec<PathBuf> {
        let path = from_home(text, &self.ground.home);
        if path.is_absolute() || self.places.all.is_empty() {
            return vec![without_links(&path)];
        }
        let folders = self.places.all.iter();
        folders.map(|folder| without_links(&folder.join(&path))).collect()
    }

    fn outside(&self, text: &str) -> bool {
        if let Some(&known) = self.outside.borrow().get(text) {
            return known;
        }
        let outside = !text.is_empty() && self.paths(text).iter().any(|path| !of_root(path));
        self.outside.borrow_mut().insert(text.to_owned(), outside);
        outside
    }

    /// Whether a file looks as if it was there to be started.
    fn is_program(&self, text: &str) -> bool {
        if text.is_empty() || text.starts_with('-') || text.contains("://") {
            return false;
        }
        let plain = Path::new(text).extension().is_none();
        let paths = self.paths(text);
        let known = paths.iter().filter(|path| path.is_absolute());
        let is_one = match known.into_iter().find_map(|path| Some((path, path.metadata().ok()?))) {
            Some((path, about)) => {
                let may_run = about.permissions().mode() & 0o111 != 0;
                about.is_file() && (has_end(text, PROGRAMS) || may_run && plain || starts_as_program(path))
            }
            None if text.contains(char::is_whitespace) => false,
            None => has_end(text, PROGRAMS) || plain && paths.iter().any(|path| self.made.contains(path)),
        };
        is_one && self.outside(text)
    }

    /// Whether this command writes the file. What is not there yet can only come from it, if it makes anything.
    fn makes(&self, text: &str) -> bool {
        let paths = self.paths(text);
        paths.iter().any(|path| self.made.contains(path))
            || self.makes_more && !paths.iter().any(|path| path.is_absolute() && path.exists())
    }
}

impl Starts {
    fn build(&mut self, program: &str) {
        if !self.builders.iter().any(|known| known == program) {
            self.builders.push(program.to_owned());
        }
    }
}

fn builds(program: &str, args: &[Word]) -> bool {
    let mut plain = args
        .iter()
        .map(|word| word.text.as_str())
        .filter(|word| !word.starts_with('-'));
    match (plain.next(), plain.next()) {
        (Some("config"), Some("get" | "list")) => false,
        (Some(verb), _) => !BUILDER_LOOKS.contains(&verb),
        (None, _) if args.is_empty() => BUILD_ALONE.contains(&program),
        (None, _) => !args.iter().all(|word| ABOUT_ITSELF.contains(&word.text.as_str())),
    }
}

/// The files that an interpreter runs, by the words that it is given.
fn its_files(interpreter: &Interpreter, args: &[Word]) -> Vec<String> {
    let mut files = vec![];
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let text = word.text.as_str();
        if text == "-" {
            return files;
        }
        if !text.starts_with(['-', '+']) || word.open {
            if text == "run" && interpreter.names.contains(&"deno") {
                continue;
            }
            if interpreter.first && !word.open && !word.glob {
                files.push(text.to_owned());
            }
            return files;
        }
        let (option, value) = text.split_once('=').map_or((text, None), |(o, v)| (o, Some(v)));
        let short = |list: &[&'static str]| {
            let mut list = list.iter().filter(|option| option.len() == 2);
            list.find(|option| text.starts_with(**option)).copied()
        };
        if interpreter.files.contains(&option) {
            let value = value.or_else(|| words.next().filter(|next| !next.open).map(|next| next.text.as_str()));
            files.extend(
                value
                    .filter(|file| !MODULES.contains(&option) || file.contains('/'))
                    .map(str::to_owned),
            );
        } else if text.starts_with("--") {
            if ["--eval", "--print"].contains(&option) {
                return files;
            }
            if value.is_none() && interpreter.valued.contains(&text) {
                words.next();
            }
        } else if let Some(option) = short(interpreter.files) {
            let file = &text[option.len()..];
            files.extend((!MODULES.contains(&option) || file.contains('/')).then(|| file.to_owned()));
        } else if let Some(option) = short(interpreter.valued) {
            if option == text {
                words.next();
            }
        } else if text.contains(|c| interpreter.code.contains(c)) {
            return files;
        } else if interpreter
            .valued
            .iter()
            .any(|v| v.len() == 2 && text.ends_with(&v[1..]))
        {
            words.next();
        }
    }
    files
}

/// `python -m` with what follows it.
fn module<'a>(program: &str, args: &'a [Word]) -> Option<(&'a str, &'a [Word])> {
    if !program.starts_with("python") && !program.starts_with("pypy") {
        return None;
    }
    let at = args.iter().position(|word| {
        let short = word.text.starts_with('-') && !word.text.starts_with("--");
        !short || word.text.contains(['m', 'c'])
    })?;
    let option = args[at]
        .text
        .split_once('m')
        .filter(|_| args[at].text.starts_with('-'))?
        .1;
    if args[at].text.contains('c') && option.is_empty() {
        return None;
    }
    if option.is_empty() {
        Some((&args.get(at + 1)?.text, &args[at + 2..]))
    } else {
        Some((option, &args[at + 1..]))
    }
}

fn has_end(text: &str, ends: &[&str]) -> bool {
    let end = Path::new(text).extension().and_then(|end| end.to_str());
    end.is_some_and(|end| ends.contains(&end))
}

fn starts_as_program(path: &Path) -> bool {
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path);
    let mut start = [0; 4];
    let read = file.and_then(|mut file| file.read(&mut start)).unwrap_or(0);
    start[..read].starts_with(b"#!") || start[..read].starts_with(b"\x7fELF")
}

/// Whether only root can change it, or put it there if it does not exist yet.
fn of_root(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let real = path
        .ancestors()
        .find_map(|above| {
            let real = above.canonicalize().ok()?;
            let below = path.strip_prefix(above).ok()?;
            Some(if below.as_os_str().is_empty() {
                real
            } else {
                real.join(below)
            })
        })
        .unwrap_or_else(|| path.to_owned());
    real.ancestors().all(|place| match place.symlink_metadata() {
        Ok(about) => about.uid() == 0 && about.mode() & 0o002 == 0 && access(place, Access::WRITE_OK).is_err(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    })
}
