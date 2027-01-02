//! Long lines without wrapping (TERM-146): a view over the grid that shows every line the terminal had wrapped as one
//! line and moves sideways. The grid, the parser and the size the program sees stay as they are; what a frame, a click
//! or a selection needs is worked out from the wrap flags of the rows in view, so the cost follows the screen and never
//! the scrollback.
//!
//! - **Up and down** the place is still the grid's own view offset, so output, reflow and trimming move it as they always
//!   do. Scrolled back, the line that holds the offset's row is at the top. At the live end fewer lines than rows would
//!   be left, so lines from the scrollback fill the top ([`live_first`]).
//! - **Sideways** the first column shown is [`State::x`]. It follows the cursor from a key press until Enter.
//! - A full-screen program and one that uses the mouse get the plain grid ([`LongLines::active`]).

use crate::marks::{self, bottommost, topmost};
use crate::{
    Cursor, Highlight, Listener, Look, Palette, Session, Snapshot, SnapshotLine, search_highlight,
    times,
};
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, GridCell, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::{Flags, Hyperlink};
use alacritty_terminal::term::{Term, TermMode};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

/// A line of more rows (20,000 characters at 80 columns) is shown in pieces of this many, the first one of up to twice as
/// many, so that one endless line can't make a frame walk the whole scrollback. The pieces start at fixed rows of the
/// scrollback; once that is full, they move along the line as it scrolls.
const MAX_ROWS: i32 = 256;

/// The view's place sideways, for the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sideways {
    /// The first column shown.
    pub offset: usize,
    /// Columns there are to show: the longest line in view. No more than the pane's columns: nothing to scroll.
    pub total: usize,
}

#[derive(Default)]
pub(crate) struct LongLines {
    on: AtomicBool,
    state: Mutex<State>,
}

impl LongLines {
    pub fn on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    pub fn set(&self, on: bool) {
        self.on.store(on, Ordering::Relaxed);
    }

    /// Whether lines are joined now: on, no program has the whole screen or the mouse, and copy mode is off.
    #[inline]
    pub fn active(&self, mode: &TermMode) -> bool {
        self.on() && !mode.intersects(TermMode::ALT_SCREEN | TermMode::MOUSE_MODE | TermMode::VI)
    }

    /// Lock order: the terminal, the find state, then this.
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Where the live view started when it was last looked at.
#[derive(Debug, Clone, Copy)]
struct Hold {
    /// Counted from the oldest row of the scrollback.
    row: i64,
    history: usize,
    cols: usize,
}

/// A block (Alt) selection of the joined lines: the engine keeps its two corners as a plain selection, which moves with
/// the output; the columns between them are the lines', not the grid's.
#[derive(Debug, Clone, Copy)]
struct Block {
    /// The corner that stays is the earlier one.
    anchor_first: bool,
    /// The pointer went to another cell since the press.
    moved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Follow {
    No,
    /// The line being typed, by its first row counted from the oldest one. `None` where rows can't be told apart by
    /// their number (a full scrollback).
    Line(Option<i64>),
}

pub(crate) struct State {
    /// The first column asked for.
    x: usize,
    follow: Follow,
    hold: Option<Hold>,
    /// The first row of the screen when it was cleared, counted from the oldest one: it starts a line, whatever the row
    /// above it says. Clearing leaves the wrap flag of a line that reached down to the next, blank row.
    cut: Option<i64>,
    block: Option<Block>,
    /// Rows the scrollback can hold.
    limit: usize,
}

impl Default for State {
    fn default() -> State {
        State {
            x: 0,
            follow: Follow::No,
            hold: None,
            cut: None,
            block: None,
            limit: crate::SCROLLBACK_LINES,
        }
    }
}

impl State {
    /// The scrollback holds `limit` rows from now on. Places counted from its oldest row mean nothing any more.
    pub(crate) fn set_limit(&mut self, limit: usize) {
        self.limit = limit;
        (self.hold, self.cut, self.block) = (None, None, None);
    }

    pub(crate) fn limit(&self) -> usize {
        self.limit
    }
}

/// One line of the view: these rows of the grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Joined {
    pub first: i32,
    pub last: i32,
}

#[derive(Debug, Clone)]
pub(crate) struct View {
    /// At most as many as the screen has rows, oldest first; never empty.
    pub lines: Vec<Joined>,
    /// The first line of the live end.
    live_first: i32,
    cut: i32,
    /// The cursor's column in its line.
    pub cursor: usize,
    pub x: usize,
    pub total: usize,
}

fn wraps<T>(t: &Term<T>, row: i32) -> bool {
    t.grid()[Line(row)][Column(t.columns() - 1)]
        .flags
        .contains(Flags::WRAPLINE)
}

/// Whether `row` belongs to the line of the row above it. `cut`: [`State::cut`].
fn continues<T>(t: &Term<T>, cut: i32, row: i32) -> bool {
    row > topmost(t) && row != cut && wraps(t, row - 1) && !breaks(t, row)
}

/// Whether a line of more than [`MAX_ROWS`] rows is cut before `row`.
fn breaks<T>(t: &Term<T>, row: i32) -> bool {
    let from_top = row - topmost(t);
    from_top % MAX_ROWS == 0 && from_top >= MAX_ROWS && (row - MAX_ROWS..row).all(|r| wraps(t, r))
}

/// The first row of the line that holds `row`.
pub(crate) fn first_row<T>(t: &Term<T>, cut: i32, mut row: i32) -> i32 {
    while continues(t, cut, row) {
        row -= 1;
    }
    row
}

fn last_row<T>(t: &Term<T>, cut: i32, mut row: i32) -> i32 {
    while row < bottommost(t) && continues(t, cut, row + 1) {
        row += 1;
    }
    row
}

/// The cells `row` adds to its line: a wide character that didn't fit leaves a filler in the last one.
fn cells<T>(t: &Term<T>, row: i32) -> usize {
    let last = t.columns() - 1;
    let filler = t.grid()[Line(row)][Column(last)]
        .flags
        .contains(Flags::LEADING_WIDE_CHAR_SPACER);
    if filler { last } else { last + 1 }
}

/// The column of `p` in the line that starts at `first`.
pub(crate) fn column<T>(t: &Term<T>, first: i32, p: Point) -> usize {
    (first..p.line.0).map(|r| cells(t, r)).sum::<usize>() + p.column.0
}

/// The grid cell at `col` of `line`; `None` past its last row.
fn cell_at<T>(t: &Term<T>, line: Joined, mut col: usize) -> Option<Point> {
    for row in line.first..=line.last {
        let n = cells(t, row);
        if col < n {
            return Some(Point::new(Line(row), Column(col)));
        }
        col -= n;
    }
    None
}

fn row_end<T>(t: &Term<T>, row: i32) -> usize {
    let r = &t.grid()[Line(row)];
    (0..t.columns())
        .rev()
        .find(|c| !r[Column(*c)].is_empty())
        .map_or(0, |c| c + 1)
}

/// Columns of `line` up to its last written cell.
fn width<T>(t: &Term<T>, line: Joined) -> usize {
    (line.first..line.last).map(|r| cells(t, r)).sum::<usize>() + row_end(t, line.last)
}

/// The lowest row that is written or holds the cursor.
fn last_used<T>(t: &Term<T>) -> i32 {
    let cursor = t.grid().cursor.point.line.0;
    let mut row = bottommost(t);
    while row > cursor && row_end(t, row) == 0 {
        row -= 1;
    }
    row
}

/// `lines` lines up from the one that holds `row`, itself counted.
fn up<T>(t: &Term<T>, cut: i32, row: i32, lines: usize) -> i32 {
    let mut first = first_row(t, cut, row);
    for _ in 1..lines {
        if first <= topmost(t) {
            break;
        }
        first = first_row(t, cut, first - 1);
    }
    first
}

/// Whether the lines from `first` down to `last` fit into `max`.
fn fits<T>(t: &Term<T>, cut: i32, first: i32, last: i32, max: usize) -> bool {
    let mut row = first;
    for _ in 0..max {
        row = last_row(t, cut, row) + 1;
        if row > last {
            return true;
        }
    }
    false
}

/// The first line of the live view.
///
/// Filled from the bottom it would do for a full screen, but a line that wraps, or is erased, above free rows would push
/// everything on the screen down or up. So the first line stays where it was while everything below it fits. A screen
/// that was cleared starts at its own first row again: rows went into the scrollback, or next to nothing is left, and
/// most of the screen is free.
fn live_first<T>(t: &Term<T>, s: &mut State) -> i32 {
    let (rows, history, cols) = (t.screen_lines(), t.grid().history_size(), t.columns());
    let used = last_used(t);
    let free = usize::try_from(bottommost(t) - used).unwrap_or(0);
    let cleared = free * 2 >= rows
        && (s.hold).is_none_or(|h| {
            h.cols == cols && (history > h.history || (h.row < history as i64 && used <= 2))
        });
    // With a full scrollback nobody can tell how far a full screen moved.
    let known = history < s.limit || free > 0;
    let kept = (s.hold)
        .filter(|h| known && h.cols == cols && history >= h.history)
        .and_then(|h| i32::try_from(h.row - history as i64).ok())
        .filter(|row| *row <= 0 && *row >= topmost(t));
    let from = if cleared { Some(0) } else { kept };
    if let Some(h) = s.hold {
        if cleared && (history > h.history || used == 0) {
            s.cut = Some(history as i64);
        } else if !known || h.cols != cols || history < h.history {
            s.cut = None;
        }
    }
    let cut = s.cut(t);
    let first = from
        .map(|row| first_row(t, cut, row))
        .filter(|first| fits(t, cut, *first, used, rows))
        .unwrap_or_else(|| up(t, cut, used, rows));
    s.hold = Some(Hold {
        row: history as i64 + i64::from(first),
        history,
        cols,
    });
    first
}

fn number<T>(t: &Term<T>, row: i32) -> i64 {
    i64::from(row - topmost(t))
}

fn scroll_to<T: EventListener>(t: &mut Term<T>, offset: i32) {
    let now = i32::try_from(t.grid().display_offset()).unwrap_or(0);
    if offset != now {
        t.scroll_display(Scroll::Delta(offset - now));
    }
}

/// The view of this moment. A view offset that lies inside the live view goes back to the live end.
pub(crate) fn view<T: EventListener>(t: &mut Term<T>, s: &mut State) -> View {
    crate::feed::clamp_display_offset(t);
    let live_first = live_first(t, s);
    let cut = s.cut(t);
    let offset = i32::try_from(t.grid().display_offset()).unwrap_or(0);
    let mut first = first_row(t, cut, -offset);
    if offset == 0 || first >= live_first {
        scroll_to(t, 0);
        first = live_first;
    }
    let bottom = bottommost(t);
    let mut lines = Vec::with_capacity(t.screen_lines());
    let mut total = 0;
    while lines.len() < t.screen_lines() && first <= bottom {
        let line = Joined {
            first,
            last: last_row(t, cut, first),
        };
        total = total.max(width(t, line));
        first = line.last + 1;
        lines.push(line);
    }
    let cols = t.columns();
    let cursor = t.grid().cursor.point;
    let start = first_row(t, cut, cursor.line.0);
    let mut at = column(t, start, cursor);
    if s.follow != Follow::No && t.grid().cursor.input_needs_wrap {
        // The line reached the edge: the next character has no row yet, but its place is here.
        at += 1;
    }
    if t.grid().display_offset() == 0 {
        total = total.max(at + 1);
        match s.follow {
            Follow::Line(line) if line.is_none_or(|l| l == number(t, start)) => {
                if at < cols * 3 / 4 {
                    s.x = 0;
                } else if at < s.x || at >= s.x + cols {
                    s.x = at + 1 - cols * 3 / 4;
                }
            }
            // The cursor is on another line: output of what was typed.
            Follow::Line(_) => {
                s.follow = Follow::No;
                s.x = 0;
            }
            Follow::No => {}
        }
    }
    // Never a view past the end of every line; the place asked for is kept for longer lines.
    let x = if s.x >= total {
        total.saturating_sub(cols)
    } else {
        s.x
    };
    View {
        lines,
        live_first,
        cut,
        cursor: at,
        x,
        total: if x == 0 { total } else { total.max(x + cols) },
    }
}

impl View {
    /// (lines scrolled back, lines there are) for the scrollbar, without the scrollback the live view shows anyway.
    pub fn position<T>(&self, t: &Term<T>) -> (usize, usize) {
        let shown = usize::try_from(-self.live_first).unwrap_or(0);
        (
            t.grid().display_offset().saturating_sub(shown),
            t.grid().history_size().saturating_sub(shown),
        )
    }

    /// The grid cell under a cell of the screen. Past the end of a line it is that line's last cell, on its right half.
    pub fn point<T>(&self, t: &Term<T>, col: usize, row: usize, side: Side) -> (Point, Side) {
        let end = |row: i32| (Point::new(Line(row), t.last_column()), Side::Right);
        match self.lines.get(row) {
            Some(line) => {
                cell_at(t, *line, self.x + col).map_or_else(|| end(line.last), |p| (p, side))
            }
            None => end(bottommost(t)),
        }
    }

    /// The line of the view that holds a grid row.
    pub fn line_of(&self, row: i32) -> Option<usize> {
        let i = self.lines.partition_point(|l| l.last < row);
        self.lines.get(i).filter(|l| l.first <= row).map(|_| i)
    }

    /// The rows of `line` that are in view, with the column each starts at.
    pub fn rows<T>(&self, t: &Term<T>, line: Joined) -> impl Iterator<Item = (i32, usize)> {
        let (x, end) = (self.x, self.x + t.columns());
        let mut at = 0;
        (line.first..=line.last)
            .map(move |row| {
                let start = at;
                at += cells(t, row);
                (row, start, at)
            })
            .skip_while(move |(_, _, to)| *to <= x)
            .take_while(move |(_, from, _)| *from < end)
            .map(|(row, from, _)| (row, from))
    }

    /// The columns of `row`, which starts at column `from` of its line, that are in view.
    pub fn visible<T>(&self, t: &Term<T>, row: i32, from: usize) -> std::ops::Range<usize> {
        self.x.saturating_sub(from)..cells(t, row).min(self.x + t.columns() - from)
    }
}

/// Up (positive) or down by whole lines of the view.
pub(crate) fn scroll<T: EventListener>(t: &mut Term<T>, s: &mut State, lines: i32) {
    let v = view(t, s);
    let cut = v.cut;
    let mut first = v.lines[0].first;
    for _ in 0..lines.unsigned_abs() {
        if lines > 0 && first > topmost(t) {
            first = first_row(t, cut, first - 1);
        } else if lines < 0 && first < v.live_first {
            first = last_row(t, cut, first) + 1;
        } else {
            break;
        }
    }
    show(t, &v, first);
}

/// Puts the line that starts at `first` at the top, or the live end if it is in view there. Whether the view moved.
fn show<T: EventListener>(t: &mut Term<T>, v: &View, first: i32) -> bool {
    let before = t.grid().display_offset();
    scroll_to(t, if first >= v.live_first { 0 } else { -first });
    t.grid().display_offset() != before
}

/// To `offset` of what [`View::position`] counts.
pub(crate) fn scroll_to_offset<T: EventListener>(t: &mut Term<T>, s: &mut State, offset: usize) {
    let v = view(t, s);
    let cut = v.cut;
    let row = v.live_first - i32::try_from(offset).unwrap_or(i32::MAX / 2);
    let first = first_row(t, cut, row.max(topmost(t)));
    show(t, &v, if offset == 0 { 0 } else { first });
}

/// The previous or next prompt to the top, from its first column.
pub(crate) fn jump_prompt<T: EventListener>(t: &mut Term<T>, s: &mut State, older: bool) -> bool {
    let v = view(t, s);
    let to = match crate::marks::find_prompt(t, v.lines[0].first, older) {
        Some(row) => first_row(t, v.cut, row),
        None if older => return false,
        None => 0,
    };
    let moved = show(t, &v, to);
    if moved {
        s.x = 0;
        s.follow = Follow::No;
    }
    moved
}

/// Moves sideways by `by` columns (positive: to the right). Whether the view moved.
pub(crate) fn sideways<T: EventListener>(t: &mut Term<T>, s: &mut State, by: i64) -> bool {
    let v = view(t, s);
    let most = v.total.saturating_sub(t.columns()).max(v.x) as i64;
    let x = (v.x as i64).saturating_add(by).clamp(0, most) as usize;
    s.follow = Follow::No;
    s.x = x;
    x != v.x
}

/// The cells from `from` to `to` into sight sideways.
pub(crate) fn reveal<T: EventListener>(t: &mut Term<T>, s: &mut State, from: Point, to: Point) {
    let v = view(t, s);
    let cut = v.cut;
    let first = first_row(t, cut, from.line.0);
    let cols = t.columns();
    let a = column(t, first, from);
    let b = if first_row(t, cut, to.line.0) == first {
        column(t, first, to)
    } else {
        a
    };
    s.follow = Follow::No;
    s.x = if a >= v.x && b < v.x + cols {
        v.x
    } else if b < cols {
        0
    } else {
        // A quarter of the pane before it, if it still fits after that.
        let after = cols.saturating_sub(b - a + 1);
        a - after.min(cols / 4)
    };
}

/// The cursor's line is being typed: it stays in sight from now on.
pub(crate) fn follow<T>(t: &Term<T>, s: &mut State) {
    let cut = s.cut(t);
    let start = first_row(t, cut, t.grid().cursor.point.line.0);
    let told = t.grid().history_size() < s.limit;
    s.follow = Follow::Line(told.then(|| number(t, start)));
}

impl State {
    fn cut<T>(&self, t: &Term<T>) -> i32 {
        let row = self.cut.map(|c| c - t.grid().history_size() as i64);
        row.and_then(|r| i32::try_from(r).ok()).unwrap_or(i32::MIN)
    }

    /// The line was sent (Enter): its output is read from the first column, and never followed.
    pub fn sent(&mut self) {
        self.x = 0;
        self.follow = Follow::No;
    }

    pub fn reset(&mut self) {
        *self = State {
            limit: self.limit,
            ..State::default()
        };
    }
}

/// Where the view is before a resize, by lines: reflow gives every row another number.
pub(crate) struct Kept {
    live: bool,
    /// The live view was filled up to its last row.
    full: bool,
    /// Lines from the top of the view down to the cursor's.
    lines: usize,
}

/// The first row of the line, however long.
fn line_start<T>(t: &Term<T>, mut row: i32) -> i32 {
    while row > topmost(t) && wraps(t, row - 1) {
        row -= 1;
    }
    row
}

pub(crate) fn before_resize<T: EventListener>(t: &mut Term<T>, s: &mut State) -> Kept {
    let v = view(t, s);
    let live = t.grid().display_offset() == 0;
    let (cut, first) = (v.cut, v.lines[0].first);
    let cursor = line_start(t, t.grid().cursor.point.line.0);
    let lines = ((first + 1)..=cursor).filter(|r| !wraps(t, r - 1)).count();
    Kept {
        live,
        full: live && !fits(t, cut, first, last_used(t), t.screen_lines() - 1),
        lines,
    }
}

pub(crate) fn after_resize<T: EventListener>(t: &mut Term<T>, s: &mut State, kept: &Kept) {
    // Reflow joined the rows for good.
    s.cut = None;
    let cut = s.cut(t);
    let mut row = line_start(t, t.grid().cursor.point.line.0);
    for _ in 0..kept.lines {
        if row <= topmost(t) {
            break;
        }
        row = line_start(t, row - 1);
    }
    let row = row.min(0);
    scroll_to(t, if kept.live { 0 } else { -row });
    let live_first = if kept.live && !kept.full {
        row
    } else {
        up(t, cut, last_used(t), t.screen_lines())
    };
    s.hold = Some(Hold {
        row: number(t, live_first),
        history: t.grid().history_size(),
        cols: t.columns(),
    });
    if s.follow != Follow::No {
        follow(t, s);
    }
}

/// The corners of a block selection as lines and columns.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rect {
    cut: i32,
    /// First row of the first and of the last line.
    top: i32,
    bottom: i32,
    left: usize,
    right: usize,
}

impl Rect {
    pub fn contains(&self, line: Joined, col: usize) -> bool {
        (self.top..=self.bottom).contains(&line.first) && (self.left..=self.right).contains(&col)
    }
}

/// The block selection of the joined lines, if there is one.
pub(crate) fn block<T>(t: &Term<T>, s: &State) -> Option<Option<Rect>> {
    let (b, cut) = (s.block?, s.cut(t));
    let range = t.selection.as_ref()?.to_range(t);
    Some(range.filter(|_| b.moved).map(|r| {
        let (top, bottom) = (
            first_row(t, cut, r.start.line.0),
            first_row(t, cut, r.end.line.0),
        );
        let (a, b) = (column(t, top, r.start), column(t, bottom, r.end));
        Rect {
            cut,
            top,
            bottom,
            left: a.min(b),
            right: a.max(b),
        }
    }))
}

/// Starts a selection; `block`: one of the lines' columns.
pub(crate) fn select<T>(
    t: &mut Term<T>,
    s: &mut State,
    ty: SelectionType,
    (point, side): (Point, Side),
) {
    s.block = None;
    if ty == SelectionType::Block {
        s.block = Some(Block {
            anchor_first: true,
            moved: false,
        });
        t.selection = Some(both(point, point));
    } else {
        t.selection = Some(Selection::new(ty, point, side));
    }
}

/// From `anchor` to `to`, both cells taken in.
fn both(anchor: Point, to: Point) -> Selection {
    let (a, b) = if to < anchor {
        (Side::Right, Side::Left)
    } else {
        (Side::Left, Side::Right)
    };
    let mut sel = Selection::new(SelectionType::Simple, anchor, a);
    sel.update(to, b);
    sel
}

pub(crate) fn extend<T>(t: &mut Term<T>, s: &mut State, (point, side): (Point, Side)) {
    let Some(b) = s.block.as_mut() else {
        if let Some(sel) = t.selection.as_mut() {
            sel.update(point, side);
        }
        return;
    };
    let Some(range) = t.selection.as_ref().and_then(|sel| sel.to_range(t)) else {
        return;
    };
    let anchor = if b.anchor_first {
        range.start
    } else {
        range.end
    };
    b.moved |= point != anchor;
    b.anchor_first = point >= anchor;
    t.selection = Some(both(anchor, point));
}

/// The text of `line` from column `left` to `right`, without the blanks at its end.
fn text<T>(t: &Term<T>, line: Joined, left: usize, right: usize) -> String {
    let mut out = String::new();
    let mut at = 0;
    for row in line.first..=line.last {
        let n = cells(t, row);
        let r = &t.grid()[Line(row)];
        for col in left.saturating_sub(at)..n.min((right + 1).saturating_sub(at)) {
            let cell = &r[Column(col)];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            // A tab's own cells follow it as blanks.
            let blank = matches!(cell.c, '\0' | '\t');
            out.push(if blank { ' ' } else { cell.c });
            let extra = cell.zerowidth().unwrap_or(&[]).iter();
            out.extend(extra.filter(|c| !crate::marks::is_sentinel(**c)));
        }
        at += n;
    }
    out.truncate(out.trim_end().len());
    out
}

/// The text of a block selection, each line after `before(its first row)`.
pub(crate) fn block_text<T>(t: &Term<T>, r: Rect, before: impl Fn(i32) -> String) -> String {
    let mut out = String::new();
    let (cut, mut first) = (r.cut, r.top);
    loop {
        let line = Joined {
            first,
            last: last_row(t, cut, first),
        };
        out.push_str(&before(first));
        out.push_str(&text(t, line, r.left, r.right));
        first = line.last + 1;
        if first > r.bottom {
            return out;
        }
        out.push('\n');
    }
}

/// The cells of a block selection, for a file.
pub(crate) fn block_pieces<T>(t: &Term<T>, r: Rect) -> Vec<crate::export::Piece> {
    let mut out: Vec<crate::export::Piece> = Vec::new();
    let mut first = r.top;
    while first <= r.bottom {
        let last = last_row(t, r.cut, first);
        let mut at = 0;
        for row in first..=last {
            let n = cells(t, row);
            let to = n.min((r.right + 1).saturating_sub(at));
            out.push(crate::export::Piece {
                row,
                from: r.left.saturating_sub(at).min(to),
                to,
                joined: row < last,
            });
            at += n;
        }
        first = last + 1;
    }
    out
}

/// The whole line under a cell of the screen, and the column of that cell in it.
pub(crate) fn line_at<T>(t: &Term<T>, v: &View, col: usize, row: usize) -> Option<(String, usize)> {
    let line = *v.lines.get(row)?;
    Some((text(t, line, 0, usize::MAX - 1), v.x + col))
}

/// The cell before (`back`) or after `p` in its line.
pub(crate) fn beside<T>(t: &Term<T>, line: Joined, p: Point, back: bool) -> Option<Point> {
    let (row, col) = (p.line.0, p.column.0);
    if back && col > 0 {
        Some(Point::new(p.line, p.column - 1))
    } else if back {
        (row > line.first).then(|| Point::new(Line(row - 1), Column(cells(t, row - 1) - 1)))
    } else if col + 1 < cells(t, row) {
        Some(Point::new(p.line, p.column + 1))
    } else {
        (row < line.last).then(|| Point::new(Line(row + 1), Column(0)))
    }
}

/// A line that the terminal wrapped, as one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wrapped {
    pub text: String,
    /// The column of the cell in it.
    pub col: usize,
    /// It may go on below: its last row is full, but the terminal didn't wrap there (tmux and screen draw rows of their
    /// own), or it is longer than what is looked at.
    pub cut: bool,
}

/// Rows looked at on each side of the cell.
const WRAPPED_ROWS: i32 = 64;

fn wrapped<T>(t: &Term<T>, p: Point) -> Option<Wrapped> {
    let (top, bottom) = (topmost(t), t.screen_lines() as i32 - 1);
    let at = p.line.0;
    if at < top || at > bottom || p.column.0 >= t.columns() {
        return None;
    }
    let (mut first, mut last) = (at, at);
    while first > top && first > at - WRAPPED_ROWS && wraps(t, first - 1) {
        first -= 1;
    }
    while last < bottom && last < at + WRAPPED_ROWS && wraps(t, last) {
        last += 1;
    }
    let line = Joined { first, last };
    Some(Wrapped {
        text: text(t, line, 0, usize::MAX - 1),
        col: column(t, first, p),
        cut: row_end(t, last) == t.columns() || (first > top && wraps(t, first - 1)),
    })
}

impl Session {
    /// [`Session::snapshot`] with every wrapped line as one line (TERM-146).
    pub(crate) fn snapshot_long(&self, t: &mut Term<Listener>, palette: &Palette) -> Snapshot {
        let mut find_slot = self.find.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.long.state();
        let view = view(t, &mut state);
        let t = &*t;
        let find = find_slot.as_mut().map(|f| {
            f.refresh_long(t, &view);
            &*f
        });
        let (visible, current) = match find {
            Some(f) => (f.visible.as_slice(), f.current.as_ref()),
            None => (&[][..], None),
        };
        let mut match_idx = 0usize;
        let block = block(t, &state);
        let content = t.renderable_content();
        let look = Look {
            palette,
            colors: content.colors,
            hover: self.hover.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            readable: crate::readable::Readable::new(),
        };
        let cols = t.columns();
        let mut lines = vec![SnapshotLine::default(); t.screen_lines()];
        for (out, line) in lines.iter_mut().zip(&view.lines) {
            for (row, from) in view.rows(t, *line) {
                for col in view.visible(t, row, from) {
                    let p = Point::new(Line(row), Column(col));
                    let cell = &t.grid()[p];
                    let at = from + col;
                    // Half of a wide character at the edge of the view: a blank in its colours.
                    let half = (at == view.x && cell.flags.contains(Flags::WIDE_CHAR_SPACER))
                        || (at + 1 == view.x + cols && cell.flags.contains(Flags::WIDE_CHAR));
                    if cell.flags.contains(Flags::WIDE_CHAR_SPACER) && !half {
                        continue;
                    }
                    let selected = match block {
                        Some(block) => block.is_some_and(|b| b.contains(*line, at)),
                        None => content.selection.is_some_and(|s| s.contains(p)),
                    };
                    let highlight = if selected {
                        Highlight::None
                    } else {
                        search_highlight(visible, current, p, &mut match_idx)
                    };
                    if half {
                        let mut blank = cell.clone();
                        (blank.c, blank.extra) = (' ', None);
                        look.cell(out, &blank, false, selected, highlight);
                    } else {
                        look.cell(out, cell, false, selected, highlight);
                    }
                }
            }
            out.mark = marks::cell_mark(&t.grid()[Line(line.first)][Column(0)]);
        }
        if self.line_times()
            && let (Some(first), Some(last)) = (view.lines.first(), view.lines.last())
        {
            let times = times::rows(t, first.first, last.last);
            for (out, line) in lines.iter_mut().zip(&view.lines) {
                let i = usize::try_from(line.first - first.first).unwrap_or(0);
                out.time = times.get(i).copied().unwrap_or_default();
            }
        }
        let p = content.cursor.point;
        let cursor = view.line_of(p.line.0).map(|row| {
            let at = view.cursor;
            // Out of sight sideways: at the nearest edge, for the input method's window.
            let col = at.clamp(view.x, view.x + cols - 1);
            Cursor {
                col: u16::try_from(col - view.x).unwrap_or(u16::MAX),
                row: u16::try_from(row).unwrap_or(u16::MAX),
                visible: col == at && content.mode.contains(TermMode::SHOW_CURSOR),
            }
        });
        let (display_offset, history) = view.position(t);
        Snapshot {
            cols: u16::try_from(cols).unwrap_or(u16::MAX),
            rows: u16::try_from(lines.len()).unwrap_or(u16::MAX),
            lines,
            cursor,
            display_offset,
            history,
            app_cursor: content.mode.contains(TermMode::APP_CURSOR),
            bracketed_paste: content.mode.contains(TermMode::BRACKETED_PASTE),
            alt_screen: false,
            sideways: Some(Sideways {
                offset: view.x,
                total: view.total,
            }),
            copy_mode: false,
        }
    }

    /// The switch for long lines without wrapping (TERM-146). On, they still wrap while a program has the whole screen or
    /// the mouse.
    pub fn long_lines(&self) -> bool {
        self.long.on()
    }

    /// Shows every line the terminal wrapped as one line, or wraps them again. A matter of the view alone: the program
    /// isn't told, the grid stays as it is.
    pub fn set_long_lines(&self, on: bool) {
        let mut t = self.term.lock();
        if self.long.on() == on {
            return;
        }
        let mut s = self.long.state();
        // A block is made of the columns that were shown.
        let own = block(&t, &s).is_some();
        if own || (t.selection.as_ref()).is_some_and(|s| s.ty == SelectionType::Block) {
            t.selection = None;
        }
        s.reset();
        self.long.set(on);
        if on {
            follow(&t, &mut s);
        }
    }

    /// The view's place sideways; `None` while lines wrap.
    pub fn sideways(&self) -> Option<Sideways> {
        let mut t = self.term.lock();
        if !self.long.active(t.mode()) {
            return None;
        }
        let v = view(&mut t, &mut self.long.state());
        Some(Sideways {
            offset: v.x,
            total: v.total,
        })
    }

    /// Moves the view sideways by `columns` (positive: to the right), as far as the lines in view go. Whether it moved.
    pub fn scroll_sideways(&self, columns: i64) -> bool {
        let mut t = self.term.lock();
        self.long.active(t.mode()) && sideways(&mut t, &mut self.long.state(), columns)
    }

    /// Keeps the cursor in sight sideways until the line is sent (Enter), or until the user moves the view. Keys for a
    /// full-screen program or one that uses the mouse don't count: the view waits for them where it was.
    pub fn follow_cursor(&self) {
        let t = self.term.lock();
        if self.long.active(t.mode()) {
            follow(&t, &mut self.long.state());
        }
    }

    /// The whole line under a cell of the view and the column of that cell in it; `None` while lines wrap.
    pub fn long_line_at(&self, col: u16, row: u16) -> Option<(String, usize)> {
        let mut t = self.term.lock();
        if !self.long.active(t.mode()) {
            return None;
        }
        let v = view(&mut t, &mut self.long.state());
        line_at(&t, &v, col.into(), row.into())
    }

    /// The line under a cell of the view with the rows that the terminal wrapped it into, where long lines wrap.
    pub fn wrapped_line_at(&self, col: u16, row: u16) -> Option<Wrapped> {
        let t = self.term.lock();
        let p = crate::viewport_point(&t, col, row);
        wrapped(&t, p)
    }

    /// The link of the cell at `p` with everything it covers on its line; columns are the view's.
    pub(crate) fn long_link(
        t: &Term<Listener>,
        view: &View,
        row: usize,
        p: Point,
    ) -> Option<(Hyperlink, String, u16, u16)> {
        /// Cells looked at on each side: a link that covers a whole long line costs no more than that.
        const MOST: usize = 4096;
        let line = *view.lines.get(row)?;
        let link = t.grid()[p].hyperlink()?;
        let whole = &link;
        let end = |back: bool| {
            let next = move |p: &Point| {
                beside(t, line, *p, back)
                    .filter(|n| t.grid()[*n].hyperlink().as_ref() == Some(whole))
            };
            std::iter::successors(Some(p), next).take(MOST)
        };
        let mut text: Vec<char> = end(true).map(|p| t.grid()[p].c).collect();
        text.reverse();
        text.extend(end(false).skip(1).map(|p| t.grid()[p].c));
        let col = |p: Option<Point>| {
            let at = p.map_or(0, |p| column(t, line.first, p));
            let at = at.saturating_sub(view.x).min(t.columns() - 1);
            u16::try_from(at).unwrap_or(u16::MAX)
        };
        let (a, b) = (col(end(true).last()), col(end(false).last()));
        Some((link, marks::strip(text.into_iter().collect()), a, b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;
    use std::time::Instant;

    /// `rows` rows of scrollback, full: lines of three rows and of one, in turn.
    fn full(rows: usize) -> (Term<VoidListener>, State) {
        let config = Config {
            scrolling_history: rows,
            ..Config::default()
        };
        let mut t = Term::new(config, &TermSize::new(40, 50), VoidListener);
        let mut parser: Processor = Processor::new();
        for i in 0..rows / 4 + 50 {
            let line = format!("{i:06}{}\r\nshort\r\n", "x".repeat(94));
            parser.advance(&mut t, line.as_bytes());
        }
        assert_eq!(t.grid().history_size(), rows);
        let s = State {
            limit: rows,
            ..State::default()
        };
        (t, s)
    }

    /// A link over several rows is one link; one whose last row is full may go on, and nobody can say so.
    #[test]
    fn a_wrapped_line_is_joined_and_says_when_it_may_be_cut() {
        let mut t = Term::new(Config::default(), &TermSize::new(80, 6), VoidListener);
        let mut parser: Processor = Processor::new();
        let long = format!("open https://a.example/?{}", "x".repeat(200));
        parser.advance(&mut t, format!("before\r\n{long}\r\nafter").as_bytes());
        let at = |t: &Term<VoidListener>, row: i32, col: usize| {
            wrapped(t, Point::new(Line(row), Column(col))).expect("on the screen")
        };
        for (row, col) in [(1, 10), (2, 0), (3, 5)] {
            let w = at(&t, row, col);
            assert_eq!(w.text, long);
            assert_eq!(w.col, (row as usize - 1) * 80 + col);
            assert!(!w.cut);
        }
        assert_eq!(at(&t, 0, 0).text, "before");
        // Exactly to the edge, and then a new row by the program itself.
        let full = "y".repeat(80);
        parser.advance(&mut t, format!("\x1b[2J\x1b[H{full}\r\nrest").as_bytes());
        let w = at(&t, 0, 3);
        assert_eq!((w.text, w.cut), (full, true));
        // Longer than what is looked at, above and below.
        let mut t = Term::new(Config::default(), &TermSize::new(80, 150), VoidListener);
        parser.advance(&mut t, "z".repeat(80 * 140).as_bytes());
        parser.advance(&mut t, b"z");
        for row in [0, 70, 140] {
            let w = at(&t, row, 0);
            assert!(w.cut, "{row}");
            assert!(w.text.len() <= 80 * (2 * WRAPPED_ROWS as usize + 1));
        }
    }

    /// Ten times the scrollback sessions have: every step moves by one line, down to the oldest one and back.
    #[test]
    fn a_scrollback_of_100_000_rows_is_walked_line_by_line() {
        let (mut t, mut s) = full(100_000);
        let live = view(&mut t, &mut s).lines[0];
        for by in [1, 20_000, 100_000] {
            let before = view(&mut t, &mut s).lines[0].first;
            scroll(&mut t, &mut s, by);
            let v = view(&mut t, &mut s);
            assert_eq!(v.lines.len(), 50);
            let lines = (v.lines[0].first + 1..=before)
                .filter(|r| !wraps(&t, r - 1))
                .count();
            assert!(lines == by as usize || v.lines[0].first == topmost(&t));
        }
        assert_eq!(view(&mut t, &mut s).lines[0].first, topmost(&t));
        scroll(&mut t, &mut s, -100_000);
        assert_eq!(view(&mut t, &mut s).lines[0], live);
    }

    #[test]
    #[ignore = "a measurement: cargo test --release -p myxterm-terminal --lib long_lines -- --ignored --nocapture"]
    fn cost_of_a_step_by_depth() {
        for rows in [10_000, 100_000] {
            let (mut t, mut s) = full(rows);
            for depth in [0, rows / 4, rows / 2 - 100] {
                scroll(&mut t, &mut s, -i32::MAX);
                scroll(&mut t, &mut s, i32::try_from(depth).unwrap());
                let mut us: Vec<f64> = (0..2000)
                    .map(|i| {
                        let start = Instant::now();
                        scroll(&mut t, &mut s, if i % 2 == 0 { 3 } else { -3 });
                        std::hint::black_box(view(&mut t, &mut s));
                        start.elapsed().as_secs_f64() * 1e6
                    })
                    .collect();
                us.sort_by(f64::total_cmp);
                println!(
                    "{rows:>6} rows, {depth:>5} lines up: median {:.1} us, p95 {:.1} us",
                    us[1000], us[1900]
                );
            }
        }
    }
}
