//! How a files-only session (FTP, FTPS and S3; PROTO-006, PROTO-007) gets from "open it" to a signed-in connection:
//! what is asked, in which order, and what is held between the questions. No UI, no translated text and no thread is
//! here: the app draws an [`Ask`], hands the answer back, and does what the returned [`Step`] says. The engine
//! (`myxterm-files`) checks certificates and releases secrets; this decides when it may start.
//!
//! The order is fixed:
//! 1. **No encryption** ([`Ask::Plain`]; plain FTP, S3 over http): before the first connection of a saved session on
//!    this computer, and before every one to a PROD host, the user is told what can be read on the way.
//! 2. **Who signs in**: anonymous, the session's saved credential, or a secret typed now ([`Ask::Secret`]). A
//!    credential that asks before each use is used only after [`Ask::Confirm`], at every connection.
//! 3. **The certificate**: judged by the OS trust store or by the pin for exactly this host and port, before the
//!    login is used. Unknown: [`Ask::Certificate`]. Another one than the pinned: [`Ask::Changed`], a stop without
//!    "accept once"; whoever shows it may offer to replace the pin ([`SignIn::can_replace`]).
//! 4. **The bucket** ([`Ask::Bucket`]; S3): only when the key may not list the buckets. Some servers
//!    say the same of a wrong secret, so that can be typed again there.
//!
//! A typed secret is held (zeroized on drop) only while its own attempt runs; the certificate and the bucket question
//! belong to it. An answer counts only for the question that is open.

mod consent;
mod leftovers;
mod limits;
mod server;
mod signin;
mod target;

pub use leftovers::{Leftover, Leftovers};
pub use limits::{Act, Refusal, s3_refuses};
pub use server::{TypedServer, typed_server};
pub use signin::{
    Ask, Kept, Login, Note, Records, Retyped, SignIn, SignedIn, Step, Stop, Typed, Why,
};
pub use target::{Place, Problem, Target, Transport, fit_label};
