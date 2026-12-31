//! Scrollback search (TERM-006) on top of `alacritty_terminal`'s lazy-DFA regex search.
//!
//! Work is bounded so a search never stalls the UI thread or the PTY thread for long:
//! - the scrollback itself is capped ([`crate::MAX_SCROLLBACK`]), so a full scan is O(100k lines) at worst;
//! - counting stops at [`MAX_MATCHES`] (the UI shows "1000+");
//! - highlighting scans only the viewport plus [`HIGHLIGHT_MARGIN`] lines, never the whole history;
//! - the pattern length is capped and the DFA has alacritty's size limits (a too-complex regex is an error, not a hang).

use crate::{Listener, Session, long_lines, marks};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::Term;
use alacritty_terminal::term::search::{Match, RegexSearch};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Matches counted per search; past this the count reads "1000+".
pub const MAX_MATCHES: usize = 1000;
/// Longest accepted query, in bytes.
pub const MAX_QUERY_LEN: usize = 1024;
/// Lines above and below the viewport scanned for highlights (catches matches that wrap into view).
const HIGHLIGHT_MARGIN: i32 = 16;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchOptions {
    /// Off (default): "error" matches "ERROR" and "Error".
    pub case_sensitive: bool,
    /// Off (default): the query is literal text.
    pub regex: bool,
}

/// A cell in grid coordinates: `line` 0 is the top of the live screen, negative lines are scrollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GridPoint {
    pub line: i32,
    pub col: u16,
}

/// One match; `start` and `end` are inclusive cells. A match can continue over soft-wrapped lines, never over a hard newline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchMatch {
    pub start: GridPoint,
    pub end: GridPoint,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchResults {
    /// Newest (bottom of the buffer) first, at most [`MAX_MATCHES`].
    pub matches: Vec<SearchMatch>,
    /// More matches exist than were counted.
    pub capped: bool,
}

/// What the find bar shows after a search or a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FindStatus {
    /// 1-based position of the current match, counted from the newest; `None` when there is no match or it lies past the cap.
    pub current: Option<usize>,
    /// Matches counted (≤ [`MAX_MATCHES`]).
    pub total: usize,
    pub capped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchError {
    Empty,
    TooLong,
    /// The regex doesn't parse, or it is too complex for the DFA size limit.
    InvalidRegex(String),
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SearchError::Empty => f.write_str("empty query"),
            SearchError::TooLong => write!(f, "query longer than {MAX_QUERY_LEN} bytes"),
            SearchError::InvalidRegex(e) => write!(f, "invalid regex: {e}"),
        }
    }
}

impl std::error::Error for SearchError {}

/// Characters with a meaning in regex syntax (the same set as `regex_syntax::is_meta_character`).
fn is_meta(c: char) -> bool {
    matches!(
        c,
        '\\' | '.'
            | '+'
            | '*'
            | '?'
            | '('
            | ')'
            | '|'
            | '['
            | ']'
            | '{'
            | '}'
            | '^'
            | '$'
            | '#'
            | '&'
            | '-'
            | '~'
    )
}

/// The pattern handed to the DFA. Case handling is always explicit, overriding alacritty's smart-case default.
pub fn build_pattern(query: &str, opts: SearchOptions) -> Result<String, SearchError> {
    if query.is_empty() {
        return Err(SearchError::Empty);
    }
    if query.len() > MAX_QUERY_LEN {
        return Err(SearchError::TooLong);
    }
    let mut p = String::with_capacity(query.len() * 2 + 8);
    p.push_str(if opts.case_sensitive { "(?-i)" } else { "(?i)" });
    if opts.regex {
        // Group so a top-level alternation stays under the flag prefix.
        p.push_str("(?:");
        p.push_str(query);
        p.push(')');
    } else {
        for c in query.chars() {
            if is_meta(c) {
                p.push('\\');
            }
            p.push(c);
        }
    }
    Ok(p)
}

fn compile(query: &str, opts: SearchOptions) -> Result<RegexSearch, SearchError> {
    let pattern = build_pattern(query, opts)?;
    RegexSearch::new(&pattern).map_err(|e| SearchError::InvalidRegex(e.to_string()))
}

fn grid_point(p: Point) -> GridPoint {
    GridPoint {
        line: p.line.0,
        col: u16::try_from(p.column.0).unwrap_or(u16::MAX),
    }
}

fn to_match(m: &Match) -> SearchMatch {
    SearchMatch {
        start: grid_point(*m.start()),
        end: grid_point(*m.end()),
    }
}

/// Every match from the bottom of the buffer upwards, newest first, stopping at [`MAX_MATCHES`].
fn scan_newest_first(t: &Term<Listener>, regex: &mut RegexSearch, out: &mut Vec<Match>) -> bool {
    out.clear();
    let top = Point::new(t.topmost_line(), Column(0));
    let mut point = Point::new(t.bottommost_line(), t.last_column());
    while let Some(m) = t.regex_search_left(regex, point, top) {
        if out.len() == MAX_MATCHES {
            return true;
        }
        let start = *m.start();
        if start > point {
            break; // The DFA wrapped around the buffer: no further progress.
        }
        out.push(m);
        if start <= top {
            break;
        }
        // Continue strictly before this match, so matches never overlap or repeat.
        point = t
            .expand_wide(start, Direction::Left)
            .sub(t, Boundary::Grid, 1);
    }
    false
}

/// Adds the matches intersecting `first..=last` lines, oldest first, to `out`.
fn scan_lines(
    t: &Term<Listener>,
    regex: &mut RegexSearch,
    first: Line,
    last: Line,
    out: &mut Vec<Match>,
) {
    let mut point = Point::new(first, Column(0));
    let end = Point::new(last, t.last_column());
    while point <= end {
        let Some(m) = t.regex_search_right(regex, point, end) else {
            break;
        };
        let m_end = *m.end();
        // Guard against the DFA wrapping around the buffer: keep only forward progress.
        if *m.start() < point {
            break;
        }
        out.push(m);
        if m_end >= end || out.len() >= MAX_MATCHES {
            break;
        }
        point = t
            .expand_wide(m_end, Direction::Right)
            .add(t, Boundary::Grid, 1);
    }
}

/// Live find state of a session: the compiled query, the current match and per-frame highlight scratch space.
pub(crate) struct Find {
    regex: RegexSearch,
    pub(crate) current: Option<Match>,
    newest_first: Vec<Match>,
    capped: bool,
    /// Matches near the viewport, oldest first; refilled every snapshot, capacity reused (no steady-state allocation).
    pub(crate) visible: Vec<Match>,
}

impl Find {
    fn status(&self) -> FindStatus {
        let current = self
            .current
            .as_ref()
            .and_then(|c| self.newest_first.iter().position(|m| m == c))
            .map(|i| i + 1);
        FindStatus {
            current,
            total: self.newest_first.len(),
            capped: self.capped,
        }
    }

    /// Recomputes the matches near the viewport for highlighting.
    pub(crate) fn refresh_visible(&mut self, t: &Term<Listener>) {
        let offset = i32::try_from(t.grid().display_offset()).unwrap_or(0);
        let rows = i32::try_from(t.screen_lines()).unwrap_or(1);
        let top = Line(-offset - HIGHLIGHT_MARGIN).max(t.topmost_line());
        let bottom = Line(rows - 1 - offset + HIGHLIGHT_MARGIN).min(t.bottommost_line());
        self.visible.clear();
        scan_lines(t, &mut self.regex, top, bottom, &mut self.visible);
    }

    /// The same for long lines (TERM-146): only the rows in view sideways, and some around them, so that a frame costs the
    /// same however long the lines are.
    pub(crate) fn refresh_long(&mut self, t: &Term<Listener>, view: &long_lines::View) {
        self.visible.clear();
        for line in &view.lines {
            let mut rows = view.rows(t, *line).map(|(row, _)| row);
            let Some(first) = rows.next() else { continue };
            let last = rows.last().unwrap_or(first);
            let first = (first - HIGHLIGHT_MARGIN).max(line.first);
            let last = (last + HIGHLIGHT_MARGIN).min(line.last);
            scan_lines(
                t,
                &mut self.regex,
                Line(first),
                Line(last),
                &mut self.visible,
            );
        }
    }
}

/// Lines of the grid that are searched before output and drawing have their turn.
const SLICE: i32 = 2000;
/// Rows of one wrapped line that are taken before and behind the found text.
const ROWS_AROUND: i32 = 4;

/// A line found in a terminal that is open (SRCH-001).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundLine {
    /// Rows from the terminal's last one up to it. Output that comes later makes it more.
    pub up: usize,
    /// The line, with what wraps joined, and where in it (in bytes) the text begins.
    pub text: String,
    pub at: usize,
}

/// The text around a match, and where the match begins in it.
fn line_of(t: &Term<Listener>, m: &Match) -> (String, usize) {
    let first = t
        .line_search_left(*m.start())
        .line
        .max(m.start().line - ROWS_AROUND);
    let last = t
        .line_search_right(*m.end())
        .line
        .min(m.end().line + ROWS_AROUND);
    let text = |a, b| marks::strip(t.bounds_to_string(a, b));
    let from = Point::new(first, Column(0));
    let before = match *m.start() > from {
        true => text(from, m.start().sub(t, Boundary::None, 1)),
        false => String::new(),
    };
    let rest = text(*m.start(), Point::new(last, t.last_column()));
    let at = before.len();
    (before + &rest, at)
}

/// Looks through a terminal from another thread than the one that draws it.
#[derive(Clone)]
pub struct Searcher {
    term: Arc<FairMutex<Term<Listener>>>,
}

impl Searcher {
    /// The lines with `query` (any case, no pattern), the newest first, at most `most` of them, and whether there are
    /// more. The terminal is held for [`SLICE`] rows at a time; `stop` ends it between them.
    pub fn lines(
        &self,
        query: &str,
        most: usize,
        stop: &dyn Fn() -> bool,
    ) -> (Vec<FoundLine>, bool) {
        let mut out: Vec<FoundLine> = Vec::new();
        let Ok(mut regex) = compile(query, SearchOptions::default()) else {
            return (out, false);
        };
        // Rows from the last one up, which stay right when the history grows or is cut.
        let mut up: i32 = 0;
        loop {
            if stop() {
                return (out, false);
            }
            let t = self.term.lock();
            let (bottom, top) = (t.bottommost_line(), t.topmost_line());
            let mut point = Point::new(bottom - up, t.last_column());
            if point.line < top {
                return (out, false);
            }
            // To the start of a line, so that none is cut in two.
            let end = Point::new((point.line - SLICE).max(top), Column(0));
            let end = Point::new(t.line_search_left(end).line, Column(0));
            while let Some(m) = t.regex_search_left(&mut regex, point, end) {
                if *m.start() > point {
                    break;
                }
                if out.len() == most {
                    return (out, true);
                }
                let (text, at) = line_of(&t, &m);
                out.push(FoundLine {
                    up: usize::try_from(bottom.0 - m.start().line.0).unwrap_or(0),
                    text,
                    at,
                });
                // One is enough of a line.
                let first = t.line_search_left(*m.start()).line;
                if first <= end.line {
                    break;
                }
                point = Point::new(first - 1_i32, t.last_column());
            }
            if end.line <= top {
                return (out, false);
            }
            up = bottom.0 - end.line.0 + 1;
        }
    }
}

fn scroll_to(t: &mut Term<Listener>, long: &long_lines::LongLines, m: &Match) {
    t.scroll_to_point(*m.end());
    t.scroll_to_point(*m.start());
    if long.active(t.mode()) {
        long_lines::reveal(t, &mut long.state(), *m.start(), *m.end());
    }
}

impl Session {
    /// All matches of `query` in the scrollback and screen, newest first, capped at [`MAX_MATCHES`].
    /// Read-only: it doesn't change the view or the find state.
    pub fn search(&self, query: &str, opts: SearchOptions) -> Result<SearchResults, SearchError> {
        let mut regex = compile(query, opts)?;
        let t = self.term.lock();
        let mut found = Vec::new();
        let capped = scan_newest_first(&t, &mut regex, &mut found);
        Ok(SearchResults {
            matches: found.iter().map(to_match).collect(),
            capped,
        })
    }

    /// The text a match covers (soft-wrapped lines joined).
    pub fn match_text(&self, m: &SearchMatch) -> String {
        let t = self.term.lock();
        let p = |g: GridPoint| Point::new(Line(g.line), Column(usize::from(g.col)));
        t.bounds_to_string(p(m.start), p(m.end))
    }

    /// Starts or updates the find-bar search: counts matches, makes the one nearest above the bottom of the view current,
    /// scrolls it into view and highlights matches in every later [`Session::snapshot`]. Never resizes the grid.
    pub fn find(&self, query: &str, opts: SearchOptions) -> Result<FindStatus, SearchError> {
        let compiled = compile(query, opts);
        // Lock order everywhere: term, then find.
        let mut t = self.term.lock();
        let mut slot = self.find.lock().unwrap_or_else(|e| e.into_inner());
        let mut regex = match compiled {
            Ok(r) => r,
            Err(e) => {
                *slot = None;
                return Err(e);
            }
        };
        self.output_since_find.store(false, Ordering::Relaxed);
        let mut newest_first = Vec::new();
        let capped = scan_newest_first(&t, &mut regex, &mut newest_first);
        let current = if t.grid().display_offset() == 0 {
            newest_first.first().cloned()
        } else if newest_first.is_empty() {
            None
        } else {
            // Never past the history (see feed::clamp_display_offset).
            let offset = t.grid().display_offset().min(t.grid().history_size());
            let offset = i32::try_from(offset).unwrap_or(0);
            let rows = i32::try_from(t.screen_lines()).unwrap_or(1);
            let view_bottom = Point::new(Line(rows - 1 - offset), t.last_column());
            t.search_next(&mut regex, view_bottom, Direction::Left, Side::Left, None)
        };
        if let Some(m) = &current {
            scroll_to(&mut t, &self.long, m);
        }
        let find = Find {
            regex,
            current,
            newest_first,
            capped,
            visible: Vec::new(),
        };
        let status = find.status();
        *slot = Some(find);
        Ok(status)
    }

    pub fn searcher(&self) -> Searcher {
        Searcher {
            term: self.term.clone(),
        }
    }

    /// Like [`Session::find`], but goes to a line that a [`Searcher`] found. Output may have moved it up since: the first
    /// match with the same line at or above that place, else the nearest one there.
    pub fn find_line(&self, query: &str, line: &FoundLine) -> Result<FindStatus, SearchError> {
        self.find(query, SearchOptions::default())?;
        let mut t = self.term.lock();
        let mut slot = self.find.lock().unwrap_or_else(|e| e.into_inner());
        let Some(find) = slot.as_mut() else {
            return Ok(FindStatus::default());
        };
        let bottom = t.bottommost_line().0;
        let there = |m: &&Match| usize::try_from(bottom - m.start().line.0).unwrap_or(0) >= line.up;
        let mut above = find.newest_first.iter().filter(there).peekable();
        let near = above.peek().copied();
        let same = above.find(|m| line_of(&t, m).0 == line.text);
        if let Some(m) = same.or(near).cloned() {
            scroll_to(&mut t, &self.long, &m);
            find.current = Some(m);
        }
        Ok(find.status())
    }

    /// Moves to the next older (`older = true`, Enter) or newer (⇧Enter) match, wrapping around, and scrolls to it.
    /// If output arrived since the count, the count is refreshed first. `None` when no find is active.
    pub fn find_step(&self, older: bool) -> Option<FindStatus> {
        let mut t = self.term.lock();
        let mut slot = self.find.lock().unwrap_or_else(|e| e.into_inner());
        let find = slot.as_mut()?;
        // A resize (reflow) or trimmed scrollback can leave the current match outside the grid: start over from the
        // bottom rather than index outside it (found by tests/frame_diff.rs).
        let in_grid = |p: &Point| {
            p.line >= t.topmost_line()
                && p.line <= t.bottommost_line()
                && p.column <= t.last_column()
        };
        let current = find
            .current
            .clone()
            .filter(|c| in_grid(c.start()) && in_grid(c.end()));
        let next = match current {
            Some(cur) => {
                let (origin, direction) = if older {
                    (
                        t.expand_wide(*cur.start(), Direction::Left)
                            .sub(&*t, Boundary::None, 1),
                        Direction::Left,
                    )
                } else {
                    (
                        t.expand_wide(*cur.end(), Direction::Right)
                            .add(&*t, Boundary::None, 1),
                        Direction::Right,
                    )
                };
                t.search_next(&mut find.regex, origin, direction, Side::Left, None)
            }
            None => {
                let bottom = Point::new(t.bottommost_line(), t.last_column());
                t.search_next(&mut find.regex, bottom, Direction::Left, Side::Left, None)
            }
        };
        if self.output_since_find.swap(false, Ordering::Relaxed) {
            find.capped = scan_newest_first(&t, &mut find.regex, &mut find.newest_first);
        }
        if let Some(m) = &next {
            scroll_to(&mut t, &self.long, m);
        }
        find.current = next;
        Some(find.status())
    }

    /// Ends the find-bar search and its highlights. The view stays where it is.
    pub fn find_clear(&self) {
        *self.find.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn find_active(&self) -> bool {
        self.find
            .lock()
            .map(|f| f.is_some())
            .unwrap_or_else(|e| e.into_inner().is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_queries_are_escaped() {
        let p = build_pattern("a.b*(c)", SearchOptions::default()).expect("pattern");
        assert_eq!(p, r"(?i)a\.b\*\(c\)");
        assert!(RegexSearch::new(&p).is_ok());
    }

    #[test]
    fn every_meta_character_compiles_as_a_literal() {
        let q = r"\.+*?()|[]{}^$#&-~";
        let p = build_pattern(q, SearchOptions::default()).expect("pattern");
        assert!(RegexSearch::new(&p).is_ok(), "{p}");
    }

    #[test]
    fn case_flag_is_explicit() {
        let on = SearchOptions {
            case_sensitive: true,
            regex: false,
        };
        assert!(build_pattern("x", on).expect("p").starts_with("(?-i)"));
        assert!(
            build_pattern("X", SearchOptions::default())
                .expect("p")
                .starts_with("(?i)")
        );
    }

    #[test]
    fn regex_alternation_stays_under_the_flag() {
        let opts = SearchOptions {
            case_sensitive: true,
            regex: true,
        };
        assert_eq!(build_pattern("a|b", opts).expect("p"), "(?-i)(?:a|b)");
    }

    #[test]
    fn empty_and_oversized_queries_are_rejected() {
        let o = SearchOptions::default();
        assert_eq!(build_pattern("", o), Err(SearchError::Empty));
        let long = "x".repeat(MAX_QUERY_LEN + 1);
        assert_eq!(build_pattern(&long, o), Err(SearchError::TooLong));
    }
}
