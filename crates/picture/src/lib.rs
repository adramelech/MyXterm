//! The picture of a shared screen (SRV-102), between what captures it and what sends it.
//!
//! - [`View`]: somebody's pixels, borrowed. 4 bytes each: blue, green, red, and one that means nothing.
//! - [`Board`]: our copy of the screen. [`Board::take`] compares a new picture with it, tile by tile, and copies only
//!   what differs.
//! - [`Damage`]: which tiles differ, one bit each.
//! - [`Pointer`]: the mouse pointer, kept apart from the screen and drawn over a tile when it is sent.
//!
//! Every size is checked when a thing is made; after that a rectangle outside the screen is cut, never an error.

#![forbid(unsafe_code)]
#![deny(clippy::arithmetic_side_effects)]

mod board;
mod damage;
mod pointer;
mod rect;

pub use board::{Board, View};
pub use damage::Damage;
pub use pointer::{MAX_POINTER, Placed, Pointer};
pub use rect::{Move, Rect};

/// The side of a tile, in pixels: ZRLE's own.
pub const TILE: u16 = 64;
/// The longest side of a picture and the most pixels: what MyXterm's own VNC client takes.
pub const MAX_SIDE: u16 = 8192;
pub const MAX_PIXELS: u32 = 8192 * 4320;

/// Whether a picture may have this size.
pub fn size_ok(width: u16, height: u16) -> bool {
    width > 0
        && height > 0
        && width <= MAX_SIDE
        && height <= MAX_SIDE
        && u32::from(width).saturating_mul(u32::from(height)) <= MAX_PIXELS
}
