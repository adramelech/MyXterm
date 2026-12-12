//! Counting-allocator check for the mouse report encoder (TERM-102): encoding a report, in every encoding, allocates
//! nothing (the report lives in a fixed stack buffer). The test's own `#[global_allocator]` lives in this test binary
//! only.

use myxterm_terminal::mouse::{Action, Button, Encoding, Mods, MouseEvent, Tracking, encode};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        // SAFETY: forwarded to the system allocator with the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System.alloc` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        // SAFETY: forwarded to the system allocator.
        unsafe { System.realloc(ptr, layout, new) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn encoding_a_report_allocates_nothing() {
    let buttons = [
        Some(Button::Left),
        Some(Button::Middle),
        Some(Button::Right),
        Some(Button::WheelUp),
        Some(Button::WheelDown),
        None,
    ];
    let before = ALLOCS.with(Cell::get);
    let mut total = 0usize;
    for enc in [Encoding::Default, Encoding::Utf8, Encoding::Sgr] {
        for action in [Action::Press, Action::Release, Action::Motion] {
            for button in buttons {
                for (col, row) in [
                    (0u16, 0u16),
                    (94, 3),
                    (222, 222),
                    (300, 50),
                    (u16::MAX - 1, 9),
                ] {
                    let ev = MouseEvent {
                        action,
                        button,
                        mods: Mods {
                            shift: col % 2 == 0,
                            meta: true,
                            ctrl: row % 2 == 0,
                        },
                        col,
                        row,
                    };
                    if Tracking::Motion.wants(&ev)
                        && let Some(r) = encode(&ev, enc)
                    {
                        total += r.as_bytes().len();
                    }
                }
            }
        }
    }
    let n = ALLOCS.with(Cell::get) - before;
    assert_eq!(n, 0, "allocations while encoding mouse reports");
    assert!(total > 0);
}
