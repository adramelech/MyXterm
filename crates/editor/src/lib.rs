//! The text of the built-in editor (EDIT-001).
//!
//! What isn't edited goes back byte for byte: every line keeps its own end, and a file that isn't UTF-8 is written in the
//! encoding it was read in: a character that one lacks isn't taken ([`Cannot::Encoding`]). A bigger file is
//! looked at a part at a time ([`Part`]). Nothing here reads or writes files.

#![forbid(unsafe_code)]

mod buffer;
mod colour;
mod compare;
mod encoding;
mod find;
mod part;
mod shown;

pub use buffer::{Buffer, Cannot, Pos, Sel, TextId};
pub use colour::{Changed, Colours, Ink, Language, Span};
pub use compare::{Compared, Ignore, Row, compare, within};
pub use encoding::{Encoding, OLD};
pub use find::{Hits, Query};
pub use part::{PART, Part, Which, ask, encoding_of};
pub use shown::Shown;

/// The largest file that is opened: 5 MiB.
pub const MAX_BYTES: usize = 5 << 20;
/// The longest line, in bytes: every line on the screen is laid out whole.
pub const MAX_LINE: usize = 20_000;

/// And the most lines.
pub const MAX_LINES: usize = 500_000;

/// Why a file isn't opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Too many bytes or lines.
    TooLarge,
    /// A line is longer than [`MAX_LINE`]. Counted from 1.
    LongLine(usize),
    NotText,
    /// Not in the encoding that was chosen, or not so that it could be written back byte for byte.
    NotInEncoding,
}
