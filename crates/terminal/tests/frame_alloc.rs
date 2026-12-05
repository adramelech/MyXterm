//! Heap allocations and work of the terminal side of one rendered frame (TERM-002, budget "Heap allocations per
//! steady-state frame and per parsed byte" = 0). A kept frame is [`Session::snapshot_into`] on a [`Snapshot`] the
//! renderer owns; the old way, a fresh [`Session::snapshot`] per frame, is kept as the "rebuild" side of the baseline.
//!
//! - `steady_state_frames_allocate_nothing` (TERM-002 acceptance 4): after two warm-up frames, 0 allocations per kept
//!   frame for an idle frame, one changed row, a one-line scroll and a rewritten screen × plain / colour / CJK text ×
//!   120×40 and 300×100; and the rows looked at and changed stay within what the frame needs.
//! - Selection drags, insert mode, resizes, hover and palette changes, an active find, a background tab.
//! - `frame_allocation_baseline` (ignored) prints allocations per frame for both ways:
//!   `cargo nextest run --cargo-profile fast -p myxterm-terminal --test frame_alloc --run-ignored only --no-capture frame_allocation_baseline`
//!
//! Only the measuring thread is counted ([`support::alloc`]); the session's I/O thread parses outside the count. In
//! debug builds every kept frame also runs its full-refill check, with its own buffer, so these counts include it.

mod support;

use myxterm_terminal::{FrameStats, Palette, SearchOptions, SelectKind, Size, Snapshot};
use support::Mem;
use support::alloc::allocations;

#[global_allocator]
static GLOBAL: support::alloc::Counting = support::alloc::Counting;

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
        // 1001: every row of every seed differs (the colour and CJK rows repeat with period 200 and 6).
        out.push_str(&row(text, cols, seed * 1001 + r));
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

fn scenario_input(scenario: Scenario, text: Text, cols: u16, rows: u16, f: usize) -> Vec<u8> {
    match scenario {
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
    }
}

/// How a frame takes the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// A fresh [`Session::snapshot`] per frame (the renderer before TERM-002 step 3).
    Rebuild,
    /// [`Session::snapshot_into`] on a kept snapshot.
    Kept,
}

/// One measured frame: allocations, and what the kept frame did.
#[derive(Debug, Clone, Copy)]
struct Frame {
    allocs: usize,
    stats: FrameStats,
}

/// Frames of `scenario` after setup (three full screens, each with a frame) and `WARM_UP` frames of the scenario.
const WARM_UP: usize = 2;

fn measure(
    way: Way,
    scenario: Scenario,
    text: Text,
    cols: u16,
    rows: u16,
    frames: usize,
) -> Vec<Frame> {
    let mut m = Mem::open(cols, rows);
    let palette = Palette::default();
    let mut snap = Snapshot::default();
    let mut frame = |m: &Mem| -> Frame {
        let (allocs, stats) = allocations(|| match way {
            Way::Rebuild => {
                let s = m.session.snapshot(&palette);
                assert_eq!(s.lines.len(), usize::from(rows), "a frame covers every row");
                FrameStats::default()
            }
            Way::Kept => {
                let stats = m.session.snapshot_into(&palette, &mut snap);
                assert_eq!(
                    snap.lines.len(),
                    usize::from(rows),
                    "a frame covers every row"
                );
                stats
            }
        });
        Frame { allocs, stats }
    };
    for seed in 0..3 {
        m.write(&screen(text, cols, rows, seed));
        frame(&m);
    }
    if scenario == Scenario::Scroll {
        m.write(format!("\x1b[{rows};1H").as_bytes());
        frame(&m);
    }
    let mut out = Vec::with_capacity(frames);
    for f in 0..WARM_UP + frames {
        m.write(&scenario_input(scenario, text, cols, rows, f));
        let r = frame(&m);
        if f >= WARM_UP {
            out.push(r);
        }
    }
    out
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
#[ignore = "measurement: prints allocations per frame, asserts nothing about them"]
fn frame_allocation_baseline() {
    for way in [Way::Rebuild, Way::Kept] {
        for (cols, rows) in [(120u16, 40u16), (300, 100)] {
            for scenario in SCENARIOS {
                for text in TEXTS {
                    let counts: Vec<usize> = measure(way, scenario, text, cols, rows, 20)
                        .iter()
                        .map(|f| f.allocs)
                        .collect();
                    let min = counts.iter().min().copied().unwrap_or(0);
                    let max = counts.iter().max().copied().unwrap_or(0);
                    println!(
                        "{way:?} {cols}x{rows} {scenario:?} {text:?}: allocations per frame min {min} max {max}"
                    );
                }
            }
        }
    }
}

/// TERM-002 acceptance 4: 0 heap allocations per steady-state frame. Also bounds the rows a frame looks at: an idle
/// frame fills at most the cursor row (alacritty damages it every frame) and changes none; one rewritten row fills
/// and changes at most two (that row and the cursor's); a scroll or a new screen looks at every row.
#[test]
fn steady_state_frames_allocate_nothing() {
    for (cols, rows) in [(120u16, 40u16), (300, 100)] {
        let all = usize::from(rows);
        for scenario in SCENARIOS {
            for text in TEXTS {
                let frames = measure(Way::Kept, scenario, text, cols, rows, 10);
                let ctx = format!("{cols}x{rows} {scenario:?} {text:?}: {frames:?}");
                for f in &frames {
                    assert_eq!(f.allocs, 0, "allocations in {ctx}");
                    let s = f.stats;
                    match scenario {
                        Scenario::Idle => assert!(s.filled <= 1 && s.changed == 0, "{ctx}"),
                        Scenario::Row => assert!(s.filled <= 2 && s.changed <= 2, "{ctx}"),
                        // Every row looked at; rows whose text happens to repeat keep their version.
                        Scenario::Scroll | Scenario::Full => {
                            assert!(
                                s.filled == all && s.changed > 0 && s.changed <= all,
                                "{ctx}"
                            )
                        }
                    }
                }
            }
        }
    }
}

const COLS: u16 = 120;
const ROWS: u16 = 40;

fn plain_screen(m: &mut Mem) {
    m.write(&screen(Text::Plain, COLS, ROWS, 1));
}

/// Selecting, dragging and clearing look again at the rows of the old and the new selection only.
#[test]
fn selection_changes_refill_only_their_rows_without_allocating() {
    let mut m = Mem::open(COLS, ROWS);
    let palette = Palette::default();
    let mut snap = Snapshot::default();
    plain_screen(&mut m);
    // The cursor sits at the end of the last row; keep it out of the selected rows.
    m.session.snapshot_into(&palette, &mut snap);
    // Warm-up: the same selection once, so the rows' run buffers have their working size.
    for _ in 0..2 {
        m.session.selection_start(2, 3, SelectKind::Simple);
        m.session.selection_update(10, 5);
        m.session.snapshot_into(&palette, &mut snap);
        m.session.selection_update(10, 4);
        m.session.snapshot_into(&palette, &mut snap);
        m.session.selection_clear();
        m.session.snapshot_into(&palette, &mut snap);
    }
    let mut frame = |m: &Mem| {
        let (n, stats) = allocations(|| m.session.snapshot_into(&palette, &mut snap));
        assert_eq!(n, 0, "allocations");
        stats
    };
    m.session.selection_start(2, 3, SelectKind::Simple);
    m.session.selection_update(10, 5);
    let s = frame(&m);
    // Rows 3..=5 plus the cursor row.
    assert_eq!(s.changed, 3, "{s:?}");
    assert!(s.filled <= 4, "{s:?}");
    m.session.selection_update(10, 4);
    let s = frame(&m);
    // Row 5 lost its selection, row 4 now ends at column 10; row 3 was looked at and is unchanged.
    assert_eq!(s.changed, 2, "{s:?}");
    assert!(s.filled <= 4, "{s:?}");
    m.session.selection_clear();
    let s = frame(&m);
    assert_eq!(s.changed, 2, "{s:?}");
    assert!(s.filled <= 3, "{s:?}");
    // Nothing more.
    let s = frame(&m);
    assert_eq!((s.changed, s.filled <= 1), (0, true), "{s:?}");
}

/// A selection moved by scrolling the view: the whole view moved (alacritty damages it all), and the selected rows
/// show at their new place.
#[test]
fn a_selection_moved_by_scrolling_shows_where_its_text_went() {
    let mut m = Mem::open(COLS, ROWS);
    let palette = Palette::default();
    let mut snap = Snapshot::default();
    for i in 0..3 * usize::from(ROWS) {
        m.write(format!("{}\r\n", row(Text::Plain, COLS, i)).as_bytes());
    }
    m.session.selection_start(0, 10, SelectKind::Line);
    m.session.selection_update(0, 10);
    m.session.snapshot_into(&palette, &mut snap);
    assert!(snap.lines[10].runs.iter().any(|r| r.selected));
    m.session.scroll(3);
    let s = m.session.snapshot_into(&palette, &mut snap);
    assert_eq!(s.filled, usize::from(ROWS), "{s:?}");
    assert!(snap.lines[13].runs.iter().any(|r| r.selected));
    assert!(!snap.lines[10].runs.iter().any(|r| r.selected));
    let fresh = m.session.snapshot(&palette);
    for (a, b) in snap.lines.iter().zip(&fresh.lines) {
        assert!(a.same_content(b));
    }
}

/// While insert mode is on alacritty reports the whole screen damaged on every frame: every row is looked at, none
/// changes, nothing is allocated.
#[test]
fn idle_frames_in_insert_mode_allocate_nothing_and_change_nothing() {
    let mut m = Mem::open(COLS, ROWS);
    let palette = Palette::default();
    let mut snap = Snapshot::default();
    m.write(&screen(Text::Colour, COLS, ROWS, 1));
    m.write(b"\x1b[4h");
    m.session.snapshot_into(&palette, &mut snap);
    m.session.snapshot_into(&palette, &mut snap);
    for _ in 0..10 {
        let (n, s) = allocations(|| m.session.snapshot_into(&palette, &mut snap));
        assert_eq!(n, 0);
        assert_eq!(s.changed, 0, "{s:?}");
        assert_eq!(s.filled, usize::from(ROWS), "{s:?}");
    }
}

/// The frame after a resize may size its buffers; the one after it allocates nothing. (Rows never wider than before:
/// a row longer than any the snapshot held grows its buffer once, like any first frame.)
#[test]
fn the_second_frame_after_a_resize_allocates_nothing() {
    let mut m = Mem::open(COLS, ROWS);
    let palette = Palette::default();
    let mut snap = Snapshot::default();
    m.write(&screen(Text::Plain, COLS, ROWS, 1));
    m.session.snapshot_into(&palette, &mut snap);
    m.session.snapshot_into(&palette, &mut snap);
    for (cols, rows) in [(100u16, 30u16), (COLS, ROWS), (110, 50), (60, 10)] {
        m.session.resize(Size {
            cols,
            rows,
            cell_width: 8,
            cell_height: 16,
        });
        m.write(b"x");
        let s = m.session.snapshot_into(&palette, &mut snap);
        assert_eq!(s.filled, usize::from(rows), "a resized view is filled anew");
        m.write(b"y");
        let (n, s) = allocations(|| m.session.snapshot_into(&palette, &mut snap));
        assert_eq!(n, 0, "{cols}x{rows}: allocations in the second frame");
        assert!(s.filled <= 2 && s.changed <= 1, "{s:?}");
    }
}

/// Hover and palette changes refill rows; the frame after them allocates nothing.
#[test]
fn the_second_frame_after_a_hover_or_palette_change_allocates_nothing() {
    let mut m = Mem::open(COLS, ROWS);
    let mut snap = Snapshot::default();
    m.write(b"\x1b]8;;https://example.com/a\x07link a\x1b]8;;\x07 and \x1b]8;;https://example.com/b\x07link b\x1b]8;;\x07\r\n");
    m.write(&screen(Text::Colour, COLS, ROWS - 1, 1)[3..]);
    let dark = Palette::dark();
    let light = Palette::light();
    m.session.snapshot_into(&dark, &mut snap);
    let links = m.session.visible_links();
    assert!(links.len() >= 2, "{links:?}");
    // (hovered link, palette) per step.
    let steps = [
        (Some(0), &dark),
        (Some(1), &dark),
        (None, &dark),
        (None, &light),
        (None, &dark),
    ];
    // Twice: the first pass sizes whatever the changes need.
    for pass in 0..2 {
        for (i, (hover, palette)) in steps.iter().enumerate() {
            m.session
                .set_link_hover(hover.map(|h: usize| links[h].key.clone()));
            let s = m.session.snapshot_into(palette, &mut snap);
            assert!(s.changed >= 1, "step {i}: {s:?}");
            let (n, s) = allocations(|| m.session.snapshot_into(palette, &mut snap));
            if pass == 1 {
                assert_eq!(n, 0, "step {i}: allocations in the second frame");
            }
            assert_eq!(s.changed, 0, "step {i}: {s:?}");
        }
    }
    assert!(snap.lines[0].runs.iter().all(|r| !r.link_hover));
}

/// While a find is active its pass over the view runs every frame and may allocate; a kept frame must not allocate
/// more than the old fresh snapshot did.
#[test]
fn an_active_find_allocates_no_more_than_a_rebuilt_frame() {
    for text in TEXTS {
        let mut m = Mem::open(COLS, ROWS);
        let palette = Palette::default();
        let mut snap = Snapshot::default();
        for seed in 0..3 {
            m.write(&screen(text, COLS, ROWS, seed));
        }
        let query = match text {
            Text::Cjk => "漢字",
            _ => "ab",
        };
        m.session
            .find(query, SearchOptions::default())
            .expect("find");
        for _ in 0..3 {
            m.session.snapshot_into(&palette, &mut snap);
            drop(m.session.snapshot(&palette));
        }
        for f in 0..5 {
            m.write(&scenario_input(Scenario::Row, text, COLS, ROWS, f));
            let (kept, _) = allocations(|| m.session.snapshot_into(&palette, &mut snap));
            let (rebuilt, _) = allocations(|| drop(m.session.snapshot(&palette)));
            assert!(
                kept <= rebuilt,
                "{text:?}: kept frame {kept} allocations, rebuilt frame {rebuilt}"
            );
        }
    }
}

/// A tab that isn't drawn parses 10 MB with no frame; its first frame then shows exactly what a fresh snapshot
/// shows, nothing the session keeps for frames grew with the output, and the frame after it allocates nothing.
#[test]
fn a_background_tab_catches_up_in_one_frame() {
    let mut m = Mem::open(COLS, ROWS);
    let palette = Palette::default();
    let mut snap = Snapshot::default();
    m.write(&screen(Text::Colour, COLS, ROWS, 1));
    m.session.snapshot_into(&palette, &mut snap);
    m.session.snapshot_into(&palette, &mut snap);
    let kept = m.session.frame_state_bytes();
    let mut chunk = Vec::new();
    let mut i = 0;
    let mut total = 0;
    while total < 10 << 20 {
        chunk.clear();
        while chunk.len() < 64 << 10 {
            chunk.extend_from_slice(b"\r\n");
            chunk.extend_from_slice(row(TEXTS[i % 3], COLS, i).as_bytes());
            if i % 97 == 0 {
                chunk.extend_from_slice(b"\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07");
            }
            if i % 89 == 0 {
                chunk.extend_from_slice(b"\x1b]133;D;0\x07");
            }
            i += 1;
        }
        total += chunk.len();
        m.write(&chunk);
    }
    let s = m.session.snapshot_into(&palette, &mut snap);
    assert_eq!(s.filled, usize::from(ROWS), "{s:?}");
    assert_eq!(m.session.frame_state_bytes(), kept, "frame state grew");
    let fresh = m.session.snapshot(&palette);
    assert_eq!(snap.cursor, fresh.cursor);
    assert_eq!(snap.history, fresh.history);
    for (row, (a, b)) in snap.lines.iter().zip(&fresh.lines).enumerate() {
        assert!(a.same_content(b), "row {row}: {:?} vs {:?}", a.text, b.text);
    }
    let (n, s) = allocations(|| m.session.snapshot_into(&palette, &mut snap));
    assert_eq!((n, s.changed), (0, 0), "{s:?}");
}
