//! A side channel on a session's pipe: messages the supervisor's reader and writer threads pass to a service of their
//! own instead of the UI. Two use it: the bytes of a tunnelled session ([`crate::relay`]) and the shared folders of an
//! RDP session; a tunnelled session with folders has [`Both`].
//!
//! The rules are the same for both: the reader hands a message over and goes on (a service never blocks it); the writer
//! takes one frame at a time and only when no control frame (key, mouse, disconnect) is waiting; after a disconnect
//! nothing more is written.

use crate::relay::Wire;
use crate::supervisor::Frame;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

/// See the module.
pub trait Side: Send + Sync {
    /// Reader: a message of this service. Must not block. An error ends the session (the helper broke the rules).
    fn event(&self, tag: u8, payload: &[u8]) -> Result<(), &'static str>;
    /// Writer: the next frame, if any.
    fn take(&self) -> Option<Frame>;
    /// Where the writer is woken (see [`Nudge`]).
    fn nudge(&self) -> &Nudge;
    /// The writer's queue, or `None` when it is gone.
    #[doc(hidden)]
    fn set_writer(&self, tx: Option<SyncSender<Frame>>) {
        self.nudge().set(tx);
    }
    /// The writer took a nudge: the next one is queued again.
    #[doc(hidden)]
    fn nudge_taken(&self) {
        self.nudge().taken();
    }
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

/// The bytes of a tunnelled session and another service beside them. Their frames take turns, so neither can keep the
/// other waiting; keys and the mouse go before both.
pub struct Both {
    wire: Arc<Wire>,
    other: Arc<dyn Side>,
    /// Whose turn it is.
    others_turn: AtomicBool,
}

impl Both {
    pub fn new(wire: Arc<Wire>, other: Arc<dyn Side>) -> Both {
        Both {
            wire,
            other,
            others_turn: AtomicBool::new(false),
        }
    }
}

impl Side for Both {
    fn event(&self, tag: u8, payload: &[u8]) -> Result<(), &'static str> {
        if self.wire.spec().is_event(tag) {
            Side::event(&*self.wire, tag, payload)
        } else {
            self.other.event(tag, payload)
        }
    }

    fn take(&self) -> Option<Frame> {
        let wire = || Side::take(&*self.wire);
        let other = || self.other.take();
        let others = self.others_turn.load(Ordering::Relaxed);
        let (frame, was_others) = if others {
            other()
                .map(|f| (f, true))
                .or_else(|| wire().map(|f| (f, false)))
        } else {
            wire()
                .map(|f| (f, false))
                .or_else(|| other().map(|f| (f, true)))
        }?;
        // Only the writer thread asks.
        self.others_turn.store(!was_others, Ordering::Relaxed);
        Some(frame)
    }

    fn nudge(&self) -> &Nudge {
        self.wire.nudge()
    }

    fn set_writer(&self, tx: Option<SyncSender<Frame>>) {
        self.wire.nudge().set(tx.clone());
        self.other.set_writer(tx);
    }

    fn nudge_taken(&self) {
        // Either may have sent it. One that is let go too early only queues one more.
        self.wire.nudge().taken();
        self.other.nudge_taken();
    }

    fn writer_gone(&self) {
        Side::writer_gone(&*self.wire);
        self.other.writer_gone();
    }

    fn helper_gone(&self) {
        Side::helper_gone(&*self.wire);
        self.other.helper_gone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relay::{Relay, WireSpec};
    use std::sync::mpsc::sync_channel;

    const SPEC: WireSpec = WireSpec {
        data_cmd: 1,
        ack_cmd: 2,
        end_cmd: 3,
        data_event: 4,
        ack_event: 5,
        max: 4,
        window_in: 64,
        window_out: 64,
    };

    #[derive(Default)]
    struct Folders {
        nudge: Nudge,
        left: Mutex<u8>,
        seen: Mutex<Vec<u8>>,
        gone: AtomicBool,
    }

    impl Side for Folders {
        fn event(&self, tag: u8, _: &[u8]) -> Result<(), &'static str> {
            self.seen.lock().unwrap().push(tag);
            Ok(())
        }
        fn take(&self) -> Option<Frame> {
            let mut n = self.left.lock().unwrap();
            *n = n.checked_sub(1)?;
            Some(Zeroizing::new(vec![0xF0]))
        }
        fn nudge(&self) -> &Nudge {
            &self.nudge
        }
        fn writer_gone(&self) {
            self.gone.store(true, Ordering::Release);
        }
        fn helper_gone(&self) {}
    }

    /// Each message goes to its own service, frames take turns, and both wake the one writer.
    #[test]
    fn two_services_share_a_pipe_without_waiting_for_each_other() {
        let relay = Relay::new(SPEC);
        let folders = Arc::new(Folders::default());
        *folders.left.lock().unwrap() = 3;
        let both = Both::new(relay.0.clone(), folders.clone());
        let (tx, rx) = sync_channel(8);
        both.set_writer(Some(tx));

        both.event(0x9A, &[]).unwrap();
        both.event(SPEC.data_event, &[1, 2]).unwrap();
        assert_eq!(*folders.seen.lock().unwrap(), [0x9A]);

        let pump = std::thread::spawn({
            let relay = relay.clone();
            move || relay.pump_out(&[7u8; 12][..])
        });
        let mut order = Vec::new();
        while order.len() < 6 {
            match both.take() {
                Some(f) => order.push(f[f.len() - 1]),
                // The pump has one frame ready at a time.
                None => std::thread::yield_now(),
            }
        }
        pump.join().unwrap();
        assert_eq!(order.iter().filter(|b| **b == 7).count(), 3);
        assert_eq!(order.iter().filter(|b| **b == 0xF0).count(), 3);
        assert!(both.take().is_none());

        while rx.try_recv().is_ok() {}
        both.nudge_taken();
        folders.nudge.wake();
        assert!(rx.try_recv().is_ok(), "the folders wake the writer, too");
        both.set_writer(None);
        both.writer_gone();
        assert!(folders.gone.load(Ordering::Acquire));
        assert!(rx.try_recv().is_err());
    }
}
