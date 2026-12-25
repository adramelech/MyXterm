//! A side channel on a session's pipe: messages the supervisor's reader and writer threads pass to a service of their
//! own instead of the UI. Two use it: the bytes of a tunnelled session ([`crate::relay`]) and the shared folders of an
//! RDP session.
//!
//! The rules are the same for both: the reader hands a message over and goes on (a service never blocks it); the writer
//! takes one frame at a time and only when no control frame (key, mouse, disconnect) is waiting; after a disconnect
//! nothing more is written.

use crate::supervisor::Frame;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use zeroize::Zeroizing;

/// See the module.
pub trait Side: Send + Sync {
    /// Reader: a message of this service. Must not block. An error ends the session (the helper broke the rules).
    fn event(&self, tag: u8, payload: &[u8]) -> Result<(), &'static str>;
    /// Writer: the next frame, if any.
    fn take(&self) -> Option<Frame>;
    /// Where the writer is woken (see [`Nudge`]).
    fn nudge(&self) -> &Nudge;
    /// The writer ended: nothing more reaches the helper.
    fn writer_gone(&self);
    /// The reader ended: nothing more comes from the helper.
    fn helper_gone(&self);
}

/// Wakes the writer with an empty frame (never written) when a side frame is ready; at most one is in the queue.
#[derive(Default)]
pub struct Nudge {
    tx: Mutex<Option<SyncSender<Frame>>>,
    nudged: AtomicBool,
}

impl Nudge {
    /// The writer's queue; `None` when it is gone.
    pub(crate) fn set(&self, tx: Option<SyncSender<Frame>>) {
        *self.tx.lock().unwrap_or_else(|p| p.into_inner()) = tx;
    }

    pub fn wake(&self) {
        if self.nudged.swap(true, Ordering::AcqRel) {
            return;
        }
        let g = self.tx.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(tx) = g.as_ref()
            && tx.try_send(Zeroizing::new(Vec::new())).is_err()
        {
            // Full: the writer is awake and checks for side frames before it sleeps. No nudge is queued, so the next
            // wake-up must try again (a flag left set would let the writer sleep with a frame waiting).
            self.nudged.store(false, Ordering::Release);
        }
    }

    /// Writer: the nudge was taken.
    pub(crate) fn taken(&self) {
        self.nudged.store(false, Ordering::Release);
    }
}
