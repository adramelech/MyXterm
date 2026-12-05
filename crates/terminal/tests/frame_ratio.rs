//! An idle kept frame must cost a small part of a full one (TERM-002): the gate is a ratio of two medians measured
//! interleaved in the same process, not a wall-clock budget, so it holds on a slow or busy machine and in debug
//! builds. Its own test binary, because it turns off the debug full-refill check (which refills every row on every
//! frame) for the whole process.

mod support;

use myxterm_terminal::{Palette, Snapshot, set_frame_oracle};
use std::time::Instant;
use support::Mem;

const COLS: u16 = 120;
const ROWS: u16 = 40;

fn screen(seed: usize) -> Vec<u8> {
    let mut out = String::from("\x1b[H");
    for r in 0..usize::from(ROWS) {
        for i in 0..usize::from(COLS) - 1 {
            if i % 6 == 0 {
                out.push_str(&format!("\x1b[38;5;{}m", 16 + (i + r + seed) % 200));
            }
            out.push((b'a' + ((i * 7 + r * 3 + seed * 5) % 26) as u8) as char);
        }
        out.push_str("\x1b[0m\x1b[K");
        if r + 1 < usize::from(ROWS) {
            out.push_str("\r\n");
        }
    }
    out.into_bytes()
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

#[test]
fn an_idle_frame_costs_at_most_a_quarter_of_a_full_one() {
    set_frame_oracle(false);
    let mut m = Mem::open(COLS, ROWS);
    let palette = Palette::default();
    let mut snap = Snapshot::default();
    for seed in 0..3 {
        m.write(&screen(seed));
        m.session.snapshot_into(&palette, &mut snap);
    }
    let (mut idle, mut full) = (Vec::new(), Vec::new());
    for f in 0..200 {
        let t = Instant::now();
        let s = m.session.snapshot_into(&palette, &mut snap);
        idle.push(t.elapsed().as_secs_f64());
        assert_eq!(s.changed, 0, "{s:?}");
        m.write(&screen(10 + f));
        let t = Instant::now();
        let s = m.session.snapshot_into(&palette, &mut snap);
        full.push(t.elapsed().as_secs_f64());
        assert_eq!(s.filled, usize::from(ROWS), "{s:?}");
    }
    let (idle, full) = (median(&mut idle), median(&mut full));
    let ratio = idle / full;
    eprintln!(
        "idle {:.1} µs, full {:.1} µs, ratio {ratio:.3}",
        idle * 1e6,
        full * 1e6
    );
    assert!(
        ratio <= 0.25,
        "idle frame {:.1} µs is {ratio:.3} of a full frame {:.1} µs (gate 0.25)",
        idle * 1e6,
        full * 1e6
    );
}
