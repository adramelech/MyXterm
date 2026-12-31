//! The database client's core (DB-001): PostgreSQL over any byte stream, for a tab that only reads. No interface types.
//!
//! The server is not trusted: lengths are checked before memory is taken, messages have their place in a state machine,
//! and its texts are shown through [`text::shown`]. The password leaves only as a SCRAM proof.

#![forbid(unsafe_code)]

pub mod fail;
pub mod first;
pub mod out;
pub mod pg;
pub mod place;
pub mod rows;
pub mod session;
pub mod text;
pub mod tls;
pub mod tree;
pub mod wire;

#[cfg(test)]
mod hostile;
