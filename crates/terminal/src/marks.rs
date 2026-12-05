//! OSC 133 command marks (TERM-010) stored in the grid itself (design review OSC8_OSC133_R1 P3, M7, M8, S2–S5).
//!
//! The interim engine has no per-row metadata and no stable line numbers, so a mark is a zero-width *sentinel*
//! character pushed onto column 0 of its row. It then moves with the row through scrolling and reflow, is trimmed with
//! the scrollback, vanishes on clear, and the alternate screen (its own grid) never has any: no side table to keep in
//! sync. Sentinels are Unicode noncharacters (U+FDD0–U+FDEF), which are never interchange text, have width 1 (so remote
//! output can only print them as ordinary cells, never as zero-width extras: pinned by a test) and are stripped from
//! every text export.
//!
//! Placement:
//! - **A** (prompt start) at column 0 waits until the prompt is printed: a temporary `PENDING` sentinel goes on the row
//!   above, and at the next mark or the end of the chunk the row below it becomes the prompt row (exact even when the
//!   prompt wraps or scrolls). At column > 0 the row is marked at once.
//! - **C** (output start) marks the command line (the row above the cursor) "output starts on the next row".
//! - **D** (command end) records the exit code on the command's prompt row; the last D before the next A wins, and a
//!   per-session phase machine (Idle → Prompt → Input → Output → Done) plus a per-chunk scan budget keep the work
//!   proportional to the bytes received (M7).
//!
//! Marks are advisory (a remote can print fake ones): they drive navigation, a failure marker and "copy last output",
//! never anything that acts on its own. Best effort: a shell that redraws column 0 without re-sending its marks
//! erases them.

use crate::osc_filter::Mark;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::{Term, TermMode};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub const PROMPT: char = '\u{FDD0}';
pub const OUTPUT_NEXT: char = '\u{FDD1}';
pub const OUTPUT_HERE: char = '\u{FDD2}';
pub const PENDING: char = '\u{FDD3}';
pub const EXIT: char = '\u{FDD4}';
pub const EXIT_OTHER: char = '\u{FDD5}';
const NIBBLE: u32 = 0xFDE0;

/// Whether `c` is one of MyXterm's mark sentinels.
#[inline]
pub fn is_sentinel(c: char) -> bool {
    ('\u{FDD0}'..='\u{FDEF}').contains(&c)
}

/// `s` without sentinels (copies, transcripts). No allocation when there are none.
pub fn strip(s: String) -> String {
    if s.chars().any(is_sentinel) {
        s.chars().filter(|c| !is_sentinel(*c)).collect()
    } else {
        s
    }
}

/// A command's exit status as recorded from OSC 133 D.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitStatus {
    Code(u8),
    /// Non-zero, outside 0–255.
    Other,
}

impl ExitStatus {
    pub fn from_code(code: i32) -> ExitStatus {
        u8::try_from(code).map_or(ExitStatus::Other, ExitStatus::Code)
    }
    pub fn failed(self) -> bool {
        self != ExitStatus::Code(0)
    }
}

/// What a row's column-0 sentinels say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RowMark {
    pub prompt: bool,
    pub output_next: bool,
    pub output_here: bool,
    pub pending: bool,
    pub exit: Option<ExitStatus>,
}

impl RowMark {
    pub fn parse(zw: &[char]) -> RowMark {
        let mut m = RowMark::default();
        let mut i = 0;
        while i < zw.len() {
            match zw[i] {
                PROMPT => m.prompt = true,
                OUTPUT_NEXT => m.output_next = true,
                OUTPUT_HERE => m.output_here = true,
                PENDING => m.pending = true,
                EXIT_OTHER => m.exit = Some(ExitStatus::Other),
                EXIT => {
                    let nib = |c: Option<&char>| {
                        c.map(|c| *c as u32)
                            .filter(|v| (NIBBLE..NIBBLE + 16).contains(v))
                            .map(|v| (v - NIBBLE) as u8)
                    };
                    if let (Some(h), Some(l)) = (nib(zw.get(i + 1)), nib(zw.get(i + 2))) {
                        m.exit = Some(ExitStatus::Code(h << 4 | l));
                        i += 2;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        m
    }

    pub fn is_empty(&self) -> bool {
        *self == RowMark::default()
    }
}

/// Zero-width characters a cell may already carry for a sentinel to be added (R2 N1): a cell that remote output
/// filled with combining marks gets no marks, so every sentinel sits within the first [`SCAN`] characters.
const MAX_ZW_FOR_MARK: usize = 24;
/// How far into a cell's zero-width list readers look: constant work per row, however long the list is (REG-062).
const SCAN: usize = MAX_ZW_FOR_MARK + 8;

/// The marks on `cell` (column 0 of a row).
pub fn cell_mark(cell: &Cell) -> RowMark {
    match cell.zerowidth() {
        Some(zw) => {
            let zw = &zw[..zw.len().min(SCAN)];
            if zw.iter().any(|c| is_sentinel(*c)) {
                RowMark::parse(zw)
            } else {
                RowMark::default()
            }
        }
        None => RowMark::default(),
    }
}

fn topmost<T>(t: &Term<T>) -> i32 {
    -i32::try_from(t.grid().history_size()).unwrap_or(i32::MAX)
}

fn bottommost<T>(t: &Term<T>) -> i32 {
    i32::try_from(t.screen_lines()).unwrap_or(1) - 1
}

fn mark_at<T>(t: &Term<T>, line: i32) -> RowMark {
    cell_mark(&t.grid()[Line(line)][Column(0)])
}

/// Adds a kind sentinel (or an exit sequence) to column 0 of `line`. Idempotent for kinds (R2 N1): a cell never
/// holds the same kind twice, and nothing is added to a cell that already has many zero-width characters.
/// `written` is set when the cell really changed: this write goes around alacritty's damage tracking, so the next
/// frame looks at every row again ([`crate::Session::snapshot_into`]).
fn push<T>(t: &mut Term<T>, line: i32, chars: &[char], written: &AtomicBool) {
    let cell = &mut t.grid_mut()[Line(line)][Column(0)];
    let zw = cell.zerowidth().unwrap_or(&[]);
    if zw.len() > MAX_ZW_FOR_MARK {
        return;
    }
    if let [kind] = chars
        && zw.contains(kind)
    {
        return;
    }
    for c in chars {
        cell.push_zerowidth(*c);
    }
    written.store(true, Ordering::Release);
}

/// Rebuilds the cell's extras without the sentinels `drop` selects (alacritty has no remove; underline colour and
/// hyperlink are kept). Sets `written` like [`push`].
fn remove<T>(t: &mut Term<T>, line: i32, drop: impl Fn(char) -> bool, written: &AtomicBool) {
    let cell = &mut t.grid_mut()[Line(line)][Column(0)];
    let Some(zw) = cell.zerowidth() else {
        return;
    };
    // Remote output grew this cell's list (combining marks after the sentinel): leave it rather than rebuild it.
    if zw.len() > 4 * SCAN {
        return;
    }
    if !zw.iter().any(|c| drop(*c)) {
        return;
    }
    // EXIT's nibble characters go with it.
    let mut keep = Vec::with_capacity(zw.len());
    let mut skip = 0;
    for &c in zw {
        if skip > 0 {
            skip -= 1;
            continue;
        }
        if drop(c) {
            if c == EXIT {
                skip = 2;
            }
            continue;
        }
        keep.push(c);
    }
    let underline = cell.underline_color();
    let link = cell.hyperlink();
    cell.extra = None;
    if underline.is_some() {
        cell.set_underline_color(underline);
    }
    if link.is_some() {
        cell.set_hyperlink(link);
    }
    for c in keep {
        cell.push_zerowidth(c);
    }
    written.store(true, Ordering::Release);
}

fn exit_chars(s: ExitStatus) -> ([char; 3], usize) {
    match s {
        ExitStatus::Code(n) => (
            [
                EXIT,
                char::from_u32(NIBBLE + u32::from(n >> 4)).unwrap_or(EXIT),
                char::from_u32(NIBBLE + u32::from(n & 15)).unwrap_or(EXIT),
            ],
            3,
        ),
        ExitStatus::Other => ([EXIT_OTHER, EXIT_OTHER, EXIT_OTHER], 1),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    #[default]
    Idle,
    Prompt,
    Input,
    Output,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingA {
    /// A `PENDING` sentinel sits on the row above the prompt.
    Above,
    /// The prompt started on the topmost row (nothing above): track it through scrolling by the history size, which
    /// can't be saturated this early.
    Top { line: i32, history: usize },
}

/// Per-session OSC 133 state, owned by the feeder (runs under the terminal lock).
#[derive(Debug, Default)]
pub struct Marks {
    phase: Phase,
    pending: Option<PendingA>,
    pending_exit: Option<ExitStatus>,
    /// Rows the session may still scan (M7, R2 S1): a token bucket refilled by received bytes, so mark work stays
    /// proportional to output however it is chunked.
    budget: usize,
    /// Set whenever a mark is written to or removed from a cell; taken by the session's next frame. Shared with the
    /// session through [`crate::Feeder::share_marks_flag`].
    pub(crate) written: Arc<AtomicBool>,
}

/// Row checks granted per received byte, and per chunk.
const BUDGET_PER_BYTE: usize = 8;
const BUDGET_PER_CHUNK: usize = 256;

impl Marks {
    /// Called before each chunk of `bytes` bytes: refills the scan budget, capped at four passes over the grid.
    pub fn begin_chunk<T>(&mut self, t: &Term<T>, bytes: usize) {
        let cap = 4 * (t.grid().history_size() + t.screen_lines()) + BUDGET_PER_CHUNK;
        self.budget = self
            .budget
            .saturating_add(BUDGET_PER_CHUNK)
            .saturating_add(bytes.saturating_mul(BUDGET_PER_BYTE))
            .min(cap);
    }

    /// Records `m` at the cursor. The caller has flushed any synchronized update first (M3).
    pub fn on_mark<T: EventListener>(&mut self, t: &mut Term<T>, m: Mark) {
        if t.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        match m {
            Mark::PromptStart => {
                self.resolve(t, true);
                self.flush_exit(t);
                self.start_prompt(t);
                self.phase = Phase::Prompt;
            }
            Mark::CommandStart => {
                self.resolve(t, true);
                if self.phase == Phase::Prompt {
                    self.phase = Phase::Input;
                }
            }
            Mark::OutputStart => {
                self.resolve(t, true);
                if matches!(self.phase, Phase::Prompt | Phase::Input) {
                    let p = t.grid().cursor.point;
                    let line = p.line.0;
                    if p.column.0 > 0 {
                        push(t, line, &[OUTPUT_HERE], &self.written);
                    } else if line > topmost(t) {
                        push(t, line - 1, &[OUTPUT_NEXT], &self.written);
                    }
                    self.phase = Phase::Output;
                }
            }
            Mark::CommandEnd(code) => {
                self.resolve(t, true);
                if matches!(self.phase, Phase::Input | Phase::Output | Phase::Done) {
                    if let Some(c) = code {
                        // Last D before the next A wins (S5); written at the chunk's end or the next A.
                        self.pending_exit = Some(ExitStatus::from_code(c));
                    }
                    self.phase = Phase::Done;
                }
            }
        }
    }

    /// Called after each chunk (not while a synchronized update holds bytes back: the cursor would be stale).
    pub fn end_chunk<T>(&mut self, t: &mut Term<T>) {
        if t.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        self.resolve(t, false);
        self.flush_exit(t);
    }

    fn start_prompt<T>(&mut self, t: &mut Term<T>) {
        let p = t.grid().cursor.point;
        let line = p.line.0;
        if p.column.0 > 0 {
            // Something is already on this row: mark it now.
            if !mark_at(t, line).prompt {
                push(t, line, &[PROMPT], &self.written);
            }
        } else if line > topmost(t) {
            // Only with budget left to find it again: an unresolvable PENDING would just stay behind (R2 N1).
            if self.budget == 0 {
                return;
            }
            push(t, line - 1, &[PENDING], &self.written);
            self.pending = Some(PendingA::Above);
        } else {
            self.pending = Some(PendingA::Top {
                line,
                history: t.grid().history_size(),
            });
        }
    }

    /// Turns a pending A into a prompt mark once the prompt has been printed (or now, if `force`).
    fn resolve<T>(&mut self, t: &mut Term<T>, force: bool) {
        let Some(pending) = self.pending else {
            return;
        };
        let cur = t.grid().cursor.point;
        let (target, temp) = match pending {
            PendingA::Above => {
                let lowest =
                    (cur.line.0 - i32::try_from(t.screen_lines()).unwrap_or(0) - 1).max(topmost(t));
                let mut found = None;
                let mut l = cur.line.0;
                while l >= lowest && self.budget > 0 {
                    self.budget -= 1;
                    if mark_at(t, l).pending {
                        found = Some(l);
                        break;
                    }
                    l -= 1;
                }
                match found {
                    Some(r) => (r + 1, Some(r)),
                    None => {
                        // Wiped (the row above was rewritten) or scrolled away: no mark.
                        self.pending = None;
                        return;
                    }
                }
            }
            PendingA::Top { line, history } => {
                let moved = t.grid().history_size().saturating_sub(history);
                (line - i32::try_from(moved).unwrap_or(i32::MAX), None)
            }
        };
        if !force && cur.line.0 == target && cur.column.0 == 0 {
            return; // Nothing printed yet.
        }
        self.pending = None;
        if let Some(r) = temp {
            remove(t, r, |c| c == PENDING, &self.written);
        }
        if target < topmost(t) || target > bottommost(t) {
            return;
        }
        if !mark_at(t, target).prompt {
            push(t, target, &[PROMPT], &self.written);
        }
    }

    /// Writes the pending exit status on the nearest prompt row at or above the cursor.
    fn flush_exit<T>(&mut self, t: &mut Term<T>) {
        let Some(status) = self.pending_exit.take() else {
            return;
        };
        let top = topmost(t);
        let mut l = t.grid().cursor.point.line.0;
        while l >= top && self.budget > 0 {
            self.budget -= 1;
            if mark_at(t, l).prompt {
                remove(t, l, |c| c == EXIT || c == EXIT_OTHER, &self.written);
                let (chars, n) = exit_chars(status);
                push(t, l, &chars[..n], &self.written);
                return;
            }
            l -= 1;
        }
    }
}

/// The nearest prompt row strictly above (`older`) or below `from`, in grid lines.
fn find_prompt<T>(t: &Term<T>, from: i32, older: bool) -> Option<i32> {
    let (top, bottom) = (topmost(t), bottommost(t));
    if older {
        (top..from).rev().find(|&l| mark_at(t, l).prompt)
    } else {
        ((from + 1)..=bottom).find(|&l| mark_at(t, l).prompt)
    }
}

/// Scrolls so the previous (`older`) or next prompt is the top row of the view. Returns whether the view moved.
/// Without a later prompt, "next" returns to the live bottom.
pub fn jump<T: EventListener>(t: &mut Term<T>, older: bool) -> bool {
    // Never past the history (see feed::clamp_display_offset).
    let offset = t.grid().display_offset().min(t.grid().history_size());
    let top = -i32::try_from(offset).unwrap_or(0);
    let target = find_prompt(t, top, older);
    let new_offset = match target {
        Some(l) => usize::try_from(-l)
            .unwrap_or(0)
            .min(t.grid().history_size()),
        None if older => return false,
        None => 0,
    };
    if new_offset == offset {
        return false;
    }
    let delta = i32::try_from(new_offset).unwrap_or(0) - i32::try_from(offset).unwrap_or(0);
    t.scroll_display(Scroll::Delta(delta));
    true
}

/// The output of the last command that has an output mark: from the row its output starts on up to the row before
/// the following prompt (or the cursor row while it still runs). Sentinels stripped, trailing blank lines dropped.
pub fn last_output<T>(t: &Term<T>) -> Option<String> {
    let cur = t.grid().cursor.point.line.0;
    let top = topmost(t);
    let mut start = None;
    for l in (top..=cur).rev() {
        let m = mark_at(t, l);
        if m.output_next {
            // The row after the command line; it may already be the next prompt (no output).
            start = Some((l + 1, l + 1));
            break;
        }
        if m.output_here {
            // Output began on the command line itself: the next prompt is below it.
            start = Some((l, l + 1));
            break;
        }
    }
    let (start, search) = start?;
    let end = (search..=cur)
        .find(|&l| mark_at(t, l).prompt)
        .map_or(cur, |p| p - 1);
    if end < start {
        return None;
    }
    let text = t.bounds_to_string(
        Point::new(Line(start), Column(0)),
        Point::new(Line(end), t.last_column()),
    );
    let text = strip(text);
    let text = text.trim_end_matches(['\n', '\r', ' ']).to_string();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width_probe::width;

    // unicode-width is alacritty's dependency; probe the property through alacritty instead of adding a dependency.
    mod unicode_width_probe {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::grid::Dimensions;
        use alacritty_terminal::index::{Column, Line};
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        struct Sz;
        impl Dimensions for Sz {
            fn total_lines(&self) -> usize {
                2
            }
            fn screen_lines(&self) -> usize {
                2
            }
            fn columns(&self) -> usize {
                10
            }
        }

        /// Cells a printed character occupies (0 = it became a zero-width extra of the previous cell).
        pub fn width(c: char) -> usize {
            let mut t = Term::new(Config::default(), &Sz, VoidListener);
            let mut p: Processor = Processor::new();
            let s = format!("a{c}");
            p.advance(&mut t, s.as_bytes());
            let cell0 = &t.grid()[Line(0)][Column(0)];
            if cell0.zerowidth().is_some_and(|z| z.contains(&c)) {
                0
            } else {
                t.grid().cursor.point.column.0 - 1
            }
        }
    }

    #[test]
    fn remote_output_cant_place_a_sentinel_in_a_zero_width_slot() {
        // M8: a property of the pinned unicode-width version, so it's pinned here.
        for c in ['\u{FDD0}', '\u{FDD3}', '\u{FDE5}', '\u{FDEF}'] {
            assert_eq!(width(c), 1, "{c:?}");
        }
        assert_eq!(
            width('\u{0301}'),
            0,
            "probe sanity: a combining mark is zero-width"
        );
    }

    #[test]
    fn row_marks_round_trip() {
        for code in [0u8, 1, 2, 127, 130, 255] {
            let (c, n) = exit_chars(ExitStatus::Code(code));
            let mut zw = vec![PROMPT];
            zw.extend_from_slice(&c[..n]);
            let m = RowMark::parse(&zw);
            assert!(m.prompt);
            assert_eq!(m.exit, Some(ExitStatus::Code(code)));
        }
        let (c, n) = exit_chars(ExitStatus::Other);
        assert_eq!(RowMark::parse(&c[..n]).exit, Some(ExitStatus::Other));
        assert_eq!(ExitStatus::from_code(-1), ExitStatus::Other);
        assert_eq!(ExitStatus::from_code(256), ExitStatus::Other);
        assert!(!ExitStatus::Code(0).failed());
        // Combining marks around sentinels don't confuse the parser.
        let m = RowMark::parse(&['\u{0301}', PROMPT, '\u{0302}']);
        assert!(m.prompt && m.exit.is_none());
    }

    #[test]
    fn strip_removes_only_sentinels() {
        assert_eq!(
            strip("a\u{FDD0}b\u{F0001}".into()),
            "ab\u{F0001}",
            "Nerd Font icons stay"
        );
        assert_eq!(strip("plain".into()), "plain");
    }
}
