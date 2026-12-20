//! The MCP side of the built-in server for AI agents (MCP-001, `docs/design/MCP_SERVER.md`, ADR-0016).
//!
//! - [`bridge`]: `myxterm mcp --client <id>`, MCP over stdio, forwarding tool calls to the running app;
//! - [`tools`]: the v1 tool schemas (constants) and argument validation;
//! - [`wire`]: the bridge ↔ app frames and the tool results;
//! - [`handshake`]: the Windows server authentication (HMAC over a bound transcript);
//! - [`endpoint`]: where the endpoint is, and the Unix control-directory checks;
//! - `unix` / `windows`: the bridge's connector to the app's Unix socket or named pipe.
//!
//! No policy lives here: the app checks every call against grants, classes and approvals.

#![forbid(unsafe_code)]

pub mod bridge;
pub mod endpoint;
pub mod handshake;
pub mod tools;
#[cfg(unix)]
pub mod unix;
#[cfg(windows)]
pub mod windows;
pub mod wire;
