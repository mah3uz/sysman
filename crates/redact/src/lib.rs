use std::ops::Range;

const MARK: &str = "***";
// The text after this many is dropped, which bounds what the marks can add to its length.
const MAX_VALUES: usize = 256;
const DEPTH: u8 = 8;
const QUOTES: &[u8; 3] = b"\"'`";

#[derive(Clone, Copy)]
enum Form {
    // Such an option alone makes the program ask for the value, so the next word is something else.
    Attached,
    Next,
    Optional,
    After(u8),
    Cookie,
    Skip(u8),
    Header,
    Entry(u8),
    NotPath,
    Said,
    Owner,
    Code,
}

struct Program {
    names: &'static [&'static str],
    switches: &'static [u8],
    flags: &'static [(&'static str, Form)],
}

const fn program(
    names: &'static [&'static str],
    switches: &'static [u8],
    flags: &'static [(&'static str, Form)],
) -> Program {
    Program { names, switches, flags }
}

static PROGRAMS: &[Program] = &[
    program(
        &[
            "mysql",
            "mysqldump",
            "mysqladmin",
            "mysqlimport",
            "mysqlshow",
            "mysqlcheck",
            "mysqlslap",
            "mysqlbinlog",
            "mysqlpump",
            "mysqlsh",
            "mysql_upgrade",
            "mariadb",
            "mariadb-dump",
            "mariadb-admin",
            "mariadb-import",
            "mariadb-show",
            "mariadb-check",
            "mariadb-slap",
            "mariadb-binlog",
            "mariadb-upgrade",
            "mariadb-backup",
            "mariabackup",
            "xtrabackup",
            "mycli",
        ],
        b"",
        &[("-p", Form::Attached)],
    ),
    program(
        &[
            "mydumper",
            "myloader",
            "mongo",
            "mongosh",
            "mongodump",
            "mongorestore",
            "mongoexport",
            "mongoimport",
            "mongostat",
            "mongotop",
            "cqlsh",
            "cypher-shell",
            "beeline",
            "couchbase-cli",
            "sshpass",
            "rdesktop",
            "openfortivpn",
            "useradd",
            "usermod",
            "groupadd",
            "groupmod",
            "ncftp",
            "ncftpput",
            "ncftpget",
        ],
        b"",
        &[("-p", Form::Next)],
    ),
    program(&["redis-cli", "valkey-cli", "keydb-cli"], b"", &[("-a", Form::Next)]),
    program(&["sqlcmd", "bcp", "osql", "tsql"], b"", &[("-P", Form::Next)]),
    program(
        &["sqlplus", "sqlldr", "expdp", "impdp", "rman"],
        b"",
        &[("", Form::After(b'/'))],
    ),
    program(
        &["curl"],
        b"#0123456789aBfgGiIjklLnNOpqRsSvZ",
        &[
            ("-u", Form::After(b':')),
            ("-U", Form::After(b':')),
            ("-E", Form::After(b':')),
            ("-b", Form::Cookie),
            ("--user", Form::After(b':')),
            ("--proxy-user", Form::After(b':')),
            ("--cert", Form::After(b':')),
            ("--proxy-cert", Form::After(b':')),
            ("--cookie", Form::Cookie),
            ("--oauth2-bearer", Form::Next),
        ],
    ),
    program(
        &["http", "https", "xh", "xhs"],
        b"",
        &[("-a", Form::After(b':')), ("--auth", Form::After(b':'))],
    ),
    program(
        &[
            "ldapsearch",
            "ldapadd",
            "ldapmodify",
            "ldapdelete",
            "ldapmodrdn",
            "ldapcompare",
            "ldapwhoami",
            "ldapexop",
            "ldapvi",
            "dsconf",
            "dsidm",
        ],
        b"xLvncMZC",
        &[("-w", Form::Next)],
    ),
    program(
        &["ldappasswd"],
        b"xvnMZC",
        &[("-w", Form::Next), ("-a", Form::Next), ("-s", Form::Next)],
    ),
    program(&["slappasswd"], b"nuv", &[("-s", Form::Next)]),
    program(
        &["smbclient", "smbget", "smbcacls", "smbcquotas", "rpcclient", "net"],
        b"NgkEPe",
        &[("-U", Form::After(b'%')), ("--user", Form::After(b'%'))],
    ),
    program(
        &["wbinfo"],
        b"",
        &[("-a", Form::After(b'%')), ("--authenticate", Form::After(b'%'))],
    ),
    program(
        &["openssl"],
        b"",
        &[
            ("pass:", Form::Next),
            ("-k", Form::Next),
            ("-K", Form::Next),
            ("-psk", Form::Next),
        ],
    ),
    program(&["7z", "7za", "7zr", "7zz"], b"", &[("-p", Form::Attached)]),
    program(
        &["rar", "unrar"],
        b"",
        &[("-p", Form::Attached), ("-hp", Form::Attached)],
    ),
    program(&["zip", "unzip"], b"ejlnoqruvXC", &[("-P", Form::Next)]),
    program(&["ssh-keygen"], b"qpcy", &[("-N", Form::Next), ("-P", Form::Next)]),
    program(&["plink", "pscp", "psftp", "putty"], b"", &[("-pw", Form::Next)]),
    program(
        &[
            "xfreerdp",
            "xfreerdp3",
            "wlfreerdp",
            "wlfreerdp3",
            "sdl-freerdp",
            "sdl-freerdp3",
        ],
        b"",
        &[("/p:", Form::Next), ("/gp:", Form::Next), ("-p", Form::Next)],
    ),
    program(
        &["lftp"],
        b"",
        &[("-u", Form::After(b',')), ("--user", Form::After(b','))],
    ),
    program(
        &["ipmitool", "mosquitto_pub", "mosquitto_sub"],
        b"",
        &[("-P", Form::Next)],
    ),
    program(
        &[
            "snmpget",
            "snmpgetnext",
            "snmpwalk",
            "snmpbulkwalk",
            "snmpbulkget",
            "snmpset",
            "snmptrap",
        ],
        b"",
        &[("-c", Form::Next), ("-A", Form::Next), ("-X", Form::Next)],
    ),
    program(&["swaks"], b"", &[("-ap", Form::Next)]),
    program(&["sendemail", "sendEmail"], b"", &[("-xp", Form::Next)]),
    program(&["openconnect"], b"", &[("-C", Form::Next), ("--cookie", Form::Next)]),
    program(
        &["nmcli", "wpa_cli", "pppd"],
        b"",
        &[("password", Form::Optional), ("psk", Form::Optional)],
    ),
    program(&["iwconfig"], b"", &[("key", Form::Optional), ("enc", Form::Optional)]),
    program(&["wpa_passphrase"], b"", &[("", Form::Skip(1))]),
    program(&["htpasswd"], b"", &[("", Form::Entry(2))]),
    program(&["etcdctl"], b"", &[("--user", Form::After(b':'))]),
    program(&["ttyd"], b"WaOBS6", &[("-c", Form::After(b':'))]),
    program(
        &["steam", "steamcmd"],
        b"",
        &[("+login", Form::Skip(1)), ("-login", Form::Skip(1))],
    ),
    program(&["mc", "mcli"], b"", &[("set", Form::Skip(3)), ("add", Form::Skip(3))]),
    program(&["vault", "cargo"], b"", &[("login", Form::Optional)]),
    program(
        &["ngrok"],
        b"",
        &[("authtoken", Form::Optional), ("add-authtoken", Form::Optional)],
    ),
    program(&["aws"], b"", &[("--secret-string", Form::Next)]),
    program(
        &["skopeo", "podman", "buildah"],
        b"",
        &[
            ("--creds", Form::After(b':')),
            ("--src-creds", Form::After(b':')),
            ("--dest-creds", Form::After(b':')),
        ],
    ),
    program(
        &["pdftk"],
        b"",
        &[
            ("user_pw", Form::Next),
            ("owner_pw", Form::Next),
            ("input_pw", Form::Next),
        ],
    ),
];
static LOGIN: Program = program(&[], b"", &[("-p", Form::Next)]);
const ANY_PROGRAM: &[(&str, Form)] = &[
    ("--auth", Form::After(b':')),
    ("--cookie", Form::Cookie),
    ("--from-literal", Form::After(b'=')),
    ("--jwt", Form::Optional),
    ("--pwd", Form::NotPath),
];

const WRAPPERS: &[&str] = &[
    "sudo",
    "doas",
    "pkexec",
    "run0",
    "env",
    "nice",
    "ionice",
    "chrt",
    "taskset",
    "nohup",
    "setsid",
    "stdbuf",
    "time",
    "timeout",
    "watch",
    "xargs",
    "exec",
    "command",
    "eval",
    "strace",
    "ltrace",
    "systemd-run",
    "systemd-inhibit",
    "dbus-run-session",
    "xvfb-run",
    "torsocks",
    "proxychains",
    "proxychains4",
    "unbuffer",
    "parallel",
    "busybox",
    "gosu",
    "su-exec",
    "setpriv",
    "wine",
    "wine64",
    "winpty",
    "sshpass",
];
const HOSTS: &[&str] = &[
    "ssh",
    "chroot",
    "nsenter",
    "runuser",
    "su",
    "kubectl",
    "k3s",
    "minikube",
    "lxc",
    "lxc-attach",
    "incus",
    "distrobox",
    "toolbox",
    "flatpak",
    "flatpak-spawn",
    "machinectl",
    "systemd-nspawn",
    "bwrap",
    "docker-compose",
    "podman-compose",
    "find",
    "script",
];
const SHELLS: &[&str] = &["sh", "bash", "dash", "zsh", "ksh", "fish"];
const LOGIN_TOOLS: &[&str] = &[
    "docker", "podman", "nerdctl", "buildah", "skopeo", "helm", "oras", "crane", "oc", "az", "cf", "ibmcloud",
    "faas-cli",
];
const RUN_WORDS: &[&str] = &["exec", "cmd", "command", "argv", "run"];
const UNIT_MARKS: [char; 6] = ['@', '-', ':', '+', '!', '|'];
const SHELL_WORDS: &[&str] = &["then", "do", "else", "elif", "if", "while", "until", "!", "{"];
const SCHEMES: &[&str] = &[
    "bearer",
    "basic",
    "digest",
    "token",
    "negotiate",
    "ntlm",
    "apikey",
    "hmac",
    "aws4-hmac-sha256",
];
const HEADERS: &[&str] = &["authorization", "proxy-authorization", "cookie", "set-cookie"];

const SECRET_WORDS: &[&str] = &[
    "pw",
    "upw",
    "opw",
    "psk",
    "passcode",
    "passwords",
    "passphrases",
    "secrets",
    "credential",
    "credentials",
    "creds",
    "masterauth",
    "passwort",
    "kennwort",
    "motdepasse",
    "contrasena",
    "senha",
];
const SECRET_PHRASES: &[&str] = &[
    "mot de passe",
    "contraseña",
    "palavra-passe",
    "palavra passe",
    "parola d'ordine",
    "parola d’ordine",
];
const CODE_WORDS: &[&str] = &[
    "verification",
    "one-time",
    "security",
    "authentication",
    "confirmation",
    "2fa",
    "mfa",
];
const METHODS: &[&str] = &[
    "md5",
    "cram-md5",
    "digest-md5",
    "scram-sha-1",
    "scram-sha-256",
    "oauth2",
    "xoauth2",
    "base64",
    "sha256",
    "sha512",
    "sha-256",
    "sha-512",
    "argon2",
    "argon2id",
    "pbkdf2",
];
const SECRET_ENDS: &[&str] = &[
    "pass",
    "password",
    "passwd",
    "passphrase",
    "token",
    "secret",
    "apikey",
    "authkey",
    "accesskey",
    "secretkey",
    "privatekey",
];
const PASS_WORDS: &[&str] = &[
    "askpass",
    "bypass",
    "compass",
    "encompass",
    "overpass",
    "surpass",
    "trespass",
    "underpass",
];
const SECRET_KEYS: &[&str] = &[
    "api",
    "access",
    "private",
    "secret",
    "auth",
    "encryption",
    "master",
    "signing",
    "shared",
    "account",
    "subscription",
    "license",
    "service",
    "session",
];
const ABOUT: &[&str] = &[
    "no", "ask", "show", "with", "without", "use", "prompt", "hide", "require", "allow", "list", "export", "delete",
    "disable", "enable", "generate", "print",
];
const PROPERTIES: &[&str] = &[
    "file",
    "files",
    "path",
    "dir",
    "store",
    "type",
    "ttl",
    "expiry",
    "expires",
    "lifetime",
    "timeout",
    "length",
    "len",
    "size",
    "min",
    "max",
    "limit",
    "count",
    "url",
    "uri",
    "endpoint",
    "prompt",
    "stdin",
    "through",
    "algorithm",
    "alg",
    "encryption",
    "policy",
    "command",
    "cmd",
    "enabled",
    "required",
];

const TOKENS: &[(&str, usize)] = &[
    ("ghp_", 30),
    ("gho_", 30),
    ("ghu_", 30),
    ("ghs_", 30),
    ("ghr_", 30),
    ("github_pat_", 30),
    ("glpat-", 20),
    ("xoxb-", 10),
    ("xoxa-", 10),
    ("xoxp-", 10),
    ("xoxr-", 10),
    ("xoxs-", 10),
    ("xapp-", 10),
    ("sk-ant-", 20),
    ("sk-proj-", 20),
    ("sk-svcacct-", 20),
    ("sk-admin-", 20),
    ("GOCSPX-", 20),
    ("sk-or-v1-", 32),
    ("hvs.", 24),
    ("dckr_pat_", 20),
    ("figd_", 30),
    ("PMAK-", 50),
    ("1//0", 40),
];
/// Names of settings and packages begin with these too, so only letters and digits count.
const PLAIN_TOKENS: &[(&str, usize)] = &[
    ("sk-", 40),
    ("sk_live_", 16),
    ("sk_test_", 16),
    ("rk_live_", 16),
    ("rk_test_", 16),
    ("npm_", 36),
    ("hf_", 30),
    ("dop_v1_", 64),
    ("doo_v1_", 64),
    ("dor_v1_", 64),
    ("AGE-SECRET-KEY-1", 50),
    ("shpat_", 32),
    ("gsk_", 40),
    ("lin_api_", 32),
    ("xai-", 40),
    ("pplx-", 40),
    ("ntn_", 40),
    ("NRAK-", 27),
];
const WIDE_TOKENS: &[(&str, usize)] = &[("ya29.", 20), ("whsec_", 24), ("ATATT3x", 40)];
/// Whoever knows such an address can write there.
const HOOKS: &[(&str, &[&str])] = &[
    ("hooks.slack.com", &["services"]),
    ("discord.com", &["api", "webhooks"]),
    ("discordapp.com", &["api", "webhooks"]),
];
const ENCODED_KEY: &[u8] = b"LS0tLS1CRUdJTi";

// Looked back or ahead over to judge one value, so that judging many stays in proportion to the text.
const NEAR: usize = 256;
const SETTING_WORDS: &[&str] = &["rootpw", "bindpw"];
const FORWARDERS: &[&str] = &["proxy", "fastcgi", "uwsgi", "scgi", "grpc", "memcached"];
const POLICY_STEMS: &[&str] = &[
    "permit",
    "allow",
    "requir",
    "enable",
    "disabl",
    "empty",
    "authentic",
    "prompt",
    "expir",
    "length",
    "days",
    "retries",
    "attempt",
    "tries",
    "timeout",
    "cleanup",
    "delegate",
    "kerberos",
];
const POLICY_PARTS: &[&str] = &["no", "use", "min", "max", "warn", "age", "len", "ttl", "auth", "log"];
const NSS_NAMES: &[&str] = &["passwd", "shadow", "gshadow", "group"];
const NSS_SOURCES: &[&str] = &[
    "files",
    "compat",
    "systemd",
    "sss",
    "ldap",
    "nis",
    "nisplus",
    "db",
    "winbind",
    "mymachines",
    "altfiles",
    "extrausers",
    "hesiod",
];
const PAM_CONTROLS: &[&str] = &["required", "requisite", "sufficient", "optional", "include", "substack"];
const HASHES: &[&str] = &[
    "1", "2a", "2b", "2x", "2y", "5", "6", "7", "y", "gy", "P", "H", "apr1", "sha1", "argon2i", "argon2d", "argon2id",
];

pub fn args(args: &[&str]) -> String {
    let mut words = Vec::with_capacity(args.len());
    let mut at = 0;
    for a in args {
        words.push(at..at + a.len());
        at += a.len() + 1;
    }
    let text = args.join(" ");
    let mut found = Found::new(&text);
    found.words(&words, false, DEPTH);
    found.anywhere();
    found.finish()
}

pub fn line(text: &str) -> String {
    let mut found = Found::new(text);
    found.words(&split(text, 0..text.len()), true, DEPTH);
    found.anywhere();
    found.finish()
}

/// One line of a settings file, where a secret name makes what follows it a value, spaces or not.
pub fn setting(text: &str) -> String {
    let mut found = Found::new(text);
    found.words(&split(text, 0..text.len()), true, DEPTH);
    found.anywhere();
    found.settings();
    found.without_harmless();
    found.finish()
}

/// Whether a key that has to stay secret begins in this line, and goes on in those below it.
pub fn begins_key(line: &str) -> bool {
    line.match_indices("-----BEGIN ")
        .any(|(at, begin)| names_key(&line.as_bytes()[at + begin.len()..]))
}

/// One command as a unit, a crontab or a desktop entry holds it.
pub fn command(text: &str) -> String {
    let text = text.replace(char::is_control, " ");
    let text = text.trim();
    // systemd's marks before the program would hide its name
    let program = text.trim_start_matches(UNIT_MARKS);
    let marks = &text[..text.len() - program.len()];
    format!("{marks}{}", line(program))
}

#[derive(Default, Clone, Copy)]
enum Place {
    #[default]
    Start,
    Wrapper,
    Host,
    Shell,
    Known,
}

#[derive(Default)]
struct Command {
    place: Place,
    program: Option<&'static Program>,
    after_option: bool,
    logs_in: bool,
    in_text: bool,
}

impl Command {
    /// Starts anew where a command can begin, if this is a program on the lists.
    fn begin(&mut self, w: &str) -> bool {
        let can_begin = match self.place {
            Place::Start => !w.starts_with(char::is_alphanumeric),
            _ => !w.starts_with('-'),
        };
        if !can_begin || !may_end_a_name(w) {
            return false;
        }
        let name = base(w.trim_start_matches(|c: char| !c.is_alphanumeric() && !"/\\~._".contains(c)));
        if !is_listed(name) || w.contains("://") {
            return false;
        }
        let in_text = matches!(self.place, Place::Known | Place::Shell);
        self.start(name);
        self.in_text = in_text;
        true
    }

    /// `ExecStart=` or `argv[]=` before a program, unlike `_COMM=` in a search of the log.
    fn labelled(&mut self, label: &str, w: &str) -> bool {
        if label.starts_with('-') || !may_end_a_name(w) {
            return false;
        }
        let name = base(w.trim_start_matches(UNIT_MARKS));
        if !is_listed(name) {
            return false;
        }
        let label = label.to_ascii_lowercase();
        RUN_WORDS.iter().any(|run| label.contains(run)) && self.start(name)
    }

    fn see(&mut self, w: &str, raw: bool) -> bool {
        let mut tail = if raw {
            after_last(w, |b| matches!(b, b';' | b'|' | b'&' | b'(' | b'`' | b'=' | b':'))
        } else {
            w
        };
        let label = &w[..w.len() - tail.len()];
        if let Some(b'=' | b':') = label.as_bytes().last() {
            if self.labelled(label, tail) {
                return true;
            }
            tail = w;
        }
        let logged = w.strip_prefix('[').unwrap_or(w).strip_prefix("COMMAND=/");
        if let Some(path) = logged.filter(|_| raw) {
            return self.start(base(path));
        }
        if tail.len() == w.len() && matches!(self.place, Place::Known) {
            return false;
        }
        let name = base(tail);
        let known = || is_listed(name);
        let option = w.starts_with('-');
        if tail.len() < w.len() && known() {
            return self.start(name);
        }
        match self.place {
            Place::Start if w == "-" => self.place = Place::Known,
            Place::Start if !option && !w.is_empty() && !w.contains('=') => return self.start(name),
            Place::Wrapper if option => self.after_option = true,
            Place::Wrapper if w.contains('=') => {}
            Place::Wrapper if known() => return self.start(name),
            // a priority or a duration, as `nice` and `timeout` take
            Place::Wrapper if w.starts_with(|c: char| c.is_ascii_digit()) => {}
            Place::Wrapper if !std::mem::take(&mut self.after_option) => self.place = Place::Known,
            Place::Shell if option => self.after_option = is_script_option(w),
            Place::Shell if self.after_option => {
                *self = Self::default();
                return self.see(w, raw);
            }
            Place::Host if self.logs_in && w == "login" => self.program = Some(&LOGIN),
            Place::Host if !option && w != "exec" && known() => return self.start(name),
            _ => {}
        }
        false
    }

    fn start(&mut self, name: &str) -> bool {
        if !may_be_listed(name) {
            *self = Self {
                place: Place::Known,
                ..Self::default()
            };
            return true;
        }
        let logs_in = LOGIN_TOOLS.contains(&name);
        *self = Self {
            place: if WRAPPERS.contains(&name) {
                Place::Wrapper
            } else if logs_in || HOSTS.contains(&name) {
                Place::Host
            } else if SHELLS.contains(&name) {
                Place::Shell
            } else {
                Place::Known
            },
            program: find(name),
            after_option: false,
            logs_in,
            in_text: false,
        };
        true
    }
}

struct Found<'a> {
    text: &'a str,
    values: Vec<Range<usize>>,
}

impl<'a> Found<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            values: Vec::new(),
        }
    }

    fn hide(&mut self, value: Range<usize>) {
        if !value.is_empty() {
            self.values.push(value);
        }
    }

    fn words(&mut self, words: &[Range<usize>], raw: bool, depth: u8) {
        let text = self.text;
        let end = words.last().map_or(0, |w| w.end);
        let mut command = Command::default();
        let mut pending: Option<Form> = None;
        let mut before = "";
        let mut begins = false;
        for word in words {
            let (range, quoted) = if raw {
                unquote(text, word)
            } else {
                (word.clone(), false)
            };
            let w = &text[range.clone()];
            let last = std::mem::replace(&mut before, w);
            if raw
                && pending.is_none()
                && (last.ends_with([';', '|', '&', '('])
                    || matches!(last, "Executing:" | "command")
                    || SHELL_WORDS.contains(&last))
            {
                command = Command::default();
            }
            begins = raw && (begins && last.contains('=') || begins_command(last, command.program.is_some()));
            if raw && reads_input(w) {
                self.piped(w, range.end);
            }
            let open = raw && !quoted;
            let limit = if open { end } else { range.end };
            let spaced = w.bytes().any(|b| b.is_ascii_whitespace());
            if let Some(form) = pending.take() {
                let value = if open { word.clone() } else { range.clone() };
                let (taken, next) = self.take(form, value, limit, true);
                pending = next;
                if taken {
                    command.after_option = false;
                    continue;
                }
            }
            if raw && let Some(form) = sentence(last, w) {
                pending = Some(form);
                continue;
            }
            if !(is_script_option(last) && spaced) {
                if raw
                    && text[word.clone()].starts_with('\'')
                    && (last.eq_ignore_ascii_case("password") || last.eq_ignore_ascii_case("by"))
                {
                    self.hide(range);
                    continue;
                }
                if begins && command.begin(w) || command.see(w, raw) {
                    let flags = command.program.map_or(&[][..], |p| p.flags);
                    pending = flags
                        .iter()
                        .find(|f| matches!(f, ("", Form::Skip(_) | Form::Entry(_))))
                        .map(|f| f.1);
                } else if let Some(next) = self.flag(&command, range.clone(), limit) {
                    // a sentence about these programs goes on with a word, a token has digits
                    let told = command.in_text && matches!(w, "login" | "authtoken" | "add-authtoken");
                    pending = if told { Some(Form::Said) } else { next };
                    continue;
                }
                let named = (w.starts_with('-') && whole_name(w) && option_name(w.trim_start_matches('-')))
                    || ((last == "set" || command.program.is_some_and(takes_bare_names))
                        && option_name(&w[name_start(text, range.start, range.end) - range.start..]));
                if named {
                    pending = Some(Form::Optional);
                    continue;
                }
                if let Some(next) = self.assigned(range.clone(), limit, open) {
                    pending = next;
                    continue;
                }
            }
            if depth == 0 || !(spaced || w.bytes().any(|b| QUOTES.contains(&b))) {
                continue;
            }
            if open {
                for inside in quoted_parts(text, word.clone()) {
                    self.words(&[inside], false, depth - 1);
                }
            } else {
                self.words(&split(text, range), true, depth - 1);
            }
        }
    }

    fn take(&mut self, form: Form, word: Range<usize>, limit: usize, separate: bool) -> (bool, Option<Form>) {
        let w = &self.text[word.clone()];
        let an_option = w.starts_with('-') && w[1..].starts_with(|c: char| c == '-' || c.is_ascii_alphabetic());
        match form {
            Form::Optional if separate && an_option => (false, None),
            // `--secret id=name,src=file`, as container builds take it
            Form::Optional if w.starts_with("id=") => (true, None),
            // the first or second pass of a video encoder
            Form::Optional if matches!(w, "1" | "2" | "3") => (true, None),
            Form::Attached | Form::Next | Form::Optional => {
                self.hide(word.start..value_end(self.text, &word, limit));
                (true, None)
            }
            Form::After(mark) => {
                let i = w.bytes().position(|b| b == mark);
                let address =
                    |i: &usize| w[*i..].starts_with("://") && one_of(&["http", "https", "ldap", "ldaps"], &w[..*i]);
                let Some(i) = i.filter(|i| i + 1 < w.len() && !address(i)) else {
                    return (false, None);
                };
                self.hide(word.start + i + 1..value_end(self.text, &word, limit));
                (true, None)
            }
            Form::Cookie => {
                let found = w.contains('=');
                if found {
                    self.hide(word.start..value_end(self.text, &word, limit));
                }
                (found, None)
            }
            Form::Skip(_) if w.starts_with(['-', '+']) => (false, None),
            Form::Skip(0) => self.take(Form::Next, word, limit, separate),
            Form::Skip(n) => (true, Some(Form::Skip(n - 1))),
            Form::Header => {
                self.hide(word);
                let more = w.ends_with([',', ';']) || SCHEMES.iter().any(|s| w.eq_ignore_ascii_case(s));
                (true, more.then_some(Form::Header))
            }
            Form::Entry(_) if w.bytes().all(|b| b"|&;<>".contains(&b)) => (false, None),
            // `-n` leaves out the file, `-C` and `-r` take a number
            Form::Entry(left @ 1..) if w.starts_with('-') => {
                let left = left.saturating_add(w.ends_with(['C', 'r']).into());
                (false, Some(Form::Entry(left - u8::from(w.contains('n')))))
            }
            Form::Entry(0) => self.take(Form::Next, word, limit, separate),
            Form::Entry(left) => (false, (!w.ends_with(';')).then_some(Form::Entry(left - 1))),
            // a key in base64 can begin with a slash too
            Form::NotPath if w.starts_with(['/', '.', '~', '$', '(']) && !w.ends_with('=') => (true, None),
            Form::NotPath => self.take(Form::Optional, word, limit, separate),
            Form::Said if w == "generated" => (true, Some(Form::Said)),
            Form::Said if w == "for" => (true, Some(Form::Owner)),
            Form::Said if like_a_password(w) => self.take(Form::Next, word, limit, separate),
            Form::Owner if w == "user" => (true, Some(Form::Owner)),
            Form::Owner if w.len() > 1 && w.ends_with(':') => (false, Some(Form::Said)),
            Form::Code if matches!(w, "is" | "is:" | "code" | "code:" | ":" | "=") => (true, Some(Form::Code)),
            Form::Code if is_code(w) => self.take(Form::Next, word, limit, separate),
            Form::Said | Form::Owner | Form::Code => (false, None),
        }
    }

    fn flag(&mut self, command: &Command, word: Range<usize>, limit: usize) -> Option<Option<Form>> {
        let w = &self.text[word.clone()];
        let (flags, switches) = command.program.map_or((&[][..], &[][..]), |p| (p.flags, p.switches));
        let general = match w.as_bytes() {
            [b'-', b'-', b'a' | b'c' | b'f' | b'j' | b'p', ..] => ANY_PROGRAM,
            _ => &[],
        };
        for &(flag, form) in flags.iter().chain(general) {
            if flag == "--from-literal" && w.starts_with(flag) && !self.makes_secret(word.start) {
                continue;
            }
            let value = if flag.is_empty() {
                let Form::After(mark) = form else { continue };
                if w.starts_with(['-', '@', '/']) || w.contains('=') {
                    continue;
                }
                let at = w.bytes().position(|b| b == mark)? + 1;
                let len = w[at..].find('@').unwrap_or(w.len() - at);
                self.hide(word.start + at..word.start + at + len);
                return Some(None);
            } else if flag.ends_with(':') {
                w.get(..flag.len())
                    .filter(|start| start.eq_ignore_ascii_case(flag))
                    .map(|_| flag.len())
            } else if w == flag {
                return Some((!matches!(form, Form::Attached)).then_some(form));
            } else if flag.starts_with("--") {
                w.strip_prefix(flag)
                    .filter(|rest| rest.starts_with('='))
                    .map(|_| flag.len() + 1)
            } else if flag.len() > 2 {
                (matches!(form, Form::Attached) && w.starts_with(flag)).then_some(flag.len())
            } else if w.starts_with('-') && !w.starts_with("--") {
                let letters = &w.as_bytes()[1..];
                letters
                    .iter()
                    .position(|b| !switches.contains(b))
                    .filter(|&i| letters[i] == flag.as_bytes()[1])
                    .map(|i| i + 2)
            } else {
                None
            };
            let Some(value) = value else { continue };
            if value == w.len() {
                return Some((!matches!(form, Form::Attached)).then_some(form));
            }
            if is_port_mapping(&w[value..]) {
                return Some(None);
            }
            if let (true, next) = self.take(form, word.start + value..word.end, limit, false) {
                return Some(next);
            }
        }
        None
    }

    fn assigned(&mut self, word: Range<usize>, limit: usize, open: bool) -> Option<Option<Form>> {
        let text = self.text;
        let bytes = text.as_bytes();
        let mut from = word.start;
        let mut i = word.start;
        while i < word.end {
            let sign = bytes[i];
            i += 1;
            if !matches!(sign, b'=' | b':') {
                continue;
            }
            let sign_at = i - 1;
            let start = name_start(text, from, sign_at);
            from = i;
            if start == sign_at {
                continue;
            }
            let name = &text[start..sign_at];
            let prior = (start > word.start).then(|| bytes[start - 1]);
            let slashed = prior == Some(b'/') && start == word.start + 1;
            let first = prior.is_none() || slashed;
            if sign == b':' {
                if slashed && option_name(name) && bytes.get(i) != Some(&b'/') {
                    self.hide(i..word.end);
                    return Some(None);
                }
                let header = name.strip_prefix("-H").unwrap_or(name);
                let spaced = i == word.end || bytes[i].is_ascii_whitespace();
                let secret = one_of(HEADERS, header)
                    || (!header.starts_with('-') && (spaced || header.contains('-')) && option_name(header));
                if !secret || slashed || !(first || prior == Some(b'=')) {
                    continue;
                }
                let value = word.end - text[i..word.end].trim_ascii_start().len()..word.end;
                if !open {
                    self.hide(value);
                    return Some(None);
                }
                if value.is_empty() {
                    return Some(Some(Form::Header));
                }
                return Some(self.take(Form::Header, value, limit, false).1);
            }
            if !assignable_name(name) && !self.assigns_secret(&word, name, prior, i) {
                continue;
            }
            let rest = &bytes[i..word.end];
            let stop = match prior {
                None => None,
                Some(b'?' | b'&') => rest
                    .iter()
                    .position(|b| matches!(b, b'&' | b'#' | b'"' | b'\'') || b.is_ascii_whitespace()),
                Some(sep @ (b',' | b';')) => rest.iter().position(|b| *b == sep),
                Some(b) if b.is_ascii_whitespace() || QUOTES.contains(&b) => continue,
                Some(_) => None,
            };
            let Some(stop) = stop else {
                self.hide(i..value_end(text, &(i..word.end), limit));
                return Some(None);
            };
            self.hide(i..i + stop);
            i += stop;
            from = i;
        }
        None
    }

    fn anywhere(&mut self) {
        let bytes = self.text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let value = match bytes[i] {
                b':' if bytes[i..].starts_with(b"://") => self.address(i + 3),
                b':' => self
                    .json(i, i + 1)
                    .or_else(|| chat_token(bytes, i))
                    .or_else(|| self.phrase(i)),
                b'=' if bytes.get(i + 1) == Some(&b'>') => self.json(i, i + 2),
                b'=' => self.phrase(i),
                b'-' => self.private_key(i),
                _ if (i == 0 || !is_token(bytes[i - 1])) && begins_token(&bytes[i..]) => {
                    token(&bytes[i..]).map(|n| i..i + n)
                }
                b'h' | b'H' | b'd' | b'D' if i == 0 || !is_token(bytes[i - 1]) => {
                    hook(&bytes[i..]).map(|value| i + value.start..i + value.end)
                }
                b'L' => encoded_key(&bytes[i..]).map(|n| i..i + n),
                b'e' if i == 0 || !is_dashed(bytes[i - 1]) => signed_token(&bytes[i..]).map(|n| i..i + n),
                _ => None,
            };
            i = value.as_ref().map_or(i + 1, |v| v.end.max(i + 1));
            // inside a word only a key in base64 can begin
            if is_token(bytes[i - 1]) {
                i += run(&bytes[i..], |b| is_token(b) && b != b'L');
            }
            if let Some(value) = value {
                self.hide(value);
            }
        }
    }

    fn address(&mut self, start: usize) -> Option<Range<usize>> {
        let bytes = self.text.as_bytes();
        let rest = &bytes[start..];
        let end = rest
            .iter()
            .position(|b| {
                matches!(b, b'/' | b'?' | b'#' | b'<' | b'>') || QUOTES.contains(b) || b.is_ascii_whitespace()
            })
            .unwrap_or(rest.len());
        let scheme = bytes[..start - 3].rsplit(|b| !b.is_ascii_alphanumeric()).next()?;
        let is = |name: &[u8]| scheme.eq_ignore_ascii_case(name);
        if is(b"rtmp") || is(b"rtmps") {
            self.hide(stream_key(rest, end).map_or(0..0, |key| start + key.start..start + key.end));
        }
        let at = rest[..end].iter().rposition(|b| *b == b'@')?;
        let colon = rest[..at].iter().position(|b| *b == b':');
        let user = &rest[..colon.unwrap_or(at)];
        if (is(b"http") || is(b"https")) && looks_random(user) && run(user, is_dashed) == user.len() {
            return Some(start..start + at);
        }
        Some(start + colon? + 1..start + at)
    }

    /// The words of a label in another language, with a sign and a value after them.
    fn phrase(&self, sign: usize) -> Option<Range<usize>> {
        let label = self.text[..sign].trim_end().as_bytes();
        if !matches!(label.last(), Some(b'a' | b'e' | b'A' | b'E')) {
            return None;
        }
        let ends = |phrase: &&str| {
            label
                .len()
                .checked_sub(phrase.len())
                .is_some_and(|at| label[at..].eq_ignore_ascii_case(phrase.as_bytes()))
        };
        if !SECRET_PHRASES.iter().any(ends) {
            return None;
        }
        let value = value_at(self.text, sign + 1, false);
        if value.start > 0 && QUOTES.contains(&self.text.as_bytes()[value.start - 1]) {
            return Some(value);
        }
        let rest = &self.text[value.start..];
        Some(value.start..value.start + rest.find(char::is_whitespace).unwrap_or(rest.len()))
    }

    /// `echo password | sudo -S`, where the words before the program are what it reads.
    fn piped(&mut self, reader: &str, end: usize) {
        let text = self.text;
        let from = floor(text, end.saturating_sub(NEAR));
        let Some(pipe) = text[from..end].rfind('|').map(|i| from + i) else {
            return;
        };
        let program = text[pipe + 1..end].split_ascii_whitespace().next().map(base);
        if !reader.starts_with("--") && reader.starts_with('-') && program != Some("sudo") {
            return;
        }
        let before = &text[from..pipe];
        let said = ["echo ", "printf "]
            .iter()
            .filter_map(|p| Some(before.rfind(p)? + p.len()));
        let Some(said) = said.max().map(|at| before[at..].trim_ascii()) else {
            return;
        };
        if ["; ", "&& ", "| ", "\n"].iter().any(|end| said.contains(end)) {
            return;
        }
        let mut said = said;
        while let Some((_, rest)) = said
            .split_once(' ')
            .filter(|(o, _)| matches!(*o, "-n" | "-e" | "-ne" | "-en"))
        {
            said = rest.trim_ascii_start();
        }
        if base(reader).ends_with("chpasswd") {
            let Some((_, password)) = said.split_once(':') else {
                return;
            };
            said = password.trim_end_matches(['"', '\'']);
        }
        let at = said.as_ptr() as usize - text.as_ptr() as usize;
        self.hide(at..at + said.len());
    }

    fn makes_secret(&self, at: usize) -> bool {
        self.text[floor(self.text, at.saturating_sub(4 * NEAR))..at].contains("secret")
    }

    fn assigns_secret(&self, word: &Range<usize>, name: &str, prior: Option<u8>, at: usize) -> bool {
        let value = || {
            let near = &self.text[at..floor(self.text, word.end.min(at + NEAR))];
            let near = near.strip_prefix(['"', '\'']).unwrap_or(near);
            &near[..near
                .find(|c: char| c.is_whitespace() || "\"'&".contains(c))
                .unwrap_or(near.len())]
        };
        let ends = |end: &str| {
            name.strip_suffix(end)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with(['_', '-', '.']))
        };
        if ends("AUTH") || ends("PAT") {
            is_login(value()) || (!value().contains(':') && like_a_password(value()))
        } else if ends("OTP") || ends("otp") {
            is_code(value())
        } else if ends("code") {
            matches!(prior, Some(b'?' | b'&')) && looks_random(value().as_bytes())
        } else {
            name == "data" && prior == Some(b',') && self.text[word.clone()].starts_with("secret,")
        }
    }

    fn json(&self, sign: usize, after: usize) -> Option<Range<usize>> {
        let bytes = self.text.as_bytes();
        let named = bytes[..sign].trim_ascii_end();
        let quote = *named.last().filter(|b| matches!(b, b'"' | b'\''))?;
        let mut name_end = named.len() - 1;
        let escaped = name_end > 0 && bytes[name_end - 1] == b'\\';
        name_end -= usize::from(escaped);
        let start = name_start(self.text, 0, name_end);
        let name = &self.text[start..name_end];
        if start == 0 || bytes[start - 1] != quote || !(option_name(name) || one_of(HEADERS, name)) {
            return None;
        }
        let rest = &self.text[after..];
        let value = rest.trim_ascii_start();
        let at = after + rest.len() - value.len();
        let opening = 1 + usize::from(escaped);
        let v = value.as_bytes();
        if v.len() < opening || v[opening - 1] != quote {
            let end = v
                .iter()
                .position(|b| matches!(b, b',' | b'}' | b']' | b'{' | b'[') || b.is_ascii_whitespace())
                .unwrap_or(v.len());
            return Some(at..at + end);
        }
        let mut i = opening;
        while i < v.len() {
            match v[i] {
                b'\\' if escaped && v.get(i + 1) == Some(&quote) => break,
                b'\\' => i += 1,
                b if b == quote => break,
                _ => {}
            }
            i += 1;
        }
        Some(at + opening..at + i.min(v.len()))
    }

    fn private_key(&self, start: usize) -> Option<Range<usize>> {
        let rest = &self.text.as_bytes()[start..];
        if !names_key(rest.strip_prefix(b"-----BEGIN ")?) {
            return None;
        }
        let end = self.text[start..].find("-----END ").map_or(rest.len(), |i| {
            let tail = &self.text[start + i + 9..];
            tail.find("-----").map_or(rest.len(), |n| i + 9 + n + 5)
        });
        Some(start..start + end)
    }

    fn settings(&mut self) {
        let (head, commented) = line_head(self.text);
        self.signed(head);
        self.spaced(head, commented);
        self.netrc();
        self.elements();
        self.defines();
        self.hashes();
        self.key_body(head);
    }

    fn signed(&mut self, head: usize) {
        let bytes = self.text.as_bytes();
        let mut i = head;
        while i < bytes.len() {
            let sign = bytes[i];
            i += 1;
            if !matches!(sign, b'=' | b':') {
                continue;
            }
            let (start, name) = name_before(self.text, i - 1);
            let auth = matches!(name, "auth" | "_auth");
            if !(auth || secret_name(name) || (sign == b'=' && assigned_name(name))) {
                continue;
            }
            if matches!(bytes.get(i), Some(b'=' | b'>')) {
                i += 1;
            }
            let value = value_at(self.text, i, start <= head + 1);
            if auth && !is_encoded(&self.text[value.clone()]) {
                continue;
            }
            i = value.end.max(i);
            self.hide(value);
        }
    }

    fn spaced(&mut self, head: usize, commented: bool) {
        let rest = &self.text[head..];
        let name = &rest[..run(rest.as_bytes(), is_name)];
        let after = rest[name.len()..].trim_start();
        if after.len() == rest.len() - name.len() || after.starts_with(['=', ':']) {
            return;
        }
        // a service list names a port, as `kpasswd 464/tcp`
        if after.split_whitespace().next().is_some_and(is_port) {
            return;
        }
        let secret = secret_name(name) && (option_name(name) || one_of(SETTING_WORDS, name));
        // a sentence in a comment starts with these words too, a value left there is one word
        if secret && !(commented && after.split_whitespace().nth(1).is_some()) {
            self.hide(value_at(self.text, self.text.len() - after.len(), true));
        }
    }

    fn netrc(&mut self) {
        let text = self.text;
        if !text.split_whitespace().any(|w| w == "machine" || w == "login") {
            return;
        }
        let mut after = false;
        for word in text.split_whitespace() {
            if std::mem::replace(&mut after, word == "password") {
                let at = word.as_ptr() as usize - text.as_ptr() as usize;
                self.hide(at..at + word.len());
            }
        }
    }

    fn elements(&mut self) {
        let text = self.text;
        let mut at = 0;
        while let Some(open) = text[at..].find('<') {
            at += open + 1;
            let name = &text[at..at + run(&text.as_bytes()[at..], |b| is_name(b) || b == b':')];
            at += name.len();
            if !secret_name(name.rsplit(':').next().unwrap_or(name)) {
                continue;
            }
            let Some(end) = text[at..].find('>') else { return };
            let empty = text[at..at + end].ends_with('/');
            at += end + 1;
            if !empty {
                let value = at..text[at..].find('<').map_or(text.len(), |n| at + n);
                at = value.end;
                self.hide(value);
            }
        }
    }

    fn defines(&mut self) {
        let text = self.text;
        let mut at = 0;
        while let Some(call) = text[at..].find("define(") {
            at += call + "define(".len();
            let rest = text[at..].trim_start();
            let Some(rest) = rest.strip_prefix(['\'', '"']) else {
                continue;
            };
            let name = &rest[..run(rest.as_bytes(), is_name)];
            let Some(rest) = rest[name.len()..].strip_prefix(['\'', '"']) else {
                continue;
            };
            let Some(rest) = rest.trim_start().strip_prefix(',') else {
                continue;
            };
            if secret_name(name) || assigned_name(name) {
                let value = value_at(text, text.len() - rest.len(), false);
                at = value.end;
                self.hide(value);
            }
        }
    }

    fn hashes(&mut self) {
        let bytes = self.text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] != b'$' {
                i += 1;
                continue;
            }
            let id = &bytes[i + 1..bytes.len().min(i + 10)];
            let Some(id) = id.iter().position(|b| *b == b'$').map(|n| &id[..n]) else {
                i += 1;
                continue;
            };
            if !HASHES.iter().any(|h| h.as_bytes() == id) {
                i += 1;
                continue;
            }
            let end = i + run(&bytes[i..], |b| b.is_ascii_alphanumeric() || b"$./=,+-".contains(&b));
            if end - i >= 20 {
                self.hide(i..end);
            }
            i = end;
        }
    }

    fn key_body(&mut self, head: usize) {
        let bare = self.text.trim();
        for body in [bare, self.text[head..].trim()] {
            let has = |kind: fn(&u8) -> bool| body.bytes().any(|b| kind(&b));
            let base64 = body.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b));
            // all three kinds, which a long path or a hex digest does not have
            if body.len() >= 40
                && base64
                && has(u8::is_ascii_uppercase)
                && has(u8::is_ascii_lowercase)
                && has(u8::is_ascii_digit)
            {
                let at = body.as_ptr() as usize - self.text.as_ptr() as usize;
                self.hide(at..at + body.len());
                return;
            }
        }
    }

    fn without_harmless(&mut self) {
        let text = self.text;
        self.values.retain_mut(|value| {
            if text[value.start..].starts_with("-----BEGIN ") {
                value.start = after_title(text, value.start).min(value.end);
                return !text[value.clone()].trim().is_empty();
            }
            *value = inside_quotes(text, value.clone());
            !harmless(text, value)
        });
    }

    fn finish(mut self) -> String {
        self.values.sort_unstable_by_key(|v| v.start);
        let mut out = String::with_capacity(self.text.len());
        let (mut at, mut marks) = (0, 0);
        for value in self.values {
            if value.end <= at {
                continue;
            }
            let joined = at > 0
                && self
                    .text
                    .get(at..value.start)
                    .is_none_or(|gap| gap.trim_ascii().is_empty());
            if !joined {
                out.push_str(&self.text[at..value.start]);
                out.push_str(MARK);
                marks += 1;
            }
            at = value.end;
            if marks == MAX_VALUES {
                return out;
            }
        }
        out.push_str(&self.text[at..]);
        out
    }
}

fn split(text: &str, range: Range<usize>) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut words = Vec::new();
    let mut unclosed = [false; 3];
    let mut start = None;
    let mut i = range.start;
    while i < range.end {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            words.extend(start.take().map(|s| s..i));
            i += 1;
            continue;
        }
        start.get_or_insert(i);
        i = match b {
            b'\\' => i + 2,
            _ => closing(bytes, i, range.end, &mut unclosed).unwrap_or(i) + 1,
        };
    }
    words.extend(start.map(|s| s..range.end));
    words
}

fn closing(bytes: &[u8], open: usize, end: usize, unclosed: &mut [bool; 3]) -> Option<usize> {
    let kind = QUOTES.iter().position(|q| *q == bytes[open])?;
    if unclosed[kind] {
        return None;
    }
    let mut i = open + 1;
    while i < end {
        match bytes[i] {
            b'\\' if bytes[open] != b'\'' => i += 1,
            b if b == bytes[open] => return Some(i),
            _ => {}
        }
        i += 1;
    }
    unclosed[kind] = true;
    None
}

fn quoted_parts(text: &str, word: Range<usize>) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut unclosed = [false; 3];
    let mut i = word.start;
    while i < word.end {
        match closing(bytes, i, word.end, &mut unclosed) {
            Some(end) => {
                parts.push(i + 1..end);
                i = end + 1;
            }
            None => i += if bytes[i] == b'\\' { 2 } else { 1 },
        }
    }
    parts
}

fn unquote(text: &str, word: &Range<usize>) -> (Range<usize>, bool) {
    let bytes = text.as_bytes();
    if !QUOTES.contains(&bytes[word.start]) {
        return (word.clone(), false);
    }
    match closing(bytes, word.start, word.end, &mut [false; 3]) {
        Some(end) if end + 1 == word.end => (word.start + 1..end, true),
        Some(_) => (word.clone(), false),
        None => (word.start + 1..word.end, false),
    }
}

// A quote that never closes means the text was cut inside the value, so all that follows belongs to it.
fn value_end(text: &str, value: &Range<usize>, limit: usize) -> usize {
    let bytes = &text.as_bytes()[value.clone()];
    match bytes.split_first() {
        Some((q, rest)) if matches!(q, b'"' | b'\'') && !rest.contains(q) => limit,
        _ => value.end,
    }
}

fn floor(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// Where the name may begin, behind indentation, comment marks, a list dash and `export`.
fn line_head(text: &str) -> (usize, bool) {
    let mut rest = text;
    let mut commented = false;
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix(['#', ';']).or_else(|| rest.strip_prefix("//")) {
            commented = true;
            rest = after;
        } else if let Some(after) = ["-", "export ", "set ", "setenv ", "declare -x "]
            .iter()
            .find_map(|p| rest.strip_prefix(p))
        {
            rest = after;
        } else {
            return (text.len() - rest.len(), commented);
        }
    }
}

fn name_before(text: &str, at: usize) -> (usize, &str) {
    let from = floor(text, at.saturating_sub(NEAR));
    let kept = text[from..at].trim_end_matches(|c: char| c.is_whitespace() || "\"'`]=:>,(".contains(c));
    let end = from + kept.len();
    let start = name_start(text, from, end);
    (start, &text[start..end])
}

fn secret_name(name: &str) -> bool {
    let mut names = parts(name);
    let Some(last) = names.next_back() else { return false };
    let forwards = last.eq_ignore_ascii_case("pass") && names.next_back().is_some_and(|p| one_of(FORWARDERS, p));
    !forwards
        && !one_of(PROPERTIES, last)
        && !public_name(name)
        && (option_name(name) || one_of(SETTING_WORDS, name) || parts(name).any(secret_part))
}

fn public_name(name: &str) -> bool {
    parts(name).any(|p| p.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("public")) || p.eq_ignore_ascii_case("pub"))
}

fn policy_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    POLICY_STEMS.iter().any(|s| lower.contains(s)) || parts(name).any(|p| one_of(POLICY_PARTS, p))
}

fn value_at(text: &str, from: usize, whole: bool) -> Range<usize> {
    let start = text.len() - text[from..].trim_start().len();
    let rest = &text[start..];
    let bytes = rest.as_bytes();
    if bytes.first().is_some_and(|b| QUOTES.contains(b)) {
        let end = closing(bytes, 0, bytes.len(), &mut [false; 3]).unwrap_or(bytes.len());
        return start + 1..start + end;
    }
    let end = if whole {
        let comment = (1..bytes.len()).find(|&i| bytes[i] == b'#' && bytes[i - 1].is_ascii_whitespace());
        rest[..comment.unwrap_or(rest.len())]
            .trim_end_matches(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .len()
    } else {
        rest.find(|c: char| c.is_whitespace() || ",;&}<".contains(c))
            .unwrap_or(rest.len())
    };
    start..start + end
}

fn is_port(word: &str) -> bool {
    word.split_once('/').is_some_and(|(number, protocol)| {
        number.bytes().all(|b| b.is_ascii_digit()) && matches!(protocol, "tcp" | "udp" | "sctp" | "dccp" | "ddp")
    })
}

fn is_encoded(value: &str) -> bool {
    value.len() >= 8
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/=_-".contains(&b))
        && value
            .bytes()
            .any(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'=')
}

fn after_title(text: &str, start: usize) -> usize {
    let near = &text[start..floor(text, text.len().min(start + 80))];
    ["KEY-----", "BLOCK-----", "key-----", "V1-----"]
        .iter()
        .find_map(|end| near.find(end).map(|i| start + i + end.len()))
        .unwrap_or(start)
}

// Keeps the quotes and the closing marks around a value readable.
fn inside_quotes(text: &str, value: Range<usize>) -> Range<usize> {
    let bytes = &text.as_bytes()[value.clone()];
    if bytes.len() < 2 || !QUOTES.contains(&bytes[0]) {
        return value;
    }
    let last = bytes.iter().rposition(|b| !b"/>;,)}]".contains(b)).unwrap_or(0);
    if last > 0 && bytes[last] == bytes[0] && closing(bytes, 0, bytes.len(), &mut [false; 3]) == Some(last) {
        value.start + 1..value.start + last
    } else {
        value
    }
}

/// Where a value that only names a secret kept elsewhere ends.
fn reference_end(text: &str, at: usize) -> Option<usize> {
    let near = &text[at..floor(text, text.len().min(at + NEAR))];
    let is_variable = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let len = if let Some(rest) = near.strip_prefix("${") {
        let end = rest.find('}')?;
        is_variable(&rest[..end]).then_some(end + 3)?
    } else if near.starts_with("$(") {
        near.find(')')? + 1
    } else if near.starts_with("%(") {
        near.find(")s")? + 2
    } else {
        let name = near.strip_prefix('$')?;
        let end = run(name.as_bytes(), |b| {
            b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'
        });
        let whole = name[end..]
            .chars()
            .next()
            .is_none_or(|c| c.is_whitespace() || QUOTES.contains(&(c as u8)));
        (end > 1 && whole).then_some(end + 1)?
    };
    Some(at + len)
}

fn harmless(text: &str, value: &Range<usize>) -> bool {
    let quoted = text.as_bytes().get(value.start).is_some_and(|b| QUOTES.contains(b));
    let start = value.start + usize::from(quoted);
    let written = text[value.clone()].trim_matches(|c: char| c.is_whitespace() || "\"'`,;".contains(c));
    if matches!(
        written,
        "" | "{" | "[" | "(" | "{}" | "[]" | "|" | ">" | "~" | "null" | "none"
    ) || reference_end(text, start).is_some_and(|end| value.end <= end + usize::from(quoted))
    {
        return true;
    }
    let (at, name) = name_before(text, value.start);
    let name = name.trim_start_matches('-');
    if public_name(name) {
        return true;
    }
    let plain = ["yes", "no", "true", "false"]
        .iter()
        .any(|p| written.eq_ignore_ascii_case(p))
        || (written.len() <= 4 && written.bytes().all(|b| b.is_ascii_digit()));
    if plain && policy_name(name) {
        return true;
    }
    if written.starts_with('/')
        && parts(name)
            .next_back()
            .is_some_and(|p| one_of(&["credentials", "creds"], p))
    {
        return true;
    }
    if at > line_head(text).0 {
        return false;
    }
    let mut after = text[start..floor(text, text.len().min(start + NEAR))].split_whitespace();
    if one_of(NSS_NAMES, name) && text[..value.start].trim_end().ends_with(':') {
        return after.all(|w| w.starts_with('[') || w.ends_with(']') || NSS_SOURCES.contains(&w));
    }
    name == "password"
        && after.next().is_some_and(|w| {
            matches!(w, "include" | "substack")
                || ((w.starts_with('[') || PAM_CONTROLS.contains(&w)) && text.contains(".so"))
        })
}

fn after_last(w: &str, is_ascii_mark: fn(u8) -> bool) -> &str {
    &w[w.bytes().rposition(is_ascii_mark).map_or(0, |i| i + 1)..]
}

fn base(w: &str) -> &str {
    let name = after_last(w, |b| matches!(b, b'/' | b'\\'));
    let stem = name.len().saturating_sub(4);
    match name.get(stem..) {
        Some(end) if end.eq_ignore_ascii_case(".exe") => &name[..stem],
        _ => name,
    }
}

/// The lengths of the listed names by their first and their last letter, so that most words need no look at the lists.
static LENGTHS: [[u32; 128]; 2] = {
    let mut lengths = [[0; 128]; 2];
    let mut i = 0;
    while i < PROGRAMS.len() {
        lengths = with_lengths(lengths, PROGRAMS[i].names);
        i += 1;
    }
    lengths = with_lengths(with_lengths(lengths, WRAPPERS), HOSTS);
    with_lengths(with_lengths(lengths, SHELLS), LOGIN_TOOLS)
};

const fn with_lengths(mut lengths: [[u32; 128]; 2], names: &[&str]) -> [[u32; 128]; 2] {
    let mut i = 0;
    while i < names.len() {
        let name = names[i].as_bytes();
        lengths[0][name[0] as usize] |= 1 << name.len();
        lengths[1][name[name.len() - 1] as usize] |= 1 << name.len();
        i += 1;
    }
    lengths
}

fn may_end_a_name(w: &str) -> bool {
    let last = w.bytes().next_back();
    last.is_some_and(|b| LENGTHS[1].get(usize::from(b)).is_some_and(|lengths| *lengths != 0))
}

fn may_be_listed(name: &str) -> bool {
    let (Some(&first), Some(&last)) = (name.as_bytes().first(), name.as_bytes().last()) else {
        return false;
    };
    let of = |side: usize, letter: u8| LENGTHS[side].get(usize::from(letter)).copied().unwrap_or(0);
    name.len() < 32 && (of(0, first) & of(1, last)) >> name.len() & 1 == 1
}

fn find(name: &str) -> Option<&'static Program> {
    PROGRAMS.iter().find(|p| p.names.contains(&name))
}

fn is_listed(name: &str) -> bool {
    let lists = [WRAPPERS, HOSTS, SHELLS, LOGIN_TOOLS];
    may_be_listed(name) && (find(name).is_some() || lists.iter().any(|l| l.contains(&name)))
}

/// Whether a command can begin behind this word: a prompt, a mark of a list, a time or a label such as `Run:`.
fn begins_command(last: &str, in_command: bool) -> bool {
    match last.as_bytes() {
        [.., b'a'..=b'z' | b'A'..=b'Z'] => false,
        [.., b':' | b'$' | b'#' | b'%' | b'>'] => true,
        [.., b':', b'*', b'*'] => true,
        // a number can also be the value of an option, before the name of a database
        bytes => {
            let is_other = |b: &u8| !b.is_ascii_alphabetic() && !(in_command && b.is_ascii_digit());
            bytes.iter().all(is_other) && (last.is_ascii() || !last.contains(char::is_alphabetic))
        }
    }
}

fn takes_bare_names(program: &Program) -> bool {
    program.flags.iter().any(|(flag, _)| *flag == "psk")
}

fn is_script_option(w: &str) -> bool {
    w.len() <= 5
        && w.strip_prefix('-')
            .and_then(|w| w.strip_suffix('c'))
            .is_some_and(|w| w.bytes().all(|b| b.is_ascii_lowercase()))
}

/// What a word of a log line or a script says about the one after it.
fn sentence(last: &str, w: &str) -> Option<Form> {
    match w {
        "is" | "is:" => option_name(last).then_some(Form::Said),
        "for" => option_name(last).then_some(Form::Owner),
        "=>" => option_name(last.trim_matches(['[', ']'])).then_some(Form::Optional),
        "=" => one_of(&["PrivateKey", "PresharedKey"], last).then_some(Form::NotPath),
        "code" | "code:" => one_of(CODE_WORDS, last).then_some(Form::Code),
        _ if w.starts_with(['o', 'O']) && one_of(&["otp", "otp:"], w) => Some(Form::Code),
        _ if last == "with" && !w.starts_with('-') && whole_name(w) && option_name(w) => Some(Form::Said),
        _ => None,
    }
}

fn reads_input(w: &str) -> bool {
    match w.strip_prefix('-') {
        None => w.ends_with("chpasswd"),
        Some(letters) => {
            matches!(w, "--stdin" | "--password-stdin")
                || (letters.len() <= 3 && letters.contains('S') && !letters.starts_with('-'))
        }
    }
}

/// Letters and digits in one word, which the ordinary words that can stand there do not have.
fn like_a_password(w: &str) -> bool {
    let w = w.trim_matches(|c: char| "\"'`.,;:()".contains(c));
    w.len() >= 6
        && w.contains(|c: char| c.is_ascii_digit())
        && w.contains(char::is_alphabetic)
        && !w.starts_with('/')
        && !w.contains("://")
        && !one_of(METHODS, w)
}

fn is_login(w: &str) -> bool {
    w.split_once(':').is_some_and(|(user, password)| {
        !user.is_empty()
            && !user.starts_with('/')
            && !password.starts_with("//")
            && !password.bytes().all(|b| b.is_ascii_digit())
    })
}

fn is_code(w: &str) -> bool {
    let w = w.trim_matches(|c: char| "\"'`.,;".contains(c));
    (6..=8).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_digit())
}

fn looks_random(value: &[u8]) -> bool {
    let near = &value[..value.len().min(NEAR)];
    near.len() >= 20 && near.iter().any(u8::is_ascii_digit) && near.iter().any(u8::is_ascii_alphabetic)
}

fn is_port_mapping(w: &str) -> bool {
    w.contains(':') && w.bytes().all(|b| b.is_ascii_digit() || matches!(b, b':' | b'.'))
}

fn one_of(list: &[&str], w: &str) -> bool {
    list.iter().any(|l| l.eq_ignore_ascii_case(w))
}

fn is_name(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

fn whole_name(w: &str) -> bool {
    w.bytes().all(is_name)
}

fn name_start(text: &str, from: usize, end: usize) -> usize {
    let bytes = &text.as_bytes()[from..end];
    from + bytes.iter().rposition(|b| !is_name(*b)).map_or(0, |i| i + 1)
}

fn parts(name: &str) -> impl DoubleEndedIterator<Item = &str> {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .flat_map(|p| {
            let b = p.as_bytes();
            let cut = (1..b.len())
                .rev()
                .find(|&i| b[i].is_ascii_uppercase() && b[i - 1].is_ascii_lowercase());
            let (head, tail) = p.split_at(cut.unwrap_or(0));
            [head, tail]
        })
        .map(|p| p.trim_end_matches(|c: char| c.is_ascii_digit()))
        .filter(|p| !p.is_empty())
}

fn secret_part(p: &str) -> bool {
    let ends = |end: &&str| {
        p.len()
            .checked_sub(end.len())
            .is_some_and(|at| p[at..].eq_ignore_ascii_case(end))
    };
    one_of(SECRET_WORDS, p) || (SECRET_ENDS.iter().any(ends) && !one_of(PASS_WORDS, p))
}

fn is_key(p: &str) -> bool {
    p.eq_ignore_ascii_case("key") || p.eq_ignore_ascii_case("keys")
}

fn option_name(name: &str) -> bool {
    let mut names = parts(name);
    let Some(last) = names.next_back() else { return false };
    let before = names.next_back();
    let first = names.next().or(before);
    if first.is_some_and(|f| one_of(ABOUT, f)) {
        return false;
    }
    let word = name.rsplit(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or(name);
    secret_part(last)
        || secret_part(word.trim_end_matches(|c: char| c.is_ascii_digit()))
        || before.is_some_and(|b| last.eq_ignore_ascii_case("pwd") || (is_key(last) && ends_with_any(SECRET_KEYS, b)))
}

fn ends_with_any(list: &[&str], p: &str) -> bool {
    list.iter().any(|l| {
        p.len()
            .checked_sub(l.len())
            .is_some_and(|at| p[at..].eq_ignore_ascii_case(l))
    })
}

fn assigned_name(name: &str) -> bool {
    if matches!(name, "_auth" | "REDISCLI_AUTH" | "pwd" | "Pwd") {
        return true;
    }
    let Some(last) = parts(name).next_back() else {
        return false;
    };
    if one_of(PROPERTIES, last) {
        return false;
    }
    let capitals = !name.bytes().any(|b| b.is_ascii_lowercase());
    is_key(last)
        || one_of(&["sig", "signature", "jwt"], last)
        || (last.eq_ignore_ascii_case("pwd") && parts(name).nth(1).is_some())
        || parts(name).any(|p| secret_part(p) || (capitals && is_key(p)))
}

fn assignable_name(name: &str) -> bool {
    match name.strip_prefix('-') {
        None => assigned_name(name),
        // `-Dname=value` and `-eNAME=value` have a letter before the name
        Some(name) => option_name(name) || (name.len() > 1 && !name.starts_with('-') && assigned_name(&name[1..])),
    }
}

fn is_token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_dashed(b: u8) -> bool {
    is_token(b) || b == b'-'
}

fn run(bytes: &[u8], ok: fn(u8) -> bool) -> usize {
    bytes.iter().position(|b| !ok(*b)).unwrap_or(bytes.len())
}

fn names_key(title: &[u8]) -> bool {
    const TITLE: usize = 40;
    let title = &title[..title.len().min(TITLE)];
    title.starts_with(b"OpenVPN ")
        || title
            .windows(16)
            .any(|w| w == b"PRIVATE KEY-----" || w == b"PRIVATE KEY BLOC")
}

/// A private key that was written in base64 as a whole. A certificate begins in the same way.
fn encoded_key(bytes: &[u8]) -> Option<usize> {
    const LOOKED_AT: usize = 64;
    if !bytes.starts_with(ENCODED_KEY) {
        return None;
    }
    let is_letter = |b: u8| b.is_ascii_alphanumeric() || b"+/".contains(&b);
    let near = run(&bytes[..bytes.len().min(LOOKED_AT)], is_letter);
    let mut start = Vec::with_capacity(LOOKED_AT);
    for four in bytes[..near].as_chunks::<4>().0 {
        let mut bits = 0u32;
        for &b in four {
            let value = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                _ => 63,
            };
            bits = bits << 6 | u32::from(value);
        }
        start.extend(&bits.to_be_bytes()[1..]);
    }
    names_key(start.strip_prefix(b"-----BEGIN ")?).then(|| {
        let len = run(bytes, is_letter);
        len + run(&bytes[len..], |b| b == b'=')
    })
}

/// What stands in the address of a hook after its public part. In JSON its slashes can have a `\` before them.
fn hook(bytes: &[u8]) -> Option<Range<usize>> {
    let (host, public) = HOOKS.iter().find(|(host, _)| {
        let start = bytes.get(..host.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(host.as_bytes()))
    })?;
    let path = &bytes[host.len()..];
    let path = &path[..run(path, |b| is_dashed(b) || matches!(b, b'/' | b'\\'))];
    let mut public = public.iter();
    let mut at = host.len();
    for piece in path.split(|b| matches!(b, b'/' | b'\\')) {
        let version = piece
            .strip_prefix(b"v")
            .is_some_and(|n| n.iter().all(u8::is_ascii_digit));
        if !piece.is_empty() && !version {
            match public.next() {
                Some(name) if piece == name.as_bytes() => {}
                Some(_) => return None,
                None => return Some(at..host.len() + path.len()),
            }
        }
        at += piece.len() + 1;
    }
    None
}

/// The last part of an address that a video is sent to, behind the host and the name of the application.
fn stream_key(address: &[u8], host: usize) -> Option<Range<usize>> {
    let in_address = |b: u8| !b.is_ascii_whitespace() && !QUOTES.contains(&b);
    let path = &address[host..address.len().min(host + 2 * NEAR)];
    let at = host + 1 + path.get(1..)?.iter().position(|b| *b == b'/')? + 1;
    let near = &address[at..address.len().min(at + NEAR)];
    let near = &near[..near.iter().position(|b| !in_address(*b)).unwrap_or(near.len())];
    looks_random(near).then(|| {
        let rest = &address[at..];
        at..at + rest.iter().position(|b| !in_address(*b)).unwrap_or(rest.len())
    })
}

/// The token of a Telegram bot, `<id>:<token>`.
fn chat_token(bytes: &[u8], colon: usize) -> Option<Range<usize>> {
    let digits = bytes[..colon]
        .iter()
        .rev()
        .take(13)
        .take_while(|b| b.is_ascii_digit())
        .count();
    if !(6..=12).contains(&digits) {
        return None;
    }
    let before = &bytes[..colon - digits];
    let after = &bytes[colon + 1..];
    let len = if before.ends_with(b"/bot") {
        run(after, is_dashed)
    } else {
        let len = run(&after[..after.len().min(36)], is_dashed);
        (len == 35 && !before.last().is_some_and(|b| is_token(*b))).then_some(len)?
    };
    Some(colon + 1..colon + 1 + len)
}

/// Two letters, so that most words of a line are passed over without a look at the lists.
fn begins_token(bytes: &[u8]) -> bool {
    matches!(
        bytes,
        [b'g', b'h' | b'i' | b'l' | b's', ..]
            | [b'x', b'o' | b'a', ..]
            | [b's', b'k' | b'h', ..]
            | [b'd', b'o' | b'c' | b'a', ..]
            | [b'h', b'f' | b'v', ..]
            | [b'n', b'p' | b't', ..]
            | [b'r', b'k', ..]
            | [b'y', b'a', ..]
            | [b'l', b'i', ..]
            | [b'p', b'p', ..]
            | [b'w', b'h', ..]
            | [b'f', b'i', ..]
            | [b'A', b'K' | b'S' | b'I' | b'G' | b'T', ..]
            | [b'S', b'G', ..]
            | [b'G', b'O', ..]
            | [b'P', b'M', ..]
            | [b'N', b'R', ..]
            | [b'1', b'/', ..]
    )
}

fn token(bytes: &[u8]) -> Option<usize> {
    if bytes.starts_with(b"AKIA") || bytes.starts_with(b"ASIA") {
        let id = &bytes[..run(bytes, is_token)];
        return (id.len() == 20 && id.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())).then_some(20);
    }
    if let Some(rest) = bytes.strip_prefix(b"dapi") {
        let id = run(rest, is_token);
        return (id == 32 && rest[..id].iter().all(u8::is_ascii_hexdigit)).then_some(4 + 32);
    }
    if bytes.starts_with(b"AIza") {
        return (run(&bytes[..bytes.len().min(40)], is_dashed) == 39).then_some(39);
    }
    if let Some(rest) = bytes.strip_prefix(b"SG.") {
        let (id, value) = (
            run(rest, is_dashed),
            rest.get(23..).map_or(0, |value| run(value, is_dashed)),
        );
        return (id == 22 && rest.get(22) == Some(&b'.') && value == 43).then_some(3 + 22 + 1 + 43);
    }
    let found = |list: &[(&str, usize)], part: fn(u8) -> bool| {
        let (prefix, least) = list.iter().find(|(prefix, _)| bytes.starts_with(prefix.as_bytes()))?;
        let len = run(&bytes[prefix.len()..], part);
        (len >= *least).then_some(prefix.len() + len)
    };
    found(TOKENS, is_dashed)
        .or_else(|| found(PLAIN_TOKENS, |b| b.is_ascii_alphanumeric()))
        .or_else(|| found(WIDE_TOKENS, |b| is_dashed(b) || b"./+=".contains(&b)))
}

fn signed_token(bytes: &[u8]) -> Option<usize> {
    let head = run(bytes, is_dashed);
    let body = bytes.get(head..)?.strip_prefix(b".")?;
    if !bytes.starts_with(b"eyJ") || !body.starts_with(b"eyJ") {
        return None;
    }
    let len = run(body, is_dashed);
    let signature = body[len..].strip_prefix(b".").map_or(0, |s| 1 + run(s, is_dashed));
    Some(head + 1 + len + signature)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn both(argv: &[&str], want: &str) {
        assert_eq!(args(argv), want, "as arguments");
        assert_eq!(line(&argv.join(" ")), want, "as a line");
    }

    fn removed(cases: &[(&str, &str)]) {
        for (text, want) in cases {
            let argv: Vec<&str> = text.split(' ').collect();
            both(&argv, want);
        }
    }

    fn kept(cases: &[&str]) {
        for text in cases {
            removed(&[(text, text)]);
        }
    }

    #[test]
    fn a_unit_s_marks_before_the_program_do_not_hide_which_program_it_is() {
        for marks in ["", "-", "@", "-+", "!!", ":", "|"] {
            assert_eq!(
                command(&format!(" {marks}/usr/bin/mysql -phunter2\tshop ")),
                format!("{marks}/usr/bin/mysql -p*** shop")
            );
        }
        assert_eq!(command("-"), "-");
    }

    #[test]
    fn values_of_password_options_are_removed() {
        removed(&[
            ("app --password hunter2 --host db", "app --password *** --host db"),
            ("app --password=hunter2 --host db", "app --password=*** --host db"),
            ("app -password hunter2 x", "app -password *** x"),
            ("app --PassWord hunter2", "app --PassWord ***"),
            ("app --db_password hunter2", "app --db_password ***"),
            ("app --db-passwd=hunter2", "app --db-passwd=***"),
            ("app --pass hunter2", "app --pass ***"),
            (
                "gpg --batch --passphrase hunter2 -d f.gpg",
                "gpg --batch --passphrase *** -d f.gpg",
            ),
            ("app --token hunter2", "app --token ***"),
            ("app --access-token=hunter2", "app --access-token=***"),
            ("app --client-secret hunter2", "app --client-secret ***"),
            ("app --clientSecret=hunter2", "app --clientSecret=***"),
            ("app --api-key hunter2", "app --api-key ***"),
            ("app --apikey=hunter2", "app --apikey=***"),
            ("app --API_KEY hunter2", "app --API_KEY ***"),
            ("app --secret-access-key=hunter2", "app --secret-access-key=***"),
            ("app --private-key hunter2", "app --private-key ***"),
            ("app --auth-key=hunter2", "app --auth-key=***"),
            ("app --credentials hunter2", "app --credentials ***"),
            (
                "imapsync --password1 hunter2 --password2 hunter3",
                "imapsync --password1 *** --password2 ***",
            ),
            (
                "keytool -list -storepass hunter2 -keypass hunter3",
                "keytool -list -storepass *** -keypass ***",
            ),
            ("pdftotext -upw hunter2 in.pdf", "pdftotext -upw *** in.pdf"),
        ]);
    }

    #[test]
    fn options_about_a_password_keep_their_values() {
        kept(&[
            "app --password-file /run/pw --host db",
            "app --password-file=/run/pw",
            "docker login --password-stdin registry.example",
            "app --pass-through x",
            "app --token-type bearer",
            "app --token-ttl=3600",
            "app --max-tokens 4096",
            "app --tokenizer fast",
            "app --no-password db",
            "app --ask-pass db",
            "app --public-key abc",
            "app --key /etc/tls/site.pem",
            "sort --key=2,2 --bypass x --compass north",
            "app --password --verbose",
            "app --password",
            "ffmpeg -i a.mkv -pass 1 -passlogfile log b.mp4",
            "gpg --export-secret-keys me@h.example",
            "podman build --secret id=npm,src=.npmrc .",
            "singularity exec --pwd /data image",
        ]);
    }

    #[test]
    fn a_whole_argument_is_removed_however_it_is_written() {
        assert_eq!(args(&["app", "--password", "two words", "x"]), "app --password *** x");
        assert_eq!(args(&["app", "--password=two words; 'x", "y"]), "app --password=*** y");
        assert_eq!(args(&["env", "DB_PASSWORD=a b & c", "app"]), "env DB_PASSWORD=*** app");
        assert_eq!(args(&["mysql", "-pa b", "db"]), "mysql -p*** db");
        assert_eq!(line("app --password 'two words' x"), "app --password '***' x");
        assert_eq!(line("app --password=\"two words\" x"), "app --password=*** x");
        assert_eq!(line("app --password a\\ b x"), "app --password *** x");
    }

    #[test]
    fn only_programs_that_read_it_so_have_their_short_password_option_removed() {
        removed(&[
            ("mysql -uroot -phunter2 shop", "mysql -uroot -p*** shop"),
            ("/usr/bin/mysqldump -p123456 shop", "/usr/bin/mysqldump -p*** shop"),
            ("mariadb -phunter2", "mariadb -p***"),
            ("sudo mysqladmin -phunter2 status", "sudo mysqladmin -p*** status"),
            ("sudo -u root mysql -phunter2", "sudo -u root mysql -p***"),
            ("env LANG=C mysql -phunter2", "env LANG=C mysql -p***"),
            ("timeout -k 5 60 mysql -phunter2", "timeout -k 5 60 mysql -p***"),
            ("docker exec -it db mysql -phunter2", "docker exec -it db mysql -p***"),
            (
                "kubectl exec pod-0 -- mysql -phunter2",
                "kubectl exec pod-0 -- mysql -p***",
            ),
            (
                "ssh root@db mysqldump -phunter2 shop",
                "ssh root@db mysqldump -p*** shop",
            ),
            ("sshpass -p hunter2 ssh -p 22 host", "sshpass -p *** ssh -p 22 host"),
            ("sshpass -phunter2 rsync -a a b", "sshpass -p*** rsync -a a b"),
            ("mongodump -u me -p hunter2", "mongodump -u me -p ***"),
            ("redis-cli -h db -a hunter2 ping", "redis-cli -h db -a *** ping"),
            ("sqlcmd -S db -U sa -P hunter2", "sqlcmd -S db -U sa -P ***"),
            (
                "sqlplus -s scott/tiger9@orcl @run.sql",
                "sqlplus -s scott/***@orcl @run.sql",
            ),
            ("curl -u me:hunter2 https://h/", "curl -u me:*** https://h/"),
            ("curl -sSu me:hunter2 https://h/", "curl -sSu me:*** https://h/"),
            ("curl --user=me:hunter2 https://h/", "curl --user=me:*** https://h/"),
            ("curl -b sid=hunter2 https://h/", "curl -b *** https://h/"),
            (
                "ldapsearch -xw hunter2 -b dc=example",
                "ldapsearch -xw *** -b dc=example",
            ),
            (
                "ldapsearch -x -D cn=admin -w hunter2",
                "ldapsearch -x -D cn=admin -w ***",
            ),
            ("smbclient //nas/share -U me%hunter2", "smbclient //nas/share -U me%***"),
            (
                "openssl rsa -in k.pem -passin pass:hunter2",
                "openssl rsa -in k.pem -passin pass:***",
            ),
            ("openssl enc -aes-256-cbc -k hunter2", "openssl enc -aes-256-cbc -k ***"),
            (
                "docker login -u me -p hunter2 r.example",
                "docker login -u me -p *** r.example",
            ),
            (
                "sudo podman login -p hunter2 r.example",
                "sudo podman login -p *** r.example",
            ),
            (
                "skopeo copy --src-creds me:hunter2 a b",
                "skopeo copy --src-creds me:*** a b",
            ),
            ("7z x -phunter2 a.7z", "7z x -p*** a.7z"),
            ("unzip -oP hunter2 a.zip", "unzip -oP *** a.zip"),
            ("lftp -u me,hunter2 ftp.example", "lftp -u me,*** ftp.example"),
            (
                "ipmitool -H bmc -U admin -P hunter2 power on",
                "ipmitool -H bmc -U admin -P *** power on",
            ),
            ("swaks --to a@b.example -ap hunter2", "swaks --to a@b.example -ap ***"),
            (
                "nmcli dev wifi connect home password hunter2",
                "nmcli dev wifi connect home password ***",
            ),
            (
                "nmcli con modify home wifi-sec.psk hunter2",
                "nmcli con modify home wifi-sec.psk ***",
            ),
            ("wpa_passphrase home hunter2", "wpa_passphrase home ***"),
            (
                "openfortivpn vpn.example -u me -p hunter2",
                "openfortivpn vpn.example -u me -p ***",
            ),
            ("openconnect -C hunter2 vpn.example", "openconnect -C *** vpn.example"),
            ("tailscale up --authkey hunter2", "tailscale up --authkey ***"),
            ("steamcmd +login me hunter2 +quit", "steamcmd +login me *** +quit"),
            (
                "mc alias set s3 https://h/ me hunter2",
                "mc alias set s3 https://h/ me ***",
            ),
            (
                "aws configure set aws_secret_access_key hunter2",
                "aws configure set aws_secret_access_key ***",
            ),
            (
                "redis-cli config set requirepass hunter2",
                "redis-cli config set requirepass ***",
            ),
        ]);
    }

    #[test]
    fn the_same_letters_mean_something_else_to_other_programs() {
        kept(&[
            "docker run -p 8080:80 nginx",
            "docker run --name mysql -p3306:3306 mysql:8",
            "docker run --name mysql -p 127.0.0.1:3306:3306 mysql:8",
            "ssh -p 22 host",
            "ssh -p2222 host uptime",
            "mkdir -p /srv/data",
            "mysql -p shop",
            "mysql -u root -p -h db",
            "mysql -P 3307 -h db",
            "journalctl -u mysql -p3",
            "sudo journalctl -u mysql -perr",
            "systemctl show mysql -pMainPID",
            "curl -u me https://h/",
            "curl -b jar.txt https://h/",
            "redis-cli -p 6379 ping",
            "tar -a -cf x.tar w",
            "ps -u root",
            "steamcmd +login anonymous +app_update 1 +quit",
            "sqlplus / as sysdba",
            "nmcli con modify home wifi-sec.psk-flags 1",
            "git log -p src",
        ]);
    }

    #[test]
    fn headers_lose_their_whole_value() {
        for (header, want) in [
            ("Authorization: Bearer abc.def", "Authorization: ***"),
            ("authorization: Basic aHVudGVyMg==", "authorization: ***"),
            (
                "Proxy-Authorization: Digest username=\"me\", response=\"ab\"",
                "Proxy-Authorization: ***",
            ),
            ("Cookie: sid=hunter2; theme=dark", "Cookie: ***"),
            ("X-Api-Key: hunter2", "X-Api-Key: ***"),
            ("X-Vault-Token: hunter2", "X-Vault-Token: ***"),
            ("PRIVATE-TOKEN: hunter2", "PRIVATE-TOKEN: ***"),
        ] {
            let whole = format!("curl -H {want} https://h/");
            assert_eq!(args(&["curl", "-H", header, "https://h/"]), whole);
            assert_eq!(
                line(&format!("curl -H {header} https://h/")),
                whole,
                "unquoted, as sudo logs it"
            );
            assert_eq!(
                line(&format!("curl -H '{header}' https://h/")),
                format!("curl -H '{want}' https://h/")
            );
            assert_eq!(
                args(&[&format!("--header={header}"), "x"]),
                format!("--header={want} x")
            );
            assert_eq!(args(&[&format!("-H{header}"), "x"]), format!("-H{want} x"));
        }
        kept(&[
            "curl -H Accept: text/html https://h/",
            "curl -H Content-Type:application/json https://h/",
            "docker run -v /secret:/run/secret -v /token:/token:ro x",
        ]);
    }

    #[test]
    fn addresses_keep_the_user_and_host() {
        removed(&[
            (
                "psql postgresql://me:hunter2@db:5432/shop",
                "psql postgresql://me:***@db:5432/shop",
            ),
            (
                "mongosh mongodb+srv://me:hunter2@c.example/x",
                "mongosh mongodb+srv://me:***@c.example/x",
            ),
            ("redis-cli -u redis://:hunter2@db", "redis-cli -u redis://:***@db"),
            (
                "git clone https://me:hun@ter2@h.example/r.git",
                "git clone https://me:***@h.example/r.git",
            ),
            (
                "curl --proxy http://me:hunter2@proxy https://h/",
                "curl --proxy http://me:***@proxy https://h/",
            ),
            (
                "restic -r rest:https://me:hunter2@h/ backup",
                "restic -r rest:https://me:***@h/ backup",
            ),
            (
                "curl https://h/a?token=hunter2&page=2",
                "curl https://h/a?token=***&page=2",
            ),
            (
                "curl https://h/a?page=2&api_key=hunter2#top",
                "curl https://h/a?page=2&api_key=***#top",
            ),
            (
                "curl https://h/a?X-Amz-Signature=abc&x=1",
                "curl https://h/a?X-Amz-Signature=***&x=1",
            ),
        ]);
        kept(&[
            "git clone ssh://git@h.example:22/r.git",
            "curl https://h.example:8443/a@b?page=2&sort=name",
            "docker pull h.example:5000/image@sha256:abc",
        ]);
    }

    #[test]
    fn assignments_are_judged_by_the_words_of_the_name() {
        removed(&[
            ("env PGPASSWORD=hunter2 psql", "env PGPASSWORD=*** psql"),
            ("MYSQL_PWD=hunter2 mysql", "MYSQL_PWD=*** mysql"),
            ("docker run -e DB_PASS=hunter2 x", "docker run -e DB_PASS=*** x"),
            ("docker run -eDB_PASS=hunter2 x", "docker run -eDB_PASS=*** x"),
            (
                "docker run --env=API_TOKEN=hunter2 x",
                "docker run --env=API_TOKEN=*** x",
            ),
            ("SECRET_KEY_BASE=hunter2 rails s", "SECRET_KEY_BASE=*** rails s"),
            ("KEY=hunter2 app", "KEY=*** app"),
            ("AWS_CREDENTIAL=hunter2 app", "AWS_CREDENTIAL=*** app"),
            ("BORG_PASSPHRASE=hunter2 borg list", "BORG_PASSPHRASE=*** borg list"),
            ("REDISCLI_AUTH=hunter2 redis-cli", "REDISCLI_AUTH=*** redis-cli"),
            (
                "java -Dspring.datasource.password=hunter2 -jar a.jar",
                "java -Dspring.datasource.password=*** -jar a.jar",
            ),
            (
                "java -Djavax.net.ssl.keyStorePassword=hunter2 A",
                "java -Djavax.net.ssl.keyStorePassword=*** A",
            ),
            ("java -Dpassword=hunter2 A", "java -Dpassword=*** A"),
            (
                "mount -t cifs //n/s /m -o user=me,password=hunter2",
                "mount -t cifs //n/s /m -o user=me,password=***",
            ),
            ("mount -o password=hunter2 //n/s /m", "mount -o password=*** //n/s /m"),
            (
                "mount -o ro,pass=hunter2,uid=1000 //n/s /m",
                "mount -o ro,pass=***,uid=1000 //n/s /m",
            ),
            (
                "kubectl create secret generic x --from-literal=password=hunter2",
                "kubectl create secret generic x --from-literal=password=***",
            ),
            (
                "helm install a b --set db.password=hunter2",
                "helm install a b --set db.password=***",
            ),
            (
                "curl -d user=me&password=hunter2 https://h/",
                "curl -d user=me&password=*** https://h/",
            ),
            (
                "app Server=db;Uid=me;Pwd=hunter2;Port=1",
                "app Server=db;Uid=me;Pwd=***;Port=1",
            ),
        ]);
        assert_eq!(
            args(&["psql", "host=db password=hunter2 user=me"]),
            "psql host=db password=*** user=me"
        );
        assert_eq!(
            args(&["psql", "host=db password='a b' user=me"]),
            "psql host=db password=*** user=me"
        );
        kept(&[
            "KEYBOARD=us MONKEY=1 PASSIVE=1 COMPASS=n app",
            "POSTGRES_PASSWORD_FILE=/run/pw app",
            "SSH_ASKPASS=/usr/bin/askpass app",
            "TOKEN_TTL=60 MAX_TOKENS=100 app",
            "PWD=/srv app",
            "java -Djavax.net.ssl.keyStore=/etc/ks -Dkey.converter=x A",
        ]);
    }

    #[test]
    fn windows_programs_take_slashes_and_colons() {
        removed(&[
            (
                "wine setup.exe /password:hunter2 /quiet",
                "wine setup.exe /password:*** /quiet",
            ),
            (
                "wine C:\\tools\\app.exe /PASSWORD=hunter2",
                "wine C:\\tools\\app.exe /PASSWORD=***",
            ),
            (
                "wine C:\\tools\\PLINK.exe /pass:hunter2",
                "wine C:\\tools\\PLINK.exe /pass:***",
            ),
            ("wine plink.exe -pw hunter2 host", "wine plink.exe -pw *** host"),
            ("xfreerdp /v:pc /u:me /p:hunter2", "xfreerdp /v:pc /u:me /p:***"),
        ]);
        kept(&[
            "wine setup.exe /user:me /log:C:\\a.txt",
            "msbuild /p:Configuration=Release",
        ]);
    }

    #[test]
    fn token_shapes_are_removed_anywhere() {
        let x = "x".repeat(36);
        for secret in [
            format!("ghp_{x}"),
            format!("github_pat_{x}"),
            format!("glpat-{x}"),
            "AKIAEXAMPLEEXAMPLE12".into(),
            "xoxb-1234567890-example".into(),
            "eyJleGFtcGxl.eyJleGFtcGxlIjox.ZXhhbXBsZQ".into(),
        ] {
            assert_eq!(args(&["app", &secret, "x"]), "app *** x");
            assert_eq!(line(&format!("app --note={secret}, x")), "app --note=***, x");
            assert_eq!(
                line(&format!("git clone https://{secret}@h/")),
                "git clone https://***@h/"
            );
        }
        let pem = "-----BEGIN EXAMPLE PRIVATE KEY-----\nAAAA\nBBBB\n-----END EXAMPLE PRIVATE KEY-----";
        assert_eq!(args(&["app", pem, "x"]), "app *** x");
        assert_eq!(args(&["app", &pem[..45]]), "app ***", "cut before its end");
        kept(&[
            "app ghp_short glpat-x AKIASHORT eyJhbGciOi.txt xoxb-1",
            "app AKIAEXAMPLEEXAMPLE1234",
            "app -----BEGIN PUBLIC KEY----- AAAA",
        ]);
    }

    #[test]
    fn what_is_known_by_its_form_is_removed_without_a_name_before_it() {
        let x = "aB3".repeat(40);
        for secret in [
            format!("sk-ant-api03-{}", &x[..60]),
            format!("sk-proj-{}_{}", &x[..30], &x[..30]),
            format!("sk-{}", &x[..48]),
            format!("sk_live_{}", &x[..24]),
            format!("rk_live_{}", &x[..24]),
            format!("npm_{}", &x[..36]),
            format!("hf_{}", &x[..34]),
            format!("AIza{}", &x[..35]),
            format!("GOCSPX-{}", &x[..28]),
            format!("dop_v1_{}", "0a1b2c3d".repeat(8)),
            format!("SG.{}.{}", &x[..22], &x[..43]),
            format!("AGE-SECRET-KEY-1{}", "QZ7P".repeat(14)),
        ] {
            for hide in [line, setting] {
                assert_eq!(hide(&format!("found {secret} here")), "found *** here");
                assert_eq!(hide(&format!("{{\"note\":\"{secret}\"}}")), "{\"note\":\"***\"}");
                assert_eq!(
                    hide(&format!("https://h.example/{secret}/x")),
                    "https://h.example/***/x"
                );
            }
        }
    }

    #[test]
    fn a_private_key_in_base64_is_removed_and_a_certificate_is_not() {
        for kind in ["", "RSA ", "EC ", "OPENSSH ", "ENCRYPTED "] {
            let key = base64(&format!(
                "-----BEGIN {kind}PRIVATE KEY-----\n{}",
                "MIIEvQIBADAN\n".repeat(20)
            ));
            assert!(key.as_bytes().starts_with(ENCODED_KEY));
            for hide in [line, setting] {
                assert_eq!(hide(&format!("    client-key-data: {key}")), "    client-key-data: ***");
                assert_eq!(hide(&format!("  tls.key: \"{key}\"")), "  tls.key: \"***\"");
                assert_eq!(hide(&format!("a={key},b")), "a=***,b");
            }
        }
        for kind in ["CERTIFICATE", "PUBLIC KEY", "CERTIFICATE REQUEST"] {
            let public = base64(&format!("-----BEGIN {kind}-----\n{}", "MIIEvQIBADAN\n".repeat(20)));
            for hide in [line, setting] {
                let text = format!("    certificate-authority-data: {public}");
                assert_eq!(hide(&text), text, "everybody may know it");
            }
        }
        kept(&[
            "app LS0tLS1CRUdJTi",
            "app LS0tLS1CRUdJTiBQUklWQVRF",
            "app LS0tLS1CRUdJTi==",
        ]);
    }

    fn base64(text: &str) -> String {
        const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let three = |bytes: &[u8]| {
            let bits = bytes.iter().fold(0, |bits, &b| bits << 8 | u32::from(b)) << (8 * (3 - bytes.len()));
            let letter = |n: usize| char::from(LETTERS[(bits >> (18 - 6 * n)) as usize & 63]);
            (0..4)
                .map(|n| if n > bytes.len() { '=' } else { letter(n) })
                .collect::<String>()
        };
        text.as_bytes().chunks(3).map(three).collect()
    }

    #[test]
    fn the_secret_part_of_a_hook_is_removed() {
        for (text, want) in [
            (
                "https://hooks.slack.com/services/T0/B0/aB3aB3",
                "https://hooks.slack.com/services/***",
            ),
            (
                "url: https://discord.com/api/webhooks/12345/aB-3_x is set",
                "url: https://discord.com/api/webhooks/*** is set",
            ),
            (
                "POST https://ptb.discordapp.com/api/v10/webhooks/12345/aB3?wait=true",
                "POST https://ptb.discordapp.com/api/v10/webhooks/***?wait=true",
            ),
            (
                "{\"u\":\"https:\\/\\/hooks.slack.com\\/services\\/T0\\/B0\\/aB3\"}",
                "{\"u\":\"https:\\/\\/hooks.slack.com\\/services\\/***\"}",
            ),
            (
                "GET Hooks.Slack.com/services/T0/B0/aB3",
                "GET Hooks.Slack.com/services/***",
            ),
        ] {
            assert_eq!(line(text), want);
            assert_eq!(setting(text), want);
        }
        kept(&[
            "see https://discord.com/developers/docs/resources/webhook",
            "see https://discord.com/api/v10/channels/12345/messages",
            "see https://hooks.slack.com/services/",
            "see https://api.slack.com/messaging/webhooks",
        ]);
    }

    #[test]
    fn a_key_of_openvpn_is_one_like_any_other() {
        for title in ["OpenVPN Static key V1", "OpenVPN tls-crypt-v2 client key"] {
            assert!(begins_key(&format!("<tls-crypt>-----BEGIN {title}-----")));
            let key = format!("-----BEGIN {title}-----\n0a1b\n2c3d\n-----END {title}-----");
            assert_eq!(line(&format!("a {key} b")), "a *** b");
            assert!(!setting(&key).contains("0a1b"));
        }
        for title in ["CERTIFICATE", "PUBLIC KEY", "PGP PUBLIC KEY BLOCK", "OPENVPN"] {
            assert!(!begins_key(&format!("-----BEGIN {title}-----")), "{title}");
        }
        assert!(begins_key(
            "-----BEGIN CERTIFICATE----- -----BEGIN RSA PRIVATE KEY-----"
        ));
    }

    #[test]
    fn ordinary_words_that_look_like_a_key_stay() {
        for text in [
            "commit 3f786850e387550fdab836ed7e6dc881de23001b",
            "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08 ok",
            "sha512-z4PhNX7vuL3xVChQ1m2AB9Yg5AULVxXcg/SpIdNs6c5H0NE8XYXysP+DGNKHfuwvY7kxvUdBeoGlODJ6+SfaPg==",
            "id 550e8400-e29b-41d4-a716-446655440000 is up",
            "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk YPhf",
            "got SGVsbG8gd29ybGQsIHRoaXMgaXMgYW4gb3JkaW5hcnkgdGV4dA== back",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJ7aB3cD4eF5gH6iJ7kL8mN9oP0qR1sT2uV3wX4yZ5aB me@h",
            "npm_config_user_agent npm_lifecycle_event npm_package_name_of_something_that_is_long",
            "installed hf-transfer hf_transformers_quantization_config sk-learn sk-project-tools-for-everybody",
            "gopro-sk-proj sk_buff_head_init_of_the_kernel_network rk_drm rk3588_live nft_set_hash",
            "pkg python-sk-learn-intelex-2025.1.0-1-x86_64.pkg.tar.zst",
            "libhf_xet-1.1.0-cp39-abi3-manylinux_2_17_x86_64.manylinux2014_x86_64.whl",
            "SG.1 SG.unit.name SGX AIza AIzaShort AGE-SECRET-KEY- dop_v1 GOCSPX",
            "/usr/lib/sg.driver/AIzawa.txt discord.comet hooks.slack.community",
            "sddm-greeter[811]: Loading theme configuration from \"/usr/lib/sddm/sddm.conf.d/default.conf\"",
            "LS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0t",
        ] {
            assert_eq!(line(text), text);
            assert_eq!(setting(text), text);
        }
    }

    #[test]
    fn a_script_inside_one_argument_follows_the_same_rules() {
        for (script, want) in [
            ("mysql -phunter2 shop", "mysql -p*** shop"),
            ("cd /srv && mysql -phunter2 shop", "cd /srv && mysql -p*** shop"),
            ("cd /srv;mysql -phunter2 shop", "cd /srv;mysql -p*** shop"),
            ("PGPASSWORD=hunter2 psql -h db", "PGPASSWORD=*** psql -h db"),
            ("export TOKEN=hunter2; app", "export TOKEN=*** app"),
            (
                "curl -H \"Cookie: a=b; c=d\" h | tee x",
                "curl -H \"Cookie: ***\" h | tee x",
            ),
            ("ssh h 'mysql -p\"a b\" shop'", "ssh h 'mysql -p*** shop'"),
            (
                "mysql -e \"CREATE USER a IDENTIFIED BY 'a b'\"",
                "mysql -e \"CREATE USER a IDENTIFIED BY '***'\"",
            ),
            (
                "psql -c \"ALTER USER a PASSWORD 'hunter2';\"",
                "psql -c \"ALTER USER a PASSWORD ***\"",
            ),
        ] {
            assert_eq!(args(&["sh", "-c", script]), format!("sh -c {want}"));
            assert_eq!(args(&["bash", "-lc", script]), format!("bash -lc {want}"));
        }
        assert_eq!(args(&["sh", "-c", "PASS=x"]), "sh -c PASS=***");
        assert_eq!(
            line("sh -c \"PASS=hunter2 app --password 'a b' x\""),
            "sh -c \"PASS=*** app --password '***' x\""
        );
        assert_eq!(
            args(&["server: worker --token hunter2 --port 1"]),
            "server: worker --token *** --port 1",
            "a program that rewrote its own command line leaves one argument"
        );
    }

    #[test]
    fn json_bodies_lose_their_secret_fields() {
        assert_eq!(
            args(&["curl", "-d", r#"{"user": "me", "password": "a \" b", "n": 1}"#]),
            r#"curl -d {"user": "me", "password": "***", "n": 1}"#
        );
        assert_eq!(
            line(r#"sh -c "curl -d {\"api_key\":\"hunter2\",\"n\":1}""#),
            r#"sh -c "curl -d {\"api_key\":\"***\",\"n\":1}""#
        );
        let other = r#"{"key": "name", "token_type": "bearer", "tokens": 5}"#;
        assert_eq!(args(&["app", other]), format!("app {other}"));
    }

    #[test]
    fn a_value_cut_inside_its_quotes_is_removed_to_the_end() {
        assert_eq!(line("app --password \"two wor"), "app --password ***");
        assert_eq!(line("app --password=\"two wor"), "app --password=***");
        assert_eq!(
            line("curl -H 'Authorization: Bearer abc"),
            "curl -H 'Authorization: ***"
        );
        assert_eq!(
            line("curl -d '{\"password\": \"two wor"),
            "curl -d '{\"password\": \"***"
        );
        assert_eq!(
            line("it's up; mysql -phunter2 shop"),
            "it's up; mysql -p*** shop",
            "an apostrophe is not an open quote"
        );
    }

    #[track_caller]
    fn hidden(cases: &[(&str, &str)]) {
        for (text, want) in cases {
            assert_eq!(setting(text), *want, "{text}");
        }
    }

    #[track_caller]
    fn readable(cases: &[&str]) {
        for text in cases {
            assert_eq!(setting(text), *text);
        }
    }

    #[test]
    fn a_secret_name_hides_its_value_however_a_settings_file_writes_it() {
        hidden(&[
            ("password = hunter2", "password = ***"),
            ("password=two words here", "password=***"),
            ("PrivateKey = aGVsbG8=", "PrivateKey = ***"),
            ("PresharedKey   =   aGVsbG8=", "PresharedKey   =   ***"),
            ("  secret_key_base: 0123abc", "  secret_key_base: ***"),
            ("password = \"two words\" # db", "password = \"***\" # db"),
            ("export API_KEY='hunter2'", "export API_KEY='***'"),
            ("  - password: hunter2", "  - password: ***"),
            ("# password = hunter2", "# password = ***"),
            ("; db_password: hunter2", "; db_password: ***"),
            ("// smtpPassword = \"hunter2\";", "// smtpPassword = \"***\";"),
            (
                "{ user: me, password : hunter2, port: 1 }",
                "{ user: me, password : ***, port: 1 }",
            ),
            ("\"password\" : \"hunter2\",", "\"password\" : \"***\","),
            ("$cfg['password'] = 'hunter2';", "$cfg['password'] = '***';"),
            ("    'password' => 'hunter2',", "    'password' => '***',"),
            ("password = 1234", "password = ***"),
            ("password = true", "password = ***"),
            ("PASS_MAX_DAYS=99999", "PASS_MAX_DAYS=***"),
            ("password = \"unclosed words", "password = \"***"),
            ("password = ${DB_PASSWORD:-hunter2}", "password = ***"),
            ("password = пароль✓", "password = ***"),
        ]);
    }

    #[test]
    fn a_name_and_value_parted_by_spaces_hide_the_value() {
        hidden(&[
            ("PASSWORD hunter2", "PASSWORD ***"),
            ("requirepass hunter2", "requirepass ***"),
            ("masterauth \"hunter2\"", "masterauth \"***\""),
            ("rootpw {SSHA}abcdef", "rootpw ***"),
            ("  bindpw hunter2", "  bindpw ***"),
            ("#requirepass hunter2", "#requirepass ***"),
            ("machine h login me password hunter2", "machine h login me password ***"),
            ("login me password hunter2 account a", "login me password *** account a"),
        ]);
    }

    #[test]
    fn markup_and_code_forms_hide_the_value() {
        hidden(&[
            ("<password>hunter2</password>", "<password>***</password>"),
            (
                "  <ns:Password type=\"x\">hunter2</ns:Password>",
                "  <ns:Password type=\"x\">***</ns:Password>",
            ),
            ("<user password=\"hunter2\"/>", "<user password=\"***\"/>"),
            ("define('DB_PASSWORD', 'hunter2');", "define('DB_PASSWORD', '***');"),
            ("define( \"AUTH_KEY\" , \"a b\" );", "define( \"AUTH_KEY\" , \"***\" );"),
            ("credentials = me:hunter2", "credentials = ***"),
            ("\"auth\": \"dXNlcjpodW50ZXIy\"", "\"auth\": \"***\""),
            ("auth: dXNlcjpodW50ZXIy", "auth: ***"),
            ("//npm.example/:_auth=dXNlcjpodW50ZXIy", "//npm.example/:_auth=***"),
            ("//npm.example/:_authToken=npm_abc123", "//npm.example/:_authToken=***"),
        ]);
    }

    #[test]
    fn hashes_and_private_key_bodies_are_removed_where_no_name_says_so() {
        hidden(&[
            (
                "root:$6$saltsalt$abcdefghijklmnop/qrs.tuv:19000:0:99999:7:::",
                "root:***:19000:0:99999:7:::",
            ),
            ("me:$y$j9T$saltsalt$abcdefghijklmnop", "me:***"),
            ("x $2b$12$abcdefghijklmnopqrstuuABCDEF y", "x *** y"),
            ("MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEA", "***"),
            ("    b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQ+/==", "    ***"),
            (
                "-----BEGIN OPENSSH PRIVATE KEY-----b3BlbnNzaC1rZXk",
                "-----BEGIN OPENSSH PRIVATE KEY-----***",
            ),
        ]);
        readable(&[
            "-----BEGIN PRIVATE KEY-----",
            "-----BEGIN PGP PRIVATE KEY BLOCK-----",
            "/usr/lib/systemd/system/multiuser/target/wants",
            "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
        ]);
    }

    #[test]
    fn settings_about_passwords_stay_readable_so_they_can_be_checked() {
        readable(&[
            "PasswordAuthentication no",
            "PasswordAuthentication=no",
            "PasswordAuthentication: true",
            "#PasswordAuthentication yes",
            "password_min_length = 8",
            "PermitEmptyPasswords no",
            "PermitEmptyPasswords=no",
            "permit_empty_passwords: false",
            "PASS_MAX_DAYS 99999",
            "PASS_WARN_AGE=7",
            "#KerberosOrLocalPasswd yes",
            "GSSAPICleanupCredentials yes",
            "log_passwords = true",
            "kpasswd          464/tcp",
            "Defaults passwd_tries=3",
            "passwd: files systemd",
            "shadow:         files [SUCCESS=merge] systemd",
            "password required pam_unix.so",
            "password   [success=1 default=ignore]  pam_unix.so obscure yescrypt",
            "-password optional pam_gnome_keyring.so use_authtok",
            "password include system-auth",
            "auth required pam_unix.so",
            "# Password authentication is off by default.",
            "proxy_pass http://127.0.0.1:8080;",
            "ProxyPass /app http://backend/",
        ]);
    }

    #[test]
    fn empty_values_references_and_public_keys_stay_readable() {
        readable(&[
            "password =",
            "password = \"\"",
            "password: ''",
            "password: null",
            "secrets: {",
            "password_file = /run/secrets/db",
            "password = ${DB_PASSWORD}",
            "password=\"${DB_PASSWORD}\"",
            "password: $DB_PASSWORD",
            "password = $(pass show x)",
            "password=$(pass show x)",
            "password = %(password)s",
            "username=me,credentials=/etc/samba/creds",
            "PublicKey = aGVsbG8=",
            "PublicKey=aGVsbG8=",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl me@host",
            "<password></password>",
            "<password/>",
            "auth: required",
        ]);
    }

    #[test]
    fn log_text_is_not_judged_as_a_settings_file() {
        kept(&[
            "password = x",
            "PASSWORD x",
            "<password>x</password>",
            "password expired",
        ]);
    }

    #[test]
    fn text_in_any_script_and_replaced_bytes_are_removed_whole() {
        removed(&[
            (
                "программа --password пароль✓ --имя база",
                "программа --password *** --имя база",
            ),
            ("mysql -pпароль магазин", "mysql -p*** магазин"),
            ("app -é=x --пароль=x /é:x é=x", "app -é=x --пароль=x /é:x é=x"),
            ("curl -u имя:пароль https://h/", "curl -u имя:*** https://h/"),
        ]);
        let bytes = String::from_utf8_lossy(b"app --password hun\xff\xfeter2 --name \xc3");
        assert_eq!(line(&bytes), "app --password *** --name \u{fffd}");
    }

    #[test]
    fn the_mark_says_nothing_about_the_length() {
        let long = "x".repeat(5000);
        assert_eq!(args(&["app", "--password", "x"]), args(&["app", "--password", &long]));
        assert_eq!(
            args(&["app", "--password", "", "x"]),
            "app --password  x",
            "nothing to hide"
        );
    }

    #[track_caller]
    fn logged(cases: &[(&str, &str)]) {
        for (text, want) in cases {
            assert_eq!(line(text), *want, "{text}");
        }
    }

    #[track_caller]
    fn shown(cases: &[&str]) {
        for text in cases {
            assert_eq!(line(text), *text);
        }
    }

    #[test]
    fn a_command_that_sudo_wrote_to_the_log_is_judged_like_one_that_runs() {
        for (command, want) in [
            ("docker login -u bob -p hunter2", "docker login -u bob -p ***"),
            ("mysql -uroot -phunter2 shop", "mysql -uroot -p*** shop"),
            ("curl -u bob:hunter2 https://h/", "curl -u bob:*** https://h/"),
            ("useradd -m -p hunter2 bob", "useradd -m -p *** bob"),
            ("sshpass -p hunter2 ssh -p 22 h", "sshpass -p *** ssh -p 22 h"),
            ("smbclient -U bob%hunter2 //n/s", "smbclient -U bob%*** //n/s"),
            ("env LANG=C mysql -phunter2", "env LANG=C mysql -p***"),
            ("sh -c mysql -phunter2 shop", "sh -c mysql -p*** shop"),
            ("bash -lc A=b mysql -phunter2 shop", "bash -lc A=b mysql -p*** shop"),
            ("sh -c echo bob:hunter2 | chpasswd", "sh -c echo bob:*** | chpasswd"),
            ("wpa_passphrase home hunter2", "wpa_passphrase home ***"),
            ("ssh -p 22 host", "ssh -p 22 host"),
            ("mkdir -p /srv/data", "mkdir -p /srv/data"),
            ("journalctl -u mysql -p3", "journalctl -u mysql -p3"),
            (
                "docker run --name db -p 8080:80 mysql",
                "docker run --name db -p 8080:80 mysql",
            ),
        ] {
            for before in [
                "bob : TTY=pts/0 ; PWD=/home/bob ; USER=root ; COMMAND=/usr/bin/",
                "bob : PWD=/ ; USER=root ; TSID=00001 ; ENV=LANG=C ; COMMAND=/usr/bin/",
                "bob: Executing command [USER=root] [TTY=/dev/pts/0] [CWD=/home/my files] [COMMAND=/usr/bin/",
                "Executing: /usr/bin/",
                "app.service: Executing: /usr/bin/",
                "bob ran command /usr/bin/",
                "COMMAND=/usr/bin/",
            ] {
                assert_eq!(line(&format!("{before}{command}")), format!("{before}{want}"));
            }
        }
        shown(&[
            "bob : 3 incorrect password attempts ; TTY=pts/0 ; PWD=/home/bob ; USER=root ; COMMAND=/usr/bin/ls",
            "bob : a password is required ; PWD=/ ; USER=root ; COMMAND=/usr/bin/true",
            "bob : TTY=pts/0 ; PWD=/ ; USER=root ; COMMAND=list",
        ]);
        logged(&[("COMMAND=run mysql -phunter2", "COMMAND=run mysql -p***")]);
        removed(&[("sh -c mysql -phunter2", "sh -c mysql -p***")]);
        kept(&["sh /opt/run.sh mysql -p3306", "sh -x /opt/run.sh mysql -p3306"]);
    }

    #[test]
    fn a_command_inside_a_line_of_text_is_judged_like_one_that_begins_it() {
        for (command, want) in [
            ("mysql -phunter2", "mysql -p***"),
            ("sshpass -p hunter2 ssh -p 22 h", "sshpass -p *** ssh -p 22 h"),
            ("curl -u bob:hunter2 https://h/", "curl -u bob:*** https://h/"),
            ("docker login -u bob -p hunter2 h", "docker login -u bob -p *** h"),
            ("sudo -u root mysql -phunter2 shop", "sudo -u root mysql -p*** shop"),
            ("LANG=C TZ=UTC mysql -phunter2", "LANG=C TZ=UTC mysql -p***"),
            ("/usr/bin/redis-cli -a hunter2 ping", "/usr/bin/redis-cli -a *** ping"),
            ("wpa_passphrase home hunter2", "wpa_passphrase home ***"),
            ("cargo login hunter2", "cargo login ***"),
            ("ls -p", "ls -p"),
            ("mkdir -p dir", "mkdir -p dir"),
            ("ssh -p 22 h", "ssh -p 22 h"),
            ("ps -p 1234", "ps -p 1234"),
            ("cp -p a b", "cp -p a b"),
            ("grep -u x", "grep -u x"),
            ("curl -u bob https://h/", "curl -u bob https://h/"),
            ("mysql -u root -p shop", "mysql -u root -p shop"),
            ("docker run -p 8080:80 mysql", "docker run -p 8080:80 mysql"),
            ("journalctl -u mysql -p3", "journalctl -u mysql -p3"),
        ] {
            for before in [
                "$ ",
                "# ",
                "% ",
                "> ",
                "\u{276f} ",
                "bob@desk:~$ ",
                "bob@desk:/srv/my files$ ",
                "[root@desk ~]# ",
                "bob@desk ~ % ",
                "PS C:\\> ",
                "- ",
                "  * ",
                "\u{2022} ",
                "- [ ] ",
                "1. ",
                "2) ",
                "Run: ",
                "**Run:** ",
                "Ex\u{e9}cuter : ",
                "Then, on the server, run this: ",
                "curl is missing, so: ",
                "  501  ",
                "2026-12-31 10:00:01 ",
                "bob 811 0.0 0.1 9120 3212 pts/0 S+ 10:00 0:00 ",
                "Dec 31 10:00:01 desk cron[811]: ",
                "app: failed -> $ ",
            ] {
                assert_eq!(line(&format!("{before}{command}")), format!("{before}{want}"));
            }
        }
        logged(&[
            ("#mysql -phunter2", "#mysql -p***"),
            ("-mysql -phunter2", "-mysql -p***"),
            ("ExecStart=-/usr/bin/mysql -phunter2", "ExecStart=-/usr/bin/mysql -p***"),
            ("argv[]=/usr/bin/mysql -phunter2 ;", "argv[]=/usr/bin/mysql -p*** ;"),
            ("started cmd=mysql -phunter2", "started cmd=mysql -p***"),
            ("started cmd=7z x -phunter2", "started cmd=7z x -p***"),
            ("Run:mysql -phunter2", "Run:mysql -p***"),
            (
                "- mysql -pa1; Run: curl -u b:c2 h",
                "- mysql -p*** Run: curl -u b:*** h",
            ),
        ]);
    }

    #[test]
    fn text_that_only_names_a_program_or_looks_like_a_mark_stays() {
        shown(&[
            "- cargo login is needed first",
            "Note: vault login failed for bob",
            "* ngrok authtoken missing",
            "- the token bucket is full",
            "- mysql -p asks for it",
            "Dec 31 10:00:01 desk mysql[811]: started with -p3306",
            "Dec 31 10:00:01 desk kernel: net eth0: link up, 1000 Mbps -Up",
            "journalctl _COMM=mysql -p3",
            "journalctl --unit=mysql -p3",
            "docker run --name=db lib:mysql -p3",
            "error: open /srv/mysql -p3: no such file",
            "see: https://h.example/mysql -p3",
            "at 95% of the disk: ls -p",
        ]);
    }

    #[test]
    fn a_number_or_a_label_inside_a_command_does_not_hide_which_program_it_is() {
        logged(&[
            ("mysqldump -P 3306 time -phunter2", "mysqldump -P 3306 time -p***"),
            (
                "podman build . --env A=1 --creds bob:hunter2",
                "podman build . --env A=1 --creds bob:***",
            ),
            ("timeout 60 vault login swordfish", "timeout 60 vault login ***"),
            ("DB=mysql sshpass -p hunter2 ssh h", "DB=mysql sshpass -p *** ssh h"),
        ]);
    }

    #[test]
    fn options_of_any_program_that_hold_a_login_are_judged_by_the_value() {
        removed(&[
            ("app --pwd=hunter2 x", "app --pwd=*** x"),
            ("app --pwd hunter2 x", "app --pwd *** x"),
            ("app --jwt hunter2 x", "app --jwt *** x"),
            ("app --jwt=hunter2 x", "app --jwt=*** x"),
            ("app --auth bob:hunter2 x", "app --auth bob:*** x"),
            ("app --auth=bob:hunter2 x", "app --auth=bob:*** x"),
            ("app --cookie sid=hunter2 x", "app --cookie *** x"),
            ("app --cookie=sid=hunter2 x", "app --cookie=*** x"),
            ("app --auth Cookie:hunter2 x", "app --auth Cookie:*** x"),
            ("app --cookie Cookie:hunter2 x", "app --cookie Cookie:*** x"),
            ("app --auth password=hunter2 x", "app --auth password=*** x"),
            ("etcdctl --user root:hunter2 get a", "etcdctl --user root:*** get a"),
            ("etcdctl --user=root:hunter2 get a", "etcdctl --user=root:*** get a"),
            ("ttyd -c bob:hunter2 bash", "ttyd -c bob:*** bash"),
            ("ttyd -Wc bob:hunter2 bash", "ttyd -Wc bob:*** bash"),
        ]);
        kept(&[
            "singularity exec --pwd=/data image",
            "singularity exec --pwd ./data image",
            "app --jwt --port 1",
            "mongod --auth --port 27017",
            "app --auth none --auth=oidc x",
            "app --auth https://login.example/a x",
            "app --auth=https://login.example/a x",
            "app --auth-url=https://login.example:8443/a",
            "app --cookie jar.txt --cookies a=b",
            "app --user 1000:1000 -c a:b",
            "app --key site.pem --pin 1234 --session gnome",
        ]);
    }

    #[test]
    fn the_password_of_a_new_web_user_is_the_last_word() {
        removed(&[
            ("htpasswd -b f bob hunter2", "htpasswd -b f bob ***"),
            ("htpasswd -cB -b f bob hunter2", "htpasswd -cB -b f bob ***"),
            ("htpasswd -bBC 10 f bob hunter2", "htpasswd -bBC 10 f bob ***"),
            ("htpasswd -nbB bob hunter2", "htpasswd -nbB bob ***"),
            ("htpasswd -Bbn bob -hunter2", "htpasswd -Bbn bob ***"),
            ("htpasswd -b -n bob hunter2", "htpasswd -b -n bob ***"),
        ]);
        kept(&[
            "htpasswd -c /etc/nginx/users bob",
            "htpasswd -B -C 10 /etc/nginx/users bob",
            "htpasswd -n bob > users",
            "htpasswd users bob && systemctl reload nginx",
            "htpasswd users bob; systemctl reload nginx",
        ]);
        let many = format!("htpasswd {}f bob hunter2", "-C 10 ".repeat(300));
        assert!(!line(&many).contains("hunter2"));
    }

    #[test]
    fn names_that_can_hold_a_way_to_log_in_or_a_login_are_judged_by_the_value() {
        removed(&[
            ("docker run -e JWT=hunter2 x", "docker run -e JWT=*** x"),
            ("docker run -e AUTH=hunter2 x", "docker run -e AUTH=*** x"),
            ("docker run -e AUTH=bob:secretly x", "docker run -e AUTH=*** x"),
            ("docker run -e SMTP_AUTH=hunter2 x", "docker run -e SMTP_AUTH=*** x"),
            ("docker run -e GH_PAT=hunter2 x", "docker run -e GH_PAT=*** x"),
            ("PAT=hunter2 app", "PAT=*** app"),
            ("OTP=123456 app", "OTP=*** app"),
            (
                "kubectl create secret generic mysql --from-literal=user=hunter2 --from-literal=b=c",
                "kubectl create secret generic mysql --from-literal=user=*** --from-literal=b=***",
            ),
            (
                "kubectl create secret generic a --from-literal user=hunter2",
                "kubectl create secret generic a --from-literal user=***",
            ),
            (
                "qemu-system-x86_64 -object secret,id=a,data=hunter2,format=raw",
                "qemu-system-x86_64 -object secret,id=a,data=***,format=raw",
            ),
        ]);
        kept(&[
            "app AUTH=none SMTP_AUTH=plain AUTH=oauth2 AUTH=SCRAM-SHA-256 AUTH=1",
            "app AUTH=https://auth1.example/a AUTH=/etc/auth1.conf AUTH=localhost:8080",
            "app SSH_AUTH_SOCK=/run/user/1000/agent1 AUTHOR=bob123 XAUTHORITY=/run/a1",
            "app PAT=*.log PATH=/usr/bin1 OTP=26 auth=user12",
            "kubectl create configmap a --from-literal=color=blue",
            "qemu-system-x86_64 -object secret,id=a,file=/run/a -drive id=b,data=c",
        ]);
    }

    #[test]
    fn what_an_address_holds_beside_a_password_is_removed_where_it_looks_like_one() {
        let x = "0a1b2c3d4e5f6a7b8c9d";
        let stream = "ab12-cd34-ef56-gh78-ij90";
        for (text, want) in [
            (
                format!("git clone https://{x}@h.example/r.git"),
                "git clone https://***@h.example/r.git",
            ),
            (
                format!("git clone https://{x}:x-oauth@h.example/r"),
                "git clone https://***@h.example/r",
            ),
            (
                format!("GET /back?state=a&code={x} 200"),
                "GET /back?state=a&code=*** 200",
            ),
            (
                format!("GET /back?code={x}&state=a 200"),
                "GET /back?code=***&state=a 200",
            ),
            (
                format!("ffmpeg -i a -f flv rtmp://live.example/app/{stream}"),
                "ffmpeg -i a -f flv rtmp://live.example/app/***",
            ),
            (
                format!("ffmpeg -i a rtmps://live.example:443/app/{stream}?b=c -y"),
                "ffmpeg -i a rtmps://live.example:443/app/*** -y",
            ),
            (
                format!("GET https://api.telegram.org/bot123456789:{x}/getMe"),
                "GET https://api.telegram.org/bot123456789:***/getMe",
            ),
            (
                format!("bot 123456789:{x}abcdeABCDE-_123 is up"),
                "bot 123456789:*** is up",
            ),
        ] {
            removed(&[(&text, want)]);
        }
        kept(&[
            "git clone https://bob@h.example/r.git",
            "git clone https://build-agent-node-07@h.example/r.git",
            "git clone https://first.last.of.company2026@h.example/r.git",
            "git clone ssh://0a1b2c3d4e5f6a7b8c9d@h.example/r.git",
            "GET /page?code=404&state=0a1b2c3d4e5f6a7b8c9d 200",
            "GET /page?code=ERR_TOO_MANY_REDIRECTS_SEEN 200",
            "ffmpeg -i a rtmp://localhost/live/camera1",
            "ffmpeg -i a rtmp://localhost/live",
            "epoch 1735603200:3f786850e387550fdab836ed7e6dc881de23001b",
            "GET /robot123456:80 at 1735603200:12",
        ]);
    }

    #[test]
    fn what_is_written_into_a_program_that_reads_a_password_is_removed() {
        for (script, want) in [
            ("echo hunter2 | sudo -S id", "echo *** | sudo -S id"),
            ("echo 'two words' | sudo -k -S id", "echo *** | sudo -k -S id"),
            ("echo hunter2|sudo -S id", "echo ***|sudo -S id"),
            (
                "cd /; echo -n hunter2 | /usr/bin/sudo -u me -S id",
                "cd /; echo -n *** | /usr/bin/sudo -u me -S id",
            ),
            ("printf '%s' hunter2 | sudo --stdin id", "printf *** | sudo --stdin id"),
            ("echo \"bob:hunter2\" | chpasswd", "echo \"bob:***\" | chpasswd"),
            ("echo bob:hunter2 | sudo chpasswd", "echo bob:*** | sudo chpasswd"),
            (
                "echo bob:hunter2|/usr/sbin/chpasswd -e",
                "echo bob:***|/usr/sbin/chpasswd -e",
            ),
            (
                "echo hunter2 | docker login --password-stdin",
                "echo *** | docker login --password-stdin",
            ),
        ] {
            assert_eq!(line(script), want);
            assert_eq!(args(&["sh", "-c", script]), format!("sh -c {want}"));
        }
        shown(&[
            "echo hello | grep -S x",
            "echo hello | sudo tee /etc/motd",
            "echo start; cat /run/pw | sudo -S id",
            "echo start && cat /run/pw | sudo -S id",
            "cat /run/users | chpasswd",
            "sudo -S id",
        ]);
    }

    #[test]
    fn sentences_that_say_a_password_lose_it() {
        logged(&[
            ("PrivateKey = aGVsbG8=", "PrivateKey = ***"),
            ("PresharedKey = /GVsbG8=", "PresharedKey = ***"),
            ("password => hunter2", "password => ***"),
            ("  [password] => hunter2", "  [password] => ***"),
            ("'password' => 'two words', 'a' => 'b'", "'password' => *** 'a' => 'b'"),
            (
                "{\"password\"=>\"hunter2\", \"a\"=>\"b\"}",
                "{\"password\"=>\"***\", \"a\"=>\"b\"}",
            ),
            ("{ \"password\" : \"hunter2\" }", "{ \"password\" : \"***\" }"),
            ("the password is hunter2 now", "the password is *** now"),
            ("Your password is: 'hunter2'.", "Your password is: ***"),
            ("Password for bob: hunter2", "Password for bob: ***"),
            ("Password for user bob: hunter2", "Password for user bob: ***"),
            (
                "A temporary password is generated for root@localhost: hun;ter,2",
                "A temporary password is generated for root@localhost: ***",
            ),
            ("bob logs in with password hunter2", "bob logs in with password ***"),
            ("bob logs in with password: swordfish", "bob logs in with password: ***"),
            ("Your verification code is 123456.", "Your verification code is ***"),
            ("one-time code: 12345678 sent", "one-time code: *** sent"),
            ("OTP 123456 sent to bob", "OTP *** sent to bob"),
            ("otp: 123456", "otp: ***"),
        ]);
        shown(&[
            "PrivateKey = /etc/ssl/site.pem",
            "PublicKey = aGVsbG8=",
            "private key: (hidden)",
            "color => blue1234",
            "password is required",
            "password is expired",
            "Password is incorrect.",
            "password is SHA-256 hashed",
            "Password for bob:",
            "Password for bob: ",
            "Password for bob: expired",
            "Password for 'https://bob@h.example': ",
            "[sudo] password for bob: ",
            "Failed password for bob from 192.0.2.7 port 53422 ssh2",
            "Accepted password for bob1234 from 192.0.2.7 port 53422 ssh2",
            "Failed password for invalid user admin1234 from 192.0.2.7 port 53422 ssh2",
            "Invalid user hunter2 from 192.0.2.7 port 53422",
            "logs in with password authentication",
            "exit code is 123456",
            "error code: 123456",
            "verification code expired",
            "OTP 26 is running, OTP 2026",
            "Erlang/OTP 26 [erts-14.2.5]",
        ]);
    }

    #[test]
    fn labels_of_other_languages_hide_what_follows() {
        logged(&[
            ("Kennwort: hunter2", "Kennwort: ***"),
            ("Passwort=hunter2", "Passwort=***"),
            ("DB_PASSWORT=hunter2 x", "DB_PASSWORT=*** x"),
            ("senha: hunter2", "senha: ***"),
            ("contrasena=hunter2", "contrasena=***"),
            ("motdepasse=hunter2", "motdepasse=***"),
            ("Mot de passe : hunter2 ok", "Mot de passe : *** ok"),
            ("mot de passe\u{a0}: hun,ter2 ok", "mot de passe\u{a0}: *** ok"),
            ("mot de passe: \"two words\" ok", "mot de passe: \"***\" ok"),
            ("Contraseña: hunter2", "Contraseña: ***"),
            ("contraseña=hunter2", "contraseña=***"),
            ("palavra-passe: hunter2", "palavra-passe: ***"),
            ("parola d'ordine: hunter2", "parola d'ordine: ***"),
        ]);
        shown(&[
            "Kennwort erforderlich",
            "Das Passwort ist abgelaufen",
            "Kennwort:",
            "mot de passe : ",
            "mot de passe expiré",
            "la contraseña es obligatoria",
            "resenha: bom",
            "parola: ciao",
            "passe: 2",
        ]);
    }

    #[test]
    fn every_token_on_the_lists_is_found_by_its_first_letters() {
        let x = "aB3".repeat(40);
        let mut tokens: Vec<String> = [TOKENS, PLAIN_TOKENS, WIDE_TOKENS]
            .concat()
            .iter()
            .map(|(prefix, least)| format!("{prefix}{}", &x[..*least]))
            .collect();
        tokens.extend([
            format!("dapi{}", "0a1b2c3d".repeat(4)),
            format!("ya29.c.{}", &x[..60]),
            format!("whsec_ab/c+{}=", &x[..30]),
        ]);
        for token in tokens {
            assert_eq!(line(&format!("found {token} here")), "found *** here");
            assert_eq!(args(&["app", &token]), "app ***");
            assert_eq!(line(&format!("found x{token}")), format!("found x{token}"));
        }
        kept(&[
            "ya29.short hvs.service shpat_x dckr_pat_x gsk_x lin_api_x xai-x pplx-x ntn_x",
            "whsec_x figd_x PMAK-x NRAK-x ATATT3x dapi 1//0g dapi0a1b2c3d",
            "xai-grok-client-for-the-command-line-of-everybody-2026",
            "https://h.example/1//0/a lin_api_of_the_kernel_that_is_long_enough_for_it",
        ]);
    }

    const DENSE: &str = "sh -c \"PASS='a b' mysql -p\\\"x y\\\" --password=é 'q\" `curl -u a:b http://u:p@h/?token=é&k=v` \
                         -H 'Authorization: Bearer é' {\"password\":\"é\\\"\"} -----BEGIN PRIVATE KEY-----é \
                         # export password = é <password>é</password> define('PASS', 'é') $6$é machine é password é";

    #[test]
    fn every_cut_and_every_start_of_a_line_is_safe() {
        for (i, _) in DENSE.char_indices() {
            for text in [&DENSE[..i], &DENSE[i..]] {
                line(text);
                setting(text);
                args(&[text]);
                args(&text.split(' ').collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn arbitrary_text_neither_panics_nor_grows_beyond_the_bound() {
        const PIECES: &[&str] = &[
            " ",
            " ",
            "\"",
            "'",
            "`",
            "\\",
            "=",
            ":",
            "-",
            "--",
            "/",
            "@",
            "://",
            "&",
            "?",
            ";",
            ",",
            "%",
            "é",
            "\u{fffd}",
            "\n",
            "\0",
            "password",
            "PASS",
            "token",
            "mysql",
            "curl",
            "sudo",
            "-p",
            "-u",
            "-c",
            "Authorization",
            "Cookie",
            "eyJ",
            "ghp_",
            "-----BEGIN ",
            "PRIVATE KEY-----",
            "-----END ",
            "x",
            "7",
            "set",
            "by",
            "sqlplus",
            "openssl",
            "pass:",
            "/p:",
            "password = ",
            "passwd:",
            "<password>",
            "define(",
            "$6$",
            "$(",
            "${",
            "machine ",
            "#",
            "=>",
            "COMMAND=/bin/",
            "echo ",
            "|",
            "-S",
            "chpasswd",
            "htpasswd",
            "-nC",
            "secret,data",
            "--from-literal",
            "--pwd",
            "AUTH",
            "?code=",
            "rtmp",
            "http",
            "/bot1234567",
            "password is ",
            "for ",
            "code ",
            "contraseña",
            "\u{a0}",
            "abc1234567890abcdefghijk",
            "$ ",
            "- ",
            "Run: ",
            "1. ",
            "cmd=",
            "\u{276f} ",
        ];
        let mut seed = 1u64;
        for _ in 0..5_000 {
            let mut text = String::new();
            for _ in 0..24 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                text.push_str(PIECES[(seed >> 33) as usize % PIECES.len()]);
            }
            let split: Vec<&str> = text.split('\0').collect();
            for out in [
                line(&text),
                setting(&text),
                args(&split),
                args(&text.split(' ').collect::<Vec<_>>()),
            ] {
                assert!(out.len() <= text.len() + MAX_VALUES * MARK.len(), "{text:?}");
            }
        }
        let many = "A_PASS=x ".repeat(10_000);
        assert!(line(&many).len() <= many.len() + MAX_VALUES * MARK.len());
        assert!(setting(&many).len() <= many.len() + MAX_VALUES * MARK.len());
    }

    #[test]
    fn hostile_text_takes_time_in_proportion_to_its_length() {
        for piece in [
            "\"",
            "'\" ",
            "a\"b' ",
            "`\"'",
            "eyJ-",
            "eyJ.",
            "ghp_-",
            "LS0tLS1CRUdJTi",
            "LS0tLS1CRUdJTi:",
            "hooks.slack.com/",
            "hooks.slack.com/services/a ",
            "discord.com/api/v1/",
            "sk-ant-",
            "SG.",
            "AIza-",
            "://",
            "a:b@",
            "\"password\":",
            "\\\"",
            "=",
            "a=",
            "PASS=",
            "?token=",
            "-----BEGIN PRIVATE KEY-----",
            "--password \"",
            "\"a\" '",
            "Cookie: a; ",
            "sudo ",
            "-H",
            "password:",
            "password = \"",
            "password = $(",
            "=$(",
            "==",
            "passwd: files ",
            "password password ",
            "<password ",
            "<password>",
            "<",
            "define(",
            "define('PASS',",
            "$",
            "$6$",
            "# ",
            "- ",
            "machine password ",
            "-----BEGIN ",
            "rtmp://a/b/",
            "rtmp://a/b/cdefghijklmnopqrstuvwxyz",
            "https://a1:",
            "?code=",
            "?code=1",
            "/bot123456:",
            "123456789:",
            "COMMAND=/bin/sh -c ",
            "echo a | sudo -S ",
            "|chpasswd ",
            "-S ",
            "--from-literal=a=b ",
            "AUTH=",
            "secret,data=,",
            "contraseña:",
            "mot de passe : ",
            "\" :",
            "'=>",
            "password is generated for user ",
            "htpasswd -C ",
            "ya29.",
            " ",
            "$ mysql ",
            "- a=",
            "1: A=b ",
            "#$-",
            "cmd=mysql:",
            "\u{2022}\u{a0}",
        ] {
            let text = piece.repeat(300_000 / piece.len());
            let start = std::time::Instant::now();
            line(&text);
            setting(&text);
            args(&[&text]);
            assert!(start.elapsed().as_secs() < 20, "{piece:?} took {:?}", start.elapsed());
        }
    }

    #[test]
    fn a_secret_cut_off_at_any_place_stops_nothing() {
        // the end of a line is chosen by whoever writes to the log
        let (id, value) = ("a".repeat(22), "b".repeat(43));
        for text in [
            format!("key SG.{id}.{value}"),
            format!("key AKIA{}", "A".repeat(16)),
            format!("key AIza{}", "a".repeat(35)),
            format!("key eyJ{id}.eyJ{id}.{value}"),
            format!("Authorization: Bearer {value}"),
            format!("postgres://bob:{id}@host/db?password={id}"),
            format!("mysql -u root -p{id} --password={id}"),
            format!("-----BEGIN PRIVATE KEY-----{value}-----END PRIVATE KEY-----"),
            format!("bob : USER=root ; COMMAND=/usr/bin/docker login -u bob -p {id}"),
            format!("x [COMMAND=/usr/bin/sh -c echo 'é:{id}' | sudo -S chpasswd"),
            format!("Executing: /usr/bin/htpasswd -nb é {id}"),
            format!("app --pwd=é --jwt {id} --auth é:{id} --cookie é={id} -e AUTH=é:1{id} -e PAT=\"é1{id}\""),
            format!("kubectl create secret generic é --from-literal=é={id} -object secret,data=é,a=b"),
            format!("https://1{id}@h/?code=1{id}é&a=b rtmp://é/é/1{id}é /bot123456789:{id}é 123456789:{id}"),
            format!("PrivateKey = é{id}= 'password' => 'é{id}' [password] => é"),
            format!("password is generated for user é: é1{id} with password é1{id} one-time code: 123456"),
            format!("mot de passe\u{a0}: é{id} contraseña=\"é {id}\" parola d’ordine: \"é Kennwort: é"),
            format!("dapi{} ya29.c.{id} whsec_{id}/+=", "0".repeat(32)),
        ] {
            for end in (0..=text.len()).filter(|end| text.is_char_boundary(*end)) {
                line(&text[..end]);
                setting(&text[..end]);
                command(&text[..end]);
                args(&text[..end].split(' ').collect::<Vec<_>>());
            }
        }
        for (prefix, least) in TOKENS.iter().chain(PLAIN_TOKENS).chain(WIDE_TOKENS) {
            let text = format!("{prefix}{}", "a".repeat(*least));
            for end in 0..=text.len() {
                line(&text[..end]);
            }
        }
    }
}
