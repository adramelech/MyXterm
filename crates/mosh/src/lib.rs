//! The protocol of the Mosh-compatible client (PROTO-112, ADR-0022): datagrams, the input we typed, the screens the
//! server sends. No sockets, no clock, no threads, no terminal: the caller brings packets and the time.
//!
//! Every fact about the wire was seen on real servers (1.3.2 and 1.4.0) and stands in
//! `docs/design/MOSH_WIRE_OBSERVED.md`; comments name its section as "W 4". The words for the numbers are ours. No
//! source or message file of another Mosh program was used.
//!
//! Security: everything from the network is untrusted, also after its tag was right (the host may be hostile). Every
//! size is bounded ([`limits`]), a wrong tag leaves no text behind, a nonce can't be used twice ([`seal`]), and no byte
//! from the network reaches the ordinary terminal parser: [`screen`] knows a closed list of sequences.

#![forbid(unsafe_code)]

mod client;
mod datagram;
mod frames;
mod inflate;
mod input;
mod key;
pub mod limits;
mod pieces;
mod rtt;
pub mod screen;
mod seal;
pub mod start;
mod wire;

#[cfg(any(test, feature = "fake-server"))]
pub mod fake;
#[cfg(any(test, feature = "fake-server"))]
pub mod inside;

pub use client::{Client, Counters, End, Event, Health, Millis, Received, SILENT, Taken};
pub use key::{BadKey, SessionKey};
pub use seal::Datagram;

/// Whether the server's side is built in. It must be `false` in everything we ship: the program asserts it.
pub const FAKE_SERVER: bool = cfg!(feature = "fake-server");
