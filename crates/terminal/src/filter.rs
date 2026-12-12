//! A filter in front of the VT parser for in-band protocols (ZMODEM, XFER-101), and the raw writer that goes with it.
//!
//! The UI installs or removes the filter through a mailbox ([`FilterSlot`]), the same pattern as the output tee: the
//! I/O thread owns the active filter ([`FilterReader`]) and picks up a change at its next chunk, so neither side waits
//! for the other. Without a filter the cost per chunk is one relaxed atomic load.
//!
//! The filter sees every received chunk first and may rewrite it in place: it returns how many leading bytes of the
//! (possibly compacted) chunk go on to the parser, the output tee and the OSC 7 watcher. Pass-through returns the full
//! length; a running transfer returns 0; the end of a transfer moves the bytes after it (the shell prompt) to the front
//! and returns their length. A panicking filter is dropped and its chunk discarded: it costs the transfer, never the tab.
//!
//! While a protocol owns the wire ([`RawWriter::own_wire`]), typed input, pastes, BREAK and the terminal's own replies are
//! dropped (and counted): only the [`RawWriter`] reaches the remote end.

use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Sees each received chunk before the VT parser (runs on the session's I/O thread).
///
/// Contract: never block on the UI or on the remote end, never allocate per byte, bounded work per call. Returns how
/// many leading bytes of `chunk` (which it may compact in place) the parser gets.
pub trait OutputFilter: Send {
    fn filter(&mut self, chunk: &mut [u8]) -> usize;
}

/// The UI side: a mailbox for the next filter.
#[derive(Default)]
pub(crate) struct FilterSlot {
    changed: AtomicBool,
    pending: Mutex<Option<Option<Box<dyn OutputFilter>>>>,
}

impl FilterSlot {
    pub(crate) fn set(&self, filter: Option<Box<dyn OutputFilter>>) {
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(filter);
        self.changed.store(true, Ordering::Release);
    }
}

/// The I/O thread's side.
pub(crate) struct FilterReader {
    slot: Arc<FilterSlot>,
    filter: Option<Box<dyn OutputFilter>>,
}

impl FilterReader {
    pub(crate) fn new(slot: Arc<FilterSlot>) -> FilterReader {
        FilterReader { slot, filter: None }
    }

    /// Runs the filter on `chunk`; returns how many leading bytes go on to the parser.
    pub(crate) fn filter(&mut self, chunk: &mut [u8]) -> usize {
        if self.slot.changed.load(Ordering::Relaxed)
            && self.slot.changed.swap(false, Ordering::AcqRel)
        {
            let next = self
                .slot
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(next) = next {
                self.filter = next;
            }
        }
        let Some(f) = self.filter.as_mut() else {
            return chunk.len();
        };
        let len = chunk.len();
        match catch_unwind(AssertUnwindSafe(|| f.filter(chunk))) {
            Ok(keep) => keep.min(len),
            Err(_) => {
                // A bug in the protocol engine costs the transfer and this chunk, not the session.
                self.filter = None;
                0
            }
        }
    }
}

/// Whether a protocol owns the session's wire, and how much ordinary input was dropped meanwhile.
#[derive(Default)]
pub(crate) struct WireGate {
    owned: AtomicBool,
    dropped: AtomicU64,
}

impl WireGate {
    /// Whether a protocol owns the wire now (ordinary input is dropped).
    pub(crate) fn owned(&self) -> bool {
        self.owned.load(Ordering::Acquire)
    }

    /// True (and the bytes counted) when ordinary input must be dropped because a protocol owns the wire.
    pub(crate) fn blocks(&self, len: usize) -> bool {
        if self.owned.load(Ordering::Acquire) {
            self.dropped.fetch_add(len as u64, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

pub(crate) enum RawSink {
    Pty(alacritty_terminal::event_loop::EventLoopSender),
    Stream(std::sync::mpsc::SyncSender<crate::stream::Out>),
}

/// Writes protocol bytes to the remote end, past the parser and past [`RawWriter::own_wire`]. Cheap to clone; never
/// blocks: a full stream queue (4096 messages: the link is stalled) is an error the caller treats as fatal.
#[derive(Clone)]
pub struct RawWriter {
    pub(crate) sink: Arc<RawSink>,
    pub(crate) gate: Arc<WireGate>,
    pub(crate) input_lock: crate::InputLock,
}

impl RawWriter {
    /// Sends `bytes` after anything already queued. Fails while the session's input lock is set (a logging failure
    /// with "lock input"), when the session is closed, or when its write queue is full.
    pub fn send(&self, bytes: Vec<u8>) -> io::Result<()> {
        if crate::tee::locked(&self.input_lock) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the session's input is locked",
            ));
        }
        match &*self.sink {
            RawSink::Pty(s) => s
                .send(alacritty_terminal::event_loop::Msg::Input(bytes.into()))
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the session is closed")),
            RawSink::Stream(s) => match s.try_send(crate::stream::Out::Bytes(bytes.into())) {
                Ok(()) => Ok(()),
                Err(std::sync::mpsc::TrySendError::Full(_)) => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the connection stopped accepting data",
                )),
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "the session is closed",
                )),
            },
        }
    }

    /// While `true`, everything else that would write to the remote end (typing, pastes, BREAK, the terminal's own
    /// replies) is dropped.
    pub fn own_wire(&self, owned: bool) {
        self.gate.owned.store(owned, Ordering::Release);
    }

    pub fn owns_wire(&self) -> bool {
        self.gate.owned.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Take(usize);
    impl OutputFilter for Take {
        fn filter(&mut self, chunk: &mut [u8]) -> usize {
            chunk.len().saturating_sub(self.0)
        }
    }
    struct Boom;
    impl OutputFilter for Boom {
        fn filter(&mut self, _: &mut [u8]) -> usize {
            panic!("engine bug")
        }
    }

    #[test]
    fn no_filter_passes_everything_and_a_new_one_applies_at_the_next_chunk() {
        let slot = Arc::new(FilterSlot::default());
        let mut r = FilterReader::new(slot.clone());
        let mut b = *b"hello";
        assert_eq!(r.filter(&mut b), 5);
        slot.set(Some(Box::new(Take(2))));
        assert_eq!(r.filter(&mut b), 3);
        slot.set(None);
        assert_eq!(r.filter(&mut b), 5);
    }

    #[test]
    fn a_panicking_filter_is_dropped_and_its_chunk_discarded() {
        let slot = Arc::new(FilterSlot::default());
        let mut r = FilterReader::new(slot.clone());
        slot.set(Some(Box::new(Boom)));
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let mut b = *b"abc";
        let kept = r.filter(&mut b);
        std::panic::set_hook(prev);
        assert_eq!(kept, 0);
        assert_eq!(r.filter(&mut b), 3, "the next chunk passes again");
    }

    #[test]
    fn the_gate_counts_what_it_drops() {
        let g = WireGate::default();
        assert!(!g.blocks(3));
        g.owned.store(true, Ordering::Release);
        assert!(g.blocks(3));
        assert_eq!(g.dropped(), 3);
    }
}
