//! MyXterm S3 client protocol core (PROTO-007, stage 1). Protocol only: no UI, no vault, no session file. Why an own
//! client on hyper instead of the AWS SDK or another crate: ADR-0017.
//!
//! What this crate guarantees:
//! - **The signature goes to the chosen server only.** Hosts come from the user's [`Endpoint`], or from a checked AWS
//!   region code; a redirect is never followed and its `Location` never read. TLS runs through `myxterm-tlstrust`
//!   (system trust, pins with a hard stop on change); `http://` exists only as the explicit
//!   [`Security::Unencrypted`].
//! - **Secrets stay secret.** The secret key is never sent. Keys, tokens and signatures are in no Debug output, error
//!   or log; what a server says is scrubbed of them. Zeroed on drop where this crate owns them.
//! - **Old objects survive.** An upload becomes an object only after the server checked its SHA-256 (part by part for
//!   large files); a cut, cancelled or refused upload leaves the old object as it was. "Must not exist" is asked of
//!   the server *and* looked up first, and the result says which of the two held ([`Guarantee`]). A write whose
//!   answer was lost is [`Error::OutcomeUnknown`], not "failed". Rename deletes the source only after the copy was
//!   confirmed and the source is still the one that was copied.
//! - **Nothing is dropped silently.** Keys that can't be shown or addressed as a path are counted ([`Skipped`]);
//!   a listing that hit a limit says `truncated`.
//! - **Bounded.** One part in memory per upload, bounded headers, XML bytes, depth and elements, listings, retries,
//!   and a time limit on every wait. Only requests that are safe to repeat are repeated.
//! - **Idle costs nothing.** No task, no timer: a connection is driven by the operation that uses it.
//!
//! Object keys are data, never local paths: turning one into a file name is the caller's job (`crates/files`).

#![forbid(unsafe_code)]

mod client;
mod conn;
mod copy;
mod creds;
mod encode;
pub mod endpoint;
pub mod error;
pub mod key;
mod list;
mod object;
mod sign;
mod time;
mod upload;
mod xml;

pub use client::Client;
pub use copy::{Copied, CopyOptions, RenameError, RenameState};
pub use creds::Credentials;
pub use endpoint::{Addressing, BucketName, Endpoint, Region, Security, UNENCRYPTED_WARNING};
pub use error::{Condition, Error, Guarantee, ServerText};
pub use key::{ETag, Key, Prefix, check_segment};
pub use list::{Bucket, Buckets, File, FolderContent, Listing, Skipped};
pub use myxterm_tlstrust::{CertInfo, CertPin, Trust};
pub use object::{
    BatchDelete, ByteRange, DeleteOutcome, Download, GetOptions, Integrity, Object, ObjectInfo,
};
pub use tokio_util::sync::CancellationToken;
pub use upload::{AbortState, ConditionalWrites, PutOptions, Stored, UploadRef, WriteError};

use std::net::SocketAddr;
use std::time::Duration;

/// S3's limits for a part (the last one may be smaller) and for the number of parts.
pub const MIN_PART_SIZE: u64 = 5 << 20;
pub const MAX_PART_SIZE: u64 = 5 << 30;
pub const MAX_PARTS: u64 = 10_000;

#[derive(Clone, Debug)]
pub struct Config {
    pub endpoint: Endpoint,
    pub trust: Trust,
    /// A certificate the user trusted for exactly the endpoint's host and port. Path-style addressing only.
    pub pinned_cert: Option<CertPin>,
    /// Name lookup, TCP connect, TLS handshake: each.
    pub connect_timeout: Duration,
    /// No byte moved in either direction while a body is sent or received.
    pub stall_timeout: Duration,
    /// From the end of a request to its answer, and for reading an XML answer.
    pub answer_timeout: Duration,
    /// The same for the requests that make the server assemble or copy an object (AWS: "several minutes").
    pub commit_timeout: Duration,
    pub tcp_keepalive: Duration,
    /// How often a request that is safe to repeat is repeated.
    pub retries: u32,
    /// The first wait before a repeat; doubled each time, at most 5 s.
    pub backoff: Duration,
    /// Files up to this size are one request; larger ones are uploaded in parts of this size. It is also the memory
    /// an upload uses.
    pub part_size: u64,
    /// Files too large for 10,000 parts of `part_size` use larger parts, up to this size. Larger files are refused.
    pub max_part_size: u64,
    /// Objects up to this size are copied in one request (5 GiB on AWS), larger ones in parts.
    pub copy_single_max: u64,
    pub copy_part_size: u64,
    /// Store a SHA-256 with uploaded objects and check downloads against it. On for AWS; off elsewhere, because some
    /// servers refuse the header. Uploads are checked by the server either way (the signed payload hash).
    pub stored_checksums: bool,
    /// Entries of one folder listing before it is `truncated`.
    pub max_entries: usize,
    /// Connect to this address instead of resolving the endpoint's host (the local end of a tunnel). The certificate
    /// and the `Host` header are still the endpoint's.
    pub connect_to: Option<SocketAddr>,
}

impl Config {
    pub fn new(endpoint: Endpoint) -> Config {
        Config {
            stored_checksums: endpoint.is_aws(),
            endpoint,
            trust: Trust::Platform,
            pinned_cert: None,
            connect_timeout: Duration::from_secs(15),
            stall_timeout: Duration::from_secs(60),
            answer_timeout: Duration::from_secs(60),
            commit_timeout: Duration::from_secs(15 * 60),
            tcp_keepalive: Duration::from_secs(60),
            retries: 3,
            backoff: Duration::from_millis(200),
            part_size: 8 << 20,
            max_part_size: 64 << 20,
            copy_single_max: 5 << 30,
            copy_part_size: 512 << 20,
            max_entries: 100_000,
            connect_to: None,
        }
    }
}
