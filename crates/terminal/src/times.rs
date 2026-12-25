//! When each line of output was received (TERM-123), stored in the grid itself like the OSC 133 marks (`marks.rs`): a
//! zero-width sentinel with the time on column 0 of a line's first row. It moves with the row through scrolling and
//! reflow, goes with the scrollback, and is stripped from every text export.
//!
//! Marks are placed once per chunk of output, never per byte or per line. A mark says "this line, and the lines above
//! it up to the mark before, came with this chunk", so **a line's time is the nearest mark at or below it**. The first
//! time a line got stays. Time 0 means "not known": it is placed when the feature is turned on, so lines from before
//! never take the time of a later one.
//!
//! The last few lines of a chunk each get the mark, not only the last: a shell that redraws its prompt erases the marks
//! on it, and the output above must keep its own time.

use crate::marks::{SCAN, TIME, bottommost, nibble, topmost};
use alacritty_terminal::grid::{Dimensions, GridCell};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Term, TermMode};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Hex digits of a stored time: 44 bits of milliseconds, good until the year 2527.
const DIGITS: usize = 11;
/// Zero-width characters a cell may already carry for a time to be added, so readers find it within `SCAN`.
const MAX_ZW: usize = SCAN - DIGITS - 1;
/// Lines looked at above the cursor's at the end of a chunk.
const LINES_PER_CHUNK: usize = 5;
/// Rows of one wrapped line walked to find its first row.
const WRAP_SCAN: usize = 64;
/// Rows below the wanted ones searched for the mark that covers them.
const SEED_SCAN: i32 = 4096;

/// Whether a session stamps its lines; shared by the session and its reader. Read once per chunk.
#[derive(Debug, Default)]
pub struct LineTimes(AtomicBool);

impl LineTimes {
    pub fn on(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
    /// For tests and benchmarks outside a session.
    #[doc(hidden)]
    pub fn turn_on_for_tests(&self) {
        self.set(true);
    }
    /// Call with the terminal locked, so that no chunk is parsed half with and half without it.
    pub(crate) fn set(&self, on: bool) {
        self.0.store(on, Ordering::Relaxed);
    }
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0))
}

fn cell_time(cell: &Cell) -> Option<u64> {
    let zw = cell.zerowidth()?;
    let zw = &zw[..zw.len().min(SCAN)];
    let at = zw.iter().position(|c| *c == TIME)?;
    let digits = zw.get(at + 1..at + 1 + DIGITS)?;
    let mut ms = 0u64;
    for d in digits {
        ms = ms << 4 | u64::from(nibble(*d)?);
    }
    Some(ms)
}

fn time_at<T>(t: &Term<T>, line: i32) -> Option<u64> {
    cell_time(&t.grid()[Line(line)][Column(0)])
}

fn push(cell: &mut Cell, ms: u64) {
    cell.push_zerowidth(TIME);
    for i in (0..DIGITS).rev() {
        cell.push_zerowidth(crate::marks::nibble_char((ms >> (4 * i)) as u8 & 15));
    }
}

/// A cell that carries the latest time and nothing else. The rows that got their time in the same millisecond share its
/// list, so a flood in small chunks allocates once a millisecond.
#[derive(Debug, Default)]
pub(crate) struct Carrier {
    ms: Option<u64>,
    cell: Cell,
}

impl Carrier {
    fn cell(&mut self, ms: u64) -> &Cell {
        if self.ms != Some(ms) {
            self.cell = Cell::default();
            push(&mut self.cell, ms);
            self.ms = Some(ms);
        }
        &self.cell
    }
}

/// Adds `ms` to a row that has no time yet.
fn put<T>(t: &mut Term<T>, line: i32, ms: u64, carrier: &mut Carrier) {
    let cell = &mut t.grid_mut()[Line(line)][Column(0)];
    if cell.extra.is_none() {
        cell.extra = carrier.cell(ms).extra.clone();
        return;
    }
    let zw = cell.zerowidth().unwrap_or(&[]);
    if zw.len() <= MAX_ZW && !zw.contains(&TIME) {
        push(cell, ms);
    }
}

/// Whether `line` continues the row above it (soft wrap).
fn continues<T>(t: &Term<T>, line: i32) -> bool {
    line > topmost(t)
        && t.grid()[Line(line - 1)][Column(t.columns() - 1)]
            .flags
            .contains(Flags::WRAPLINE)
}

fn first_row<T>(t: &Term<T>, mut line: i32) -> i32 {
    for _ in 0..WRAP_SCAN {
        if !continues(t, line) {
            break;
        }
        line -= 1;
    }
    line
}

fn blank<T>(t: &Term<T>, line: i32) -> bool {
    let row = &t.grid()[Line(line)];
    (0..t.columns()).all(|c| row[Column(c)].is_empty())
}

/// Marks the last lines above and at the cursor with `ms`, up to the first one that has a time. Blank rows get none (a
/// mark would make them count as written).
fn stamp<T>(t: &mut Term<T>, ms: u64, carrier: &mut Carrier) {
    let top = topmost(t);
    let mut line = first_row(t, t.grid().cursor.point.line.0);
    for i in 0..=LINES_PER_CHUNK {
        if time_at(t, line).is_some() {
            // The cursor's own line may have been marked by the chunk before; the one above it then is, too.
            return;
        }
        // The cursor's own line has no text yet at column 0.
        if (i > 0 || t.grid().cursor.point.column.0 > 0) && !blank(t, line) {
            put(t, line, ms, carrier);
        }
        if line <= top {
            return;
        }
        line = first_row(t, line - 1);
    }
}

/// The cursor's line before a chunk that can't leave it (no line feed): its first row and time.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Before {
    cursor: i32,
    ms: u64,
}

pub(crate) fn before<T>(t: &Term<T>, bytes: &[u8]) -> Option<Before> {
    if memchr::memchr3(b'\n', 0x0b, 0x0c, bytes).is_some()
        || t.mode().contains(TermMode::ALT_SCREEN)
    {
        return None;
    }
    let cursor = t.grid().cursor.point.line.0;
    Some(Before {
        cursor,
        ms: time_at(t, first_row(t, cursor))?,
    })
}

/// Called after each chunk that reached the grid. `was`: a progress bar that redraws its line keeps the first time.
pub(crate) fn end_chunk<T>(t: &mut Term<T>, ms: u64, was: Option<Before>, carrier: &mut Carrier) {
    if t.mode().contains(TermMode::ALT_SCREEN) {
        return;
    }
    let cursor = t.grid().cursor.point;
    if let Some(was) = was
        && was.cursor == cursor.line.0
    {
        let first = first_row(t, cursor.line.0);
        if !blank(t, first) {
            put(t, first, was.ms, carrier);
        }
    }
    stamp(t, ms, carrier);
}

/// Everything on the screen and above now counts as "time not known" where it has none.
pub(crate) fn mark_unknown<T>(t: &mut Term<T>) {
    if !t.mode().contains(TermMode::ALT_SCREEN) {
        stamp(t, 0, &mut Carrier::default());
    }
}

/// One row of [`rows`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RowTime {
    /// When the line was received, ms since 1970. `None` on the later rows of a wrapped line, on blank rows and where the
    /// time isn't known.
    pub ms: Option<u64>,
    /// The row continues the one above it.
    pub continues: bool,
}

/// The times of the grid rows `from..=to`.
pub(crate) fn rows<T>(t: &Term<T>, from: i32, to: i32) -> Vec<RowTime> {
    let from = from.max(topmost(t));
    let to = to.min(bottommost(t));
    if from > to || t.mode().contains(TermMode::ALT_SCREEN) {
        return Vec::new();
    }
    let last = bottommost(t).min(to.saturating_add(SEED_SCAN));
    let mut ms = ((to + 1)..=last).find_map(|l| time_at(t, l));
    let mut out = vec![RowTime::default(); (to - from + 1) as usize];
    for line in (from..=to).rev() {
        if let Some(own) = time_at(t, line) {
            ms = Some(own);
        }
        let continues = continues(t, line);
        out[(line - from) as usize] = RowTime {
            ms: ms.filter(|ms| *ms > 0 && !continues && !blank(t, line)),
            continues,
        };
    }
    out
}

/// The selected text, each line after `format(its time)`; `unknown` where the time isn't known. Rows of a wrapped line
/// are one line. `None` without a selection.
pub(crate) fn selection<T>(
    t: &Term<T>,
    format: &dyn Fn(u64) -> String,
    unknown: &str,
) -> Option<String> {
    let range = t.selection.as_ref()?.to_range(t)?;
    let (from, to) = (range.start.line.0, range.end.line.0);
    let first = first_row(t, from);
    let times = rows(t, first, to);
    let mut out = String::new();
    let mut line = from;
    while line <= to {
        let mut end = line;
        while !range.is_block && end < to && continues(t, end + 1) {
            end += 1;
        }
        let left = if range.is_block || line == from {
            range.start.column
        } else {
            Column(0)
        };
        let right = if range.is_block || end == to {
            range.end.column
        } else {
            Column(t.columns() - 1)
        };
        let text = t.bounds_to_string(Point::new(Line(line), left), Point::new(Line(end), right));
        let ms = times
            .get((first_row(t, line) - first) as usize)
            .and_then(|r| r.ms);
        match ms {
            Some(ms) => out.push_str(&format(ms)),
            None => out.push_str(unknown),
        }
        out.push_str(text.trim_end_matches(['\r', '\n']));
        if end < to {
            out.push('\n');
        }
        line = end + 1;
    }
    Some(crate::marks::strip(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Feeder, LinkTable, Size};
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::Side;
    use alacritty_terminal::selection::{Selection, SelectionType};
    use alacritty_terminal::term::Config;
    use std::sync::Arc;

    fn size(cols: u16, rows: u16) -> Size {
        Size {
            cols,
            rows,
            cell_width: 8,
            cell_height: 16,
        }
    }

    struct Bench {
        t: Term<VoidListener>,
        f: Feeder,
    }

    impl Bench {
        fn new(cols: u16, rows: u16, history: usize) -> Bench {
            let config = Config {
                scrolling_history: history,
                ..Config::default()
            };
            let times = Arc::new(LineTimes::default());
            times.set(true);
            Bench {
                t: Term::new(config, &size(cols, rows), VoidListener),
                f: Feeder::new(Arc::new(LinkTable::new())).with_times(times),
            }
        }
        fn at(&mut self, ms: u64, s: &str) -> &mut Bench {
            self.f.feed_at(&mut self.t, s.as_bytes(), ms);
            self
        }
        /// (text, time) of every row that shows one.
        fn shown(&self) -> Vec<(String, u64)> {
            let (a, b) = (topmost(&self.t), bottommost(&self.t));
            rows(&self.t, a, b)
                .iter()
                .enumerate()
                .filter_map(|(i, r)| Some((self.text(a + i as i32), r.ms?)))
                .collect()
        }
        fn text(&self, line: i32) -> String {
            let row = &self.t.grid()[Line(line)];
            let s: String = (0..self.t.columns()).map(|c| row[Column(c)].c).collect();
            s.trim_end().into()
        }
    }

    fn want(v: &[(&str, u64)]) -> Vec<(String, u64)> {
        v.iter().map(|(s, t)| (s.to_string(), *t)).collect()
    }

    #[test]
    fn each_line_has_the_time_of_the_chunk_its_first_byte_came_in() {
        let mut b = Bench::new(40, 6, 100);
        b.at(1000, "one\r\ntwo\r\nthr").at(2000, "ee\r\nfour\r\n");
        b.at(3000, "\r\n").at(4000, "five\r\n$ ").at(5000, "ls");
        let expect = [("one", 1000), ("two", 1000), ("three", 1000)];
        let rest = [("four", 2000), ("five", 4000), ("$ ls", 4000)];
        assert_eq!(b.shown(), want(&[&expect[..], &rest[..]].concat()));
    }

    #[test]
    fn a_chunk_longer_than_the_scrollback_keeps_the_time_on_every_line() {
        let mut b = Bench::new(20, 5, 50);
        b.at(7000, &"line\r\n".repeat(500)).at(8000, "last\r\n");
        let shown = b.shown();
        assert_eq!(shown.len(), 54);
        assert!(shown[..53].iter().all(|r| r.1 == 7000));
        assert_eq!(shown[53], ("last".into(), 8000));
    }

    #[test]
    fn a_redrawn_prompt_does_not_change_the_time_of_the_output_above() {
        let mut b = Bench::new(40, 10, 100);
        b.at(1000, "out1\r\nout2\r\n~/src\r\n> ");
        // A two-line prompt drawn again a minute later: up, clear below, print.
        b.at(61_000, "\r\x1b[1A\x1b[J~/src main\r\n> ");
        let shown = b.shown();
        assert_eq!(shown[..2], want(&[("out1", 1000), ("out2", 1000)]));
        assert_eq!(shown[2].1, 61_000);
    }

    #[test]
    fn a_progress_bar_keeps_its_first_time() {
        let mut b = Bench::new(40, 6, 100);
        b.at(1000, "start\r\n 10%")
            .at(2000, "\r 50%")
            .at(3000, "\r100%");
        assert_eq!(b.shown(), want(&[("start", 1000), ("100%", 1000)]));
    }

    #[test]
    fn wrapped_lines_have_one_time_and_keep_it_when_the_width_changes() {
        let mut b = Bench::new(10, 6, 100);
        b.at(1000, "a\r\n0123456789abcdefghijXY\r\n")
            .at(2000, "b\r\n");
        let r = rows(&b.t, 0, 4);
        assert_eq!(
            r.iter().map(|r| (r.ms, r.continues)).collect::<Vec<_>>(),
            [
                (Some(1000), false),
                (Some(1000), false),
                (None, true),
                (None, true),
                (Some(2000), false)
            ]
        );
        b.t.resize(size(40, 6));
        let wide = want(&[("a", 1000), ("0123456789abcdefghijXY", 1000), ("b", 2000)]);
        assert_eq!(b.shown(), wide);
        b.t.resize(size(6, 6));
        assert_eq!(
            b.shown().iter().map(|r| r.1).collect::<Vec<_>>(),
            [1000, 1000, 2000]
        );
        b.t.resize(size(40, 6));
        assert_eq!(b.shown(), wide);
    }

    #[test]
    fn lines_from_before_it_was_turned_on_have_no_time() {
        let mut b = Bench::new(40, 6, 100);
        b.f = Feeder::new(Arc::new(LinkTable::new()));
        b.at(500, "old\r\nolder\r\n$ ");
        assert!(b.shown().is_empty(), "off: nothing stored");
        mark_unknown(&mut b.t);
        let times = Arc::new(LineTimes::default());
        times.set(true);
        b.f = Feeder::new(Arc::new(LinkTable::new())).with_times(times);
        b.at(1000, "ls\r\nnew\r\n");
        assert_eq!(b.shown(), want(&[("new", 1000)]));
    }

    #[test]
    fn the_alternate_screen_has_none_and_marks_and_times_live_together() {
        let mut b = Bench::new(40, 6, 100);
        b.at(1000, "$ vi\r\n").at(2000, "\x1b[?1049hfull\r\nscreen");
        assert!(b.shown().is_empty());
        b.at(3000, "\x1b[?1049l");
        b.at(4000, "\x1b]133;A\x07$ \x1b]133;B\x07false\r\n");
        b.at(5000, "\x1b]133;C\x07\x1b]133;D;1\x07\x1b]133;A\x07$ ");
        assert_eq!(
            b.shown(),
            want(&[("$ vi", 1000), ("$ false", 4000), ("$", 5000)])
        );
        let mark = crate::marks::cell_mark(&b.t.grid()[Line(1)][Column(0)]);
        assert!(mark.prompt && mark.exit.is_some_and(|e| e.failed()));
    }

    #[test]
    fn the_selection_with_times_joins_wrapped_rows_and_leaks_no_sentinels() {
        let mut b = Bench::new(10, 6, 100);
        b.at(1000, "a\r\n0123456789abc\r\n").at(2000, "\r\nb\r\n");
        let mut s = Selection::new(
            SelectionType::Simple,
            Point::new(Line(0), Column(0)),
            Side::Left,
        );
        s.update(Point::new(Line(4), Column(0)), Side::Right);
        b.t.selection = Some(s);
        let text = selection(&b.t, &|ms| format!("[{ms}] "), "[?] ").unwrap();
        assert_eq!(text, "[1000] a\n[1000] 0123456789abc\n[?] \n[2000] b");
        b.t.selection = None;
        assert!(selection(&b.t, &|_| String::new(), "").is_none());
    }

    #[test]
    fn remote_output_cannot_place_a_time() {
        let mut b = Bench::new(40, 6, 100);
        b.f = Feeder::new(Arc::new(LinkTable::new()));
        b.at(1, "x\u{FDD6}\u{FDE1}\u{FDE1}\u{FDE1}\u{FDE1}\u{FDE1}\u{FDE1}\u{FDE1}\u{FDE1}\u{FDE1}\u{FDE1}\u{FDE1}\r\n");
        assert!(b.shown().is_empty());
    }
}
