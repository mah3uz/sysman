use super::later::GIT_RUNS;
use super::programs::{RAISERS, SCRIPTS, SHELLS, interprets, is_quiet, looks_run, takes_texts};
use super::rights::{self, name};

const DEEPEST: usize = 8;
const KEYWORDS: &[&str] = &[
    "if", "then", "elif", "else", "fi", "while", "until", "do", "done", "{", "}", "!", "esac",
];
const LOOPS: &[&str] = &["while", "until", "for", "select"];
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
/// With `-c` they are given a text that a shell reads.
const TOLD_COMMANDS: &[&str] = &["su", "runuser", "script"];
/// The value of this option of theirs is a command.
const TAKE_COMMANDS: &[(&str, &str)] = &[
    ("tar", "-I"),
    ("tar", "-F"),
    ("rsync", "-e"),
    ("man", "-P"),
    ("man", "-H"),
];
/// The value of an option with such a name is a command.
const NAMES_A_COMMAND: &[&str] = &[
    "program", "command", "exec", "askpass", "rsh", "action", "pager", "editor",
];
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
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Part {
    pub words: Vec<Word>,
    /// The text that stands in the command for it to read.
    pub fed: Option<Word>,
    /// It reads what the one before it prints.
    piped: bool,
    /// Another program is given these words as a text and may start them.
    pub maybe: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Syntax {
    /// Words and quotes.
    #[default]
    Plain,
    /// Several of those, one after the other or one into the next.
    Joined,
    Full,
}

/// What a shell would do with a text, as far as that can be read from it.
#[derive(Debug, Default)]
pub(super) struct Script {
    /// Each command as it is written.
    pub parts: Vec<Part>,
    /// Each program that starts, also behind `env`, `xargs`, `sh -c` and the like.
    pub runs: Vec<Part>,
    /// The files that `>` leads to.
    pub writes: Vec<Word>,
    /// The files that `<` leads to.
    pub reads: Vec<Word>,
    /// What each variable is set to.
    pub sets: Vec<(String, Word)>,
    pub syntax: Syntax,
    /// It holds something that can't be followed here.
    pub unclear: bool,
    pub loops: bool,
    /// Something in it runs in a folder that can't be told.
    pub moves: bool,
    /// It works out what is in a variable.
    counts: bool,
    piped: bool,
    maybe: bool,
}

pub(super) fn read(text: &str) -> Script {
    let mut script = Script::default();
    script.take(text, 0);
    let holds_code = |word: &Word| word.text.contains("$(") || word.text.contains('`');
    let words = script.parts.iter().flat_map(|part| part.words.iter().chain(&part.fed));
    script.unclear |= script.counts && words.into_iter().any(holds_code);
    script
}

impl Script {
    fn take(&mut self, text: &str, depth: usize) {
        let mut reader = Reader {
            text: text.trim_matches([' ', '\t', '\n']).chars().collect(),
            depth,
            ..Reader::default()
        };
        reader.list(false);
        self.syntax = self.syntax.max(reader.syntax);
        self.unclear |= reader.unclear;
        self.counts |= reader.counts;
        self.writes.extend(reader.writes);
        self.reads.extend(reader.reads);
        for part in reader.parts {
            self.piped = part.piped;
            self.start(&part.words, part.fed.as_ref(), depth, false);
            self.parts.push(part);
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
                self.loops |= LOOPS.contains(&word.text.as_str());
                if !KEYWORDS.contains(&word.text.as_str()) {
                    if !self.sets(word) {
                        break;
                    }
                    let value = word.text.split_once('=').map_or("", |(_, value)| value);
                    self.in_text(value, depth);
                }
                words = &words[1..];
            }
            let Some((program, args)) = words.split_first() else {
                self.unclear |= given;
                return;
            };
            let known = !program.open && !program.glob;
            let program = match program.text.as_str() {
                text if known && (text.starts_with('/') || !text.contains('/')) => name(text),
                _ => "",
            };
            if let Some(&(_, valued, before)) = WRAPPERS.iter().find(|w| w.0 == program) {
                let names_only = |word: &Word| matches!(word.text.as_str(), "-v" | "-V");
                if program == "command" && args.first().is_some_and(names_only) {
                    return;
                }
                let raises = RAISERS.contains(&program);
                if raises {
                    self.push(&words[..1], fed);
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
                    return;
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
            if SHELLS.contains(&program) && self.shell(args, fed, depth) {
                return;
            }
            match program {
                "export" | "declare" | "typeset" | "local" | "readonly" => {
                    args.iter().for_each(|word| _ = self.sets(word));
                }
                "function" | "coproc" | "parallel" | "alias" | "enable" => self.unclear = true,
                "hash" => self.unclear |= args.iter().any(|word| word.text.starts_with("-p")),
                "pushd" | "popd" => self.moves = true,
                "find" | "fd" | "fdfind" => self.each_found(args, depth),
                _ => {}
            }
            let checks = ["test", "[", "printf"].contains(&program) && args.iter().any(|word| word.text == "-v");
            self.counts |= checks || COUNTS.contains(&program);
            self.unclear |= program == "su"
                && !args.iter().any(|word| {
                    word.text.starts_with('-') && (word.text.ends_with('c') || word.text.contains("command"))
                });
            self.push(words, fed);
            self.told(program, args, fed, depth, given);
            return;
        }
    }

    fn push(&mut self, words: &[Word], fed: Option<&Word>) {
        self.runs.push(Part {
            words: words.to_vec(),
            fed: fed.cloned(),
            piped: self.piped,
            maybe: self.maybe,
        });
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
        self.moves |= login;
        let shell = login || letters.contains('s') || long(&["--shell"]) || ["pkexec", "run0"].contains(&program);
        self.unclear |= alone && shell;
        program.starts_with("sudo") && (letters.contains(['e', 'l']) || long(&["--edit", "--list"]))
    }

    /// Another program that is given a program or a text with a command in it may start that.
    fn told(&mut self, program: &str, args: &[Word], fed: Option<&Word>, depth: usize, given: bool) {
        if ["find", "fd", "fdfind"].contains(&program) {
            return;
        }
        let mut words = args.iter().enumerate();
        while let Some((at, word)) = words.next() {
            let text = word.text.as_str();
            let (option, value) = text.split_once('=').unwrap_or((text, ""));
            if program == "git" && text == "-c" {
                if let Some((_, setting)) = words.next()
                    && let Some((key, value)) = setting.text.split_once('=')
                    && GIT_RUNS.iter().any(|name| key.to_lowercase().contains(name))
                {
                    self.unclear |= setting.open || setting.glob;
                    self.take(value.trim_start_matches('!'), depth + 1);
                }
                continue;
            }
            let code = if TAKE_COMMANDS.contains(&(program, text))
                || TOLD_COMMANDS.contains(&program)
                    && !text.starts_with("--")
                    && text.starts_with('-')
                    && text.ends_with('c')
                || text.starts_with("--")
                    && !text.starts_with("--no-")
                    && option.split('-').any(|part| NAMES_A_COMMAND.contains(&part))
            {
                if value.is_empty() {
                    words.next().map(|(_, next)| next.clone())
                } else {
                    let value = value.strip_prefix("exec=").unwrap_or(value).to_owned();
                    Some(Word { text: value, ..*word })
                }
            } else {
                None
            };
            if let Some(code) = code {
                self.unclear |= code.open || code.glob;
                self.take(&code.text, depth + 1);
                continue;
            }
            if program == "git" && ["-m", "--message"].contains(&text) {
                words.next();
                continue;
            }
            let plain = !text.contains('/') || text.starts_with('/');
            let starts = plain && !is_quiet(program) && !interprets(program);
            if starts && (looks_run(name(text)) || RAISERS.contains(&name(text))) {
                if at + 1 < args.len() {
                    self.start(&args[at..], fed, depth + 1, given);
                } else {
                    self.unclear |= self.piped || given || fed.is_some();
                }
                break;
            }
            if takes_texts(program) {
                self.in_text(text, depth);
            }
        }
    }

    /// As in `awk 'BEGIN { system("sh x.sh") }'`.
    fn in_text(&mut self, text: &str, depth: usize) {
        if !text.contains(char::is_whitespace) {
            return;
        }
        let before = std::mem::replace(&mut self.maybe, true);
        let text = text
            .replace("['", " ")
            .replace("[\"", " ")
            .replace(['=', ',', '!'], " ");
        for words in rights::parts(&text) {
            let Some(at) = words.iter().position(|word| looks_run(name(word))) else {
                continue;
            };
            let is_file = |word: &String| {
                let end = word.rsplit_once('.').is_some_and(|(_, end)| SCRIPTS.contains(&end));
                end || word.contains(['/', '*', '?', '$'])
            };
            if words[at + 1..].iter().any(is_file) {
                let word = |text: &String| Word {
                    open: text.replace("$HOME", "").contains('$'),
                    glob: text.contains(['*', '?', '[']),
                    text: text.clone(),
                };
                let words: Vec<_> = words[at..].iter().map(word).collect();
                self.start(&words, None, depth + 1, false);
            }
        }
        self.maybe = before;
    }

    fn sets(&mut self, word: &Word) -> bool {
        let Some((name, value)) = word.text.split_once('=') else {
            return false;
        };
        let name = name.strip_suffix('+').unwrap_or(name);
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
            ..*word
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
                let moves = ["--chdir", "--chroot", "--split-string", "--replace"];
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

    fn each_found(&mut self, args: &[Word], depth: usize) {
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
                self.moves |= word.text.ends_with("dir");
                let started: Vec<_> = words.by_ref().take_while(|word| word.text != ";").cloned().collect();
                self.start(&started, None, depth + 1, true);
            }
        }
    }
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
    syntax: Syntax,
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

    fn uses(&mut self, syntax: Syntax) {
        self.syntax = self.syntax.max(syntax);
    }

    fn give_up(&mut self) {
        self.unclear = true;
        self.at = self.text.len();
    }

    /// Up to the end, or up to the bracket that closes it.
    fn list(&mut self, inner: bool) {
        let mut part = Part::default();
        let end = |reader: &mut Self, part: &mut Part| {
            if !part.words.is_empty() || part.fed.is_some() {
                reader.parts.push(std::mem::take(part));
            }
        };
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' => self.at += 1,
                '\n' => {
                    end(self, &mut part);
                    self.uses(Syntax::Joined);
                    match self.skip.take() {
                        Some((from, to)) if from == self.at => self.at = to,
                        Some(_) => self.give_up(),
                        None => self.at += 1,
                    }
                }
                '#' => {
                    self.uses(Syntax::Full);
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                }
                ';' => {
                    end(self, &mut part);
                    self.uses(Syntax::Joined);
                    self.at += 1;
                }
                '|' => {
                    end(self, &mut part);
                    self.uses(Syntax::Joined);
                    self.at += 1;
                    if !self.eat('|') {
                        part.piped = true;
                        if self.eat('&') {
                            self.uses(Syntax::Full);
                        }
                    }
                }
                '&' => {
                    self.at += 1;
                    if self.peek() == Some('>') {
                        self.uses(Syntax::Full);
                        self.redirect(&mut part, "");
                        continue;
                    }
                    end(self, &mut part);
                    let joined = self.eat('&');
                    self.uses(if joined { Syntax::Joined } else { Syntax::Full });
                }
                '(' => {
                    end(self, &mut part);
                    self.uses(Syntax::Full);
                    self.at += 1;
                    if self.eat('(') {
                        self.sum();
                    }
                }
                ')' => {
                    self.uses(Syntax::Full);
                    self.at += 1;
                    if inner {
                        end(self, &mut part);
                        return;
                    }
                    end(self, &mut part);
                }
                '<' | '>' => self.redirect(&mut part, ""),
                _ => {
                    let word = self.word();
                    let number = !word.text.is_empty() && word.text.chars().all(|c| c.is_ascii_digit());
                    if number && matches!(self.peek(), Some('<' | '>')) {
                        self.redirect(&mut part, &word.text);
                    } else {
                        part.words.push(word);
                    }
                }
            }
        }
        end(self, &mut part);
        self.unclear |= inner || self.skip.is_some();
    }

    fn word(&mut self) -> Word {
        let mut word = Word::default();
        if self.peek() == Some('~') {
            self.uses(Syntax::Full);
        }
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
        if word.glob || word.open {
            self.uses(Syntax::Full);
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
        let known = |name: &str| ["HOME", "PATH"].contains(&name);
        match self.peek() {
            Some('(') => {
                word.open = true;
                self.at += 1;
                if self.eat('(') {
                    self.sum();
                } else {
                    self.within();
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
                self.unclear |= deep != 0 || inner.contains("$(") || inner.contains('`');
                match inner.strip_suffix('}') {
                    Some(name) if known(name) => word.text.push_str(&format!("${name}")),
                    _ => word.open = true,
                }
            }
            Some('\'') if !quoted => {
                word.open = true;
                self.at += 1;
                while let Some(c) = self.peek() {
                    self.at += if c == '\\' { 2 } else { 1 };
                    if c == '\'' {
                        break;
                    }
                }
                self.at = self.at.min(self.text.len());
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
                    word.open = true;
                }
            }
            Some('@' | '*' | '#' | '?' | '$' | '!' | '-') => {
                word.open = true;
                self.at += 1;
            }
            _ => {
                word.text.push('$');
                return;
            }
        }
        self.uses(Syntax::Full);
    }

    fn backticks(&mut self, word: &mut Word) {
        word.open = true;
        self.uses(Syntax::Full);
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
        let from = self.at;
        let mut deep = 2;
        while let Some(c) = self.peek() {
            self.at += 1;
            deep += i32::from(c == '(') - i32::from(c == ')');
            if deep == 0 {
                break;
            }
        }
        let inner: String = self.text[from..self.at].iter().collect();
        self.counts |= inner.contains(|c: char| c.is_alphabetic() || c == '$');
        self.unclear |= deep != 0 || !inner.ends_with("))") || inner.contains("$(") || inner.contains('`');
    }

    fn redirect(&mut self, part: &mut Part, from: &str) {
        let reads = self.eat('<');
        self.at += usize::from(!reads);
        if self.eat('(') {
            self.uses(Syntax::Full);
            part.words.push(Word {
                open: true,
                ..Word::default()
            });
            return self.within();
        }
        let mut same = false;
        if reads && self.eat('<') {
            self.uses(Syntax::Full);
            if !self.eat('<') {
                return self.text_below(part);
            }
            self.blanks();
            part.fed = Some(self.word());
            return;
        }
        if self.eat('&') {
            same = true;
        } else if !self.eat('>') {
            self.eat('|');
        }
        self.blanks();
        let to = self.word();
        let known = !to.open && !to.glob;
        let harmless = known && if same { to.text == "1" } else { to.text == "/dev/null" };
        self.uses(if harmless && !reads && from == "2" {
            Syntax::Joined
        } else {
            Syntax::Full
        });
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
        let open = !literal && fed.contains(['$', '`']);
        self.unclear |= !literal && (fed.contains("$(") || fed.contains('`'));
        part.fed = Some(Word {
            text: fed,
            open,
            glob: false,
        });
    }
}
