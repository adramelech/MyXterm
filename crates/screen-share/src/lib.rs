//! Sharing this computer's screen (SRV-102), the app's side without a user interface.
//!
//! - [`plan`]: what a person chose before Start, and what isn't allowed. Checked here and in the helper.
//! - [`pipe`]: what the app and the helper say to each other.
//! - [`history`]: who was in, for the person.
//! - [`state`]: who is in, who has control, and when MyXterm takes no input.

#![forbid(unsafe_code)]

pub mod history;
pub mod link;
pub mod pipe;
pub mod plan;
pub mod state;
