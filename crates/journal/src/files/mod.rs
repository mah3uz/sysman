pub mod find;
mod glob;
mod known;
mod level;
pub mod log;
mod name;
mod parse;
pub mod read;
pub mod records;
mod stamp;
pub mod text;

pub use find::{
    Found, Guard, Listing, Options, Part, Places, Refused, Source, Why, allowed_sources, one, only_logs, sources,
};
pub use log::{FileLog, Newer, Page};
pub use read::{Chunk, Follow, Line, News, Reader, Restart, unpack};
pub use records::{Clock, Record};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Stamped,
    Syslog,
    Json,
    Access,
    Dated,
    Block,
    Plain,
    Audit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Packing {
    None,
    Gzip,
    Zstd,
    Xz,
    Other,
}
