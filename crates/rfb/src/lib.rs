//! MyXterm's RFB (VNC) client core, sans-IO (PROTO-004, ADR-0014).
//!
//! Bytes from the server go in, bytes for the server and typed steps come out. There is no socket, no clock and no
//! thread here: the VNC helper process (`engines/vnc-engine`) owns the connection, the TLS upgrade and the deadlines;
//! the app never links this crate (it never parses server bytes). That keeps the parser testable at every split of
//! the input and fuzzable without a network.
//!
//! - [`handshake`]: version, security-type choice by the client's policy (never the server's order), VNC
//!   authentication, VeNCrypt X.509 negotiation up to the TLS switch, SecurityResult, ClientInit and ServerInit.
//! - [`vncauth`]: the DES challenge response.
//! - [`appledh`]: Apple's sign-in with a Mac account.
//! - [`messages`]: client messages (SetPixelFormat, SetEncodings, update requests, keys, pointer).
//! - [`update`]: server messages after the handshake, decoded into a caller-owned canvas (Raw, CopyRect, RRE,
//!   Hextile, ZRLE, Tight, DesktopSize, LastRect).
//! - [`clipboard`]: the clipboard messages, plain and extended.
//!
//! Arithmetic on server-controlled numbers is checked in the source (`clippy::arithmetic_side_effects` is denied),
//! not left to an `overflow-checks` profile key that a different workspace root would silently drop (VNC-ARCH-R2 M10).

#![forbid(unsafe_code)]
#![deny(clippy::arithmetic_side_effects)]

pub mod appledh;
pub mod clipboard;
pub mod handshake;
pub mod messages;
pub mod update;
pub mod vncauth;

pub use handshake::{
    AllowedSet, Choice, Error, Handshake, Offered, Outbound, Outer, PasswordKind, PixelFormat,
    Policy, Secret, ServerInit, Stage, Step, Subtypes, Version,
};
