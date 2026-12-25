//! Remote desktops in a tab, the protocol-neutral app side (ADR-0009, ADR-0014).
//!
//! Each remote-desktop session runs its protocol in a helper process (one per tab: `myxterm-rdp-engine` for RDP,
//! later `myxterm-vnc-engine` for VNC). What does not depend on the protocol lives here, so a fix to the
//! supervision or the framing lands once for every protocol:
//!
//! - [`pipe`]: frame layout of the app ↔ helper pipe (`u32 len | u8 tag | payload`), length caps, little-endian
//!   field writer and reader, rect frames cut into strips, a command reader that wipes its scratch buffer.
//! - [`supervisor`]: spawns and supervises one helper (allow-listed environment, stderr to null, job object on
//!   Windows, exit on stdin EOF), bounded input and event queues, "disconnect wins", reaping. Generic over a
//!   protocol's message set ([`supervisor::Protocol`]).
//! - [`relay`]: server bytes relayed through the app for a tunnelled session (credit accounting both ways).
//! - [`side`]: messages of a session that go to a service of their own instead of the UI (the relay, shared folders).
//! - [`framebuffer`]: the app's bounded copy of the remote desktop with damage tracking.
//! - [`fit`]: where the desktop is drawn in the pane and how pane points map to remote pixels.
//! - [`pointer`]: the remote pointer bitmap reduced to one of the cursors the app can show (used by the helper).
//!
//! Each protocol keeps its own message set, its own order check of what the helper says (`Sequence`), its cards
//! and its keyboard mapping: one security state machine per protocol, never a shared one (VNC_TAB_R1 M6).

#![forbid(unsafe_code)]

pub mod fit;
pub mod framebuffer;
pub mod input;
pub mod pipe;
pub mod pointer;
pub mod relay;
pub mod side;
pub mod supervisor;

/// What an engine started by hand (without `--engine`) prints in its one-line refusal, before it exits with the usage
/// code. The app's self-check looks for exactly this (APP-111 review M9: a protocol-like match on text shares one
/// constant instead of two copies of an English sentence). Plain ASCII, never translated: engines have no UI language.
pub const ENGINE_USAGE_MARKER: &str = "is started by MyXterm, not by hand.";

pub use fit::Fit;
pub use framebuffer::{Damage, Framebuffer, Rect};
