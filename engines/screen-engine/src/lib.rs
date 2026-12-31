//! The helper process that shares this computer's screen (SRV-102): the door, the guests and the hand.
//!
//! - [`gate`]: who may do what.
//! - [`limits`]: what one guest or one address gets no more of.

#![forbid(unsafe_code)]

pub mod gate;
pub mod limits;
