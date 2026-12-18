//! The idle ZMODEM filter on the hot path (ZMODEM_R1 S10): no allocation per chunk, and parser throughput with the
//! filter in front within noise of the parser alone.
//!
//! Throughput probe (not a CI gate; numbers go to benchmarks/results):
//! `cargo test --profile fast -p myxterm-zmodem --test hot_path -- --ignored --nocapture`.

use myxterm_terminal::OutputFilter;

#[global_allocator]
static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;

/// Pseudo-random bytes: about one ZDLE (0x18) per 256 bytes, the worst case for the ZDLE search.
fn random(len: usize) -> Vec<u8> {
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn corpora() -> [(&'static str, Vec<u8>); 3] {
    [
        (
            "plain",
            b"drwxr-xr-x  5 user staff  160 Nov 27 10:00 projects\r\n".repeat(16 * 1024),
        ),
        (
            "ansi",
            b"\x1b[01;34mprojects\x1b[0m  \x1b[32mrun.sh\x1b[0m\r\n".repeat(16 * 1024),
        ),
        ("random", random(1 << 20)),
    ]
}

#[test]
fn the_idle_filter_allocates_nothing() {
    let mut s = myxterm_alloc_count::serial();
    let (_pane, mut f) = myxterm_zmodem::pane(|| {});
    let mut chunks: Vec<Vec<u8>> = corpora()
        .into_iter()
        .map(|(_, d)| d[..64 * 1024].to_vec())
        .collect();
    // A near-miss header (bad CRC) and a header cut at the chunk end take the slow paths.
    chunks.push(b"text **\x18B0100000023be51\r\n more".to_vec());
    chunks.push(b"text **\x18B01000".to_vec());
    chunks.push(b"00023be5x tail".to_vec());
    for c in chunks.iter_mut() {
        let _ = f.filter(c);
    }
    let m = myxterm_alloc_count::start(&mut s);
    for _ in 0..50 {
        for c in chunks.iter_mut() {
            let n = c.len();
            assert_eq!(f.filter(c), n, "idle: everything passes");
        }
    }
    let n = m.stop();
    assert!(n.is_zero(), "{n}");
}

#[test]
#[ignore]
fn parser_throughput_with_and_without_the_filter() {
    // Not measured, but this binary counts every thread: no other test runs meanwhile.
    let _serial = myxterm_alloc_count::serial();
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    use std::time::Instant;
    for (name, data) in corpora() {
        let mut results = [Vec::new(), Vec::new()];
        for round in 0..6 {
            let with = round % 2 == 1;
            let mut term = Term::new(Config::default(), &TermSize::new(120, 40), VoidListener);
            let mut parser: Processor = Processor::new();
            let (_pane, mut f) = myxterm_zmodem::pane(|| {});
            let mut buf = vec![0u8; 64 * 1024];
            let t = Instant::now();
            for _ in 0..16 {
                for chunk in data.chunks(64 * 1024) {
                    let b = &mut buf[..chunk.len()];
                    b.copy_from_slice(chunk);
                    let keep = if with { f.filter(b) } else { b.len() };
                    parser.advance(&mut term, &b[..keep]);
                }
            }
            let mib = (data.len() * 16) as f64 / (1024.0 * 1024.0);
            results[usize::from(with)].push(mib / t.elapsed().as_secs_f64());
        }
        for r in &mut results {
            r.sort_by(|a, b| a.total_cmp(b));
        }
        println!(
            "{name:7} parser alone {:8.1} MiB/s   filter + parser {:8.1} MiB/s   (median of 3)",
            results[0][1], results[1][1]
        );
    }
}
