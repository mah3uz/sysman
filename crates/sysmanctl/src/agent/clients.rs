/// What is known of one agent from its own documentation.
pub struct Client {
    /// As `find` names it.
    pub found_as: &'static str,
    pub name: &'static str,
    pub program: &'static str,
    pub reads: Option<Folder>,
    /// The words after the program that add sysman as an MCP server, for all of the user's folders.
    pub mcp_add: Option<&'static str>,
    pub mcp_remove: Result<&'static str, &'static str>,
    /// What a person can add so that it doesn't ask; never written by sysman.
    pub allow: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Folder {
    /// `~/.agents/skills`, which most read.
    Shared,
    Claude,
}

const UNKNOWN: Client = Client {
    found_as: "",
    name: "",
    program: "",
    reads: None,
    mcp_add: None,
    mcp_remove: Err(""),
    allow: None,
};

const fn shared(name: &'static str, program: &'static str) -> Client {
    Client {
        found_as: name,
        name,
        program,
        reads: Some(Folder::Shared),
        ..UNKNOWN
    }
}

pub const CLIENTS: &[Client] = &[
    Client {
        found_as: "Claude",
        name: "Claude Code",
        program: "claude",
        reads: Some(Folder::Claude),
        mcp_add: Some("mcp add --scope user sysman -- sysmanctl mcp"),
        mcp_remove: Ok("mcp remove sysman --scope user"),
        allow: Some(
            "in ~/.claude/settings.json: {\"permissions\":{\"allow\":[\"Bash(sysmanctl *)\"]}}\n\
             It then runs any sysmanctl command without asking. With its sandbox on, also \
             {\"sandbox\":{\"excludedCommands\":[\"sysmanctl *\"]}}, which runs sysmanctl outside the sandbox.",
        ),
    },
    Client {
        mcp_add: Some("mcp add sysman -- sysmanctl mcp"),
        mcp_remove: Ok("mcp remove sysman"),
        allow: Some(
            "in ~/.codex/rules/default.rules: prefix_rule(pattern=[\"sysmanctl\"], decision=\"allow\")\n\
             It then runs any sysmanctl command without asking, and outside its sandbox.",
        ),
        ..shared("Codex", "codex")
    },
    Client {
        mcp_add: Some("mcp add -s user sysman sysmanctl mcp"),
        mcp_remove: Ok("mcp remove -s user sysman"),
        allow: Some(
            "in ~/.gemini/policies/sysman.toml:\n[[rule]]\ntoolName = \"run_shell_command\"\n\
             commandPrefix = \"sysmanctl\"\ndecision = \"allow\"\npriority = 100\n\
             It then runs any sysmanctl command without asking.",
        ),
        ..shared("Gemini", "gemini")
    },
    Client {
        mcp_add: Some("mcp add sysman -- sysmanctl mcp"),
        mcp_remove: Ok("mcp remove sysman"),
        allow: Some(
            "the rule command(sysmanctl) in ~/.gemini/antigravity-cli/settings.json\n\
             It then runs any sysmanctl command without asking.",
        ),
        ..shared("Antigravity", "agy")
    },
    Client {
        mcp_add: Some("mcp add sysman --global -- sysmanctl mcp"),
        mcp_remove: Err("delete mcp.servers.sysman in ~/.config/opencode/opencode.json or opencode.jsonc"),
        ..shared("OpenCode", "opencode")
    },
    shared("goose", "goose"),
    Client {
        mcp_add: Some("mcp add sysman -- sysmanctl mcp"),
        mcp_remove: Ok("mcp remove sysman"),
        allow: Some(
            "start it with --allow-tool='shell(sysmanctl:*)'\n\
             It then runs any sysmanctl command of that start without asking.",
        ),
        ..shared("Copilot", "copilot")
    },
    Client {
        mcp_add: Some("mcp add sysman -- sysmanctl mcp"),
        mcp_remove: Ok("mcp remove sysman"),
        allow: Some(
            "in Grok's settings: [permission] rules = [{ action = \"allow\", tool = \"bash\", \
             pattern = \"sysmanctl *\" }]\nIt then runs any sysmanctl command without asking.",
        ),
        ..shared("Grok", "grok")
    },
    Client {
        allow: Some(
            "in Qwen Code's settings: permissions.allow with \"Bash(sysmanctl *)\"\n\
             It then runs any sysmanctl command without asking.",
        ),
        ..shared("Qwen Code", "qwen")
    },
];

pub fn of(found_as: &str) -> Option<&'static Client> {
    CLIENTS.iter().find(|c| c.found_as == found_as)
}
