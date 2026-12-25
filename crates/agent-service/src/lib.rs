//! The headless agent service of MyXterm (MCP-001, ADR-0016): owner lock, endpoint listener with peer checks, the
//! request lifecycle with human approvals, agent SSH connections built from grant pins, and audit writing.
//!
//! It resolves no profiles (the app hands it live profiles from its one resolver) and has no UI: it talks to the app
//! through [`service::Event`]s and [`service::Service::decide`].

#![forbid(unsafe_code)]

// The shared test helpers (tests/common) name this crate by its package name; the Windows unit tests in `server`
// include them.
#[cfg(all(test, windows))]
extern crate self as myxterm_agent_service;

pub mod connect;
pub mod exec;
pub mod lock;
pub mod script_file;
#[cfg(any(unix, windows))]
pub mod server;
pub mod service;

pub use service::{
    ApprovalCard, CardFile, CardKey, CardRelease, CheckedFile, Compared, Config, DecideError,
    Event, FileCheck, LiveProfile, PauseReason, Profiles, Review, ReviewChanged, Service,
    ServiceStatus, UserDecision,
};
