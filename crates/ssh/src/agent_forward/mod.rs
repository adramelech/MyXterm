//! Agent forwarding (SSH-017, issue #521): the server's side of the SSH agent protocol.
//!
//! MyXterm passes no bytes between a server and the agent. It reads every request, answers what it understands and
//! refuses the rest: a server can never add, remove or lock keys, and what it wants signed is known before anybody is
//! asked. [`wire`], [`sign_data`] and [`rules`] are without I/O and without a clock; [`serve`] has both.

pub(crate) mod grant;
pub mod rules;
pub mod serve;
pub mod sign_data;
pub mod wire;
