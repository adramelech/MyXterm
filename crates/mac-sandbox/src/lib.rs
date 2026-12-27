//! MyXterm in macOS's app sandbox (MAS-001, the Mac App Store edition): what the app does elsewhere with `open`,
//! `osascript` and `trash`, done with the system's own calls, because a sandboxed app starts no such programs.
//!
//! A small crate of its own so that the `unsafe` lives in one reviewed place and the app stays without any.
//! Empty on other systems.

#[cfg(target_os = "macos")]
pub mod grants;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub mod restart;
#[cfg(target_os = "macos")]
pub use mac::*;
