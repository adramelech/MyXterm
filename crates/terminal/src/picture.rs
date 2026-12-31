//! Drawing cells instead of bytes: for a far end that sends pictures of its screen (the Mosh-compatible client,
//! PROTO-112). Nothing here goes through the parser, so what the far end says can only be cells, a cursor and the
//! modes of [`Modes`].

use crate::Listener;
use crate::grid::{Grid, MAX_COLS, MAX_ROWS, apply};
use crate::long_lines::LongLines;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, Handler, NamedColor, NamedPrivateMode, Rgb};
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Ink {
    /// The terminal's own colour.
    #[default]
    Own,
    Index(u8),
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Half {
    #[default]
    Whole,
    /// The first cell of a wide character.
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Glyph {
    /// Not a control character: such a one is drawn as a blank.
    pub ch: char,
    pub half: Half,
    pub fg: Ink,
    pub bg: Ink,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mouse {
    #[default]
    Off,
    Clicks,
    Drag,
    Motion,
}

/// The modes a picture can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Modes {
    pub cursor: bool,
    /// The form of the arrow keys that programs ask for (DECCKM).
    pub app_cursor: bool,
    pub focus: bool,
    pub paste: bool,
    pub mouse: Mouse,
    /// How mouse reports are written.
    pub sgr_mouse: bool,
    pub utf8_mouse: bool,
}

/// The locked screen, while [`Grid::picture`] runs.
pub struct Picture<'a> {
    term: &'a mut Term<Listener>,
    grid: &'a Grid,
    /// First and last selected line.
    selected: Option<(i32, i32)>,
}

impl Grid {
    /// Changes the screen in one go: nobody sees a half drawn one. Then the view hears of it.
    pub fn picture(&self, draw: impl FnOnce(&mut Picture<'_>)) {
        let mut term = self.term.lock();
        let range = term.selection.as_ref().and_then(|s| s.to_range(&term));
        draw(&mut Picture {
            selected: range.map(|r| (r.start.line.0, r.end.line.0)),
            term: &mut term,
            grid: self,
        });
        drop(term);
        self.listener.send_event(Event::Wakeup);
    }

    pub fn bell(&self) {
        self.listener.send_event(Event::Bell);
    }

    /// The far end's window title; `None` takes it back.
    pub fn title(&self, title: Option<&str>) {
        let clean = |t: &str| t.chars().filter(|c| !c.is_control()).collect();
        self.term.lock().set_title(title.map(clean));
    }

    /// The far end wants this in the clipboard (OSC 52). It is asked for like any other session's request.
    pub fn clipboard(&self, base64: &str) {
        self.term.lock().clipboard_store(b'c', base64.as_bytes());
    }
}

impl Picture<'_> {
    /// The far end's size. Until it is drawn anew, the content is undefined.
    pub fn size(&mut self, cols: u16, rows: u16) {
        let (size, long): (_, &LongLines) = (&self.grid.size, &self.grid.long);
        size.take_over();
        let old = size.get();
        let new = crate::Size {
            cols: cols.clamp(2, MAX_COLS),
            rows: rows.clamp(1, MAX_ROWS),
            ..old
        };
        if new != old {
            size.set(new);
            apply(self.term, long, new);
            self.term.selection = None;
            self.selected = None;
        }
    }

    pub fn dimensions(&self) -> (usize, usize) {
        (self.term.columns(), self.term.screen_lines())
    }

    /// Draws a whole row. Cells beyond the screen are left out, missing ones become blanks. `wrapped`: the text goes on
    /// in the next row.
    pub fn row<M: Iterator<Item = char>>(
        &mut self,
        y: usize,
        wrapped: bool,
        glyphs: impl IntoIterator<Item = (Glyph, M)>,
    ) {
        let (cols, rows) = self.dimensions();
        if y >= rows {
            return;
        }
        // Below MAX_ROWS.
        let line = y as i32;
        if self.selected.is_some_and(|(a, b)| (a..=b).contains(&line)) {
            self.term.selection = None;
            self.selected = None;
        }
        let mut glyphs = glyphs.into_iter();
        let row = &mut self.term.grid_mut()[Line(line)];
        for x in 0..cols {
            let cell = &mut row[Column(x)];
            let Some((g, marks)) = glyphs.next() else {
                *cell = Cell::default();
                continue;
            };
            *cell = g.cell();
            if g.half == Half::Left && x + 1 == cols {
                // The engine can't hold half a character.
                cell.c = ' ';
                cell.flags.remove(Flags::WIDE_CHAR);
            } else if g.half != Half::Right {
                marks
                    .filter(|m| !m.is_control())
                    .for_each(|m| cell.push_zerowidth(m));
            }
        }
        if wrapped {
            row[Column(cols - 1)].flags.insert(Flags::WRAPLINE);
        }
    }

    pub fn cursor(&mut self, x: usize, y: usize) {
        let (cols, rows) = self.dimensions();
        let cursor = &mut self.term.grid_mut().cursor;
        cursor.point = Point::new(Line(y.min(rows - 1) as i32), Column(x.min(cols - 1)));
        cursor.input_needs_wrap = false;
    }

    pub fn modes(&mut self, m: Modes) {
        use NamedPrivateMode as N;
        let has = |flag| self.term.mode().contains(flag);
        let set = [
            (N::ShowCursor, m.cursor, has(TermMode::SHOW_CURSOR)),
            (N::CursorKeys, m.app_cursor, has(TermMode::APP_CURSOR)),
            (N::ReportFocusInOut, m.focus, has(TermMode::FOCUS_IN_OUT)),
            (N::BracketedPaste, m.paste, has(TermMode::BRACKETED_PASTE)),
            // Off before on: each kind of these is one of several, and switching one on takes the others away.
            (
                N::ReportMouseClicks,
                false,
                has(TermMode::MOUSE_REPORT_CLICK) && m.mouse != Mouse::Clicks,
            ),
            (
                N::ReportCellMouseMotion,
                false,
                has(TermMode::MOUSE_DRAG) && m.mouse != Mouse::Drag,
            ),
            (
                N::ReportAllMouseMotion,
                false,
                has(TermMode::MOUSE_MOTION) && m.mouse != Mouse::Motion,
            ),
            (N::ReportMouseClicks, m.mouse == Mouse::Clicks, false),
            (N::ReportCellMouseMotion, m.mouse == Mouse::Drag, false),
            (N::ReportAllMouseMotion, m.mouse == Mouse::Motion, false),
            (N::SgrMouse, m.sgr_mouse, has(TermMode::SGR_MOUSE)),
            (
                N::Utf8Mouse,
                m.utf8_mouse && !m.sgr_mouse,
                has(TermMode::UTF8_MOUSE),
            ),
        ];
        for (mode, wanted, is) in set {
            match (wanted, is) {
                (true, false) => self.term.set_private_mode(mode.into()),
                (false, true) => self.term.unset_private_mode(mode.into()),
                _ => {}
            }
        }
    }

    /// The far end is gone: gives the screen back to local lines, which start below its last text.
    pub fn end(&mut self) {
        self.modes(Modes {
            cursor: true,
            app_cursor: false,
            focus: false,
            paste: false,
            mouse: Mouse::Off,
            sgr_mouse: false,
            utf8_mouse: false,
        });
        let (_, rows) = self.dimensions();
        let grid = self.term.grid();
        let blank = |y: &usize| grid[Line(*y as i32)].is_clear();
        let free = rows - (0..rows).rev().take_while(blank).count();
        if free == rows {
            self.term.scroll_up(1);
        }
        self.cursor(0, free);
        self.grid.output.store(true, Ordering::Relaxed);
    }
}

impl Glyph {
    fn cell(self) -> Cell {
        let ink = |ink, own| match ink {
            Ink::Own => Color::Named(own),
            Ink::Index(n) => Color::Indexed(n),
            Ink::Rgb(r, g, b) => Color::Spec(Rgb { r, g, b }),
        };
        let mut flags = match self.half {
            Half::Whole => Flags::empty(),
            Half::Left => Flags::WIDE_CHAR,
            Half::Right => Flags::WIDE_CHAR_SPACER,
        };
        flags.set(Flags::BOLD, self.bold);
        flags.set(Flags::ITALIC, self.italic);
        flags.set(Flags::UNDERLINE, self.underline);
        flags.set(Flags::INVERSE, self.inverse);
        flags.set(Flags::HIDDEN, self.hidden);
        Cell {
            c: if self.ch.is_control() || self.half == Half::Right {
                ' '
            } else {
                self.ch
            },
            fg: ink(self.fg, NamedColor::Foreground),
            bg: ink(self.bg, NamedColor::Background),
            flags,
            extra: None,
        }
    }
}
