//! Sound from a remote desktop (PROTO-107, `docs/design/RDP_SOUND.md`): everything between the protocol channel and the
//! sound device.
//!
//! ```text
//! network thread:  Player::negotiated / Player::wave ──► Ring (bounded, never waits, drops the oldest)
//! device callback:                       Feed::render ◄── Ring (no lock, no allocation)
//! player thread:   opens the device at the first audible wave, closes it after some seconds of silence
//! ```
//!
//! - Everything the server sends is untrusted. Only 16-bit PCM in a few fixed shapes gets past [`choose`]; a wave is
//!   sample values, nothing is parsed from it.
//! - The network side never waits for the device: it writes into the ring and, at most, wakes the player thread.
//! - Idle costs nothing: with nothing to play the device is closed and the player thread blocks without a timeout.
//! - No GPUI, no protocol crate, no processes, no device code: the jitter policy ([`Playout`]) and the device
//!   ([`Output`]) are the caller's.

#![forbid(unsafe_code)]

mod feed;
mod format;
mod player;
mod ring;

pub use feed::{Feed, Playout, Step, fill};
pub use format::{Format, choose};
pub use player::{Lane, Output, Player, Source, Status, Ticket, Timing, Unavailable};
pub use ring::RING_FRAMES;
