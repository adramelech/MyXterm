//! What keeping text readable costs per frame. Ignored: a measurement, not a check. Run with
//! `cargo test --release -p myxterm-terminal --test readable_bench -- --ignored --nocapture`.

mod mem;

use mem::Mem;
use myxterm_terminal::Scheme;
use std::time::Instant;

#[test]
#[ignore = "a measurement"]
fn cost_of_a_coloured_frame() {
    let p = Scheme::Day.palette();
    let pairs = (0..16).flat_map(|f| (0..8).map(move |b| format!("\x1b[38;5;{f};4{b}mword")));
    let busy: String = pairs.cycle().take(220 * 60 / 4 - 1).collect();
    let plain = "\x1b[32mword".repeat(220 * 60 / 4 - 1);
    let panel = format!("\x1b[37;44m{}", "word".repeat(220 * 60 / 4 - 1));
    for (what, text) in [
        ("own ground", plain),
        ("one panel", panel),
        ("a new pair every word", busy),
    ] {
        let mut m = Mem::open(220, 60);
        m.write(text.as_bytes());
        let mut us: Vec<f64> = (0..1000)
            .map(|_| {
                let t = Instant::now();
                std::hint::black_box(m.session.snapshot(&p));
                t.elapsed().as_secs_f64() * 1e6
            })
            .collect();
        us.sort_by(f64::total_cmp);
        println!("{what}: median {:.1} us, p95 {:.1} us", us[500], us[950]);
    }
}
