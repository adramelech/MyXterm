//! A counting global allocator for zero-allocation tests (constitution section 4, issue #338).
//!
//! The first versions of these tests counted in a `thread_local!`, so an allocation the measured code caused on
//! another thread (a tokio worker woken by a credit, a writer thread fed by a queue, a thread it spawned) was never
//! seen. This counter is process-wide: while a measurement runs, every allocation on every thread counts, except on
//! threads that were marked as test fixtures (an in-process test server, for example), which are not the code under
//! test.
//!
//! Use, in a test binary of its own:
//!
//! ```ignore
//! #[global_allocator]
//! static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;
//!
//! #[test]
//! fn steady_state_allocates_nothing() {
//!     let mut serial = myxterm_alloc_count::serial();
//!     // warm up ...
//!     let n = myxterm_alloc_count::count(&mut serial, || { /* the measured work */ });
//!     assert!(n.is_zero(), "{n}");
//! }
//! ```
//!
//! **Every test in a binary that installs [`Counting`] starts with [`serial`]**, measuring or not: a sibling test
//! running at the same time would otherwise be counted. [`serial`] also waits until the process is quiet, so the test
//! runner's own bookkeeping right after it starts a test is not counted.

#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The global allocator: forwards to the system allocator and counts while a measurement runs.
pub struct Counting;

static ARMED: AtomicBool = AtomicBool::new(false);
static HERE: AtomicUsize = AtomicUsize::new(0);
static ELSEWHERE: AtomicUsize = AtomicUsize::new(0);
static SERIAL: Mutex<()> = Mutex::new(());

thread_local! {
    /// This thread runs the measurement.
    static MEASURING: Cell<bool> = const { Cell::new(false) };
    /// This thread is a test fixture: never counted.
    static FIXTURE: Cell<bool> = const { Cell::new(false) };
}

fn note() {
    if !ARMED.load(SeqCst) {
        return;
    }
    // `try_with` fails only while a thread's locals are being destroyed: such a thread is still counted.
    if FIXTURE.try_with(Cell::get).unwrap_or(false) {
        return;
    }
    if MEASURING.try_with(Cell::get).unwrap_or(false) {
        HERE.fetch_add(1, SeqCst);
    } else {
        ELSEWHERE.fetch_add(1, SeqCst);
    }
}

// SAFETY (whole impl): every method forwards to `System` with the caller's arguments unchanged; counting touches only
// atomics and const-initialised thread locals, which never allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: forwarded to the system allocator with the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: forwarded to the system allocator with the caller's layout.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        note();
        // SAFETY: forwarded to the system allocator.
        unsafe { System.realloc(ptr, layout, new) }
    }
}

/// Held for a whole test: no other test of the binary runs meanwhile. A test that panicked releases it too.
pub struct Serial(#[allow(dead_code)] MutexGuard<'static, ()>);

/// Waits until no other test of this binary runs, then until the process is quiet: no thread allocated for 10 ms
/// (at most about 2 s). The test runner's own thread allocates right after it starts a test (its bookkeeping), and
/// under plain `cargo test` sibling tests may still be starting; neither is the code under test. Call it first in
/// every test of a binary that installs [`Counting`].
pub fn serial() -> Serial {
    let guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    for _ in 0..200 {
        HERE.store(0, SeqCst);
        ELSEWHERE.store(0, SeqCst);
        ARMED.store(true, SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(10));
        ARMED.store(false, SeqCst);
        if HERE.load(SeqCst) + ELSEWHERE.load(SeqCst) == 0 {
            break;
        }
    }
    Serial(guard)
}

/// Marks the calling thread as a test fixture (for example an in-process server, or its runtime's workers through
/// `on_thread_start`): its allocations are never counted. Harmless in binaries without [`Counting`].
pub fn fixture_thread() {
    FIXTURE.with(|f| f.set(true));
}

/// Allocations seen during one [`count`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Allocations {
    /// On the thread that ran the measured closure.
    pub this_thread: usize,
    /// On every other thread that is not a fixture.
    pub other_threads: usize,
}

impl Allocations {
    pub fn total(&self) -> usize {
        self.this_thread + self.other_threads
    }
    pub fn is_zero(&self) -> bool {
        self.total() == 0
    }
}

impl fmt::Display for Allocations {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} allocation(s): {} on the measuring thread, {} on other threads",
            self.total(),
            self.this_thread,
            self.other_threads
        )
    }
}

/// A running measurement: allocations on every thread that is not a fixture count until [`Measurement::stop`] (or
/// until it is dropped, for example by a failed assertion). Holding the test's [`Serial`] mutably means two
/// measurements never overlap.
pub struct Measurement<'a> {
    _serial: &'a mut Serial,
}

/// Starts counting. Prefer [`count`] when the measured work fits in a closure.
pub fn start(serial: &mut Serial) -> Measurement<'_> {
    MEASURING.with(|m| m.set(true));
    HERE.store(0, SeqCst);
    ELSEWHERE.store(0, SeqCst);
    ARMED.store(true, SeqCst);
    Measurement { _serial: serial }
}

impl Measurement<'_> {
    /// Stops counting and returns what was counted. Whatever the measured code started on other threads must have
    /// finished (or been waited for) before this call to be counted.
    pub fn stop(self) -> Allocations {
        ARMED.store(false, SeqCst);
        Allocations {
            this_thread: HERE.load(SeqCst),
            other_threads: ELSEWHERE.load(SeqCst),
        }
    }
}

impl Drop for Measurement<'_> {
    fn drop(&mut self) {
        ARMED.store(false, SeqCst);
        MEASURING.with(|m| m.set(false));
    }
}

/// Runs `f` and counts the allocations made meanwhile on every thread that is not a fixture.
pub fn count(serial: &mut Serial, f: impl FnOnce()) -> Allocations {
    let m = start(serial);
    f();
    m.stop()
}
