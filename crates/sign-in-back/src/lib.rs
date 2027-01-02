//! A command on a server that waits for a sign-in in the browser listens on a port of the server's own loopback. The
//! browser is here, so what it brings back ends at the same port of this computer, where nobody listens. This crate has
//! what closes that gap for one sign-in, without a window and without SSH (docs/design: SSH-113, review R1):
//!
//! - [`link`]: which port a link waits on, read from the address that would be opened.
//! - [`port`]: that port of this computer's loopback, only if nobody has it.
//! - [`life`]: when it ends.
//! - [`relay`]: the bytes between the browser and a stream that the caller opens on the server.
//!
//! Nothing here starts by itself, and no byte that passes through is kept, shown or logged: a request line has the code of
//! the sign-in in it.

#![deny(unsafe_code)]

pub mod life;
pub mod link;
pub mod port;
pub mod relay;

pub use life::{End, Limits};
pub use link::{Family, Host, Wait, waits_on};
pub use port::{Taken, for_forward, listen};
pub use relay::{Back, Coming, Now, Open, Refused, Stream, Words, start};
