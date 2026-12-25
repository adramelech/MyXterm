//! The Windows endpoint of the built-in server for AI agents (MCP-001, `docs/design/MCP_SERVER.md` 5.2, threat T2): a
//! named pipe between the `myxterm mcp` bridge and the running app. `myxterm-open-running` (discussion #464) uses the
//! same pipe, with a name of its own, between a second start of MyXterm (there called the bridge) and the running one.
//!
//! The app side ([`Listener`]):
//! - every instance is created with a security descriptor whose owner is the current user, whose DACL has one entry,
//!   granting the current user (protected, so nothing is inherited), and whose integrity label is Medium with no read
//!   or write up; the app reads it back after creating each instance and refuses an instance that is not its own;
//! - the first instance uses `FILE_FLAG_FIRST_PIPE_INSTANCE`, so a name another process holds is refused rather than
//!   joined; an instance is always kept open while serving, so the name never lapses for another account to take;
//! - `PIPE_REJECT_REMOTE_CLIENTS`: nothing reaches it from the network;
//! - every client's user is read from its impersonation token (after its first frame, as Windows requires) and must be
//!   the current user ([`Control::client_user_sid`]).
//!
//! The bridge side ([`connect`]):
//! - opens with `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`, so an endpoint that is not the app can identify
//!   the bridge's user but never act as it;
//! - refuses a pipe whose owner is not the current user (only a process of this user, or an administrator, can create
//!   such an object), whose DACL lets anyone else in, or that is labelled below Medium (a sandboxed process of this
//!   user), and, as a hint only (process ids are reused), a server process that runs as another user.
//!
//! Both: overlapped I/O, so a read or write never outlives its deadline or a [`Control::shutdown`]; a write error
//! always means the last byte did not reach the pipe ([`contract`]).

#![cfg_attr(not(windows), forbid(unsafe_code))]
#![cfg_attr(windows, deny(unsafe_code))]

pub mod contract;
#[cfg(windows)]
mod win;

#[cfg(windows)]
pub use win::{
    Ace, Control, Listener, MEDIUM_INTEGRITY, PipeSecurity, Reader, Stopper, Stream, Writer,
    attach_parent_console, client_went_away, connect, current_session_id, current_user_sid,
};
