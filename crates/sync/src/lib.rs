//! Encrypted sync through a folder the user owns (SYNC-001, ADR-0019).
//!
//! Every computer writes **one** encrypted file, its whole view of the synced items, and reads the files of the others. Any
//! file may be missing, late, repeated or hostile. No interface types and no clock: the caller gives the time.
//!
//! - [`item`]: what is synced, field by field (an allow list), and the hash of it.
//! - [`names`]: comparing names the way a person confuses them.
//! - [`record`]: version vectors and records; the content of a file.
//! - [`seal`]: encryption (`myxterm-vault-format`) and the passphrase.
//! - [`state`]: what this computer remembers, the intent of a change on its way, the way back.
//! - [`plan`]: merge, and what waits until a person has seen it.
//! - [`folder`]: the storage.
//! - [`pictures`]: the user's own icons, one sealed file each.
//! - [`engine`]: one pass, in the order that survives a crash at any step.

#![forbid(unsafe_code)]

pub mod engine;
pub mod folder;
pub mod item;
pub mod names;
pub mod pictures;
pub mod plan;
pub mod record;
pub mod seal;
pub mod state;

/// A new random id: 16 hex digits.
pub(crate) fn random_id() -> Result<String, String> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| e.to_string())?;
    Ok(format!("{:016x}", u64::from_be_bytes(b)))
}

/// SHA-256 as hex.
pub(crate) fn sha(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    use std::fmt::Write as _;
    let mut out = String::with_capacity(64);
    for b in sha2::Sha256::digest(bytes) {
        let _ = write!(out, "{b:02x}");
    }
    out
}
