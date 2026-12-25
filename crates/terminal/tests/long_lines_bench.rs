//! What reading the screen for one frame costs. Ignored: a measurement, not a check. Run with
//! `cargo test --release -p myxterm-terminal --test long_lines_bench -- --ignored --nocapture --test-threads 1`.

mod mem;

use mem::Mem;
use myxterm_terminal::{Palette, Session};
use std::time::Instant;

#[global_allocator]
static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;

const ROUNDS: usize = 4000;

fn measure(name: &str, s: &Session) {
    let palette = Palette::default();
    let mut serial = myxterm_alloc_count::serial();
    for _ in 0..ROUNDS / 4 {
        std::hint::black_box(s.snapshot(&palette));
    }
    let mut us: Vec<f64> = (0..ROUNDS)
        .map(|_| {
            let start = Instant::now();
            std::hint::black_box(s.snapshot(&palette));
            start.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    us.sort_by(f64::total_cmp);
    let allocations = myxterm_alloc_count::count(&mut serial, || {
        std::hint::black_box(s.snapshot(&palette));
    });
    println!(
        "{name:<34} median {:7.1} us, p95 {:7.1} us, {} allocations",
        us[ROUNDS / 2],
        us[ROUNDS * 95 / 100],
        allocations.total()
    );
}

fn filled(line: &str) -> Mem {
    let mut m = Mem::open(200, 50);
    m.write(line.repeat(12_000));
    m
}

/// 200 x 50, the scrollback full.
fn screens() -> [(&'static str, Mem); 3] {
    let short = "Dec 25 10:00:00 core-sw1 \x1b[33m%LINK-3-UPDOWN\x1b[0m: Interface Gi1/0/24, changed state to up\r\n";
    let table = format!(
        "\x1b[36mroot\x1b[0m {}\r\n",
        "/usr/bin/containerd-shim-runc-v2 -namespace moby ".repeat(14)
    );
    let cjk = format!("{}\r\n", "漢字かな交じり文 テスト ".repeat(20));
    [
        ("short lines", filled(short)),
        ("lines of 4 rows", filled(&table)),
        ("wide characters, 3 rows", filled(&cjk)),
    ]
}

#[test]
#[ignore = "a measurement"]
fn cost_of_a_snapshot() {
    for (name, m) in screens() {
        measure(name, &m.session);
    }
}

/// The same with long lines not wrapped (TERM-146), and lines without an end.
#[test]
#[ignore = "a measurement"]
fn cost_of_a_snapshot_without_wrapping() {
    for (name, m) in screens() {
        m.session.set_long_lines(true);
        measure(name, &m.session);
        if name.contains('4') {
            m.session.scroll(3000);
            m.session.scroll_sideways(300);
            measure("  scrolled 3000 lines up", &m.session);
            let _ = m.session.find("shim", Default::default());
            measure("  with a search", &m.session);
        }
    }
    let mut m = Mem::open(200, 50);
    m.write("0123456789".repeat(200 * 1100));
    m.session.set_long_lines(true);
    measure("one line of 11,000 rows", &m.session);
}

/// The view over a scrollback ten times the one sessions have costs the same: it only reads the rows in view.
#[test]
#[ignore = "a measurement"]
fn a_step_back_costs_the_same_anywhere() {
    let (_, m) = screens().into_iter().nth(1).unwrap();
    m.session.set_long_lines(true);
    for depth in [0, 1000, 2400] {
        m.session.scroll_to_bottom();
        m.session.scroll(depth);
        let start = Instant::now();
        for _ in 0..1000 {
            m.session.scroll(1);
            m.session.scroll(-1);
        }
        println!("{depth:>5} lines up: {:?} a step", start.elapsed() / 2000);
    }
}
