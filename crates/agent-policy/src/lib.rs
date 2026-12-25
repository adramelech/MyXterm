//! Policy core of the built-in MCP server for AI agents (MCP-001, `docs/design/MCP_SERVER.md`, ADR-0016).
//!
//! The agent is a program running as the user (design 2): it can write every file MyXterm keeps. So:
//! - nothing that loosens approval is read from disk: grants ([`grants`]) carry scope, pins and expiry only; repeat
//!   windows, pauses and brakes ([`approval`]) live in memory and start empty at every app start;
//! - the class rules ([`rules`]) are code: PROD is never grantable in v1, whatever a file says;
//! - what goes to the agent is sanitised ([`text`]) and capped after sanitising ([`capture`]); a known secret in a
//!   command or its output withholds the result ([`tripwire`]);
//! - every request, decision and result is in a hash-chained audit log written before the action ([`audit`]); it
//!   detects accidents, not an agent rewriting it.
//!
//! Synchronous, no UI, no network. Every time rule takes `now` as an argument: no timers.

#![forbid(unsafe_code)]

pub mod approval;
pub mod audit;
pub mod capture;
pub mod grants;
pub mod rules;
pub mod script;
pub mod text;
pub mod tripwire;

pub use myxterm_sessions::{EnvClass, LabelState, agent_class};
