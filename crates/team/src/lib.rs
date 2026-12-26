//! Sessions a team shares as small signed TOML files in a folder it owns (TEAM-001).
//!
//! Everything read from the folder is untrusted. No interface types and no clock: the caller gives the time.
//!
//! - [`canon`]: the one form of a file's content that is signed.
//! - [`keys`]: Ed25519 keys and signatures.
//! - [`list`]: the team's people, as a chain of lists that only owners extend.
//! - [`session`]: one session's file and the few fields that are shared.
//! - [`lines`]: what people send each other by chat: the invitation and "I want to edit".
//! - [`folder`]: the storage, reached through an open handle.
//! - [`state`]: what this computer remembers of its teams.
//! - [`look`]: reads the folder.
//! - [`plan`]: what comes in by itself, what waits for the person and why, and what an answer does.
//! - [`publish`]: everything that writes into the folder.

#![forbid(unsafe_code)]

pub mod canon;
pub mod folder;
pub mod keys;
pub mod lines;
pub mod list;
pub mod look;
pub mod plan;
pub mod publish;
pub mod session;
pub mod state;

use sha2::Digest as _;

/// SHA-256 as hex.
pub(crate) fn sha(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(64);
    for b in sha2::Sha256::digest(bytes) {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Random hex digits, two per byte.
pub fn random_hex<const N: usize>() -> Result<String, String> {
    use std::fmt::Write as _;
    let mut b = [0u8; N];
    getrandom::fill(&mut b).map_err(|e| e.to_string())?;
    let mut out = String::with_capacity(2 * N);
    for b in b {
        let _ = write!(out, "{b:02x}");
    }
    Ok(out)
}

/// `n` lower-case hex digits.
pub(crate) fn is_hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A name for people: not empty, at most `max` characters, nothing in it that hides or turns the text around it.
pub(crate) fn plain_name(s: &str, max: usize) -> bool {
    use myxterm_sync::names::{hidden, turns};
    !s.trim().is_empty()
        && s.trim() == s
        && s.chars().count() <= max
        && !s.chars().any(|c| c.is_control() || turns(c) || hidden(c))
}
