//! The helper process that shares this computer's screen (SRV-102): the door, the guests and the hand.
//!
//! ```text
//! app  --stdin-->  keeper (gate, hand)  <--words--  door (guests)
//! app  <-stdout--    |  look / rest                    ^ pictures
//!                    v                                 |
//!                 capture  ------ publishes ------>  shown
//! ```
//!
//! - [`keeper`]: the thread that decides; the only one that speaks to the app.
//! - [`gate`]: who may do what. The only caller of the hand.
//! - [`door`]: the port and the guests' connections, on the frame of `myxterm-net-servers`.
//! - [`shown`]: the picture as guests see it, or grey.
//! - [`capture`]: looks at the screen while somebody is in.
//! - [`limits`]: what one guest or one address gets no more of.
//! - [`parent`]: whether MyXterm started this.
//! - [`system`]: the system's screen and hand; `windows`, and `x11` for Linux.

#![forbid(unsafe_code)]

pub mod capture;
pub mod door;
pub mod gate;
pub mod keeper;
pub mod limits;
pub mod parent;
pub mod shown;
pub mod system;
#[cfg(windows)]
pub mod windows;
#[cfg(target_os = "linux")]
pub mod x11;
