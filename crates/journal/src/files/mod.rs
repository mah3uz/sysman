pub mod find;
mod glob;
mod known;
mod level;
mod name;
mod parse;
pub mod read;
pub mod records;
mod stamp;
mod text;

pub use find::{Found, Listing, Options, Part, Places, Source, Why, sources};
pub use read::{Chunk, Follow, Line, News, Reader, Restart};
pub use records::{Clock, Record};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    /// Starts with a full date and time, year first.
    Stamped,
    Syslog,
    Json,
    /// The web servers' common and combined access logs.
    Access,
    /// Any other start with a time: Apache errors, Redis, CUPS, Xorg, Samba, Lutris, Chromium.
    Dated,
    /// Records of several lines: apt history, slow queries.
    Block,
    /// No time of its own.
    Plain,
    Audit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Packing {
    None,
    Gzip,
    Zstd,
    Xz,
    /// Packed in a way that is not read.
    Other,
}
