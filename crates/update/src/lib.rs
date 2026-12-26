//! MyXterm update system (UPD-001 checker, UPD-002 installer). Design: `docs/architecture/UPDATE_SYSTEM.md`.
//!
//! Everything that decides is pure and tested here; the desktop app only wires timers, threads and UI to it:
//! - [`metadata`]: the `latest.json` schema and strict, bounded parsing (≤ 64 KB, plain-text notes).
//! - [`keys`] + [`verify`]: minisign signatures under a two-key model (release key, offline root key that alone may
//!   rotate the release key), freshness (expired metadata, clock behind the signing date).
//! - [`version`]: SemVer precedence; never a downgrade.
//! - [`target`]: which artifact and which install method fit this copy (compile-time package marker, then the
//!   install location).
//! - [`schedule`]: consent, frequency, the 1 h floor, backoff 1 h → 6 h → 24 h, manual checks ≤ 1/min. A
//!   [`schedule::Permit`] is the only way to reach the network module, and only the schedule makes one.
//! - [`decision`]: Update now / Skip this version / Remind me later, with the security limits.
//! - [`state`]: the persisted state file.
//! - [`download`]: resume offsets and SHA-256 verification of downloaded files.
//! - [`swap`]: a journaled, crash-safe file swap (kill at any point leaves a complete install).
//! - [`boot`]: "started" tracking, two failed starts → rollback with the session-store snapshot, 14-day revert.
//! - [`source`]: where metadata comes from (policy mirror → GitHub → myxterm.org; a mirror never falls back).
//! - `net` and `check` (feature `checker`, compiled out for Flatpak): one HTTPS client and the check itself.

#![forbid(unsafe_code)]

pub mod boot;
pub mod decision;
pub mod download;
pub mod keys;
pub mod metadata;
pub mod policy;
pub mod proxy;
pub mod schedule;
pub mod source;
pub mod state;
pub mod swap;
pub mod target;
pub mod url;
pub mod verify;
pub mod version;
pub mod xserver;

#[cfg(feature = "checker")]
pub mod check;
#[cfg(feature = "checker")]
pub mod net;
#[cfg(all(test, feature = "checker"))]
mod testserver;

/// Upper bound for `latest.json` (UPDATE_SYSTEM.md "Metadata ≤ 64 KB").
pub const METADATA_MAX: usize = 64 * 1024;
/// Upper bound for a detached minisign signature file.
pub const SIGNATURE_MAX: usize = 4 * 1024;

/// Whole seconds since the Unix epoch (the unit of every persisted time in this crate).
pub type Secs = i64;

/// Wall-clock now, in [`Secs`].
pub fn now_secs() -> Secs {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Whether this build carries the network checker (false in Flatpak builds).
pub const fn has_checker() -> bool {
    cfg!(feature = "checker")
}
