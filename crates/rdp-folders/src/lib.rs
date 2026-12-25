//! Folders of this computer shared with a remote desktop (PROTO-107, docs/design/RDP_FOLDERS_GATEWAY.md).
//!
//! The remote computer is untrusted and sends file requests; the RDP helper translates them and is untrusted too. This
//! crate decides and does the file work, in the app's process:
//!
//! - [`names`]: what a path from the server may look like, and which local names are shown to it at all;
//! - [`places`]: whether a chosen folder is a whole disk, a home folder or a place with secrets;
//! - [`fs`]: file access that starts at the shared folder's open handle and follows no link;
//! - [`service`]: requests in, answers out: one worker per folder, the read-only gate, limits, deadlines;
//! - [`approvals`]: what the person agreed to share before, kept on this computer.
//!
//! No GPUI types and no UI text here.

#![forbid(unsafe_code)]

pub mod approvals;
pub mod fs;
pub mod names;
pub mod places;
pub mod service;

/// Whether folders can be shared from a Windows computer. The one switch for it: `false` hides them in the session editor
/// and opens none (review R2 M1, if the tests turn out red on Windows).
pub const ON_WINDOWS: bool = true;
/// Whether folders can be shared from this computer.
pub const SUPPORTED: bool = ON_WINDOWS || !cfg!(windows);

pub use places::{Env, Place};
pub use service::{Changes, Folders, OpenFailure, Opened, Spec, open_all};
