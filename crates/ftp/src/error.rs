//! Errors. No variant carries a password or account string (m1): command arguments are never copied into an
//! error, and the reply to `PASS`/`ACCT` is scrubbed of the secret before it is kept.

use crate::reply::ReplyText;
use crate::tls::{CertInfo, fingerprint_hex};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("network error: {0}")]
    Io(#[from] std::io::Error),
    #[error("timed out {0}")]
    Timeout(&'static str),
    #[error("could not connect to {0}")]
    Connect(String),
    #[error("the server's reply is not valid FTP: {0}")]
    Protocol(&'static str),
    #[error("the server sent a line longer than {} bytes", crate::reply::MAX_LINE)]
    LineTooLong,
    #[error(
        "the server's reply has more than {} lines",
        crate::reply::MAX_REPLY_LINES
    )]
    ReplyTooLong,
    #[error("refused to send {verb}: the argument {reason}")]
    UnsafeArgument {
        verb: &'static str,
        reason: &'static str,
    },
    #[error("remote paths must be absolute (start with /)")]
    RelativePath,
    #[error("{verb} failed: {reply}")]
    Rejected {
        verb: &'static str,
        reply: ReplyText,
    },
    #[error("login failed: {0}")]
    LoginFailed(ReplyText),
    #[error(
        "the server refused AUTH TLS ({0}); the connection was closed before the password was sent. \
         MyXterm never falls back to unencrypted FTP"
    )]
    TlsRefused(ReplyText),
    #[error(
        "the server refused protected data connections ({0}); files would cross the network unencrypted, \
         so the connection was closed"
    )]
    ProtRefused(ReplyText),
    #[error("TLS: {0}")]
    Tls(String),
    /// The handshake ended without a certificate being refused (often: no TLS version or cipher in common).
    #[error("TLS: {0}")]
    TlsHandshake(String),
    #[error("the server's certificate is not trusted: {}", .0.error)]
    UntrustedCertificate(Box<CertInfo>),
    #[error(
        "the server's certificate changed since it was trusted (pinned SHA-256 {}, presented {})",
        fingerprint_hex(pinned), fingerprint_hex(&presented.sha256)
    )]
    CertificateChanged {
        pinned: [u8; 32],
        presented: Box<CertInfo>,
    },
    #[error("the data connection presented a different certificate than the control connection")]
    DataCertMismatch,
    #[error("the server offers no IPv6 passive mode (EPSV refused: {0})")]
    EpsvRequired(ReplyText),
    #[error("unexpected reply to {verb}: {reply}")]
    Unexpected {
        verb: &'static str,
        reply: ReplyText,
    },
    #[error("the server does not support {0}")]
    Unsupported(&'static str),
    #[error("the transfer was stopped")]
    Stopped,
    #[error("a previous operation on this connection was interrupted; reconnect")]
    Poisoned,
}

impl Error {
    /// True when the control connection's state is unknown after this error, so the session must not be reused.
    /// A server's refusal (`Rejected`) or a locally refused argument leaves it usable.
    pub fn breaks_session(&self) -> bool {
        !matches!(
            self,
            Error::UnsafeArgument { .. }
                | Error::RelativePath
                | Error::Rejected { .. }
                | Error::Unsupported(_)
                // `retr_until` made sure the control connection answers in step before it says this.
                | Error::Stopped
        )
    }
}
