//! The screen as the server means it (ADR-0022). A diff leads from one screen to another, and it leans on the cells,
//! the cursor, the pen, the modes and the title of the first one (W 6.3). So older screens have to be kept and put
//! back exactly. This model knows the closed list of sequences that was seen and nothing else; every other one is
//! skipped and counted, and the tests with real servers demand a count of zero.
//!
//! It draws two things as the server does and usual terminals don't (W 6.4): a wide character may stand alone in the
//! last column, and the second half of an overwritten one is a plain blank.
//!
//! Rows are shared between screens and copied when one changes, from a pool: no allocation in the steady state.
//!
//! What reads the host's bytes never takes an index. The few places that do take one get it from the cursor, the margins
//! or the grid, which are inside the screen after every step.
#![deny(clippy::indexing_slicing)]

use crate::limits::{MAX_CLIPBOARD, MAX_COLS, MAX_MARKS, MAX_ROWS, MAX_TITLE};
use std::sync::Arc;
use unicode_width::UnicodeWidthChar;

/// A colour, or the terminal's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Color {
    #[default]
    Own,
    /// One of the 256.
    Index(u8),
    Rgb(u8, u8, u8),
}

/// Bits of [`Pen::attrs`].
pub mod attr {
    pub const BOLD: u8 = 1;
    pub const ITALIC: u8 = 2;
    pub const UNDERLINE: u8 = 4;
    pub const BLINK: u8 = 8;
    pub const INVERSE: u8 = 16;
    pub const HIDDEN: u8 = 32;
}

/// How the next character is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pen {
    pub fg: Color,
    pub bg: Color,
    pub attrs: u8,
}

impl Pen {
    /// What an erased cell keeps.
    fn blank(self) -> Cell {
        Cell {
            pen: Pen {
                bg: self.bg,
                ..Pen::default()
            },
            ..Cell::default()
        }
    }
}

/// What stands in a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Part {
    #[default]
    Whole,
    /// The first half of a wide character. The second one follows, except in the last column.
    Wide,
    /// The second half: its character is a space, its pen has only a background.
    Second,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub pen: Pen,
    pub part: Part,
    /// Combining characters belong to it: [`Row::marks`].
    pub marked: bool,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            ch: ' ',
            pen: Pen::default(),
            part: Part::Whole,
            marked: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Row {
    cells: Vec<Cell>,
    /// By column, so that a row full of them costs no more than a search.
    marks: Vec<(u16, char)>,
    wrapped: bool,
}

impl Row {
    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    /// The combining characters of a [`Cell::marked`] cell, in order.
    #[expect(
        clippy::indexing_slicing,
        reason = "both ends come from `partition_point`"
    )]
    pub fn marks(&self, col: usize) -> impl Iterator<Item = char> {
        self.marks[self.marks_at(col)].iter().map(|(_, m)| *m)
    }

    fn marks_at(&self, col: usize) -> std::ops::Range<usize> {
        let before = |col| self.marks.partition_point(|(c, _)| usize::from(*c) < col);
        before(col)..before(col + 1)
    }

    /// The program went on from this row into the next one, so both are one line.
    pub fn wrapped(&self) -> bool {
        self.wrapped
    }

    fn copy_from(&mut self, other: &Row) {
        self.cells.clone_from(&other.cells);
        self.marks.clone_from(&other.marks);
        self.wrapped = other.wrapped;
    }

    fn fill(&mut self, cols: usize, with: Cell) {
        self.cells.clear();
        self.cells.resize(cols, with);
        self.marks.clear();
        self.wrapped = false;
    }

    /// The cell is about to change: the other half of a wide character becomes a blank with its background.
    fn free(&mut self, x: usize) {
        let Some(&cell) = self.cells.get(x) else {
            return;
        };
        if cell.marked {
            self.marks.drain(self.marks_at(x));
        }
        let other = match cell.part {
            Part::Whole => return,
            Part::Wide => x + 1,
            Part::Second => x.wrapping_sub(1),
        };
        if let Some(o) = self.cells.get_mut(other)
            && o.part != Part::Whole
            && o.part != cell.part
        {
            let marked = o.marked;
            *o = o.pen.blank();
            if marked {
                self.marks.drain(self.marks_at(other));
            }
        }
    }

    #[expect(clippy::indexing_slicing, reason = "looked at just before")]
    fn put(&mut self, x: usize, cell: Cell) {
        let Some(old) = self.cells.get(x) else {
            return;
        };
        if old.part != Part::Whole || old.marked {
            self.free(x);
        }
        self.cells[x] = cell;
        if x + 1 == self.cells.len() {
            self.wrapped = false;
        }
    }

    fn bytes(&self) -> usize {
        self.cells.len() * size_of::<Cell>() + self.marks.len() * size_of::<(u16, char)>()
    }
}

/// What the program switched on. All but the cursor start switched off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Modes {
    /// The whole screen in reverse.
    pub reverse: bool,
    pub cursor: bool,
    pub focus: bool,
    pub paste: bool,
    /// 9, 1000, 1001, 1002 or 1003; 0 for none.
    pub mouse: u16,
    /// 1005, 1006 or 1015; 0 for the oldest form.
    pub mouse_form: u16,
}

impl Default for Modes {
    fn default() -> Self {
        Modes {
            reverse: false,
            cursor: true,
            focus: false,
            paste: false,
            mouse: 0,
            mouse_form: 0,
        }
    }
}

/// Everything of a screen but its rows. Small, so it is simply copied.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Rest {
    cols: usize,
    x: usize,
    y: usize,
    /// The row is full: the next character goes to the next row.
    wrap: bool,
    pen: Pen,
    top: usize,
    bottom: usize,
    modes: Modes,
    title: Option<Arc<str>>,
}

/// A kept screen.
#[derive(Debug, Clone)]
pub struct Frame {
    rows: Vec<Arc<Row>>,
    rest: Rest,
}

impl Default for Frame {
    fn default() -> Self {
        Frame {
            rows: Vec::new(),
            rest: Rest::blank(0, 0),
        }
    }
}

impl Frame {
    /// What it takes, as if it shared nothing.
    pub fn bytes(&self) -> usize {
        self.rows.iter().map(|r| r.bytes()).sum::<usize>()
            + self.rest.title.as_ref().map_or(0, |t| t.len())
    }
}

impl Rest {
    fn blank(cols: usize, rows: usize) -> Rest {
        Rest {
            cols,
            x: 0,
            y: 0,
            wrap: false,
            pen: Pen::default(),
            top: 0,
            bottom: rows.saturating_sub(1),
            modes: Modes::default(),
            title: None,
        }
    }
}

/// What a program said that isn't part of the screen. The server says it again until we confirm the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard<'a> {
    Bell,
    /// Base64, for the clipboard. Never a question: those are dropped.
    Clipboard(&'a str),
}

pub struct Screen {
    rows: Vec<Arc<Row>>,
    rest: Rest,
    pool: Vec<Arc<Row>>,
    unknown: u64,
    /// Cells written since [`Screen::allow`], and how many may be.
    work: usize,
    limit: usize,
}

/// Rows kept ready.
const POOL: usize = 1024;

impl Screen {
    /// State 0 is `blank(80, 24)` (W 4).
    pub fn blank(cols: u16, rows: u16) -> Screen {
        let mut s = Screen {
            rows: Vec::new(),
            rest: Rest::blank(0, 0),
            pool: Vec::new(),
            unknown: 0,
            work: 0,
            limit: usize::MAX,
        };
        s.size(cols, rows);
        s
    }

    /// A new size is a new, blank picture: the server doesn't reflow and repaints everything (W 6.2). Modes and title
    /// stay.
    pub fn size(&mut self, cols: u16, rows: u16) {
        let (cols, rows) = (
            usize::from(cols.clamp(1, MAX_COLS)),
            usize::from(rows.clamp(1, MAX_ROWS)),
        );
        self.rest = Rest {
            modes: self.rest.modes,
            title: self.rest.title.take(),
            ..Rest::blank(cols, rows)
        };
        self.pool.clear();
        self.rows.clear();
        // Once more: these rows come from the system.
        self.work += cols * rows;
        for _ in 0..rows {
            let row = self.blank_row();
            self.rows.push(row);
        }
    }

    pub fn cols(&self) -> usize {
        self.rest.cols
    }

    pub fn rows(&self) -> &[Arc<Row>] {
        &self.rows
    }

    /// Column and row. In a full row it is the last column.
    pub fn cursor(&self) -> (usize, usize) {
        (self.rest.x, self.rest.y)
    }

    /// The next character would go to the next row.
    pub fn wraps_next(&self) -> bool {
        self.rest.wrap
    }

    pub fn pen(&self) -> Pen {
        self.rest.pen
    }

    pub fn modes(&self) -> Modes {
        self.rest.modes
    }

    pub fn title(&self) -> Option<&str> {
        self.rest.title.as_deref()
    }

    /// Sequences that aren't on the list, and margins a diff left set. A real server sends none (W 6.3).
    pub fn unknown(&self) -> u64 {
        self.unknown
    }

    /// An empty frame with room for the rows of any screen: a third or eighth one that is needed for the first time after
    /// hours allocates nothing then.
    pub(crate) fn frame() -> Frame {
        Frame {
            rows: Vec::with_capacity(usize::from(MAX_ROWS)),
            ..Frame::default()
        }
    }

    /// Copies this screen into `into`, whose rows are used again.
    pub fn keep(&mut self, into: &mut Frame) {
        self.forget(into);
        into.rows.extend(self.rows.iter().cloned());
        into.rest.clone_from(&self.rest);
    }

    pub fn put_back(&mut self, from: &Frame) {
        while let Some(row) = self.rows.pop() {
            self.recycle(row);
        }
        self.rows.extend(from.rows.iter().cloned());
        self.rest.clone_from(&from.rest);
    }

    /// Empties a frame that isn't needed any more.
    pub fn forget(&mut self, frame: &mut Frame) {
        while let Some(row) = frame.rows.pop() {
            self.recycle(row);
        }
    }

    /// The rows that differ from `shown`, all of them if something general changed.
    pub fn changed<'a>(&'a self, shown: &'a Frame) -> impl Iterator<Item = (usize, &'a Row)> {
        let all = self.rows.len() != shown.rows.len()
            || self.rest.cols != shown.rest.cols
            || self.rest.modes.reverse != shown.rest.modes.reverse;
        self.rows.iter().enumerate().filter_map(move |(y, r)| {
            let same = !all && shown.rows.get(y).is_some_and(|s| Arc::ptr_eq(s, r));
            (!same).then_some((y, &**r))
        })
    }

    /// Begins to count what drawing costs. Over `limit` cells nothing more is drawn: see [`Screen::over`].
    pub fn allow(&mut self, limit: usize) {
        (self.work, self.limit) = (0, limit);
    }

    /// It was too much, so the picture is unfinished: put another one back.
    pub fn over(&self) -> bool {
        self.work > self.limit
    }

    /// Cells written over the limit: what one step can cost, never more.
    pub fn overrun(&self) -> usize {
        self.work.saturating_sub(self.limit)
    }

    /// Draws one item of a diff. Items end cleanly (W 6), so a sequence cut off at the end is dropped.
    pub fn feed(&mut self, mut bytes: &[u8], heard: &mut dyn FnMut(Heard<'_>)) {
        while let Some((&first, rest)) = bytes.split_first() {
            if self.over() {
                return;
            }
            self.work += 1;
            bytes = match first {
                b' '..=b'~' => {
                    let n = bytes.iter().position(|b| !(b' '..=b'~').contains(b));
                    let (run, rest) = bytes.split_at(n.unwrap_or(bytes.len()));
                    self.ascii(run);
                    rest
                }
                0x80.. => {
                    let n = bytes.iter().position(|b| *b < 0x80);
                    let (run, rest) = bytes.split_at(n.unwrap_or(bytes.len()));
                    for part in run.utf8_chunks() {
                        for c in part.valid().chars() {
                            self.wide_or_not(c);
                            if self.over() {
                                return;
                            }
                        }
                        if !part.invalid().is_empty() {
                            self.unknown += 1;
                            self.wide_or_not(char::REPLACEMENT_CHARACTER);
                        }
                    }
                    rest
                }
                b'\r' => {
                    self.rest.x = 0;
                    self.rest.wrap = false;
                    rest
                }
                b'\n' => {
                    self.line_feed();
                    rest
                }
                8 => {
                    self.rest.x = self.rest.x.saturating_sub(1);
                    self.rest.wrap = false;
                    rest
                }
                7 => {
                    heard(Heard::Bell);
                    rest
                }
                0x1b => match rest.split_first() {
                    Some((b'[', rest)) => self.csi(rest),
                    Some((b']', rest)) => self.osc(rest, heard),
                    _ => {
                        self.unknown += 1;
                        rest
                    }
                },
                _ => {
                    self.unknown += 1;
                    rest
                }
            };
        }
    }

    /// Ends a step. Margins only stand around the line feeds that scroll (W 6.3).
    pub(crate) fn end_step(&mut self) {
        if (self.rest.top, self.rest.bottom) != (0, self.rows.len().saturating_sub(1)) {
            self.unknown += 1;
        }
    }

    fn csi<'a>(&mut self, bytes: &'a [u8]) -> &'a [u8] {
        let Some(end) = bytes.iter().position(|b| (0x40..=0x7e).contains(b)) else {
            self.unknown += 1;
            return &[];
        };
        let (inner, rest) = bytes.split_at(end);
        let Some((&last, rest)) = rest.split_first() else {
            return &[];
        };
        let (private, digits) = match inner.split_first() {
            Some((b'?', d)) => (true, d),
            _ => (false, inner),
        };
        let mut numbers = [0u16; 32];
        let mut n = 0;
        for text in digits.split(|b| *b == b';') {
            let value = text.iter().try_fold(0u16, |v, b| {
                b.is_ascii_digit()
                    .then(|| v.saturating_mul(10).saturating_add(u16::from(b - b'0')))
            });
            match (value, numbers.get_mut(n)) {
                (Some(v), Some(to)) => *to = v,
                _ => {
                    self.unknown += 1;
                    return rest;
                }
            }
            n += 1;
        }
        let a = numbers.get(..n).unwrap_or(&numbers);
        let at_least_1 = |i: usize| usize::from(a.get(i).copied().unwrap_or(1).max(1));
        let (cols, rows) = (self.rest.cols, self.rows.len());
        let known = match (private, last) {
            (true, b'h' | b'l') => {
                // All of them, also after an unknown one.
                let unknown = a.iter().filter(|m| !self.mode(**m, last == b'h')).count();
                unknown == 0
            }
            (false, b'm') => self.style(a),
            (false, b'H') => {
                self.rest.y = at_least_1(0).min(rows) - 1;
                self.rest.x = at_least_1(1).min(cols) - 1;
                self.rest.wrap = false;
                true
            }
            (false, b'K') if a == [0] => {
                self.erase(self.rest.x, cols);
                true
            }
            (false, b'X') => {
                self.erase(self.rest.x, (self.rest.x + at_least_1(0)).min(cols));
                true
            }
            (false, b'J') if a == [2] => {
                for y in 0..rows {
                    let row = self.blank_row();
                    if let Some(there) = self.rows.get_mut(y) {
                        let old = std::mem::replace(there, row);
                        self.recycle(old);
                    }
                }
                true
            }
            (false, b'r') => {
                let bottom = if digits.is_empty() {
                    rows
                } else {
                    at_least_1(1)
                };
                let good = at_least_1(0) <= bottom && bottom <= rows;
                if good {
                    self.rest = Rest {
                        top: at_least_1(0) - 1,
                        bottom: bottom - 1,
                        x: 0,
                        y: 0,
                        wrap: false,
                        ..self.rest.clone()
                    };
                }
                good
            }
            _ => false,
        };
        self.unknown += u64::from(!known);
        rest
    }

    fn mode(&mut self, number: u16, on: bool) -> bool {
        let m = &mut self.rest.modes;
        // Only the one that is on can be switched off.
        let one_of = |now: &mut u16| match on {
            true => *now = number,
            false if *now == number => *now = 0,
            false => {}
        };
        match number {
            5 => m.reverse = on,
            25 => m.cursor = on,
            1004 => m.focus = on,
            2004 => m.paste = on,
            9 | 1000..=1003 => one_of(&mut m.mouse),
            1005 | 1006 | 1015 => one_of(&mut m.mouse_form),
            _ => return false,
        }
        true
    }

    fn style(&mut self, numbers: &[u16]) -> bool {
        let mut pen = self.rest.pen;
        let mut known = true;
        let mut a = numbers.iter().copied();
        while let Some(n) = a.next() {
            match n {
                0 => pen = Pen::default(),
                1 => pen.attrs |= attr::BOLD,
                3 => pen.attrs |= attr::ITALIC,
                4 => pen.attrs |= attr::UNDERLINE,
                5 => pen.attrs |= attr::BLINK,
                7 => pen.attrs |= attr::INVERSE,
                8 => pen.attrs |= attr::HIDDEN,
                30..=37 => pen.fg = Color::Index((n - 30) as u8),
                40..=47 => pen.bg = Color::Index((n - 40) as u8),
                39 => pen.fg = Color::Own,
                49 => pen.bg = Color::Own,
                90..=97 => pen.fg = Color::Index((n - 82) as u8),
                100..=107 => pen.bg = Color::Index((n - 92) as u8),
                38 | 48 => {
                    let mut byte = || a.next().and_then(|v| u8::try_from(v).ok());
                    let color = match byte() {
                        Some(5) => byte().map(Color::Index),
                        Some(2) => match (byte(), byte(), byte()) {
                            (Some(r), Some(g), Some(b)) => Some(Color::Rgb(r, g, b)),
                            _ => None,
                        },
                        _ => None,
                    };
                    match color {
                        Some(c) if n == 38 => pen.fg = c,
                        Some(c) => pen.bg = c,
                        None => known = false,
                    }
                }
                _ => known = false,
            }
        }
        self.rest.pen = pen;
        known
    }

    fn osc<'a>(&mut self, bytes: &'a [u8], heard: &mut dyn FnMut(Heard<'_>)) -> &'a [u8] {
        let end = bytes.iter().position(|b| *b == 7 || *b == 0x1b);
        let (text, rest) = bytes.split_at(end.unwrap_or(bytes.len()));
        let Some((7, rest)) = rest.split_first() else {
            self.unknown += 1;
            return rest;
        };
        let text = std::str::from_utf8(text).ok();
        match text.and_then(|t| t.split_once(';')) {
            Some(("0" | "2", title)) => self.set_title(title),
            // The icon's title: nothing shows it.
            Some(("1", _)) => {}
            // `c;` and the text. A question would send our clipboard to the host: never answered.
            Some(("52", c)) if c.len() <= MAX_CLIPBOARD => match c.strip_prefix("c;") {
                Some("?") => {}
                Some(text) => heard(Heard::Clipboard(text)),
                None => self.unknown += 1,
            },
            _ => self.unknown += 1,
        }
        rest
    }

    fn set_title(&mut self, title: &str) {
        let title = &title[..title.floor_char_boundary(MAX_TITLE)];
        if self.rest.title.as_deref() != Some(title) {
            // At most one allocation for each new title.
            self.rest.title = Some(title.into());
        }
    }

    /// Characters of one cell each.
    fn ascii(&mut self, mut run: &[u8]) {
        while !run.is_empty() {
            self.wrap_if_full();
            let (x, y, cols, pen) = (self.rest.x, self.rest.y, self.rest.cols, self.rest.pen);
            let (now, later) = run.split_at(run.len().min(cols - x));
            run = later;
            if self.over() {
                return;
            }
            let row = self.row_mut(y, now.len());
            for (i, b) in now.iter().enumerate() {
                let cell = Cell {
                    ch: char::from(*b),
                    pen,
                    ..Cell::default()
                };
                row.put(x + i, cell);
            }
            self.moved(x + now.len());
        }
    }

    fn wide_or_not(&mut self, ch: char) {
        let width = width(ch);
        if ('\u{80}'..'\u{a0}').contains(&ch) {
            self.unknown += 1;
        } else if width == 0 {
            self.mark(ch);
        } else {
            self.wrap_if_full();
            let (x, y, pen) = (self.rest.x, self.rest.y, self.rest.pen);
            let row = self.row_mut(y, width);
            let cell = Cell {
                ch,
                pen,
                part: if width == 2 { Part::Wide } else { Part::Whole },
                marked: false,
            };
            if width == 2 {
                row.put(
                    x + 1,
                    Cell {
                        part: Part::Second,
                        ..pen.blank()
                    },
                );
            }
            row.put(x, cell);
            self.moved(x + width);
        }
    }

    /// Only a full row wraps. A wide character in the last column stays there.
    fn wrap_if_full(&mut self) {
        if self.rest.wrap {
            let y = self.rest.y;
            self.row_mut(y, 1).wrapped = true;
            self.rest.x = 0;
            self.line_feed();
        }
    }

    fn moved(&mut self, x: usize) {
        self.rest.wrap = x >= self.rest.cols;
        self.rest.x = x.min(self.rest.cols - 1);
    }

    /// A character without a width belongs to the one before it.
    #[expect(clippy::indexing_slicing, reason = "the cursor is inside the grid")]
    fn mark(&mut self, mark: char) {
        let (y, mut x) = (self.rest.y, self.rest.x);
        if !self.rest.wrap {
            let Some(before) = x.checked_sub(1) else {
                return;
            };
            x = before;
        }
        let row = self.row_mut(y, 1);
        if row.cells[x].part == Part::Second {
            x = x.saturating_sub(1);
        }
        let of_cell = row.marks_at(x);
        if of_cell.len() < MAX_MARKS {
            row.marks.insert(of_cell.end, (x as u16, mark));
            row.cells[x].marked = true;
        }
    }

    #[expect(clippy::indexing_slicing, reason = "the margins are inside the grid")]
    fn line_feed(&mut self) {
        self.rest.wrap = false;
        if self.rest.y == self.rest.bottom {
            let (top, bottom) = (self.rest.top, self.rest.bottom);
            let new = self.blank_row();
            self.work += (bottom - top) / 8;
            self.rows[top..=bottom].rotate_left(1);
            let old = std::mem::replace(&mut self.rows[bottom], new);
            self.recycle(old);
        } else if self.rest.y + 1 < self.rows.len() {
            self.rest.y += 1;
        }
    }

    fn erase(&mut self, from: usize, to: usize) {
        let (y, blank) = (self.rest.y, self.rest.pen.blank());
        let row = self.row_mut(y, to.saturating_sub(from));
        for x in from..to {
            row.put(x, blank);
        }
    }

    /// The row, to write `cells` of it. One that a kept screen shares is copied first. Marks make each cell dearer: the
    /// later ones move.
    #[expect(
        clippy::indexing_slicing,
        reason = "the callers' row is inside the grid"
    )]
    fn row_mut(&mut self, y: usize, cells: usize) -> &mut Row {
        let marks = self.rows[y].marks.len();
        self.work += cells * (1 + marks / 64);
        if Arc::get_mut(&mut self.rows[y]).is_none() {
            self.work += self.rest.cols + marks;
            let mut own = self.new_row();
            Arc::make_mut(&mut own).copy_from(&self.rows[y]);
            self.rows[y] = own;
        }
        Arc::make_mut(&mut self.rows[y])
    }

    /// From the pool, contents undefined. It is empty when more rows are in use than ever before; all kept screens
    /// together have a limit (`MAX_FRAME_BYTES`). A new one has room for a few marks at once: else a row that gets its first
    /// one after hours would allocate then.
    fn new_row(&mut self) -> Arc<Row> {
        let new = || {
            Arc::new(Row {
                marks: Vec::with_capacity(MAX_MARKS),
                ..Row::default()
            })
        };
        self.pool.pop().unwrap_or_else(new)
    }

    fn blank_row(&mut self) -> Arc<Row> {
        self.work += self.rest.cols;
        let mut row = self.new_row();
        Arc::make_mut(&mut row).fill(self.rest.cols, self.rest.pen.blank());
        row
    }

    fn recycle(&mut self, mut row: Arc<Row>) {
        if self.pool.len() < POOL && Arc::get_mut(&mut row).is_some() {
            self.pool.push(row);
        }
    }
}

/// Cells a character takes. Hosts disagree with each other on 910 of 60,288 (W 6.4), so no table is right for all;
/// this is the one the program's terminal uses. A wrong width moves the rest of a row until the next jump.
pub fn width(ch: char) -> usize {
    match ch {
        // Where both measured servers agree and the table doesn't: soft hyphen, vowel signs of several Indian and
        // Indonesian scripts, circled tens. A wrong width moves the rest of the row.
        '\u{2028}' | '\u{2029}' | '\u{2d7f}' => 0,
        '\u{ad}' | '\u{605}' | '\u{70f}' | '\u{8e2}' | '\u{9be}' | '\u{9d7}' | '\u{b3e}'
        | '\u{b57}' | '\u{bbe}' | '\u{bd7}' | '\u{cc0}' | '\u{cc2}' | '\u{cc7}' | '\u{cc8}'
        | '\u{cca}' | '\u{ccb}' | '\u{cd5}' | '\u{cd6}' | '\u{d3e}' | '\u{d4e}' | '\u{d57}'
        | '\u{dcf}' | '\u{ddf}' | '\u{17a4}' | '\u{17d8}' | '\u{1b35}' | '\u{1b3b}'
        | '\u{1b3d}' | '\u{1b43}' | '\u{1b44}' | '\u{1baa}' | '\u{1bf2}' | '\u{1bf3}'
        | '\u{a8fa}' | '\u{a953}' | '\u{a9c0}' => 1,
        '\u{302e}' | '\u{302f}' | '\u{3248}'..='\u{324f}' => 2,
        _ => ch.width().unwrap_or(0),
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests;
