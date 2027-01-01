pub(super) const RAISERS: &[&str] = &["sudo", "sudo-rs", "doas", "pkexec", "run0"];
const SHELLS: &[&str] = &[
    "sh", "bash", "dash", "zsh", "ksh", "mksh", "ash", "fish", "csh", "tcsh", "yash", "rbash", "oksh", "elvish", "nu",
    "xonsh",
];
/// The others have a grammar of their own, so what is read from it here is only good for a warning.
const AS_SH: &[&str] = &["sh", "bash", "dash", "zsh", "ksh", "mksh", "ash", "rbash"];
const DEEPEST: usize = 8;
/// Programs, or values of variables. More take too long to follow, and no one writes that to look around.
const MOST: usize = 300;
const MOST_WORDS: usize = 5000;
const KEYWORDS: &[&str] = &[
    "if", "then", "elif", "else", "fi", "while", "until", "do", "done", "{", "}", "!", "esac",
];
/// Of those below, the ones that change something themselves.
const NOT_ONLY: &[&str] = &["busybox", "flock", "chrt", "taskset", "unshare"];
/// They only start another program: with these options that take a value, and this many words before the program.
const WRAPPERS: &[(&str, &str, usize)] = &[
    ("env", "uCS", 0),
    ("nohup", "", 0),
    ("setsid", "", 0),
    ("nice", "n", 0),
    ("ionice", "cnpPu", 0),
    ("timeout", "ks", 1),
    ("time", "fo", 0),
    ("command", "", 0),
    ("builtin", "", 0),
    ("exec", "a", 0),
    ("stdbuf", "ioe", 0),
    ("xargs", "adEILnPs", 0),
    ("busybox", "", 0),
    ("flock", "wE", 1),
    ("chrt", "", 1),
    ("taskset", "", 1),
    ("unshare", "", 0),
    ("sudo", "ugpChrtTUDR", 0),
    ("sudo-rs", "ugpDR", 0),
    ("doas", "uC", 0),
    ("pkexec", "", 0),
    ("run0", "ugD", 0),
];
const LONG_WITHOUT_VALUE: &[&str] = &[
    "--",
    "--ignore-environment",
    "--null",
    "--foreground",
    "--preserve-status",
    "--verbose",
    "--no-run-if-empty",
    "--wait",
    "--fork",
    "--non-interactive",
    "--preserve-env",
    "--set-home",
    "--stdin",
];
const LONG_WITH_VALUE: &[&str] = &[
    "--user",
    "--group",
    "--host",
    "--prompt",
    "--setenv",
    "--unit",
    "--property",
];
/// They read what they are given as commands.
const READ_AGAIN: &[&str] = &["eval", "trap", "watch"];
/// They work out what is in a variable, and then a command in it runs.
const COUNTS: &[&str] = &["[[", "let", "declare", "typeset", "local", "unset", "read", "wait"];
/// With another value, programs or their files come from other places.
const LEADS: &[&str] = &[
    "PATH",
    "BASH_ENV",
    "ENV",
    "PYTHONPATH",
    "PYTHONHOME",
    "PYTHONSTARTUP",
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "NODE_OPTIONS",
    "NODE_PATH",
    "PERL5LIB",
    "PERL5OPT",
    "RUBYLIB",
    "RUBYOPT",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Word {
    /// Without its quotes. Of the variables only `$HOME` and `$PATH` stand in it.
    pub text: String,
    /// Only the shell learns what it becomes.
    pub open: bool,
    /// It stands for every file that fits.
    pub glob: bool,
    /// The plain variables in it.
    pub from: Vec<String>,
    /// What a command prints or what came from outside is in it.
    pub made: bool,
    /// What is open in it stands outside quotes, where a blank splits it. Of a value: there can be blanks in it.
    pub loose: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Part {
    pub words: Vec<Word>,
    /// The text that stands in the command for it to read.
    pub fed: Option<Word>,
    /// It gets more words, which can't be seen here.
    pub given: bool,
    /// What it prints goes only to the next one.
    pub piped: bool,
}

/// What a shell would do with a text, as far as that can be read from it.
#[derive(Debug, Default)]
pub(super) struct Script {
    /// Each program that starts, also behind `env`, `xargs`, `sh -c` and the like.
    pub runs: Vec<Part>,
    /// The files that `>` leads to.
    pub writes: Vec<Word>,
    /// The files that `<` leads to.
    pub reads: Vec<Word>,
    /// What each variable is set to.
    pub sets: Vec<(String, Word)>,
    /// It holds something that can't be followed here.
    pub unclear: bool,
    /// It works out what is in a variable.
    counts: bool,
}

pub(super) fn read(text: &str) -> Script {
    let mut script = Script::default();
    script.take(text, 0);
    let holds_code = |word: &Word| starts_one(&word.text);
    let words = script.runs.iter().flat_map(|part| part.words.iter().chain(&part.fed));
    let mut words = words.chain(script.sets.iter().map(|(_, value)| value));
    script.unclear |= script.counts && words.any(holds_code);
    let words: usize = script.runs.iter().map(|run| run.words.len()).sum();
    script.unclear |= script.runs.len() > MOST || script.sets.len() > MOST || words > MOST_WORDS;
    script
}

/// Whether a command can stand in such a text, which the shell then runs.
fn starts_one(text: &str) -> bool {
    text.contains('`')
        || ["$(", "$[", "${ ", "${\t", "${\n", "${|"]
            .iter()
            .any(|start| text.contains(start))
}

impl Script {
    /// Whether it stays one word, whatever is in its variables.
    pub fn is_single(&self, word: &Word) -> bool {
        let whole = |(_, value): &(String, Word)| !value.loose && !value.text.contains(char::is_whitespace);
        let filled = |name: &String| {
            let mut values = self.sets.iter().filter(|(set, _)| set == name).peekable();
            values.peek().is_some() && values.all(whole)
        };
        let splits = || has_braces(&word.text) || self.sets.iter().any(|(name, _)| name == "IFS");
        !(word.open && has_braces(&word.text))
            && (!word.loose || !word.made && !word.from.is_empty() && word.from.iter().all(filled) && !splits())
    }

    /// Whether one of these letters can come into it with a variable.
    pub fn brings(&self, word: &Word, letters: &[char]) -> bool {
        self.brought(word, letters, 0)
    }

    fn brought(&self, word: &Word, letters: &[char], depth: usize) -> bool {
        let brings = |value: &Word| value.text.contains(letters) || self.brought(value, letters, depth + 1);
        let named = |name: &String| self.sets.iter().any(|(set, value)| set == name && brings(value));
        word.made || depth > DEEPEST || word.from.iter().any(named)
    }

    /// Whether it can't turn into an option, or into several words of which one is.
    pub fn is_tame(&self, word: &Word) -> bool {
        self.tame(word, 0)
    }

    fn tame(&self, word: &Word, depth: usize) -> bool {
        let alone = word.text.is_empty() && word.from.len() == 1;
        let number = |text: &str| text.len() > 1 && text[1..].bytes().all(|b| b.is_ascii_digit());
        // With another separator, a word can be split anywhere.
        let other = self
            .sets
            .iter()
            .any(|(name, value)| name == "IFS" && !value.text.trim().is_empty());
        let options = |text: &str| {
            let mut parts = text.split_whitespace();
            other && text.contains('-') || parts.any(|part| part.starts_with('-') && !(alone && number(part)))
        };
        !word.made
            && !(word.open && has_braces(&word.text))
            && depth < DEEPEST
            && word.from.iter().all(|name| {
                let mut values = self.sets.iter().filter(|(set, _)| set == name);
                values.all(|(_, value)| !options(&value.text) && self.tame(value, depth + 1))
            })
    }

    fn take(&mut self, text: &str, depth: usize) {
        let mut reader = Reader {
            text: text.trim_matches([' ', '\t', '\n']).chars().collect(),
            depth,
            ..Reader::default()
        };
        reader.list(false);
        self.unclear |= reader.unclear;
        self.counts |= reader.counts;
        self.writes.extend(reader.writes);
        self.reads.extend(reader.reads);
        self.sets.extend(reader.lists);
        for (at, part) in reader.parts.iter().enumerate() {
            let before = self.runs.len();
            self.start(&part.words, part.fed.as_ref(), depth, false);
            let next = reader.parts.get(at + 1).and_then(|next| next.words.first());
            let alone = next.is_some_and(|word| !KEYWORDS.contains(&word.text.as_str()));
            if let Some(run) = self.runs[before..].last_mut() {
                run.piped = part.piped && alone;
            }
        }
    }

    /// `given`: it gets more words from what came before it.
    fn start(&mut self, mut words: &[Word], fed: Option<&Word>, depth: usize, mut given: bool) {
        if depth > DEEPEST {
            self.unclear = true;
            return;
        }
        loop {
            while let Some(word) = words.first() {
                if !KEYWORDS.contains(&word.text.as_str()) && !self.sets(word) {
                    break;
                }
                words = &words[1..];
            }
            let Some((program, args)) = words.split_first() else {
                self.unclear |= given;
                return;
            };
            let known = !program.open && !program.glob;
            let program = if known { name(&program.text) } else { "" };
            if let Some(&(_, valued, before)) = WRAPPERS.iter().find(|w| w.0 == program) {
                let names_only = |word: &Word| matches!(word.text.as_str(), "-v" | "-V");
                if program == "command" && args.first().is_some_and(names_only) {
                    return;
                }
                let unclear = self.unclear;
                let own = args.len() - self.options(program, args, valued).len();
                self.unclear = unclear;
                if program == "xargs"
                    && let Some(mark) = mark(&args[..own]).filter(|mark| !["", "{}"].contains(mark))
                {
                    let filled = |word: &Word| Word {
                        text: word.text.replace(mark, "{}"),
                        ..word.clone()
                    };
                    let words: Vec<_> = words.iter().map(filled).collect();
                    return self.start(&words, fed, depth + 1, given);
                }
                let raises = RAISERS.contains(&program);
                if raises || NOT_ONLY.contains(&program) {
                    self.push(&words[..1], fed, given);
                }
                let rest = self.options(program, args, valued);
                if raises {
                    let options = &args[..args.len() - rest.len()];
                    if self.starts_nothing(program, options, valued, rest.is_empty()) {
                        return;
                    }
                }
                let rest = rest.get(before..).unwrap_or_default();
                if rest.is_empty() {
                    self.unclear |= given;
                    self.push(words, fed, given);
                    return;
                }
                if program == "env" && rest.iter().all(|word| word.text.contains('=')) {
                    self.push(words, fed, given);
                }
                given |= program == "xargs";
                self.unclear |= rest[0].text.starts_with('-');
                words = rest;
                continue;
            }
            if READ_AGAIN.contains(&program) {
                let code = match program {
                    "watch" => self.options(program, args, "nq"),
                    "trap" => args.get(..1).unwrap_or_default(),
                    _ => args,
                };
                self.unclear |= given || code.iter().any(|word| word.open || word.glob);
                let code: Vec<_> = code.iter().map(|word| word.text.as_str()).collect();
                self.take(&code.join(" "), depth + 1);
                return;
            }
            // What is filled in there would be read as a part of the command.
            self.unclear |= given && SHELLS.contains(&program) && args.iter().any(|word| word.text.contains("{}"));
            if SHELLS.contains(&program) && self.shell(args, fed, depth) {
                self.unclear |= !AS_SH.contains(&program);
                return;
            }
            match program {
                "export" | "declare" | "typeset" | "local" | "readonly" => {
                    let refers = |word: &Word| word.text.starts_with('-') && word.text.contains('n');
                    self.unclear |= program != "export" && args.iter().any(refers);
                    for word in args {
                        self.unclear |= !self.sets(word) && word.open;
                    }
                }
                "for" | "select" => self.each(args),
                "read" => args.iter().for_each(|word| self.fills(word)),
                "printf" if args.first().is_some_and(|word| word.text.starts_with("-v")) => {
                    args.iter().take(2).for_each(|word| self.fills(word));
                }
                "function" | "coproc" | "parallel" | "alias" | "enable" => self.unclear = true,
                "hash" => {
                    let named = |text: &str| text.contains('=') || text.starts_with('-') && text.contains('p');
                    self.unclear |= args.iter().any(|word| word.open || named(&word.text));
                }
                "find" | "fd" | "fdfind" => self.each_found(program, args, depth),
                _ => {}
            }
            let checks = ["test", "[", "printf"].contains(&program) && args.iter().any(|word| word.text == "-v");
            self.counts |= checks || COUNTS.contains(&program);
            self.unclear |= program == "su"
                && !args.iter().any(|word| {
                    word.text.starts_with('-') && (word.text.ends_with('c') || word.text.contains("command"))
                });
            self.push(words, fed, given);
            return;
        }
    }

    fn push(&mut self, words: &[Word], fed: Option<&Word>, given: bool) {
        self.runs.push(Part {
            words: words.to_vec(),
            fed: fed.cloned(),
            given,
            piped: false,
        });
    }

    /// As in `for x in a b`. Without the list it takes what the shell was given.
    fn each(&mut self, args: &[Word]) {
        let Some((name, rest)) = args.split_first() else {
            return;
        };
        match rest.split_first() {
            Some((word, values)) if word.text == "in" => {
                let item = |value: &Word| Word {
                    loose: value.glob || value.open && !value.loose,
                    ..value.clone()
                };
                let sets = values.iter().map(|value| (name.text.clone(), item(value)));
                self.sets.extend(sets);
            }
            _ => self.fills(name),
        }
    }

    /// The variable of this name gets something that can't be seen here.
    fn fills(&mut self, name: &Word) {
        self.unclear |= name.open;
        let value = Word {
            made: true,
            open: true,
            loose: true,
            ..Word::default()
        };
        self.sets.push((name.text.trim_start_matches("-v").to_owned(), value));
    }

    /// It only lists what is allowed or opens a file. Without a program it can also be a shell that does what it reads.
    fn starts_nothing(&mut self, program: &str, options: &[Word], valued: &str, alone: bool) -> bool {
        let letters: String = options
            .iter()
            .filter(|word| word.text.starts_with('-') && !word.text.starts_with("--"))
            .flat_map(|word| word.text[1..].chars().take_while(|c| !valued.contains(*c)))
            .collect();
        let long = |names: &[&str]| options.iter().any(|word| names.contains(&word.text.as_str()));
        let login = letters.contains('i') || long(&["--login"]);
        let shell = login || letters.contains('s') || long(&["--shell"]) || ["pkexec", "run0"].contains(&program);
        self.unclear |= alone && shell;
        program.starts_with("sudo") && (letters.contains(['e', 'l']) || long(&["--edit", "--list"]))
    }

    fn sets(&mut self, word: &Word) -> bool {
        let Some((name, value)) = word.text.split_once('=') else {
            return false;
        };
        let name = name.strip_suffix('+').unwrap_or(name);
        // What stands in the brackets is worked out.
        self.counts |= name.contains('[');
        let name = name.split_once('[').map_or(name, |(list, _)| list);
        let named = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if name.is_empty() || !name.chars().all(named) || name.starts_with(|c: char| c.is_ascii_digit()) {
            return false;
        }
        let clear = |place: &str| {
            ["/", "~/", "$HOME/", "$PATH"]
                .iter()
                .any(|start| place.starts_with(start))
        };
        self.unclear |= ["HOME", "CDPATH"].contains(&name)
            || LEADS.contains(&name) && (word.open || word.glob)
            || name == "PATH" && !value.split(':').all(clear);
        let value = Word {
            text: value.to_owned(),
            loose: word.open,
            ..word.clone()
        };
        self.sets.push((name.to_owned(), value));
        true
    }

    /// What stands after the options of a wrapper.
    fn options<'a>(&mut self, program: &str, mut words: &'a [Word], valued: &str) -> &'a [Word] {
        while let Some((word, rest)) = words.split_first() {
            let text = word.text.as_str();
            if !text.starts_with('-') || word.open {
                break;
            }
            words = rest;
            if text == "--" {
                break;
            }
            if text.starts_with("--") {
                if LONG_WITH_VALUE.contains(&text) {
                    words = words.get(1..).unwrap_or_default();
                    continue;
                }
                let moves = [
                    "--chdir",
                    "--chroot",
                    "--split-string",
                    "--replace",
                    "--output",
                    "--pid",
                    "--pgid",
                    "--uid",
                ];
                self.unclear |= moves.iter().any(|option| text.starts_with(option))
                    || !text.contains('=') && !LONG_WITHOUT_VALUE.contains(&text);
                continue;
            }
            let Some((at, option)) = text.char_indices().skip(1).find(|(_, c)| valued.contains(*c)) else {
                self.unclear |= program == "xargs" && text.contains('i');
                continue;
            };
            let attached = &text[at + 1..];
            let value = if attached.is_empty() {
                let next = words.first().map_or("", |word| word.text.as_str());
                words = words.get(1..).unwrap_or_default();
                next
            } else {
                attached
            };
            self.unclear |= program == "env" && "CS".contains(option)
                || program == "time" && option == 'o'
                || program == "ionice" && "pPu".contains(option)
                || RAISERS.contains(&program) && "DR".contains(option)
                || option == 'I' && value != "{}";
        }
        words
    }

    /// True when the commands for this shell stand in the text, and so were looked at.
    fn shell(&mut self, mut args: &[Word], fed: Option<&Word>, depth: usize) -> bool {
        let (mut code, mut input) = (false, false);
        while let Some((word, rest)) = args.split_first() {
            let text = word.text.as_str();
            if word.open || !text.starts_with(['-', '+']) {
                break;
            }
            args = rest;
            if text == "--" || text == "-" {
                break;
            }
            if text.starts_with("--") {
                self.unclear |= text.contains("file");
                continue;
            }
            code |= text.starts_with('-') && text.contains('c');
            input |= text.starts_with('-') && text.contains('s');
            if text.ends_with(['o', 'O']) {
                args = args.get(1..).unwrap_or_default();
            }
        }
        let text = match args.first() {
            text if code => text,
            None => fed,
            Some(_) if input => fed,
            Some(_) => return false,
        };
        match text {
            Some(text) if !text.open && !text.glob => self.take(&text.text, depth + 1),
            None if !code && !input => return false,
            _ => self.unclear = true,
        }
        true
    }

    fn each_found(&mut self, program: &str, args: &[Word], depth: usize) {
        const STARTS: &[&str] = &[
            "-exec",
            "-execdir",
            "-ok",
            "-okdir",
            "-x",
            "-X",
            "--exec",
            "--exec-batch",
        ];
        let mut words = args.iter();
        while let Some(word) = words.next() {
            if STARTS.contains(&word.text.as_str()) {
                // As with `-exec ls {} + -exec rm {} +`.
                let batch = program == "find" && word.text.starts_with("-exec");
                let mut started: Vec<Word> = vec![];
                for word in words.by_ref() {
                    if word.text == ";"
                        || batch && word.text == "+" && started.last().is_some_and(|last| last.text == "{}")
                    {
                        break;
                    }
                    started.push(word.clone());
                }
                // A variable can hold the end of it.
                self.unclear |= started.iter().any(|word| STARTS.contains(&word.text.as_str()));
                let before = self.runs.len();
                self.start(&started, None, depth + 1, true);
                // Each name that it fills in begins with the folder that it was told.
                let more = program != "find" || started.iter().any(|word| word.text.contains("xargs"));
                let named = self.runs[before..].iter_mut().filter(|_| !more);
                named.for_each(|run| run.given = false);
            }
        }
    }
}

impl Part {
    /// Of the program. Empty when only the shell learns it.
    pub fn program(&self) -> &str {
        match self.words.first() {
            Some(word) if !word.open && !word.glob => name(&word.text),
            _ => "",
        }
    }
}

impl Word {
    fn fill(&mut self, name: &str) {
        self.open = true;
        self.made |= name.starts_with(|c: char| c.is_ascii_digit());
        self.from.push(name.to_owned());
    }
}

/// What they print can be relied on, unless the command makes its own function of that name.
const SURE: [&str; 7] = ["seq", "date", "uptime", "command", "which", "readlink", "systemctl"];

/// The mark that `xargs` replaces with each line.
fn mark(args: &[Word]) -> Option<&str> {
    let at = args.iter().position(|word| word.text.starts_with("-I"))?;
    let attached = &args[at].text[2..];
    let next = || args.get(at + 1).map(|word| word.text.as_str());
    if attached.is_empty() { next() } else { Some(attached) }
}

/// Of `date`: one word that begins with a number or a name.
fn is_time(form: &str) -> bool {
    let parts: Vec<_> = form.split('%').collect();
    let known = |part: &&str| part.starts_with(|c| "YmdHMSFTRsjNBbaAyIeku".contains(c));
    parts.len() > 1 && parts[0] == "+" && parts[1..].iter().all(known) && !form.contains(char::is_whitespace)
}

/// Whether what it prints is always a number, a time or the whole path of a file.
fn gives_no_option(run: &Part) -> bool {
    let args = run.words.iter().skip(1);
    let args: Vec<_> = args.map(|word| word.text.as_str()).collect();
    let plain = |arg: &&str| !arg.starts_with('-');
    let closed = !run.words.iter().any(|word| word.open);
    SURE.contains(&run.program())
        && !run.words.iter().any(|word| word.made)
        && match run.program() {
            "seq" => {
                let number = |arg: &&str| arg.bytes().all(|b| b.is_ascii_digit() || b == b'-');
                closed && args.iter().all(number)
            }
            "date" => match args[..] {
                [form] => closed && is_time(form),
                ["-d", _, form] => !run.words[3].open && is_time(form),
                _ => false,
            },
            "uptime" => args == ["-s"],
            "command" => matches!(args[..], ["-v", name] if plain(&name)),
            "which" => matches!(args[..], [name] if plain(&name)),
            "readlink" => {
                closed && matches!(args[..], ["-f", file] if plain(&file) && !file.contains(char::is_whitespace))
            }
            "systemctl" => {
                let asked = args.iter().any(|arg| ["ActiveEnterTimestamp", "MainPID"].contains(arg));
                args.contains(&"show") && args.contains(&"--value") && asked && !args.contains(&"-a")
            }
            _ => false,
        }
}

/// Without the folder, where only the system puts programs there. Another one can hold anything under a known name.
fn name(word: &str) -> &str {
    // The last two and the profiles are NixOS's, which only root writes.
    let system = [
        "/usr/bin/",
        "/bin/",
        "/usr/sbin/",
        "/sbin/",
        "/run/current-system/sw/bin/",
        "/run/wrappers/bin/",
    ];
    let profile = || {
        let (user, inner) = word.strip_prefix("/etc/profiles/per-user/")?.split_once('/')?;
        inner.strip_prefix("bin/").filter(|_| !["", ".", ".."].contains(&user))
    };
    let inner = system
        .iter()
        .find_map(|folder| word.strip_prefix(folder))
        .or_else(profile);
    inner.filter(|name| !name.contains('/')).unwrap_or(word)
}

/// Whether nothing but the value of a variable is filled in there.
fn only_names(text: &str) -> bool {
    let named = |name: &str| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    text.split('$').skip(1).all(|after| match after.strip_prefix('{') {
        Some(inner) => inner.split_once('}').is_some_and(|(name, _)| named(name)),
        None => !after.starts_with(['(', '[']),
    })
}

/// As in `{a,b}`, which becomes two words.
fn has_braces(text: &str) -> bool {
    text.split('{').skip(1).any(|part| {
        let inner = part.split('}').next().unwrap_or(part);
        inner.contains(',') || inner.contains("..")
    })
}

#[derive(Default)]
struct Reader {
    text: Vec<char>,
    at: usize,
    depth: usize,
    parts: Vec<Part>,
    writes: Vec<Word>,
    reads: Vec<Word>,
    counts: bool,
    /// As in `x=(a b)`, each value on its own.
    lists: Vec<(String, Word)>,
    unclear: bool,
    /// From this end of a line to the end of the text that a command there reads.
    skip: Option<(usize, usize)>,
}

impl Reader {
    fn peek(&self) -> Option<char> {
        self.text.get(self.at).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        let there = self.peek() == Some(c);
        self.at += usize::from(there);
        there
    }

    fn give_up(&mut self) {
        self.unclear = true;
        self.at = self.text.len();
    }

    /// Up to the end, or up to the bracket that closes it.
    fn list(&mut self, inner: bool) {
        let mut part = Part::default();
        let mut piped: Option<usize> = None;
        let mut end = |reader: &mut Self, part: &mut Part, pipe: bool| {
            if !part.words.is_empty() || part.fed.is_some() {
                // With another command between the two, that one can read it.
                if let Some(before) = piped.filter(|at| at + 1 == reader.parts.len()) {
                    reader.parts[before].piped = true;
                }
                piped = pipe.then_some(reader.parts.len());
                reader.parts.push(std::mem::take(part));
            }
        };
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' => self.at += 1,
                '\n' => {
                    end(self, &mut part, false);
                    match self.skip.take() {
                        Some((from, to)) if from == self.at => self.at = to,
                        Some(_) => self.give_up(),
                        None => self.at += 1,
                    }
                }
                '\\' if self.text.get(self.at + 1) == Some(&'\n') => self.at += 2,
                // After a bracket it can also be a part of a pattern or of a word.
                '#' if self.at > 0 && "()<>".contains(self.text[self.at - 1]) => self.give_up(),
                '#' => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                }
                ';' => {
                    end(self, &mut part, false);
                    self.at += 1;
                }
                '|' => {
                    let pipe = self.text.get(self.at + 1) != Some(&'|');
                    end(self, &mut part, pipe);
                    self.at += 1;
                    if !self.eat('|') {
                        self.eat('&');
                    }
                }
                '&' => {
                    self.at += 1;
                    if self.peek() == Some('>') {
                        self.redirect(&mut part);
                        continue;
                    }
                    end(self, &mut part, false);
                    self.eat('&');
                }
                '(' => {
                    let named = part.words.last().map_or("", |word| word.text.as_str());
                    self.unclear |= SURE.contains(&named);
                    end(self, &mut part, false);
                    self.at += 1;
                    if self.eat('(') {
                        self.sum();
                    } else {
                        self.within();
                    }
                }
                ')' => {
                    self.at += 1;
                    // Here the bracket of `case x in a)` could be the one that ends it.
                    self.unclear |= inner && part.words.iter().any(|word| word.text == "case");
                    if inner {
                        end(self, &mut part, false);
                        return;
                    }
                    end(self, &mut part, false);
                }
                '<' | '>' => self.redirect(&mut part),
                _ => {
                    let word = self.word();
                    // In zsh `=(command)` is the name of a file with what it prints.
                    if (word.text == "=" || word.text.ends_with("==")) && self.eat('(') {
                        part.words.push(Word {
                            open: true,
                            made: true,
                            ..word
                        });
                        self.within();
                        continue;
                    }
                    if word.text.ends_with('=') && !word.open && self.peek() == Some('(') {
                        self.values(&word.text);
                        continue;
                    }
                    let number = !word.text.is_empty() && word.text.chars().all(|c| c.is_ascii_digit());
                    if number && matches!(self.peek(), Some('<' | '>')) {
                        self.redirect(&mut part);
                    } else {
                        part.words.push(word);
                    }
                }
            }
        }
        end(self, &mut part, false);
        self.unclear |= inner || self.skip.is_some();
    }

    fn values(&mut self, set: &str) {
        let name = set.trim_end_matches(['=', '+']).to_owned();
        self.at += 1;
        loop {
            match self.peek() {
                Some(' ' | '\t' | '\n') => self.at += 1,
                Some(')') => break self.at += 1,
                None | Some(';' | '|' | '&' | '(' | '<' | '>' | '#') => break self.give_up(),
                Some(_) => {
                    let word = self.word();
                    self.lists.push((name.clone(), word));
                }
            }
        }
        self.unclear |= LEADS.contains(&name.as_str());
    }

    fn word(&mut self) -> Word {
        let mut word = Word::default();
        let start = self.at;
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' | '\n' | ';' | '|' | '&' | '(' | ')' | '<' | '>' => break,
                '$' => {
                    self.dollar(&mut word, false);
                    continue;
                }
                '`' => {
                    self.backticks(&mut word);
                    continue;
                }
                _ => self.at += 1,
            }
            match c {
                '\'' => loop {
                    match self.peek() {
                        None => return self.unclosed(word),
                        Some(c) => {
                            self.at += 1;
                            if c == '\'' {
                                break;
                            }
                            word.text.push(c);
                        }
                    }
                },
                '"' => {
                    if !self.quotes(&mut word) {
                        return self.unclosed(word);
                    }
                }
                '\\' => {
                    if let Some(c) = self.peek() {
                        self.at += 1;
                        if c != '\n' {
                            word.text.push(c);
                        }
                    }
                }
                '*' | '?' | '[' => {
                    word.glob = true;
                    word.text.push(c);
                }
                '{' => {
                    let alone = self.at == start + 1 && self.peek().is_none_or(char::is_whitespace);
                    word.open |= !alone && self.peek() != Some('}');
                    word.text.push(c);
                }
                _ => word.text.push(c),
            }
        }
        if ["[", "[["].contains(&word.text.as_str()) {
            word.glob = false;
        }
        word
    }

    fn unclosed(&mut self, word: Word) -> Word {
        self.give_up();
        word
    }

    fn quotes(&mut self, word: &mut Word) -> bool {
        while let Some(c) = self.peek() {
            match c {
                '$' => {
                    self.dollar(word, true);
                    continue;
                }
                '`' => {
                    self.backticks(word);
                    continue;
                }
                _ => self.at += 1,
            }
            match c {
                '"' => return true,
                '\\' => match self.peek() {
                    Some('\n') => self.at += 1,
                    Some(c @ ('$' | '`' | '"' | '\\')) => {
                        self.at += 1;
                        word.text.push(c);
                    }
                    _ => word.text.push('\\'),
                },
                _ => word.text.push(c),
            }
        }
        false
    }

    fn dollar(&mut self, word: &mut Word, quoted: bool) {
        self.at += 1;
        let from = self.at;
        word.loose |= !quoted;
        let known = |name: &str| ["HOME", "PATH"].contains(&name);
        match self.peek() {
            Some('(') => {
                word.open = true;
                self.at += 1;
                if self.eat('(') {
                    self.sum();
                } else {
                    let before = self.parts.len();
                    self.within();
                    word.made |= !matches!(&self.parts[before..], [run] if gives_no_option(run));
                }
            }
            Some('{') => {
                let mut deep = 0;
                while let Some(c) = self.peek() {
                    self.at += 1;
                    deep += i32::from(c == '{') - i32::from(c == '}');
                    if deep == 0 {
                        break;
                    }
                }
                let inner: String = self.text[from + 1..self.at].iter().collect();
                self.counts |= inner.contains(['[', ':']);
                let named = |c: char| c.is_ascii_alphanumeric() || c == '_';
                let after = inner.trim_start_matches(named).trim_start_matches(':');
                // It sets the variable, reads what is in it as a command, or takes the name of another one from it.
                let more = after.starts_with('=') || inner.starts_with(['(', '!']) || inner.contains("@P");
                let files = ["<(", ">(", "=("].iter().any(|start| inner.contains(start));
                self.unclear |= deep != 0 || more || files || starts_one(&format!("${{{inner}"));
                match inner.strip_suffix('}') {
                    Some(name) if known(name) => word.text.push_str(&format!("${name}")),
                    Some(name) if !name.is_empty() && name.chars().all(named) => word.fill(name),
                    _ => {
                        let name = inner.split(|c| !named(c)).next().unwrap_or_default();
                        // With `:+` only what stands after it is taken.
                        if !name.is_empty() && !after.starts_with('+') {
                            word.fill(name);
                        }
                        (word.open, word.made) = (true, true);
                        word.loose |= inner.contains(['@', '[']);
                    }
                }
            }
            Some('\'') if !quoted => {
                self.at += 1;
                let from = self.at;
                while self.peek().is_some_and(|c| c != '\'') {
                    self.at += if self.peek() == Some('\\') { 2 } else { 1 };
                }
                self.at = self.at.min(self.text.len());
                let inner: String = self.text[from..self.at].iter().collect();
                self.at = self.text.len().min(self.at + 1);
                if inner.contains('\\') {
                    (word.open, word.made) = (true, true);
                } else {
                    word.text.push_str(&inner);
                }
            }
            Some('"') if !quoted => {}
            Some(c) if c.is_ascii_alphanumeric() || c == '_' => {
                while self.peek().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                    self.at += 1;
                }
                let name: String = self.text[from..self.at].iter().collect();
                if known(&name) {
                    word.text.push_str(&format!("${name}"));
                } else {
                    word.fill(&name);
                }
            }
            Some(c @ ('@' | '*' | '#' | '?' | '$' | '!' | '-')) => {
                word.open = true;
                word.made |= ['@', '*'].contains(&c);
                word.loose |= c == '@';
                self.at += 1;
            }
            _ => {
                self.counts |= self.peek() == Some('[');
                word.text.push('$');
            }
        }
    }

    fn backticks(&mut self, word: &mut Word) {
        (word.open, word.made, word.loose) = (true, true, true);
        self.at += 1;
        let mut inner = vec![];
        loop {
            match self.peek() {
                None => return self.give_up(),
                Some('`') => break,
                Some('\\') => {
                    self.at += 1;
                    match self.peek() {
                        Some(c @ ('`' | '$' | '\\')) => inner.push(c),
                        Some(c) => inner.extend(['\\', c]),
                        None => {}
                    }
                }
                Some(c) => inner.push(c),
            }
            self.at += 1;
        }
        let after = self.at + 1;
        let whole = std::mem::replace(&mut self.text, inner);
        self.at = 0;
        let skip = self.skip.take();
        self.depth += 1;
        if self.depth > DEEPEST {
            self.unclear = true;
        } else {
            self.list(false);
        }
        self.depth -= 1;
        self.skip = skip;
        self.text = whole;
        self.at = after;
    }

    fn within(&mut self) {
        self.depth += 1;
        if self.depth > DEEPEST {
            self.give_up();
        } else {
            self.list(true);
        }
        self.depth -= 1;
    }

    /// Arithmetic, which starts nothing unless there is a command in it.
    fn sum(&mut self) {
        let mut deep = 2;
        let mut inner = String::new();
        while let Some(c) = self.peek() {
            if c == '$' && self.text.get(self.at + 1) == Some(&'(') {
                let mut word = Word::default();
                self.dollar(&mut word, true);
                self.unclear |= word.made;
                continue;
            }
            self.at += 1;
            inner.push(c);
            deep += i32::from(c == '(') - i32::from(c == ')');
            if deep == 0 {
                break;
            }
            // With anything between the last two brackets it is two shells and no sum.
            self.unclear |= deep == 1 && c == ')' && self.peek() != Some(')');
        }
        self.counts |= inner.contains(|c: char| c.is_alphabetic() || c == '$');
        self.unclear |= deep != 0 || !inner.ends_with("))") || starts_one(&inner);
    }

    fn redirect(&mut self, part: &mut Part) {
        let reads = self.eat('<');
        self.at += usize::from(!reads);
        if self.eat('(') {
            part.words.push(Word {
                open: true,
                made: true,
                ..Word::default()
            });
            return self.within();
        }
        let mut same = false;
        if reads && self.eat('<') {
            if !self.eat('<') {
                return self.text_below(part);
            }
            self.blanks();
            part.fed = Some(self.word());
            return;
        }
        // `<>` makes the file and can write to it.
        let reads = reads && self.peek() != Some('>');
        if self.eat('&') {
            same = true;
        } else if !self.eat('>') {
            self.eat('|');
        }
        self.blanks();
        let to = self.word();
        let known = !to.open && !to.glob;
        let harmless = known
            && (["/dev/null", "/dev/stdout", "/dev/stderr"].contains(&to.text.as_str())
                || same && ["1", "2", "-"].contains(&to.text.as_str()));
        if reads {
            if !same {
                self.reads.push(to);
            }
        } else if !harmless {
            self.writes.push(to);
        }
    }

    fn blanks(&mut self) {
        while self.eat(' ') || self.eat('\t') {}
    }

    /// `<<END`, whose text begins on the next line.
    fn text_below(&mut self, part: &mut Part) {
        let tabs = self.eat('-');
        self.blanks();
        let from = self.at;
        let mark = self.word().text;
        let literal = self.text[from..self.at].iter().any(|c| "'\"\\".contains(*c));
        let line_ends = |at: usize| self.text[at..].iter().position(|&c| c == '\n').map(|n| at + n);
        let first = self.skip.or_else(|| line_ends(self.at).map(|at| (at, at + 1)));
        let Some((newline, start)) = first else {
            return self.give_up();
        };
        let mut at = start;
        let mut fed = String::new();
        loop {
            let end = line_ends(at.min(self.text.len())).unwrap_or(self.text.len());
            let line: String = self.text[at.min(end)..end].iter().collect();
            let line = if tabs { line.trim_start_matches('\t') } else { &line };
            if line == mark {
                self.skip = Some((newline, end));
                break;
            }
            if end == self.text.len() {
                return self.give_up();
            }
            fed.push_str(line);
            fed.push('\n');
            at = end + 1;
        }
        let names = |after: &str| {
            let after = after.trim_start_matches('{');
            let mut parts = after.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            parts.next().unwrap_or_default().to_owned()
        };
        let from = fed.split('$').skip(1).filter(|_| !literal).map(names).collect();
        let open = !literal && fed.contains(['$', '`']);
        // A line can go on in the next one, and then the end is not where it was found.
        self.unclear |= !literal && (fed.contains("\\\n") || fed.contains('`') || !only_names(&fed));
        part.fed = Some(Word {
            text: fed,
            open,
            from,
            ..Word::default()
        });
    }
}
