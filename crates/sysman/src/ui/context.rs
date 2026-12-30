use std::net::IpAddr;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Link {
    /// Unix seconds.
    pub range: Option<(i64, i64)>,
    pub at_us: Option<u64>,
    pub subject: Option<Subject>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Subject {
    Process {
        comm: String,
        instance: Option<(u32, u64)>,
    },
    Unit {
        name: String,
        user: bool,
    },
    User(u32),
    Mount(String),
    Device(String),
    Series(String),
    LogQuery(String),
    Remote(IpAddr),
    /// For Help: the whole of it, or a question in the user's words.
    Computer,
    Question(String),
}

impl Link {
    pub fn at(at_us: u64) -> Self {
        Self {
            at_us: Some(at_us),
            ..Self::default()
        }
    }
}

impl From<Subject> for Link {
    fn from(subject: Subject) -> Self {
        Self {
            subject: Some(subject),
            ..Self::default()
        }
    }
}
