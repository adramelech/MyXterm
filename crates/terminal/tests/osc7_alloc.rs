//! Counting-allocator check for the OSC 7 watcher on the PTY read path (ENGINEERING_RULES §4, design review R1 M6): after warm-up,
//! plain output, colour output and a flood of alternating reports allocate nothing.
//! The counting `#[global_allocator]` (crate `myxterm-alloc-count`) sees every thread, not only this one (issue #338).

use myxterm_alloc_count::Serial;
use myxterm_terminal::{CwdSlot, Osc7Watcher};
use std::sync::Arc;

#[global_allocator]
static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;

/// Allocations on every thread while `f` runs (issue #338: not only on this one).
fn allocations(s: &mut Serial, f: impl FnOnce()) -> usize {
    myxterm_alloc_count::count(s, f).total()
}

#[test]
fn the_watcher_allocates_nothing_in_steady_state() {
    let mut s = myxterm_alloc_count::serial();
    let slot = CwdSlot::new();
    let mut w = Osc7Watcher::new(slot.clone(), Arc::new(|| {}));
    let plain = b"drwxr-xr-x  5 user staff  160 Nov 27 10:00 projects\r\n".repeat(64);
    let ansi = b"\x1b[01;34mprojects\x1b[0m  \x1b[32mrun.sh\x1b[0m\x1b]0;title\x07\r\n".repeat(64);
    let a = b"\x1b]7;file://web01/srv/app%20one/logs\x07".to_vec();
    let b = b"\x1b]7;file://web01/var/log\x1b\\".to_vec();
    // Warm-up: buffers grow to their working size once.
    for _ in 0..4 {
        w.observe(&plain);
        w.observe(&ansi);
        w.observe(&a);
        w.observe(&b);
    }
    let n = allocations(&mut s, || {
        for _ in 0..1000 {
            w.observe(&plain);
            w.observe(&ansi);
            w.observe(&a);
            w.observe(&b);
        }
    });
    assert_eq!(n, 0, "allocations in steady state");
    assert_eq!(slot.latest().map(|d| d.path), Some("/var/log".into()));
}
