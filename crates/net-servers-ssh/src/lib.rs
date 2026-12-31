//! SSH for files, and with a [`Shell`] also for a shell of this computer; nothing else. One rule holds this crate together: russh runs its session in a task of its own that nobody
//! outside can stop. Such a task waits for three things only: the client's stream, a channel's queue, and our handler. The
//! stream ends with its [`Leash`](myxterm_net_servers::Leash); the queues end when the work inside
//! [`Leash::hold`](myxterm_net_servers::Leash::hold) is dropped, because that work owns every channel; and the handler
//! never waits. So no channel may ever leave the session's work.
#![forbid(unsafe_code)]

mod host;
mod place;
mod scp;
mod session;
mod sftp;
mod shell;

pub use host::{ClientKey, HostKey};
pub use session::{ONLY_FILES, Ssh};
pub use shell::{Shell, WANTS_A_TERMINAL};

#[cfg(test)]
mod client_for_tests;
#[cfg(test)]
mod stuck;
#[cfg(test)]
mod tests;
