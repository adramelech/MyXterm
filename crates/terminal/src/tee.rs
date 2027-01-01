//! A copy of a session's received bytes for observers outside the terminal (session logging, TERM-014; the words the
//! user watches for, AUTO-101; a recording, REC-001), and the
//! input lock that goes with it.
//!
//! The UI installs or removes the observer through a mailbox ([`Tee`]); the I/O thread owns the active observer
//! ([`TeeReader`]) and picks up a change at its next chunk. The UI therefore never waits for the I/O thread, and the
//! I/O thread never takes a lock the UI could hold for long (one uncontended mutex only when the flag says a change
//! is waiting). Per chunk and observer the cost is one relaxed atomic load plus the call: no allocation, no copy here.
//! The observer gets exactly the chunk the VT parser gets next, in order. Locally drawn status lines (connecting,
//! disconnected, a reconnect prelude) are not received bytes and are never passed on.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Gets every chunk of received output. Runs on the session's I/O thread, possibly while the VT engine holds the
/// terminal: it must not block and must not allocate per byte.
pub type OutputSink = Box<dyn FnMut(&[u8]) + Send>;

/// Which observer.
#[derive(Clone, Copy)]
pub(crate) enum For {
    /// The session log.
    Log = 0,
    /// "Tell me when it appears" (AUTO-101).
    Watch = 1,
    /// The recording (REC-001).
    Record = 2,
}

/// A mailbox for the next observer.
#[derive(Default)]
struct Mailbox {
    changed: AtomicBool,
    pending: Mutex<Option<Option<OutputSink>>>,
}

/// The UI side: a mailbox for each observer.
#[derive(Default)]
pub(crate) struct Tee {
    boxes: [Mailbox; 3],
}

impl Tee {
    pub(crate) fn set(&self, which: For, sink: Option<OutputSink>) {
        let b = &self.boxes[which as usize];
        *b.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(sink);
        b.changed.store(true, Ordering::Release);
    }
}

/// The I/O thread's side.
pub(crate) struct TeeReader {
    tee: Arc<Tee>,
    sinks: [Option<OutputSink>; 3],
}

impl TeeReader {
    pub(crate) fn new(tee: Arc<Tee>) -> TeeReader {
        let sinks = [None, None, None];
        TeeReader { tee, sinks }
    }

    pub(crate) fn observe(&mut self, bytes: &[u8]) {
        for (b, sink) in self.tee.boxes.iter().zip(&mut self.sinks) {
            if b.changed.load(Ordering::Relaxed) && b.changed.swap(false, Ordering::AcqRel) {
                let next = b.pending.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(next) = next {
                    *sink = next;
                }
            }
            if let Some(s) = sink {
                s(bytes);
            }
        }
    }
}

/// While set, nothing is written to the child or stream: user input, pastes and the terminal's own replies are
/// dropped. Shared with whoever decides (the session log's "lock input on failure").
pub type InputLock = Arc<AtomicBool>;

pub(crate) fn locked(lock: &AtomicBool) -> bool {
    lock.load(Ordering::Acquire)
}
