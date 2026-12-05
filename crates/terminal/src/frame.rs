//! The terminal side of a rendered frame (TERM-002): the visible screen as styled rows, either built anew
//! ([`Session::snapshot`]) or kept up to date in a [`Snapshot`] the renderer owns ([`Session::snapshot_into`]), so an
//! unchanged row costs neither a rebuild nor a heap allocation.
//!
//! Which rows may have changed comes from alacritty's own damage (`Term::damage`) plus what alacritty doesn't track:
//! OSC 133 marks written straight into the grid ([`crate::marks`]), the selection, the hovered link, find matches, the
//! display offset, the alternate screen, the size and the palette. Damage is only a hint for which rows to look at: a
//! row that may have changed is filled again into a spare row and gets a new version only if its content differs. A
//! row flagged without need costs one fill; a changed row that is not flagged would be drawn stale, so every input of
//! a row's look must either be damage-tracked or be compared here.
//!
//! Rules that keep that true:
//! - [`RowCtx::fill`] depends only on that row's cells and the [`RowCtx`], never on a neighbour row.
//! - Code that writes cells with `Term::grid_mut` (outside alacritty's `Handler`, so without damage) must set the
//!   session's marks-written flag. The test `direct_grid_writes_are_known` lists every such place.
//! - This module never touches the notice flags ([`crate::Session::take_damage`] owns the output notice).
//!
//! In debug builds every kept frame is checked against a full refill of every row (see [`set_frame_oracle`]).

use crate::marks;
use crate::palette::{self, Palette};
use crate::search::Find;
use crate::{Cursor, LinkKey, Listener, Run, Session, Snapshot, SnapshotLine, feed};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::selection::SelectionRange;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::search::Match;
use alacritty_terminal::term::{Term, TermDamage, TermMode};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// What one [`Session::snapshot_into`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameStats {
    /// Rows whose content changed (their [`SnapshotLine::version`] is new in this snapshot).
    pub changed: usize,
    /// Rows filled from the grid (looked at again); `changed` of them really changed.
    pub filled: usize,
}

/// Whether every kept frame is compared with a full refill. On by default in debug builds (so every test of the
/// crate checks the damage logic), off in release builds.
static FRAME_ORACLE: AtomicBool = AtomicBool::new(cfg!(debug_assertions));

/// Turns the kept-frame check of [`Session::snapshot_into`] on or off for the whole process: with it on, every row it
/// didn't refill is filled again and must equal what the snapshot holds, or the frame panics. Timing tests turn it
/// off; nothing else should.
#[doc(hidden)]
pub fn set_frame_oracle(on: bool) {
    FRAME_ORACLE.store(on, Ordering::Relaxed);
}

/// Row versions: unique across sessions, never 0 (0 = not versioned).
static NEXT_VERSION: AtomicU64 = AtomicU64::new(1);

fn next_version() -> u64 {
    NEXT_VERSION.fetch_add(1, Ordering::Relaxed)
}

/// What the session knows about the rows it last handed out: the current version of each visible row, and the
/// inputs to a row's look that alacritty's damage doesn't cover. Every buffer is sized by the visible screen (or the
/// visible find matches), never by output.
#[derive(Default)]
pub(crate) struct FrameState {
    /// Current content version of each visible row.
    versions: Vec<u64>,
    /// Rows that may have changed since the versions were set (scratch for one frame).
    suspect: Vec<bool>,
    cols: usize,
    display_offset: usize,
    alt_screen: bool,
    selection: Option<SelectionRange>,
    hover: Option<LinkKey>,
    find_visible: Vec<Match>,
    find_current: Option<Match>,
    /// The kept-frame check's own row buffer.
    oracle: SnapshotLine,
}

impl FrameState {
    /// Flags the visible rows between grid lines `top` and `bottom` (inclusive).
    fn suspect_rows(&mut self, top: Line, bottom: Line, display_offset: usize) {
        let offset = i64::try_from(display_offset).unwrap_or(i64::MAX);
        let rows = i64::try_from(self.suspect.len()).unwrap_or(0);
        let first = (i64::from(top.0) + offset).max(0);
        let last = (i64::from(bottom.0) + offset).min(rows - 1);
        for r in first..=last {
            if let Some(s) = usize::try_from(r)
                .ok()
                .and_then(|r| self.suspect.get_mut(r))
            {
                *s = true;
            }
        }
    }
}

/// Everything a row's look depends on besides its own cells.
pub(crate) struct RowCtx<'a> {
    palette: &'a Palette,
    colors: &'a Colors,
    selection: Option<SelectionRange>,
    visible: &'a [Match],
    current: Option<&'a Match>,
    hover: Option<&'a LinkKey>,
    display_offset: usize,
    cols: usize,
}

impl<'a> RowCtx<'a> {
    pub(crate) fn new(
        t: &'a Term<Listener>,
        palette: &'a Palette,
        find: Option<&'a Find>,
        hover: Option<&'a LinkKey>,
    ) -> RowCtx<'a> {
        let (visible, current) = match find {
            Some(f) => (f.visible.as_slice(), f.current.as_ref()),
            None => (&[][..], None),
        };
        RowCtx {
            palette,
            colors: t.colors(),
            selection: t.selection.as_ref().and_then(|s| s.to_range(t)),
            visible,
            current,
            hover,
            display_offset: t.grid().display_offset(),
            cols: t.columns(),
        }
    }

    /// Fills `line` with visible row `row` (0 = top of the view), reusing its buffers. A pure function of that row's
    /// cells and `self`: alacritty damages only the rows it writes, so a row's look must never depend on another row.
    pub(crate) fn fill(&self, t: &Term<Listener>, row: usize, line: &mut SnapshotLine) {
        line.text.clear();
        line.runs.clear();
        line.mark = marks::RowMark::default();
        let palette = self.palette;
        let grid_line = Line(
            i32::try_from(row).unwrap_or(i32::MAX)
                - i32::try_from(self.display_offset).unwrap_or(0),
        );
        let cells = &t.grid()[grid_line];
        // Matches are in grid order: start at the first one that doesn't end before this row.
        let row_start = Point::new(grid_line, Column(0));
        let mut match_idx = self.visible.partition_point(|m| *m.end() < row_start);
        for col in 0..self.cols {
            let cell = &cells[Column(col)];
            // The right half of a wide character is drawn by the character. A leading spacer (the last column, when
            // a wide character wrapped to the next row) is kept as the blank it shows: alacritty clears that flag
            // when the next row is written, without damaging this one, so the row must not depend on it.
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let point = Point::new(grid_line, Column(col));
            let selected = self.selection.is_some_and(|s| s.contains(point));
            let mut fg =
                palette.resolve(cell.fg, self.colors, true, cell.flags.contains(Flags::BOLD));
            let mut bg = palette.resolve_bg(cell.bg, self.colors);
            if cell.flags.contains(Flags::INVERSE) {
                let b = bg.unwrap_or(palette.background);
                bg = Some(fg);
                fg = b;
            }
            if cell.flags.contains(Flags::DIM) {
                fg = palette::dim(fg);
            }
            if cell.flags.contains(Flags::HIDDEN) {
                fg = bg.unwrap_or(palette.background);
            }
            if !selected {
                match search_highlight(self.visible, self.current, point, &mut match_idx) {
                    Highlight::None => {}
                    Highlight::Match => bg = Some(palette.search_match),
                    Highlight::Current => {
                        bg = Some(palette.search_current);
                        fg = palette.search_current_text;
                    }
                }
            }
            let ch = if cell.c == '\0' { ' ' } else { cell.c };
            let start = line.text.len();
            line.text.push(ch);
            if let Some(extra) = cell.zerowidth() {
                if col == 0 {
                    line.mark = marks::cell_mark(cell);
                }
                // Mark sentinels are never drawn (TERM-010).
                for z in extra.iter().filter(|z| !marks::is_sentinel(**z)) {
                    line.text.push(*z);
                }
            }
            let link = cell.hyperlink();
            let link_hover = match (&link, self.hover) {
                (Some(l), Some(h)) => *l == h.0,
                _ => false,
            };
            let run = Run {
                len: line.text.len() - start,
                fg,
                bg,
                bold: cell.flags.contains(Flags::BOLD),
                italic: cell.flags.contains(Flags::ITALIC),
                underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
                selected,
                link: link.is_some(),
                link_hover,
            };
            match line.runs.last_mut() {
                Some(last) if last.same_style(&run) => last.len += run.len,
                _ => line.runs.push(run),
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Highlight {
    None,
    Match,
    Current,
}

/// Highlight of the cell at `p`. Cells arrive in grid order, so `idx` only moves forward: O(cells + matches) per row.
fn search_highlight(
    visible: &[Match],
    current: Option<&Match>,
    p: Point,
    idx: &mut usize,
) -> Highlight {
    while visible.get(*idx).is_some_and(|m| *m.end() < p) {
        *idx += 1;
    }
    match visible.get(*idx) {
        Some(m) if *m.start() <= p => {
            if current == Some(m) {
                Highlight::Current
            } else {
                Highlight::Match
            }
        }
        _ => Highlight::None,
    }
}

impl Run {
    fn same_style(&self, o: &Run) -> bool {
        self.fg == o.fg
            && self.bg == o.bg
            && self.bold == o.bold
            && self.italic == o.italic
            && self.underline == o.underline
            && self.selected == o.selected
            && self.link == o.link
            && self.link_hover == o.link_hover
    }
}

impl Snapshot {
    /// Cursor, size and modes (cheap; every frame). The cursor is never part of a row's content: alacritty damages
    /// its row on every frame, and a renderer draws it from here.
    fn fill_header(&mut self, t: &Term<Listener>) {
        let content = t.renderable_content();
        let mode = content.mode;
        let display_offset = content.display_offset;
        self.cursor =
            alacritty_terminal::term::point_to_viewport(display_offset, content.cursor.point).map(
                |p| Cursor {
                    col: u16::try_from(p.column.0).unwrap_or(u16::MAX),
                    row: u16::try_from(p.line).unwrap_or(u16::MAX),
                    visible: mode.contains(TermMode::SHOW_CURSOR),
                },
            );
        self.cols = u16::try_from(t.columns()).unwrap_or(u16::MAX);
        self.rows = u16::try_from(t.screen_lines()).unwrap_or(u16::MAX);
        self.display_offset = display_offset;
        self.history = t.grid().history_size();
        self.app_cursor = mode.contains(TermMode::APP_CURSOR);
        self.bracketed_paste = mode.contains(TermMode::BRACKETED_PASTE);
        self.alt_screen = mode.contains(TermMode::ALT_SCREEN);
    }
}

impl Session {
    /// Heap bytes the session keeps for kept frames besides one row buffer of the debug check: row versions and flags
    /// (sized by the view) and the find matches last drawn (sized by the matches near the view). For tests.
    #[doc(hidden)]
    pub fn frame_state_bytes(&self) -> usize {
        let fs = self.frame.lock().unwrap_or_else(|e| e.into_inner());
        fs.versions.capacity() * std::mem::size_of::<u64>()
            + fs.suspect.capacity()
            + fs.find_visible.capacity() * std::mem::size_of::<Match>()
    }

    /// Visible screen as styled lines, resolved against `palette`, in a new [`Snapshot`]. While a find is active, its
    /// matches near the view are painted with `palette.search_match` and the current one with `palette.search_current`
    /// (selection wins over both). Builds every row and allocates; it reads no damage, so it can be called beside a
    /// renderer that uses [`Session::snapshot_into`]. Lines are not versioned (`version` 0).
    pub fn snapshot(&self, palette: &Palette) -> Snapshot {
        let mut snap = Snapshot::default();
        let mut t = self.term.lock();
        feed::clamp_display_offset(&mut t);
        let hover = self.hover.lock().unwrap_or_else(|e| e.into_inner());
        let mut find_slot = self.find.lock().unwrap_or_else(|e| e.into_inner());
        let find = find_slot.as_mut().map(|f| {
            f.refresh_visible(&t);
            &*f
        });
        let ctx = RowCtx::new(&t, palette, find, hover.as_ref());
        snap.lines
            .resize_with(t.screen_lines(), SnapshotLine::default);
        for (row, line) in snap.lines.iter_mut().enumerate() {
            ctx.fill(&t, row, line);
        }
        snap.fill_header(&t);
        snap
    }

    /// Brings `snap` up to date with the visible screen (the same content [`Session::snapshot`] builds), filling
    /// again only the rows that may have changed since `snap` was last brought up to date, and reusing its buffers:
    /// once they have their working size it allocates nothing (except while a find is active: its pass over the view
    /// runs per frame). A row whose content changed gets a new [`SnapshotLine::version`].
    ///
    /// Row versions are kept in the session, so several snapshots can be kept from one session (each with its own
    /// palette); a new or resized `snap` is filled completely. Takes the terminal's damage but never the output notice:
    /// call [`Session::take_damage`] first, as before any read of the screen for a frame.
    pub fn snapshot_into(&self, palette: &Palette, snap: &mut Snapshot) -> FrameStats {
        let mut t = self.term.lock();
        feed::clamp_display_offset(&mut t);
        let mut fs = self.frame.lock().unwrap_or_else(|e| e.into_inner());
        let fs = &mut *fs;
        let rows = t.screen_lines();
        let cols = t.columns();
        if fs.versions.len() != rows || fs.cols != cols {
            // One shared version for now; every row is suspect, so each gets its own below.
            fs.versions.clear();
            fs.versions.resize(rows, next_version());
            fs.cols = cols;
            fs.suspect.clear();
            fs.suspect.resize(rows, true);
        }
        match t.damage() {
            TermDamage::Full => fs.suspect.fill(true),
            TermDamage::Partial(lines) => {
                for d in lines {
                    if let Some(s) = fs.suspect.get_mut(d.line) {
                        *s = true;
                    }
                }
            }
        }
        t.reset_damage();
        let t = &*t;
        // Marks are written straight into cells, around alacritty's damage.
        if self.marks_written.swap(false, Ordering::AcqRel) {
            fs.suspect.fill(true);
        }
        let display_offset = t.grid().display_offset();
        let alt_screen = t.mode().contains(TermMode::ALT_SCREEN);
        if display_offset != fs.display_offset || alt_screen != fs.alt_screen {
            fs.display_offset = display_offset;
            fs.alt_screen = alt_screen;
            fs.suspect.fill(true);
        }
        // The selection changes without damage (user drags, and output that erases or moves it): compare ranges and
        // look again at the rows of the old and the new one.
        let selection = t.selection.as_ref().and_then(|s| s.to_range(t));
        if selection != fs.selection {
            for range in [fs.selection, selection].into_iter().flatten() {
                fs.suspect_rows(range.start.line, range.end.line, display_offset);
            }
            fs.selection = selection;
        }
        let hover = self.hover.lock().unwrap_or_else(|e| e.into_inner());
        if *hover != fs.hover {
            fs.hover.clone_from(&hover);
            fs.suspect.fill(true);
        }
        let mut find_slot = self.find.lock().unwrap_or_else(|e| e.into_inner());
        let find = find_slot.as_mut().map(|f| {
            f.refresh_visible(t);
            &*f
        });
        let (visible, current) = match find {
            Some(f) => (f.visible.as_slice(), f.current.as_ref()),
            None => (&[][..], None),
        };
        if visible != fs.find_visible.as_slice() || current != fs.find_current.as_ref() {
            fs.find_visible.clear();
            fs.find_visible.extend(visible.iter().cloned());
            fs.find_current = current.cloned();
            fs.suspect.fill(true);
        }
        // This snapshot: new, resized or drawn in other colours → every row is filled again.
        if snap.palette.as_ref() != Some(palette) {
            match &mut snap.palette {
                Some(p) => p.clone_from(palette),
                None => snap.palette = Some(palette.clone()),
            }
            fs.suspect.fill(true);
            snap.lines.iter_mut().for_each(|l| l.version = 0);
        }
        if snap.lines.len() != rows || usize::from(snap.cols) != cols {
            snap.lines.resize_with(rows, SnapshotLine::default);
            snap.lines.iter_mut().for_each(|l| l.version = 0);
        }
        let ctx = RowCtx::new(t, palette, find, hover.as_ref());
        let mut stats = FrameStats::default();
        for (row, line) in snap.lines.iter_mut().enumerate() {
            let (current, suspect) = (fs.versions[row], fs.suspect[row]);
            if line.version == current {
                if !suspect {
                    continue;
                }
                // Maybe changed: fill aside and keep the version if the content is the same (alacritty damages the
                // cursor row on every frame).
                stats.filled += 1;
                ctx.fill(t, row, &mut snap.scratch);
                if snap.scratch.same_content(line) {
                    continue;
                }
                std::mem::swap(line, &mut snap.scratch);
                let v = next_version();
                fs.versions[row] = v;
                line.version = v;
            } else {
                // This snapshot is behind (new, resized, recoloured, or another snapshot took the damage): an
                // unflagged row is still the version the session knows.
                stats.filled += 1;
                ctx.fill(t, row, line);
                line.version = if suspect {
                    let v = next_version();
                    fs.versions[row] = v;
                    v
                } else {
                    current
                };
            }
            stats.changed += 1;
        }
        fs.suspect.fill(false);
        if FRAME_ORACLE.load(Ordering::Relaxed) {
            for (row, line) in snap.lines.iter().enumerate() {
                ctx.fill(t, row, &mut fs.oracle);
                assert!(
                    fs.oracle.same_content(line),
                    "kept frame differs from a full refill at row {row}:\n kept:  {:?}\n fresh: {:?}",
                    line.text,
                    fs.oracle.text
                );
            }
        }
        snap.fill_header(t);
        stats
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    /// Writes that bypass alacritty's `Handler` (and so its damage) must set the session's marks-written flag. This
    /// lists every place that takes the grid mutably; a new one fails here until it is reviewed for that and added.
    #[test]
    fn direct_grid_writes_are_known() {
        // Split so this file doesn't count itself.
        let needle = concat!(".grid", "_mut()");
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut found = BTreeMap::new();
        for entry in std::fs::read_dir(dir).expect("src") {
            let path = entry.expect("entry").path();
            if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).expect("read");
                let n = text.matches(needle).count();
                if n > 0 {
                    let name = path.file_name().unwrap().to_string_lossy().into_owned();
                    found.insert(name, n);
                }
            }
        }
        // marks.rs: `push` and `remove`, both set the flag. lib.rs: `clear_scrollback` drops history only (the view
        // returns to the bottom, a display-offset change the frame compares).
        let expected: BTreeMap<String, usize> =
            [("marks.rs".to_string(), 2), ("lib.rs".to_string(), 1)].into();
        assert_eq!(
            found, expected,
            "a new direct grid write: make it set the marks-written flag (frame.rs) and update this list"
        );
    }
}
