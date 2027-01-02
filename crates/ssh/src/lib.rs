//! MyXterm native SSH client engine (M06, ADR-0004), built on `russh`.
//!
//! ```text
//! connect(ConnectConfig, Arc<impl Broker>) -> Connection
//!   ├─ each hop (jumps nearest-first, then target): TCP (or direct-tcpip through the previous hop)
//!   │    → key exchange → host key checked against known_hosts → auth: agent → key files → password → kbd-interactive
//!   └─ Connection: open_shell(Pty) · open_shell_x11 · exec(argv) · exec_output · open_sftp / open_sftp_stream · forward_local
//! ```
//!
//! Security policy (ENGINEERING_RULES §5, VAULT_SESSION_EDITOR_R1):
//! - **Host keys:** `Known` connects; `Unknown` asks the broker (connect once; persisting is the separate
//!   [`KnownHosts::add`]); `Changed` and `@revoked` are always refused, before any credential is sent. Every jump hop is
//!   verified the same way.
//! - **Host certificates** are asked for only when an `@cert-authority` line covers the host, and trusted only when every
//!   check passes. A covered host without a good one is a question that warns, never an ordinary first use (SSH-006).
//! - **Secrets** come only from [`Broker::prompt`], labelled with the hop. Each kind is asked at most once per hop unless
//!   the broker opts into a retry; a rejected password is never re-sent; Cancel aborts with nothing sent.
//! - **No `~/.ssh/config`** is read and nothing is written implicitly. Legacy algorithms (SHA-1 `ssh-rsa` host keys,
//!   SHA-1 KEX, CBC) are off.
//! - **Bounded**: per-channel message queues, keyboard-interactive rounds, banner and server-text sizes, agent identities,
//!   forwarded connections, file sizes.
//! - **Server-opened channels** are refused on every hop unless asked for: only `x11`, on the target, while the shell
//!   that requested X11 forwarding lives ([`x11`]).
//! - **Cleanup**: dropping a [`ForwardHandle`] stops its listener and connections; dropping a [`Connection`] stops its
//!   forwards and disconnects every hop.
//!
//! The crate is transport-only: no UI, no vault. The broker is the seam to both.

#![forbid(unsafe_code)]

pub mod agent_forward;
mod broker;
mod certs;
mod channel;
mod client;
mod config;
mod connection;
pub mod deploy;
mod error;
mod forward;
pub mod keys;
mod known_hosts;
pub mod nsssh;
mod paths;
pub mod proxy;
pub mod timeline;
pub mod x11;

pub use broker::{
    Answer, AuthOutcome, Broker, ConnectPhase, HopLabel, HostKeyStatus, KbdPrompt, KeyFileProblem,
    MAX_ATTEMPTS, MAX_KBD_PROMPTS, Notice, Prompt, PromptKind, PromptKindTag, Secret, Unverified,
};
pub use certs::{
    AuthorityGap, CertDoubt, CertFileProblem, CertProblem, CertSummary, CertifiedHold,
    HostCertificate, HostsLine, UserCertificate, utc_minute,
};
/// The receive window every channel grants its peer (consumer-driven, ADR-0004 point 5).
pub use channel::WINDOW as CHANNEL_WINDOW;
pub use channel::{
    ChannelCloseReason, ChannelEvent, ChannelReader, ChannelStream, ChannelWriter, Exec,
    ExecOutput, Pty, Shell, shell_quote,
};
pub use client::{
    AgentKey, AgentListing, HopInfo, IMPLICIT_MAC, Negotiated, TransportEnd, agent_identities,
};
pub use config::{
    AgentConnectSpec, AgentSource, AuthMethods, ConnectConfig, HopConfig, Keepalive,
    LegacyAlgorithms, ReplacedHost, SIGN_IN_TIMEOUT,
};
pub use connection::{Connection, ExecFailure, MAX_COMMAND, SftpStream, connect, connect_recorded};
pub use error::{Error, ErrorKind, Result};
pub use forward::{
    Announce, Arrival, DynamicForward, ForwardHandle, LocalForward, May, REMOTE_CANCEL_TIMEOUT,
    RemoteForward, RemoteForwardHandle, Visitors, ask_before_arrivals,
};
pub use known_hosts::{
    AddOutcome, BroughtOver, HostKey, HostKeyCheck, HostKeyPin, HostsView, KnownHostLine,
    KnownHosts, KnownHostsFile, LineRef, ReplaceError, ReplaceLine, ReplaceOutcome, ReplacePlan,
    ReplaceRefusal, SkippedLine, key_blob_fingerprint, lookup_name, names_of_key, remove_lines,
};
pub use paths::{default_identity_files, default_known_hosts, default_ssh_dir};
pub use proxy::{Proxy, ProxyAuth, ProxyKind, ProxyServer};
/// Re-exported so callers of [`Connection::open_sftp`] need no direct russh-sftp dependency (the one russh-family type in
/// the API until our own SFTP engine lands).
pub use russh_sftp::client::SftpSession;
pub use x11::{X11Forwarding, X11Mode, X11Outcome, X11Status, X11Why, XDisplay};
