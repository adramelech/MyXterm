//! Counting-allocator check for the mouse report encoder (TERM-102): encoding a report, in every encoding, allocates
//! nothing (the report lives in a fixed stack buffer). The counting `#[global_allocator]` (crate
//! `myxterm-alloc-count`) sees every thread (issue #338).

use myxterm_terminal::mouse::{Action, Button, Encoding, Mods, MouseEvent, Tracking, encode};

#[global_allocator]
static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;

#[test]
fn encoding_a_report_allocates_nothing() {
    let mut s = myxterm_alloc_count::serial();
    let buttons = [
        Some(Button::Left),
        Some(Button::Middle),
        Some(Button::Right),
        Some(Button::WheelUp),
        Some(Button::WheelDown),
        None,
    ];
    let m = myxterm_alloc_count::start(&mut s);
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
    let n = m.stop();
    assert!(n.is_zero(), "allocations while encoding mouse reports: {n}");
    assert!(total > 0);
}
