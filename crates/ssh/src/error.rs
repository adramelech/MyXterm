use crate::broker::HopLabel;
use crate::known_hosts::HostKey;
use std::time::Duration;

/// Connection and channel errors. Messages never contain secrets; they name the hop so a failure at hop N is attributable.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid configuration: {0}")]
    Config(String),

    #[error("{hop}: could not read known_hosts: {source}")]
    KnownHosts {
        hop: Box<HopLabel>,
        #[source]
        source: std::io::Error,
    },

    #[error("{hop}: {phase} timed out after {timeout:?}")]
    Timeout {
        hop: Box<HopLabel>,
        phase: &'static str,
        timeout: Duration,
    },

    #[error("{hop}: network: {source}")]
    Network {
        hop: Box<HopLabel>,
        #[source]
        source: std::io::Error,
    },

    /// The host key differs from the recorded one. Always refused; nothing was sent.
    #[error(
        "{hop}: HOST KEY CHANGED (expected {expected}, server presented {got}, known_hosts line {line}). Not connecting.{}",
        certificate_note(.certificate)
    )]
    HostKeyChanged {
        hop: Box<HopLabel>,
        expected: String,
        /// Type of the recorded key (`ssh-ed25519`).
        algorithm: String,
        got: String,
        line: usize,
        /// The key the server presented: what [`crate::KnownHosts::replace`] may record after the user confirmed it.
        /// `None` in pinned mode (AI agents, run-on): there is no way from there to a replace (HOST_KEY_REPLACE_R1 M2).
        presented: Option<Box<HostKey>>,
        /// The server presented a certificate for this key, and it doesn't count: why.
        certificate: Option<Box<crate::CertProblem>>,
    },

    /// Pinned mode: the server presented a key other than the pinned one. Not connecting; nothing was sent.
    #[error(
        "{hop}: the host key does not match the pinned key (pinned {expected}, server presented {got}). Not connecting."
    )]
    HostKeyPinMismatch {
        hop: Box<HopLabel>,
        expected: String,
        got: String,
    },

    #[error("{hop}: host key {fingerprint} is marked @revoked. Not connecting.")]
    HostKeyRevoked {
        hop: Box<HopLabel>,
        fingerprint: String,
    },

    /// A certificate that was presented can't be built on: of the authority known_hosts names, with a signature that is
    /// wrong or can't be checked here, or one nobody asked for. Never a question.
    #[error("{hop}: host key {fingerprint} can't be verified: {reason}. Not connecting.")]
    HostKeyUnsupported {
        hop: Box<HopLabel>,
        fingerprint: String,
        reason: String,
    },

    /// Host certificates were asked for (an `@cert-authority` line covers the host) and what the server sent as its host key
    /// could not be read, as a certificate or a plain key: an encoding this build doesn't take. Never tried again without certificates by itself (R1 M5).
    #[error(
        "{hop}: what the server sent as its host key or certificate can't be read by this version of MyXterm ({reason}). Not connecting."
    )]
    HostCertificateUnreadable { hop: Box<HopLabel>, reason: String },

    /// The server presented a user's certificate as its host certificate. russh refuses it by itself, before anybody is
    /// asked (GHSA-x27v-4rm5-89m6).
    #[error(
        "{hop}: the certificate the server presented isn't one for hosts, so it proves nothing about this server. Not connecting."
    )]
    HostCertificateWrongType { hop: Box<HopLabel> },

    /// A known_hosts entry for this host can't be read (unsupported key type, broken line), so the presented key can't be
    /// compared with it. Treated like Changed: the host is pinned, this is not a first use.
    #[error(
        "{hop}: known_hosts line {line} pins this host but can't be read ({reason}); server presented {got}. Not connecting."
    )]
    HostKeyUnverifiable {
        hop: Box<HopLabel>,
        got: String,
        line: usize,
        reason: String,
    },

    /// The host key is unknown and the broker did not accept it.
    #[error("{hop}: unknown host key {fingerprint} was not accepted")]
    HostKeyNotAccepted {
        hop: Box<HopLabel>,
        fingerprint: String,
    },

    #[error("{hop}: cancelled")]
    Cancelled { hop: Box<HopLabel> },

    /// Unattended (automatic reconnect), the SSH agent held a signature past the limit: it is asking someone for a
    /// confirmation or a touch. The sign-in stopped there (issue #327, Fable recheck R2).
    #[error("{hop}: the SSH agent asks for a confirmation; not used without you")]
    AgentWaiting { hop: Box<HopLabel> },

    #[error("{hop}: wrong passphrase for {path}")]
    WrongPassphrase { hop: Box<HopLabel>, path: String },

    #[error(
        "{hop}: authentication failed (tried: {tried}; server accepts: {remaining}){certificates}"
    )]
    AuthFailed {
        hop: Box<HopLabel>,
        tried: String,
        remaining: String,
        /// `". The server refused the certificate …"` for each one it refused, else empty.
        certificates: String,
    },

    #[error("{hop}: jump channel to {to} refused: {reason}")]
    JumpRefused {
        hop: Box<HopLabel>,
        to: String,
        reason: String,
    },

    /// The proxy (SOCKS5, HTTP CONNECT or ProxyCommand) in front of the first hop failed. Never contains a credential.
    #[error("{hop}: proxy {proxy}: {message}")]
    Proxy {
        hop: Box<HopLabel>,
        proxy: String,
        message: String,
    },

    /// russh's error, as text (its types are not part of this crate's API: F21).
    #[error("{hop}: ssh protocol: {message}")]
    Protocol { hop: Box<HopLabel>, message: String },

    #[error("channel: {0}")]
    Channel(String),

    /// The channel or the transport went away before the server answered this request.
    #[error("channel: closed before the {0} reply")]
    ClosedBeforeReply(&'static str),

    #[error("channel: no reply to the {what} request within {timeout:?}")]
    NoReply {
        what: &'static str,
        timeout: Duration,
    },

    /// The server didn't open a new session channel on a working connection: refused (OpenSSH `MaxSessions`, policy)
    /// or no answer in time. Unlike [`Error::Channel`], nothing ran on the channel, so another connection may work.
    #[error("the server didn't open another channel: {0}")]
    ChannelOpen(String),

    #[error("the server refused the {0} request")]
    RequestRefused(&'static str),

    #[error("SFTP unavailable: {0}")]
    SftpUnavailable(String),

    #[error("port forward: {0}")]
    Forward(String),

    /// A forward's local listener could not bind (issue #335): the OS's kind, so the app can say it in its own words.
    #[error("port forward: bind {addr}: {detail}")]
    ForwardBind {
        addr: std::net::SocketAddr,
        kind: std::io::ErrorKind,
        detail: String,
    },

    #[error("connection closed")]
    Closed,
}

/// The coarse kind of an [`Error`] (SSH-002), typed: code decides on the kind, never on its text (APP-111 review M9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    Config,
    Network,
    HostKey,
    Cancelled,
    Auth,
    Protocol,
    Channel,
}

impl ErrorKind {
    /// The kind's stable ASCII name for logs and diagnostics: network, host-key, auth, protocol, cancelled, config,
    /// channel.
    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorKind::Config => "config",
            ErrorKind::Network => "network",
            ErrorKind::HostKey => "host-key",
            ErrorKind::Cancelled => "cancelled",
            ErrorKind::Auth => "auth",
            ErrorKind::Protocol => "protocol",
            ErrorKind::Channel => "channel",
        }
    }
}

/// The end of the "changed" text when the presented key came in a certificate that doesn't count.
fn certificate_note(problem: &Option<Box<crate::CertProblem>>) -> String {
    match problem {
        Some(p) => {
            format!(" The server presented a certificate for that key, which doesn't count: {p}.")
        }
        None => String::new(),
    }
}

impl Error {
    /// The kind of this error.
    pub fn kind(&self) -> ErrorKind {
        match self {
            Error::Config(_) | Error::KnownHosts { .. } => ErrorKind::Config,
            Error::Timeout { .. }
            | Error::Network { .. }
            | Error::JumpRefused { .. }
            | Error::Proxy { .. } => ErrorKind::Network,
            Error::HostKeyChanged { .. }
            | Error::HostKeyPinMismatch { .. }
            | Error::HostKeyRevoked { .. }
            | Error::HostKeyUnsupported { .. }
            | Error::HostCertificateUnreadable { .. }
            | Error::HostCertificateWrongType { .. }
            | Error::HostKeyUnverifiable { .. }
            | Error::HostKeyNotAccepted { .. } => ErrorKind::HostKey,
            Error::Cancelled { .. } | Error::AgentWaiting { .. } => ErrorKind::Cancelled,
            Error::WrongPassphrase { .. } | Error::AuthFailed { .. } => ErrorKind::Auth,
            Error::Protocol { .. } => ErrorKind::Protocol,
            Error::Channel(_)
            | Error::ClosedBeforeReply(_)
            | Error::NoReply { .. }
            | Error::ChannelOpen(_)
            | Error::RequestRefused(_)
            | Error::SftpUnavailable(_)
            | Error::Forward(_)
            | Error::ForwardBind { .. }
            | Error::Closed => ErrorKind::Channel,
        }
    }

    /// Never reached a server (issue #327, Fable code review 4): the name didn't resolve, the TCP connection to the
    /// first hop failed or timed out. A key exchange or sign-in that timed out, a refused jump channel and every
    /// proxy error are not: something answered, and trying again would sign in again.
    pub fn unreachable(&self) -> bool {
        matches!(
            self,
            Error::Network { .. }
                | Error::Timeout {
                    phase: "TCP connect" | "name lookup",
                    ..
                }
        )
    }

    /// A coarse category for diagnostics (SSH-002): [`ErrorKind::as_str`] of [`Error::kind`].
    pub fn category(&self) -> &'static str {
        self.kind().as_str()
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
