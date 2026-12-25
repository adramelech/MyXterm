//! What line times cost on the output path (TERM-123). Ignored: a measurement, not a check. Run with
//! `cargo test --release -p myxterm-terminal --test times_bench -- --ignored --nocapture`.

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::term::{Config, Term};
use myxterm_terminal::{Feeder, LineTimes, LinkTable, Size};
use std::sync::Arc;
use std::time::Instant;

const ROUNDS: usize = 15;
const BYTES: usize = 16 << 20;

fn rate(corpus: &[u8], chunk: usize, on: bool) -> f64 {
    let size = Size {
        cols: 120,
        rows: 40,
        cell_width: 8,
        cell_height: 16,
    };
    let config = Config {
        scrolling_history: 10_000,
        ..Config::default()
    };
    let mut t = Term::new(config, &size, VoidListener);
    let times = Arc::new(LineTimes::default());
    if on {
        times.turn_on_for_tests();
    }
    let mut f = Feeder::new(Arc::new(LinkTable::new())).with_times(times);
    f.feed(&mut t, &corpus[..2 << 20]);
    let start = Instant::now();
    for c in corpus.chunks(chunk) {
        f.feed(&mut t, c);
    }
    corpus.len() as f64 / start.elapsed().as_secs_f64() / 1e6
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

#[test]
#[ignore = "a measurement"]
fn cost_of_line_times() {
    let line = b"Dec 25 10:00:00 core-sw1 \x1b[33m%LINK-3-UPDOWN\x1b[0m: Interface Gi1/0/24, changed state to up\r\n";
    let corpus: Vec<u8> = line.iter().copied().cycle().take(BYTES).collect();
    for chunk in [65536, 4096, 256, line.len()] {
        // Off and on in turn, so that heat and other load hit both.
        let (mut off, mut on) = (Vec::new(), Vec::new());
        for _ in 0..ROUNDS {
            off.push(rate(&corpus, chunk, false));
            on.push(rate(&corpus, chunk, true));
        }
        let (a, b) = (median(&mut off), median(&mut on));
        let spread = |v: &[f64]| (v[v.len() * 3 / 4] - v[v.len() / 4]) / v[v.len() / 2] * 100.0;
        println!(
            "chunk {chunk:>6}: off {a:7.1} MB/s (IQR {:.1} %), on {b:7.1} MB/s (IQR {:.1} %), {:+.1} %",
            spread(&off),
            spread(&on),
            (b / a - 1.0) * 100.0
        );
    }
}
