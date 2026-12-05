//! Differential test for damage-tracked frames (TERM-002): after random output and random UI operations, a snapshot
//! kept up to date with `Session::snapshot_into` must show exactly what a freshly built `Session::snapshot` shows, and
//! a row whose version did not change must not have changed. Two snapshots are kept on one session, each in its own
//! palette (one of them often several operations behind). Fixed seeds; a failure prints its seed and step. In debug
//! builds every kept frame is also checked against a full refill inside `snapshot_into`.
//!
//! Covers: plain, colour and wide text (also at the right margin), cursor moves, erases, insert mode (also held on
//! over many frames), scroll regions, reverse index and scroll up/down (also while scrolled back), insert/delete lines
//! and characters, RIS, the alternate screen, synchronized updates, OSC 133 marks, OSC 8 links (also enough of them to
//! evict old targets from the link table) and link hover, selection (also erased by output), find, scrolling back
//! while output arrives, clearing the scrollback while scrolled back, resizes (reflow, also A → B → A between two
//! frames) and palette changes.
//!
//! `kept_snapshots_always_equal_fresh_ones` runs a few seeds on every test run; the ignored
//! `kept_snapshots_always_equal_fresh_ones_long` runs many (`MYXTERM_FRAME_DIFF_SEEDS`, default 200):
//! `cargo nextest run -p myxterm-terminal --test frame_diff --run-ignored only`.

mod support;

use myxterm_terminal::{
    Palette, SearchOptions, SelectKind, Size, Snapshot, SnapshotLine, links::MAX_LINKS,
};
use support::Mem;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

fn piece(r: &mut Rng, cols: u16, rows: u16) -> String {
    let words = ["alpha", "beta ", "gamma", "δέλτα", "x", "  ", "README.md"];
    match r.below(31) {
        0..=5 => (0..1 + r.below(4))
            .map(|_| words[r.below(words.len() as u64) as usize])
            .collect(),
        6 => "漢字かな".into(),
        7 => format!("\x1b[{};{}H漢", 1 + r.below(u64::from(rows)), cols),
        8 => format!("\x1b[38;5;{}m", r.below(256)),
        9 => format!(
            "\x1b[48;2;{};{};{}m",
            r.below(256),
            r.below(256),
            r.below(256)
        ),
        10 => "\x1b[0m".into(),
        11 => "\r\n".into(),
        12 => format!(
            "\x1b[{};{}H",
            1 + r.below(u64::from(rows)),
            1 + r.below(u64::from(cols))
        ),
        13 => ["\x1b[2J", "\x1b[J", "\x1b[1J", "\x1b[K", "\x1b[2K"][r.below(5) as usize].into(),
        14 => ["\x1b[4h", "\x1b[4l"][r.below(2) as usize].into(),
        15 => {
            let top = 1 + r.below(u64::from(rows));
            let bottom = top + r.below(u64::from(rows));
            format!("\x1b[{top};{bottom}r")
        }
        16 => "\x1b[r".into(),
        17 => ["\x1bM", "\x1b[2S", "\x1b[T", "\x1bD"][r.below(4) as usize].into(),
        18 => ["\x1b[3@", "\x1b[2P", "\x1b[2L", "\x1b[M", "\x1b[5X"][r.below(5) as usize].into(),
        19 => {
            if r.chance(10) {
                "\x1bc".into()
            } else {
                "\x1b[1m\x1b[3m\x1b[4m".into()
            }
        }
        20 => ["\x1b[?1049h", "\x1b[?1049l"][r.below(2) as usize].into(),
        // A synchronized update, complete within one piece (the stream reader flushes an open one on a timer).
        21 => format!(
            "\x1b[?2026h\x1b[{}Hsync{}\x1b[?2026l",
            1 + r.below(u64::from(rows)),
            r.below(9)
        ),
        22 => match r.below(4) {
            0 => "\x1b]133;A\x07$ ".into(),
            1 => "\x1b]133;B\x07".into(),
            2 => "\x1b]133;C\x07\r\n".into(),
            _ => format!("\x1b]133;D;{}\x07", r.below(3)),
        },
        23 => format!(
            "\x1b]8;;https://example.com/{}\x07link{}\x1b]8;;\x07",
            r.below(3),
            r.below(3)
        ),
        24 => "\x07".into(),
        25 => "\x1b[7mrev\x1b[27m\x1b[2mdim\x1b[22m".into(),
        // Zero-width characters (combining accent, variation selector, zero-width joiner) are pushed onto the previous
        // cell without damage of their own; then a cursor move away.
        26 => {
            let zw = ["e\u{301}", "\u{2764}\u{fe0f}", "a\u{200d}", "\u{301}"][r.below(4) as usize];
            let mv = [
                "\x1b[A", "\x1b[B", "\x1b[C", "\x1b[D", "\r", "\x08", "\t", "",
            ][r.below(8) as usize];
            format!("{zw}{mv}")
        }
        27 => ["\x1b7", "\x1b8", "\t\t", "\x08\x08x"][r.below(4) as usize].into(),
        // Colour changes: OSC 4 / 104 / 10 / 11, if the filter passes them.
        28 => match r.below(4) {
            0 => format!("\x1b]4;{};rgb:12/34/56\x07", r.below(16)),
            1 => "\x1b]104\x07".into(),
            2 => "\x1b]10;rgb:aa/bb/cc\x07".into(),
            _ => "\x1b]11;rgb:01/02/03\x07".into(),
        },
        29 => "\x1b[38;5;1mred\x1b[39m\x1b[49m".into(),
        _ => "\x1b[2;5H\x1b[1K\x1b[3X".into(),
    }
}

/// What one consumer saw last frame, to check "same version ⇒ same content".
struct Consumer {
    snap: Snapshot,
    seen: Vec<(u64, SnapshotLine)>,
}

impl Consumer {
    fn new() -> Consumer {
        Consumer {
            snap: Snapshot::default(),
            seen: Vec::new(),
        }
    }

    fn frame(&mut self, m: &Mem, palette: &Palette, ctx: &str) {
        m.session.snapshot_into(palette, &mut self.snap);
        let fresh = m.session.snapshot(palette);
        let s = &self.snap;
        assert_eq!(s.lines.len(), fresh.lines.len(), "{ctx}: rows");
        assert_eq!(s.cursor, fresh.cursor, "{ctx}: cursor");
        assert_eq!(
            (s.cols, s.rows, s.display_offset, s.history, s.alt_screen),
            (
                fresh.cols,
                fresh.rows,
                fresh.display_offset,
                fresh.history,
                fresh.alt_screen
            ),
            "{ctx}: header"
        );
        for (row, (a, b)) in s.lines.iter().zip(&fresh.lines).enumerate() {
            assert!(
                a.same_content(b),
                "{ctx}: row {row} differs\n kept:  {:?}\n fresh: {:?}",
                a.text,
                b.text
            );
            assert_ne!(a.version, 0, "{ctx}: row {row} has no version");
        }
        if self.seen.len() == s.lines.len() {
            for (row, (a, (v, old))) in s.lines.iter().zip(&self.seen).enumerate() {
                if a.version == *v {
                    assert!(
                        a.same_content(old),
                        "{ctx}: row {row} changed but kept its version {v}"
                    );
                }
            }
        }
        self.seen.clear();
        self.seen
            .extend(s.lines.iter().map(|l| (l.version, l.clone())));
    }
}

fn trace() -> bool {
    std::env::var_os("MYXTERM_FRAME_DIFF_TRACE").is_some()
}

fn run(seed: u64, steps: usize) {
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let (mut cols, mut rows) = (60u16, 16u16);
    let mut m = Mem::open(cols, rows);
    let palettes = [Palette::dark(), Palette::light(), Palette::high_contrast()];
    let mut palette = 0usize;
    let (mut a, mut b) = (Consumer::new(), Consumer::new());
    for step in 0..steps {
        let ctx = format!("seed {seed} step {step}");
        let op = r.below(100);
        if trace() {
            eprintln!("{ctx}: op {op}, {cols}x{rows}");
        }
        match op {
            0..=54 => {
                let mut bytes = String::new();
                for _ in 0..1 + r.below(6) {
                    bytes.push_str(&piece(&mut r, cols, rows));
                }
                // Split at random byte offsets: sequences may arrive in pieces.
                let bytes = bytes.into_bytes();
                let mut at = 0;
                while at < bytes.len() {
                    let n = 1 + r.below(bytes.len() as u64) as usize;
                    let end = (at + n).min(bytes.len());
                    if trace() {
                        eprintln!("  write {:?}", String::from_utf8_lossy(&bytes[at..end]));
                    }
                    m.write(&bytes[at..end]);
                    at = end;
                }
            }
            55..=58 => {
                cols = 20 + r.below(100) as u16;
                rows = 4 + r.below(40) as u16;
                m.session.resize(Size {
                    cols,
                    rows,
                    cell_width: 8,
                    cell_height: 16,
                });
            }
            59..=64 => {
                let kind = [
                    SelectKind::Simple,
                    SelectKind::Word,
                    SelectKind::Line,
                    SelectKind::Block,
                ][r.below(4) as usize];
                m.session.selection_start(
                    r.below(u64::from(cols)) as u16,
                    r.below(u64::from(rows)) as u16,
                    kind,
                );
                m.session.selection_update(
                    r.below(u64::from(cols)) as u16,
                    r.below(u64::from(rows)) as u16,
                );
            }
            65..=66 => m.session.selection_clear(),
            67..=71 => m.session.scroll(r.below(9) as i32 - 3),
            72 => m.session.scroll_to_bottom(),
            73 => m.session.clear_scrollback(),
            74..=77 => {
                let links = m.session.visible_links();
                let key = if links.is_empty() || r.chance(30) {
                    None
                } else {
                    Some(links[r.below(links.len() as u64) as usize].key.clone())
                };
                m.session.set_link_hover(key);
            }
            78..=80 => {
                let q = ["a", "beta", "漢", "link"][r.below(4) as usize];
                let _ = m.session.find(q, SearchOptions::default());
            }
            81 => {
                let _ = m.session.find_step(r.chance(50));
            }
            82 => m.session.find_clear(),
            83 => palette = (palette + 1) % palettes.len(),
            // Insert mode held on over several frames (alacritty then reports full damage on every frame).
            84..=86 => {
                m.write(b"\x1b[4h");
                for i in 0..2 + r.below(3) {
                    if r.chance(50) {
                        let text = piece(&mut r, cols, rows);
                        m.write(text.as_bytes());
                    }
                    a.frame(&m, &palettes[palette], &format!("{ctx} IRM {i} (A)"));
                }
                if r.chance(50) {
                    m.write(b"\x1b[4l");
                }
            }
            // Enough new links to evict the oldest targets from the session's link table.
            87 => {
                let mut bytes = String::new();
                for i in 0..MAX_LINKS + 64 {
                    bytes.push_str(&format!(
                        "\x1b]8;;https://example.com/{seed}/{step}/{i}\x07L\x1b]8;;\x07"
                    ));
                }
                m.write(bytes.as_bytes());
            }
            // A scroll region scrolled (SU, SD, RI, LF at its bottom) while the view is scrolled back.
            88..=89 => {
                m.session.scroll(1 + r.below(6) as i32);
                let top = 1 + r.below(u64::from(rows));
                let bottom = top + r.below(u64::from(rows) - top + 1);
                let act = ["\x1b[2S", "\x1b[T", "\x1bM", "\n\n", "\x1b[3L"][r.below(5) as usize];
                let text = format!("\x1b[{top};{bottom}r\x1b[{bottom};1H{act}x{act}");
                m.write(text.as_bytes());
                if r.chance(50) {
                    a.frame(&m, &palettes[palette], &format!("{ctx} region (A)"));
                }
                if r.chance(50) {
                    m.write(b"\x1b[r");
                }
            }
            // Resize A -> B -> A with a frame in between, then a frame back at A.
            90..=91 => {
                let size = |cols, rows| Size {
                    cols,
                    rows,
                    cell_width: 8,
                    cell_height: 16,
                };
                m.session
                    .resize(size(20 + r.below(100) as u16, 4 + r.below(40) as u16));
                a.frame(&m, &palettes[palette], &format!("{ctx} at B (A)"));
                if r.chance(50) {
                    let text = piece(&mut r, cols, rows);
                    m.write(text.as_bytes());
                }
                m.session.resize(size(cols, rows));
            }
            _ => {}
        }
        // Frames are taken at random: often several operations happen between two frames.
        if r.chance(45) {
            a.frame(&m, &palettes[palette], &format!("{ctx} (A)"));
        }
        // B draws in another palette than A (each snapshot has its own palette).
        if r.chance(12) {
            b.frame(
                &m,
                &palettes[(palette + 1) % palettes.len()],
                &format!("{ctx} (B)"),
            );
        }
    }
    a.frame(&m, &palettes[palette], &format!("seed {seed} end (A)"));
    b.frame(
        &m,
        &palettes[(palette + 1) % palettes.len()],
        &format!("seed {seed} end (B)"),
    );
}

fn seeds_from_env(default: u64) -> u64 {
    std::env::var("MYXTERM_FRAME_DIFF_SEEDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// A few fixed seeds on every run. `MYXTERM_FRAME_DIFF_ONLY=<seed>` replays one seed instead (with
/// `MYXTERM_FRAME_DIFF_TRACE=1`: every operation).
#[test]
fn kept_snapshots_always_equal_fresh_ones() {
    if let Some(only) = std::env::var("MYXTERM_FRAME_DIFF_ONLY")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return run(only, 400);
    }
    for seed in 1..=seeds_from_env(4) {
        run(seed, 400);
    }
}

#[test]
#[ignore = "long: many seeds (MYXTERM_FRAME_DIFF_SEEDS, default 200)"]
fn kept_snapshots_always_equal_fresh_ones_long() {
    for seed in 1000..1000 + seeds_from_env(200) {
        run(seed, 600);
    }
}
