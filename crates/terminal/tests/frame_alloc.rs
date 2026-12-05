//! Heap allocations of the terminal side of one rendered frame (TERM-002, budget "Heap allocations per steady-state
//! frame and per parsed byte" = 0). A frame here is what `apps/desktop/src/terminal_view.rs` takes from the session
//! before it paints: today a fresh [`Session::snapshot`](myxterm_terminal::Session::snapshot), which builds every
//! row's text and runs anew, so it allocates per row on every frame.
//!
//! This file records that baseline and holds the harness for the change that fixes it:
//! - `frame_allocation_baseline` (ignored) prints allocations per frame for an idle frame, one changed row, a
//!   one-line scroll and a rewritten screen, at 120×40 and 300×100:
//!   `cargo nextest run --cargo-profile fast -p myxterm-terminal --test frame_alloc --run-ignored only --no-capture frame_allocation_baseline`
//! - `steady_state_frames_allocate_nothing` (ignored) is TERM-002 acceptance 4. It fails on purpose until the
//!   renderer reuses its snapshot; the damage-tracking change switches [`frame`] to that path and un-ignores it.
//!
//! Only the measuring thread is counted ([`support::alloc`]); the session's I/O thread parses outside the count.

mod support;

use myxterm_terminal::{Palette, Session};
use support::Mem;
use support::alloc::allocations;

#[global_allocator]
static GLOBAL: support::alloc::Counting = support::alloc::Counting;

/// The terminal side of one frame, as the renderer does it today. The damage-tracking change replaces this.
fn frame(session: &Session, palette: &Palette) -> usize {
    std::hint::black_box(session.snapshot(palette)).lines.len()
}

#[derive(Debug, Clone, Copy)]
enum Text {
    Plain,
    Colour,
    Cjk,
}

const TEXTS: [Text; 3] = [Text::Plain, Text::Colour, Text::Cjk];

/// One row of about `cols - 1` cells, varied by `seed`.
fn row(text: Text, cols: u16, seed: usize) -> String {
    let width = usize::from(cols.saturating_sub(1)).max(1);
    match text {
        Text::Plain => (0..width)
            .map(|i| (b'a' + ((i * 7 + seed * 11 + seed / 26) % 26) as u8) as char)
            .collect(),
        Text::Colour => {
            let mut s = String::new();
            for i in 0..width / 6 {
                s.push_str(&format!(
                    "\x1b[38;5;{}m\x1b[48;5;{}mabcdef\x1b[0m",
                    16 + (i + seed) % 200,
                    232 + (i * 3 + seed) % 20
                ));
            }
            s
        }
        Text::Cjk => {
            let wide = ['漢', '字', 'か', 'な', '交', 'じ'];
            (0..width / 2)
                .map(|i| wide[(i + seed) % wide.len()])
                .collect()
        }
    }
}

fn screen(text: Text, cols: u16, rows: u16, seed: usize) -> Vec<u8> {
    let mut out = String::from("\x1b[H");
    for r in 0..usize::from(rows) {
        out.push_str(&row(text, cols, seed * 1000 + r));
        out.push_str("\x1b[K");
        if r + 1 < usize::from(rows) {
            out.push_str("\r\n");
        }
    }
    out.into_bytes()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Idle,
    Row,
    Scroll,
    Full,
}

const SCENARIOS: [Scenario; 4] = [
    Scenario::Idle,
    Scenario::Row,
    Scenario::Scroll,
    Scenario::Full,
];

/// Allocations per frame for `frames` frames of `scenario`, after warm-up (scrollback full, so the grid recycles
/// rows; the frame path ran a few times, so anything it keeps has its working size).
fn measure(scenario: Scenario, text: Text, cols: u16, rows: u16, frames: usize) -> Vec<usize> {
    let mut m = Mem::open(cols, rows);
    let palette = Palette::default();
    for seed in 0..3 {
        m.write(&screen(text, cols, rows, seed));
        frame(&m.session, &palette);
    }
    if scenario == Scenario::Scroll {
        m.write(format!("\x1b[{rows};1H").as_bytes());
    }
    for _ in 0..3 {
        frame(&m.session, &palette);
    }
    let mut counts = Vec::with_capacity(frames);
    for f in 0..frames {
        let input = match scenario {
            Scenario::Idle => Vec::new(),
            Scenario::Row => {
                let mut input = format!("\x1b[{};1H", rows / 2).into_bytes();
                input.extend_from_slice(row(text, cols, 1000 + f).as_bytes());
                input.extend_from_slice(b"\x1b[K");
                input
            }
            Scenario::Scroll => {
                let mut input = b"\r\n".to_vec();
                input.extend_from_slice(row(text, cols, 2000 + f).as_bytes());
                input.extend_from_slice(b"\x1b[K");
                input
            }
            Scenario::Full => screen(text, cols, rows, 3000 + f),
        };
        m.write(&input);
        let (n, lines) = allocations(|| frame(&m.session, &palette));
        assert_eq!(lines, usize::from(rows), "a frame covers every row");
        counts.push(n);
    }
    counts
}

#[test]
fn the_counter_sees_this_threads_allocations_only() {
    let (n, v) = allocations(|| Vec::<u8>::with_capacity(64));
    assert_eq!(n, 1);
    drop(v);
    let (n, _) = allocations(|| std::hint::black_box(2 + 2));
    assert_eq!(n, 0);
    let (n, _) = allocations(|| {
        std::thread::scope(|s| {
            s.spawn(|| std::hint::black_box(vec![0u8; 4096]));
        })
    });
    // Spawning a thread allocates on this thread too; the 4 KiB vector on the other one is not counted. Bounded
    // loosely, so the check is about "the other thread's allocations are not ours", not the standard library.
    assert!(n < 64, "{n} allocations counted for a scoped thread");
}

#[test]
fn the_memory_session_parses_before_write_returns() {
    let mut m = Mem::open(40, 5);
    m.write(b"hello\r\nworld");
    let snap = m.session.snapshot(&Palette::default());
    assert_eq!(snap.lines[0].text.trim_end(), "hello");
    assert_eq!(snap.lines[1].text.trim_end(), "world");
}

#[test]
#[ignore = "measurement: prints the baseline, asserts nothing about it"]
fn frame_allocation_baseline() {
    for (cols, rows) in [(120u16, 40u16), (300, 100)] {
        for scenario in SCENARIOS {
            for text in TEXTS {
                let counts = measure(scenario, text, cols, rows, 20);
                let min = counts.iter().min().copied().unwrap_or(0);
                let max = counts.iter().max().copied().unwrap_or(0);
                println!(
                    "{cols}x{rows} {scenario:?} {text:?}: allocations per frame min {min} max {max}"
                );
            }
        }
    }
}

/// TERM-002 acceptance 4 (docs/features.toml): 0 heap allocations per steady-state frame. Fails on `main` today
/// (see `frame_allocation_baseline` and benchmarks/results/2026-12-05-frame-baseline); un-ignore it with the change
/// that makes the renderer reuse its snapshot.
#[test]
#[ignore = "TERM-002 acceptance 4: fails until the renderer stops rebuilding the snapshot per frame"]
fn steady_state_frames_allocate_nothing() {
    for (cols, rows) in [(120u16, 40u16), (300, 100)] {
        for scenario in SCENARIOS {
            for text in TEXTS {
                let counts = measure(scenario, text, cols, rows, 10);
                assert!(
                    counts.iter().all(|&n| n == 0),
                    "{cols}x{rows} {scenario:?} {text:?}: allocations per frame {counts:?}"
                );
            }
        }
    }
}
