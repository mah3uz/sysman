/// Sizes and hashes are what the maker published for exactly this version.
#[derive(Debug, Clone, Copy)]
pub(super) struct Archive {
    pub what: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
    pub packed: Packed,
    /// Folders at the front of each name that are left out.
    pub strip: usize,
    pub installed: u64,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Packed {
    Gz,
    Xz,
}

/// For x86_64 and aarch64, each with glibc and with musl.
pub(super) type Archives = [Option<Archive>; 4];

/// Which of [`Archives`] fits here. The app links to the libraries of the system, so it was built for the same ones.
pub(super) const HERE: Option<usize> = match (
    cfg!(target_arch = "x86_64"),
    cfg!(target_arch = "aarch64"),
    cfg!(target_env = "musl"),
) {
    (true, _, false) => Some(0),
    (true, _, true) => Some(1),
    (_, true, false) => Some(2),
    (_, true, true) => Some(3),
    _ => None,
};

/// What npm fetches, by a list that holds a hash for each package.
#[derive(Debug, Clone, Copy)]
pub(super) struct Packages {
    pub list: &'static str,
    pub lock: &'static str,
    pub entry: &'static str,
    /// To fetch and once installed, without the assistant's own program.
    pub bytes: (u64, u64),
    /// The same with it. `None` where the archive is used for that.
    pub whole: Option<(u64, u64)>,
}

impl Packages {
    pub fn size(&self, whole: bool) -> (u64, u64) {
        self.whole.filter(|_| whole).unwrap_or(self.bytes)
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Offered {
    pub name: &'static str,
    pub maker: &'static str,
    /// The name of its folder.
    pub id: &'static str,
    pub version: &'static str,
    pub program: Option<(&'static str, Archives)>,
    pub packages: Option<Packages>,
    /// Shows that the program and its libraries work here, and starts nothing else.
    pub proof: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Catalogue {
    pub offered: &'static [Offered],
    pub node: (&'static str, Archives),
}

pub(super) const NODE: &str = "node";
pub(super) const OLDEST_NODE: u32 = 22;

pub(super) const CATALOGUE: Catalogue = Catalogue {
    offered: &[
        Offered {
            name: "Claude",
            maker: "Anthropic",
            id: "claude",
            version: "0.120.1",
            program: Some(("claude-agent-acp", CLAUDE)),
            packages: Some(Packages {
                list: include_str!("lock/claude/package.json"),
                lock: include_str!("lock/claude/package-lock.json"),
                entry: "node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js",
                bytes: (11_300_000, 86_200_000),
                whole: None,
            }),
            proof: &["--cli", "--version"],
        },
        Offered {
            name: "Codex",
            maker: "OpenAI",
            id: "codex",
            version: "2.18.0",
            program: None,
            packages: Some(Packages {
                list: include_str!("lock/codex/package.json"),
                lock: include_str!("lock/codex/package-lock.json"),
                entry: "node_modules/@agentclientprotocol/codex-acp/dist/index.js",
                bytes: (2_700_000, 19_000_000),
                whole: Some((168_600_000, 455_500_000)),
            }),
            proof: &[],
        },
        Offered {
            name: "OpenCode",
            maker: "Anomaly",
            id: "opencode",
            version: "2.7.0",
            program: Some(("opencode", OPENCODE)),
            packages: None,
            proof: &["--version"],
        },
        Offered {
            name: "goose",
            maker: "Agentic AI Foundation",
            id: "goose",
            version: "1.64.0",
            program: Some(("goose", GOOSE)),
            packages: None,
            proof: &["--version"],
        },
    ],
    node: ("24.24.0", NODES),
};

const CLAUDE: Archives = [
    Some(Archive {
        what: "Claude",
        url: "https://github.com/agentclientprotocol/claude-agent-acp/releases/download/v0.120.1/claude-agent-acp-linux-x64.tar.gz",
        bytes: 244_064_373,
        sha256: "2822464cf5d98510b2e46c8dee2586e0947236dc78f5e28d3cd47ea698a2327f",
        packed: Packed::Gz,
        strip: 0,
        installed: 491_338_944,
    }),
    Some(Archive {
        what: "Claude",
        url: "https://github.com/agentclientprotocol/claude-agent-acp/releases/download/v0.120.1/claude-agent-acp-linux-x64-musl.tar.gz",
        bytes: 231_558_459,
        sha256: "bb2ce33e26b67b184c92902890e86a72692a33ba30f1789d1078b81fb86b8c0e",
        packed: Packed::Gz,
        strip: 0,
        installed: 468_042_528,
    }),
    Some(Archive {
        what: "Claude",
        url: "https://github.com/agentclientprotocol/claude-agent-acp/releases/download/v0.120.1/claude-agent-acp-linux-arm64.tar.gz",
        bytes: 243_116_620,
        sha256: "f6df703241e91656c9283fe3acfed5fcbd9137d419cf3e939e3f500356915972",
        packed: Packed::Gz,
        strip: 0,
        installed: 498_971_640,
    }),
    Some(Archive {
        what: "Claude",
        url: "https://github.com/agentclientprotocol/claude-agent-acp/releases/download/v0.120.1/claude-agent-acp-linux-arm64-musl.tar.gz",
        bytes: 231_412_498,
        sha256: "da0908b0f4454f705f235981ea934a2f8ec29f5083b956a4999dac47e34ee471",
        packed: Packed::Gz,
        strip: 0,
        installed: 479_355_432,
    }),
];

const OPENCODE: Archives = [
    Some(Archive {
        what: "OpenCode",
        url: "https://github.com/anomalyco/opencode/releases/download/v2.7.0/opencode-linux-x64.tar.gz",
        bytes: 131_118_988,
        sha256: "da3079ad0a80fa2c4c751ac5a14e1d6f7877f2529cbc417a039fe563e7171c60",
        packed: Packed::Gz,
        strip: 0,
        installed: 274_725_040,
    }),
    Some(Archive {
        what: "OpenCode",
        url: "https://github.com/anomalyco/opencode/releases/download/v2.7.0/opencode-linux-x64-musl.tar.gz",
        bytes: 130_576_171,
        sha256: "36e0e3b5ab6675c37cbbb5311b46c295526e64d3bff998725e2dffe44f352383",
        packed: Packed::Gz,
        strip: 0,
        installed: 273_532_328,
    }),
    Some(Archive {
        what: "OpenCode",
        url: "https://github.com/anomalyco/opencode/releases/download/v2.7.0/opencode-linux-arm64.tar.gz",
        bytes: 128_954_484,
        sha256: "15ed34ebf68256a86b808ccbd99d32e9ab654186487c06d8199acb662edb498a",
        packed: Packed::Gz,
        strip: 0,
        installed: 268_225_528,
    }),
    Some(Archive {
        what: "OpenCode",
        url: "https://github.com/anomalyco/opencode/releases/download/v2.7.0/opencode-linux-arm64-musl.tar.gz",
        bytes: 127_854_234,
        sha256: "f20b75477ccf5240b260adece64540e8b597f7999ee1ff7c0eee8fa029814202",
        packed: Packed::Gz,
        strip: 0,
        installed: 263_527_528,
    }),
];

const GOOSE: Archives = [
    Some(Archive {
        what: "goose",
        url: "https://github.com/aaif-goose/goose/releases/download/v1.64.0/goose-x86_64-unknown-linux-gnu.tar.gz",
        bytes: 63_649_249,
        sha256: "a0a1f491f9adf74ed78ba81c0b75465aac3d7ff41dade4ff38c818336ad36b00",
        packed: Packed::Gz,
        strip: 0,
        installed: 213_690_672,
    }),
    Some(Archive {
        what: "goose",
        url: "https://github.com/aaif-goose/goose/releases/download/v1.64.0/goose-x86_64-unknown-linux-musl.tar.gz",
        bytes: 51_973_262,
        sha256: "b5e60faa5ba4a90d146ecd2dd49d10a4d87155a0ef87bf12e0069ddae095e5f2",
        packed: Packed::Gz,
        strip: 0,
        installed: 159_839_752,
    }),
    Some(Archive {
        what: "goose",
        url: "https://github.com/aaif-goose/goose/releases/download/v1.64.0/goose-aarch64-unknown-linux-gnu.tar.gz",
        bytes: 64_637_701,
        sha256: "a07eded07570c758fa02942dadbdb86a2496c9361fad800a51eeae352fe657e3",
        packed: Packed::Gz,
        strip: 0,
        installed: 200_316_984,
    }),
    Some(Archive {
        what: "goose",
        url: "https://github.com/aaif-goose/goose/releases/download/v1.64.0/goose-aarch64-unknown-linux-musl.tar.gz",
        bytes: 50_517_629,
        sha256: "be89e888a0bdf0ec098246b33a3ba35acc5dc96b09b78f109340d1f1796e0775",
        packed: Packed::Gz,
        strip: 0,
        installed: 154_213_192,
    }),
];

const NODES: Archives = [
    Some(Archive {
        what: "Node.js",
        url: "https://nodejs.org/dist/v24.24.0/node-v24.24.0-linux-x64.tar.xz",
        bytes: 32_331_820,
        sha256: "e18f625c59096773a08eabc889e41a9b44a265478ca3ad36441b66f8216dde17",
        packed: Packed::Xz,
        strip: 1,
        installed: 201_911_816,
    }),
    None,
    Some(Archive {
        what: "Node.js",
        url: "https://nodejs.org/dist/v24.24.0/node-v24.24.0-linux-arm64.tar.xz",
        bytes: 31_173_808,
        sha256: "1d72b6c0f94bed300f455af7a57c373b1b899cf6768c51176b336a200db5de31",
        packed: Packed::Xz,
        strip: 1,
        installed: 198_413_404,
    }),
    None,
];
