//! Errors. No variant carries a key, a token, a signature or a request header: a server's text is escaped, shortened
//! and scrubbed of the credentials before it is kept, and the parts of an S3 error that echo the signed request
//! (`StringToSign`, `CanonicalRequest`) are never read out of it.

use crate::endpoint::Region;
use crate::key::ETag;
use myxterm_tlstrust::{CertInfo, fingerprint_hex};
use std::fmt;

/// A server's error in its own words: code, message and request ID, safe to show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerText {
    pub status: u16,
    /// S3's machine-readable code (`AccessDenied`), or empty.
    pub code: String,
    pub message: String,
    /// For the server's administrator.
    pub request_id: String,
}

impl fmt::Display for ServerText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.code.is_empty(), self.message.is_empty()) {
            (true, _) => write!(f, "HTTP status {}", self.status),
            (false, true) => f.write_str(&self.code),
            (false, false) => write!(f, "{} ({})", self.message, self.code),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    // -- Refused here, nothing was sent.
    #[error("{0}")]
    Config(&'static str),
    #[error("http:// is not encrypted; it has to be chosen explicitly")]
    UnencryptedNotAllowed,
    #[error("the object's name {0}")]
    InvalidKey(&'static str),
    #[error("the file is too large for this server's limits ({0})")]
    TooLarge(&'static str),
    #[error("the source and the target are the same object")]
    SameObject,

    // -- The connection.
    #[error("could not connect to {0}")]
    Connect(String),
    #[error("network error: {0}")]
    Io(String),
    #[error("timed out {0}")]
    Timeout(&'static str),
    #[error("TLS: {0}")]
    Tls(String),
    /// `host` is the name the certificate was checked against (with virtual-host addressing: bucket and server).
    #[error("the certificate of {host} is not trusted: {}", .info.error)]
    UntrustedCertificate { host: String, info: Box<CertInfo> },
    #[error(
        "the certificate of {host} changed since it was trusted (pinned SHA-256 {}, presented {})",
        fingerprint_hex(pinned), fingerprint_hex(&presented.sha256)
    )]
    CertificateChanged {
        host: String,
        port: u16,
        pinned: [u8; 32],
        presented: Box<CertInfo>,
    },

    // -- What the server sent is not a usable answer.
    #[error("the server's answer is not valid S3: {0}")]
    Protocol(&'static str),
    #[error("the server's answer is too large ({0})")]
    ResponseTooLarge(&'static str),
    #[error("the server's XML can't be read: {0}")]
    Xml(&'static str),
    #[error("the download ended early: {got} of {expected} bytes")]
    Truncated { expected: u64, got: u64 },
    #[error("the server redirected the request; MyXterm doesn't follow redirects with a signature")]
    Redirected,

    // -- The server said no.
    #[error("access denied: {0}")]
    AccessDenied(ServerText),
    /// Unknown or disabled key, wrong secret, expired token.
    #[error("the server didn't accept the access key: {0}")]
    SignInRejected(ServerText),
    #[error("this computer's clock and the server's differ too much{}; requests are signed with the time", skew(*.server_ahead))]
    ClockSkew {
        /// Seconds the server is ahead of this computer (negative: behind), if it said its time.
        server_ahead: Option<i64>,
    },
    #[error("the bucket is in another region{}", .hint.as_ref().map(|r| format!(" ({})", r.as_str())).unwrap_or_default())]
    WrongRegion { hint: Option<Region> },
    #[error("there is no such bucket")]
    NoSuchBucket,
    #[error("there is no such object")]
    NotFound,
    #[error("the multipart upload doesn't exist any more")]
    NoSuchUpload,
    #[error("an object with this name exists already")]
    AlreadyExists,
    #[error("the object changed in the meantime")]
    ObjectChanged,
    #[error("the server reports a condition of the request wasn't met")]
    PreconditionFailed,
    #[error("another change to the same object got in the way: {0}")]
    Conflict(ServerText),
    #[error("the server asks to slow down: {0}")]
    SlowDown(ServerText),
    #[error("the bytes the server received are not the bytes that were sent: {0}")]
    ChecksumMismatch(ServerText),
    #[error("this server can't make sure that an existing object isn't replaced")]
    ConditionalWritesUnsupported,
    #[error("the server doesn't support this: {0}")]
    Unsupported(ServerText),
    #[error("the server refused: {0}")]
    Server(ServerText),
    /// An internal error of the server or of a proxy in front of it.
    #[error("the server failed: {0}")]
    ServerFailure(ServerText),

    // -- Data integrity.
    #[error("the source ended after {got} of {expected} bytes")]
    SourceTooShort { expected: u64, got: u64 },
    #[error("the source grew while it was read (it was {expected} bytes)")]
    SourceTooLong { expected: u64 },
    #[error("couldn't read the source: {0}")]
    Source(String),
    #[error("couldn't write the download: {0}")]
    Sink(String),
    #[error("what the server stored doesn't match what was written ({0})")]
    NotConfirmed(&'static str),
    #[error("the downloaded bytes don't match the checksum stored with the object")]
    DownloadChecksumMismatch,
    #[error("a copy would lose the object's {0}")]
    CopyWouldLose(&'static str),
    /// The request was sent but its answer didn't arrive: the write may or may not have happened.
    #[error(
        "the connection failed before the server confirmed; the change may or may not have been made: {0}"
    )]
    OutcomeUnknown(Box<Error>),
    #[error("cancelled")]
    Cancelled,
}

fn skew(ahead: Option<i64>) -> String {
    match ahead {
        Some(s) if s.unsigned_abs() >= 60 => format!(
            " (the server's is {} minutes {})",
            s.unsigned_abs() / 60,
            if s > 0 { "ahead" } else { "behind" }
        ),
        _ => String::new(),
    }
}

impl Error {
    /// The same request may succeed a moment later. Whether it may be *repeated* is the request's own property.
    pub(crate) fn is_transient(&self) -> bool {
        match self {
            Error::Connect(_)
            | Error::Io(_)
            | Error::Timeout(_)
            | Error::Truncated { .. }
            | Error::SlowDown(_)
            | Error::ServerFailure(_) => true,
            Error::Xml(why) => *why == "it is cut off" || *why == "it is empty",
            _ => false,
        }
    }

    /// The answer to a write was lost: "failed" would be a guess.
    pub fn outcome_unknown(&self) -> bool {
        matches!(self, Error::OutcomeUnknown(_))
    }
}

/// What a write is conditional on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Condition {
    /// The name must be free. The server enforces it (`If-None-Match: *`), and the client looks first, because some
    /// servers ignore the header. How far that goes is in [`Guarantee`].
    #[default]
    MustNotExist,
    /// The name must be free, checked just before writing and not enforced by the server: for servers that answer
    /// [`Error::ConditionalWritesUnsupported`]. Someone else's object written in between is replaced.
    CheckedBefore,
    /// Replace exactly the version the user saw.
    Replace(ETag),
    /// The same, checked just before writing and not enforced by the server, as [`Condition::CheckedBefore`].
    ReplaceChecked(ETag),
    /// Replace whatever is there.
    Overwrite,
}

impl Condition {
    /// The server is asked to enforce it.
    pub(crate) fn is_sent(&self) -> bool {
        matches!(self, Condition::MustNotExist | Condition::Replace(_))
    }
}

/// How sure it is that a write replaced nothing it shouldn't have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guarantee {
    /// The server is known to enforce this very condition for this kind of write: it was seen to, or it is AWS, which
    /// documents it.
    Enforced,
    /// Checked just before; the server took the condition without proof that it looks at it.
    CheckedBefore,
    /// [`Condition::Overwrite`].
    None,
}
