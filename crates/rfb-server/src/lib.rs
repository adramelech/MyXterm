//! MyXterm's RFB (VNC) server core, sans-IO (SRV-102).
//!
//! A guest's bytes go in, typed messages come out; the screen's picture goes in, bytes for the guest come out. There is
//! no socket, no clock and no thread here.
//!
//! - [`handshake`]: the sign-in, up to the question to the person at the screen and the screen's size.
//! - [`reader`]: what a guest says. Reads its bytes once it is in.
//! - [`pixels`]: the pixel format a guest asked for.
//! - [`guest`]: what one guest still has to get, and its next update, piece by piece.
//! - [`encode`]: Raw, Hextile and ZRLE.
//!
//! A guest is a stranger. Every number is checked before it is used, every message has a fixed length or a limit, one
//! that this server didn't offer ends the connection, and nothing is kept that grows with what a guest sends. Arithmetic
//! is checked in the source (`clippy::arithmetic_side_effects`), as in `myxterm-rfb`.

#![forbid(unsafe_code)]
#![deny(clippy::arithmetic_side_effects)]

pub mod encode;
pub mod guest;
pub mod handshake;
pub mod pixels;
pub mod reader;

pub use guest::{Guest, Scene};
pub use handshake::{Handshake, Offer, Refused, Step};
pub use pixels::{BadFormat, Format};
pub use reader::{Fed, FromGuest, ReadError, Reader, Request, Wants};
