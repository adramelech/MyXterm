//! Every bound in one place. They fit together: the largest honest repaint, 500 x 200 cells each with two true
//! colours, is about 4.3 MB.

/// The largest grid. A larger window shows this much with an empty edge.
pub const MAX_COLS: u16 = 500;
pub const MAX_ROWS: u16 = 200;
/// The smallest size we ask for. 0 ends the server (W 5).
pub const MIN_COLS: u16 = 2;
pub const MIN_ROWS: u16 = 1;

/// Datagrams from the server: 8 clear bytes, at least 4 of text, 16 of tag, up to what we read.
pub const MIN_DATAGRAM: usize = 28;
pub const MAX_DATAGRAM: usize = 2048;
/// Datagrams to the server: what its own are at most over IPv6 (W 2).
pub const MAX_SENT: usize = 1216;

/// One instruction: pieces, their bytes together, and what they unpack to.
pub const MAX_PIECES: usize = 1024;
pub const MAX_JOINED: usize = 1 << 20;
pub const MAX_INFLATED: usize = 8 << 20;
/// Items in one diff.
pub const MAX_PARTS: usize = 4096;
/// So many unusable instructions one after the other end the session.
pub const MAX_BROKEN: u32 = 10;

/// Older screens kept, and what all of them may take together.
pub const MAX_FRAMES: usize = 8;
pub const MAX_FRAME_BYTES: usize = 16 << 20;
/// Combining characters on one cell.
pub const MAX_MARKS: usize = 8;
pub const MAX_TITLE: usize = 1024;
pub const MAX_CLIPBOARD: usize = 1 << 20;

/// Input the server hasn't confirmed: bytes and states.
pub const MAX_UNCONFIRMED: usize = 64 * 1024;
pub const MAX_INPUT_STATES: usize = 32;

/// Buffers larger than this are given back after use.
pub(crate) const KEEP_BUFFER: usize = 256 * 1024;
