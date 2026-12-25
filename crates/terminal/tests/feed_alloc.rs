//! Counting-allocator check for the session's own output path (filter → vte → grid, TERM-008 / TERM-010; design
//! review OSC8_OSC133_R1 S12): after warm-up (scrollback full, buffers at their working size), plain text, colour
//! output, CJK and OSC 133 marks without prompts allocate nothing. OSC 8 opens and placed marks may
//! allocate once per sequence (at the OSC boundary), never per byte; that is counted separately and bounded.

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::term::{Config, Term};
use myxterm_alloc_count::Serial;
use myxterm_terminal::{Feeder, LinkTable, Size};
use std::sync::Arc;

#[global_allocator]
static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;

/// Allocations on every thread while `f` runs (issue #338: not only on this one).
fn allocations(s: &mut Serial, f: impl FnOnce()) -> usize {
    myxterm_alloc_count::count(s, f).total()
}

fn term() -> Term<VoidListener> {
    let size = Size {
        cols: 120,
        rows: 40,
        cell_width: 8,
        cell_height: 16,
    };
    Term::new(
        Config {
            scrolling_history: 1000,
            ..Config::default()
        },
        &size,
        VoidListener,
    )
}

#[test]
fn the_feeder_allocates_nothing_per_byte_in_steady_state() {
    let mut s = myxterm_alloc_count::serial();
    let mut t = term();
    let mut f = Feeder::new(Arc::new(LinkTable::new()));
    let plain = b"drwxr-xr-x  5 user staff  160 Nov 27 10:00 projects\r\n".repeat(64);
    let ansi = b"\x1b[01;34mprojects\x1b[0m  \x1b[32mrun.sh\x1b[0m\x1b[38;2;10;20;30mrgb\x1b[m\r\n"
        .repeat(64);
    let cjk = "漢字かな交じり文 テスト\r\n".repeat(64).into_bytes();
    let bare_marks = b"\x1b]133;D;0\x07\x1b]133;B\x07".repeat(16);
    // Messages for the user and bells (TERM-145): kept in fixed memory until the UI takes them.
    let messages =
        b"\x1b]9;Build finished\x07\x1b]777;notify;Deploy;Approve?\x1b\\\x1b]9;4;1;50\x07\x07"
            .repeat(16);
    // Warm-up: fill the scrollback so rows are recycled, not allocated.
    for _ in 0..40 {
        f.feed(&mut t, &plain);
        f.feed(&mut t, &ansi);
        f.feed(&mut t, &cjk);
    }
    let mut counts = Vec::new();
    for (name, bytes) in [
        ("plain", &plain[..]),
        ("ansi", &ansi[..]),
        ("cjk", &cjk[..]),
        ("bare marks", &bare_marks[..]),
        ("messages", &messages[..]),
    ] {
        let n = allocations(&mut s, || {
            for _ in 0..200 {
                f.feed(&mut t, bytes);
            }
        });
        counts.push((name, n));
    }
    assert!(
        counts.iter().all(|(_, n)| *n == 0),
        "allocations on the output path in steady state: {counts:?}"
    );
    // A title OSC passes the filter untouched; alacritty's title handling allocates per sequence (3 here), which is
    // the engine's, not ours, and is per sequence, not per byte.
    let titles = b"\x1b]0;a window title of some length\x07".repeat(64);
    let n = allocations(&mut s, || f.feed(&mut t, &titles));
    assert!(n <= 64 * 4, "{n}");
}

#[test]
fn links_and_prompts_allocate_per_sequence_not_per_byte() {
    let mut s = myxterm_alloc_count::serial();
    let mut t = term();
    let mut f = Feeder::new(Arc::new(LinkTable::new()));
    let plain = b"plain text line that is long enough to matter\r\n".repeat(64);
    for _ in 0..40 {
        f.feed(&mut t, &plain);
    }
    let one = "\x1b]8;;https://example.com/some/long/path?q=1\x07a link with a long visible text\x1b]8;;\x07\r\n\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07out\r\n\x1b]133;D;1\x07";
    let n = allocations(&mut s, || {
        for _ in 0..100 {
            f.feed(&mut t, one.as_bytes());
        }
    });
    // Per iteration: the link (table entry, alacritty's Hyperlink and its cell extras) and three mark sentinels.
    // The bound is per sequence: making the visible text 10× longer must not change it (checked below).
    let longer = one.replace("a link with a long visible text", &"text ".repeat(60));
    let m = allocations(&mut s, || {
        for _ in 0..100 {
            f.feed(&mut t, longer.as_bytes());
        }
    });
    assert!(n < 100 * 40, "{n}");
    assert!(
        m <= n + n / 2,
        "linked text length must not drive allocations: {n} vs {m}"
    );
}

#[test]
fn line_times_allocate_per_chunk_not_per_byte_or_line() {
    let mut s = myxterm_alloc_count::serial();
    let mut t = term();
    let session = Arc::new(myxterm_terminal::LineTimes::default());
    session.turn_on_for_tests();
    let mut f = Feeder::new(Arc::new(LinkTable::new())).with_times(session);
    let plain = b"drwxr-xr-x  5 user staff  160 Nov 27 10:00 projects\r\n";
    let (small, large) = (plain.repeat(8), plain.repeat(1024));
    for _ in 0..40 {
        f.feed(&mut t, &large);
    }
    // One list a chunk, shared by its last lines (the engine allocates once per character pushed onto it).
    for bytes in [&small, &large] {
        let n = allocations(&mut s, || {
            for _ in 0..100 {
                f.feed(&mut t, bytes);
            }
        });
        assert!(n <= 100 * 16, "{n} allocations in 100 chunks");
    }
}

/// TERM-145: what the reading thread does for a long command, a message and "tell me when it goes quiet" costs no
/// allocation either; the text is made when the UI takes it.
#[test]
fn alerts_allocate_nothing_until_they_are_taken() {
    use myxterm_terminal::alerts::{AlertSlot, Source};
    let mut s = myxterm_alloc_count::serial();
    let slot = AlertSlot::default();
    slot.watch_quiet(true);
    let long = [b'x'; 4096];
    let n = allocations(&mut s, || {
        for _ in 0..200 {
            slot.command_for_tests(std::time::Duration::from_secs(60), Some(1), false);
            slot.message_for_tests(Source::Osc9, &long);
            slot.output_for_tests(false);
        }
    });
    assert_eq!(n, 0);
    assert!(slot.take().iter().all(Option::is_some));
}
