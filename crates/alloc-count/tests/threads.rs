//! The counter sees other threads (issue #338): the example from the review, plus the fixture opt-out.

use myxterm_alloc_count::{count, fixture_thread, serial};
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

#[global_allocator]
static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;

/// A thread started before the measurement that allocates once when told to; the handshake itself never allocates.
fn helper(
    fixture: bool,
) -> (
    Arc<AtomicBool>,
    Arc<AtomicBool>,
    std::thread::JoinHandle<()>,
) {
    let (go, done) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let (go2, done2) = (go.clone(), done.clone());
    let t = std::thread::spawn(move || {
        if fixture {
            fixture_thread();
        }
        while !go2.load(SeqCst) {
            std::thread::yield_now();
        }
        black_box("allocated".to_string());
        done2.store(true, SeqCst);
    });
    (go, done, t)
}

fn run(go: &AtomicBool, done: &AtomicBool) {
    go.store(true, SeqCst);
    while !done.load(SeqCst) {
        std::thread::yield_now();
    }
}

#[test]
fn allocations_on_this_and_other_threads_are_counted_and_fixtures_are_not() {
    let mut s = serial();
    assert!(count(&mut s, || {}).is_zero());

    let n = count(&mut s, || {
        black_box("test".to_string());
    });
    assert_eq!((n.this_thread, n.other_threads), (1, 0), "{n}");

    let (go, done, t) = helper(false);
    let n = count(&mut s, || run(&go, &done));
    t.join().unwrap();
    assert_eq!((n.this_thread, n.other_threads), (0, 1), "{n}");

    let (go, done, t) = helper(true);
    let n = count(&mut s, || run(&go, &done));
    t.join().unwrap();
    assert!(n.is_zero(), "a fixture thread was counted: {n}");
}
