//! Pictures a program shows in the terminal (TERM-116): sixel and the kitty graphics protocol.
//!
//! A picture's place is kept in the grid itself, like the command marks (`marks.rs`): the first cell of each of its rows
//! carries a sentinel with a number, which moves with the row through scrolling and goes when the row is cleared or
//! written over. The dots are in [`Pictures`], beside the grid, under caps: a server can fill neither memory nor time.
//! Where they are off, the escape codes go to the parser, which ignores them, and no program is told of them.

mod kitty;
mod sixel;

use crate::Size;
use crate::marks::{SCAN, nibble, nibble_char};
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::Handler;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

/// The first cell of a picture's row, followed by the digits of the place's number and of the row as nibbles.
pub(crate) const PICTURE: char = '\u{FDD8}';
const NUMBER_DIGITS: usize = 6;
const ROW_DIGITS: usize = 3;

/// Dots along one side, and in all.
const MAX_SIDE: usize = 4096;
const MAX_DOTS: usize = 4 << 20;
/// What a program may send for one picture before it is unpacked.
const MAX_BYTES: usize = 8 << 20;
/// Of one session's pictures (also those out of sight), and of all sessions'.
const MOST_OF_SESSION: usize = 48 << 20;
const MOST_OF_ALL: usize = 256 << 20;
/// Places of pictures a session keeps, and pictures kept under a number of the program's own.
const PLACES: usize = 256;
const KEPT: usize = 64;

static HELD: AtomicUsize = AtomicUsize::new(0);
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Dots drawn or unpacked: a few bytes can ask for many. A session gets so many at once and so many a second.
#[derive(Debug)]
struct Budget {
    left: usize,
    at: Instant,
}

const AT_ONCE: usize = 24 << 20;
const PER_SECOND: usize = 48 << 20;

impl Budget {
    fn full() -> Budget {
        Budget {
            left: AT_ONCE,
            at: Instant::now(),
        }
    }

    fn refill(&mut self) {
        let now = Instant::now();
        let more = now.duration_since(self.at).as_secs_f64().min(1.0) * PER_SECOND as f64;
        self.left = (self.left + more as usize).min(AT_ONCE);
        self.at = now;
    }

    fn take(&mut self, dots: usize) -> bool {
        match self.left.checked_sub(dots) {
            Some(left) => self.left = left,
            None => return false,
        }
        true
    }
}

/// Dots, four bytes each: blue, green, red, opacity.
#[derive(Debug)]
struct Pixels {
    width: usize,
    height: usize,
    bgra: Vec<u8>,
}

impl Pixels {
    fn fits(dots: usize) -> bool {
        dots <= MAX_DOTS
    }

    fn new(width: usize, height: usize, bgra: Vec<u8>) -> Option<Pixels> {
        let fits = (1..=MAX_SIDE).contains(&width)
            && (1..=MAX_SIDE).contains(&height)
            && Pixels::fits(width * height)
            && bgra.len() == width * height * 4;
        fits.then_some(Pixels {
            width,
            height,
            bgra,
        })
    }
}

/// One picture. It counts against the caps until nobody holds it.
#[derive(Debug)]
pub struct Picture {
    /// Never used twice while MyXterm runs.
    pub id: u64,
    pub width: u32,
    pub height: u32,
    bytes: usize,
    dots: Mutex<Vec<u8>>,
}

impl Picture {
    fn new(p: Pixels) -> Option<Picture> {
        let bytes = p.bgra.len();
        let held = HELD.fetch_add(bytes, Ordering::Relaxed);
        // From here on dropping it gives the bytes back.
        let picture = Picture {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            width: p.width as u32,
            height: p.height as u32,
            bytes,
            dots: Mutex::new(p.bgra),
        };
        (held + bytes <= MOST_OF_ALL).then_some(picture)
    }

    /// Its dots, for whoever draws it and keeps them: once. Rows from the top, each dot blue, green, red, opacity.
    pub fn take_dots(&self) -> Vec<u8> {
        std::mem::take(&mut *self.dots.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        HELD.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

#[derive(Debug)]
struct Place {
    number: u32,
    picture: Arc<Picture>,
    /// The program's number for the picture and for this place, 0 if it gave none.
    of: (u32, u32),
    /// How wide and high it is drawn, in cells.
    size: (f32, f32),
}

#[derive(Debug, Default)]
struct Table {
    places: VecDeque<Place>,
    kept: VecDeque<(u32, Arc<Picture>)>,
    last: u32,
}

impl Table {
    fn bytes(&self) -> usize {
        let mut seen: Vec<(u64, usize)> = (self.places.iter().map(|p| &p.picture))
            .chain(self.kept.iter().map(|k| &k.1))
            .map(|p| (p.id, p.bytes))
            .collect();
        seen.sort_unstable();
        seen.dedup();
        seen.iter().map(|s| s.1).sum()
    }

    /// Room for `more`: what a program keeps for later goes first, then the oldest places.
    fn make_room(&mut self, more: usize) {
        while self.kept.len() >= KEPT {
            self.kept.pop_front();
        }
        while self.places.len() >= PLACES {
            self.places.pop_front();
        }
        while self.bytes() + more > MOST_OF_SESSION {
            if self.kept.pop_front().is_none() && self.places.pop_front().is_none() {
                return;
            }
        }
    }
}

/// The pictures of one session.
#[derive(Debug, Default)]
pub struct Pictures {
    on: AtomicBool,
    /// Width and height of a cell in dots, 16 bits each.
    cell: AtomicU32,
    table: Mutex<Table>,
}

/// A part of a picture on the screen: its rows from `first`, `rows` of them, at (`col`, `row`).
#[derive(Debug, Clone)]
pub struct Shown {
    pub picture: Arc<Picture>,
    /// The whole picture, in cells.
    pub size: (f32, f32),
    pub col: u16,
    pub row: u16,
    pub first: u16,
    pub rows: u16,
}

impl PartialEq for Shown {
    fn eq(&self, o: &Shown) -> bool {
        let place = |s: &Shown| (s.picture.id, s.size, s.col, s.row, s.first, s.rows);
        place(self) == place(o)
    }
}

impl Pictures {
    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    /// Off: what is there goes, too.
    pub fn set(&self, on: bool) {
        if self.on.swap(on, Ordering::Relaxed) && !on {
            *self.table() = Table::default();
        }
    }

    pub(crate) fn new(size: Size) -> Pictures {
        let new = Pictures::default();
        new.set_cell(size);
        new
    }

    pub(crate) fn set_cell(&self, size: Size) {
        let both = u32::from(size.cell_width) << 16 | u32::from(size.cell_height);
        self.cell.store(both, Ordering::Relaxed);
    }

    fn cell(&self) -> (usize, usize) {
        let both = self.cell.load(Ordering::Relaxed);
        // Never so small that a picture takes thousands of rows.
        let side = |v: u32, least: usize| (v as usize & 0xffff).max(least);
        (side(both >> 16, 4), side(both, 8))
    }

    /// What the program is told it is talking to: xterm's answer with sixel in it.
    pub(crate) fn device(&self, answer: String) -> String {
        if answer == "\x1b[?6c" && self.on() {
            "\x1b[?62;4;22c".into()
        } else {
            answer
        }
    }

    /// The pictures among `rows`, the cells of the screen's rows from the top.
    pub(crate) fn shown<'a>(&self, rows: impl Iterator<Item = &'a [Cell]>) -> Vec<Shown> {
        let mut out: Vec<Shown> = Vec::new();
        if !self.on() {
            return out;
        }
        let table = self.table();
        if table.places.is_empty() {
            return out;
        }
        for (row, cells) in rows.enumerate() {
            for (col, cell) in cells.iter().enumerate() {
                let Some((number, first)) = read(cell) else {
                    continue;
                };
                let Some(place) = table.places.iter().rev().find(|p| p.number == number) else {
                    continue;
                };
                let (row, col) = (row as u16, col as u16);
                let next = out.iter_mut().rev().find(|s| {
                    (s.picture.id, s.size) == (place.picture.id, place.size)
                        && s.col == col
                        && s.row + s.rows == row
                        && s.first + s.rows == first
                });
                match next {
                    Some(s) => s.rows += 1,
                    None => out.push(Shown {
                        picture: place.picture.clone(),
                        size: place.size,
                        col,
                        row,
                        first,
                        rows: 1,
                    }),
                }
            }
        }
        out
    }
}

fn read(cell: &Cell) -> Option<(u32, u16)> {
    let marks = cell.zerowidth()?;
    let marks = &marks[..marks.len().min(SCAN)];
    let at = marks.iter().position(|c| *c == PICTURE)? + 1;
    let digits = marks.get(at..at + NUMBER_DIGITS + ROW_DIGITS)?;
    let mut both = 0_u64;
    for d in digits {
        both = both << 4 | u64::from(nibble(*d)?);
    }
    Some(((both >> (4 * ROW_DIGITS)) as u32, both as u16 & 0xfff))
}

fn write(cell: &mut Cell, number: u32, row: u16) {
    cell.push_zerowidth(PICTURE);
    let both = u64::from(number) << (4 * ROW_DIGITS) | u64::from(row & 0xfff);
    for i in (0..NUMBER_DIGITS + ROW_DIGITS).rev() {
        cell.push_zerowidth(nibble_char((both >> (4 * i)) as u8 & 15));
    }
}

/// Which protocol an escape code belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Sixel,
    Kitty,
}

/// The reader's side: takes pictures out of the output and puts them on the screen.
pub(crate) struct Reader {
    pictures: Arc<Pictures>,
    reply: Arc<dyn Fn(String) + Send + Sync>,
    sixel: Option<sixel::Sixel>,
    kitty: kitty::Kitty,
    budget: Budget,
}

impl Reader {
    pub fn new(pictures: Arc<Pictures>, reply: Arc<dyn Fn(String) + Send + Sync>) -> Reader {
        Reader {
            pictures,
            reply,
            sixel: None,
            kitty: kitty::Kitty::default(),
            budget: Budget::full(),
        }
    }

    pub fn on(&self) -> bool {
        self.pictures.on()
    }

    pub fn begin(&mut self, kind: Kind) {
        self.budget.refill();
        match kind {
            Kind::Sixel => self.sixel = Some(sixel::Sixel::new()),
            Kind::Kitty => self.kitty.begin(),
        }
    }

    pub fn feed(&mut self, kind: Kind, bytes: &[u8]) {
        match kind {
            Kind::Sixel => {
                if let Some(s) = &mut self.sixel {
                    s.feed(bytes, &mut self.budget);
                }
            }
            Kind::Kitty => self.kitty.feed(bytes),
        }
    }

    /// The escape code ended; `whole` is false when it was broken off.
    pub fn end<T: EventListener>(&mut self, kind: Kind, whole: bool, term: &mut Term<T>) {
        match kind {
            Kind::Sixel => {
                let dots =
                    (self.sixel.take().filter(|_| whole)).and_then(|s| s.finish(&mut self.budget));
                if let Some(picture) = dots.and_then(|d| self.keep(d)) {
                    let size = self.own_size(&picture);
                    let col = term.grid().cursor.point.column.0;
                    self.place(term, picture, size, (0, 0));
                    // As on a VT340: in the picture's last row, below where it began.
                    term.grid_mut().cursor.point.column = Column(col);
                }
            }
            Kind::Kitty if !whole => self.kitty.forget(),
            Kind::Kitty => {
                if let Some(ask) = self.kitty.finish(&mut self.budget) {
                    self.answer(ask, term);
                }
            }
        }
    }

    fn keep(&self, dots: Pixels) -> Option<Arc<Picture>> {
        self.pictures.table().make_room(dots.bgra.len());
        Picture::new(dots).map(Arc::new)
    }

    fn answer<T: EventListener>(&mut self, ask: kitty::Ask, term: &mut Term<T>) {
        use kitty::Ask;
        let (keys, said) = match ask {
            Ask::Refused(k, why) => (k, Err(why)),
            Ask::Delete(k) => {
                self.delete(&k);
                return;
            }
            Ask::Picture(k, Err(why)) => (k, Err(why)),
            // A question whether this would work.
            Ask::Picture(k, Ok(_)) if k.action == b'q' => (k, Ok(())),
            Ask::Picture(k, Ok(dots)) => match self.keep(dots) {
                None => (k, Err("ENOSPC:too many pictures")),
                Some(p) => {
                    if k.id != 0 {
                        let mut table = self.pictures.table();
                        table.kept.retain(|(id, _)| *id != k.id);
                        table.kept.push_back((k.id, p.clone()));
                    }
                    if k.action == b'T' {
                        self.show(&k, p, term);
                    }
                    (k, Ok(()))
                }
            },
            Ask::Show(k) => {
                let kept = (self.pictures.table().kept.iter())
                    .find(|(id, _)| *id == k.id)
                    .map(|(_, p)| p.clone());
                match kept {
                    Some(p) => {
                        self.show(&k, p, term);
                        (k, Ok(()))
                    }
                    None => (k, Err("ENOENT:no such picture")),
                }
            }
        };
        let quiet = keys.quiet >= if said.is_ok() { 1 } else { 2 };
        // Without a number nobody would know which picture is meant.
        if quiet || (keys.id, keys.number) == (0, 0) {
            return;
        }
        let said = said.err().unwrap_or("OK");
        let number = match keys.number {
            0 => String::new(),
            n => format!(",I={n}"),
        };
        (self.reply)(format!("\x1b_Gi={}{number};{said}\x1b\\", keys.id));
    }

    fn delete(&self, k: &kitty::Keys) {
        let mut table = self.pictures.table();
        match k.delete {
            b'a' | b'A' | 0 => table.places.clear(),
            b'i' | b'I' if k.id != 0 => table
                .places
                .retain(|p| p.of.0 != k.id || (k.placement != 0 && p.of.1 != k.placement)),
            _ => return,
        }
        match k.delete {
            b'A' => table.kept.clear(),
            b'I' => table.kept.retain(|(id, _)| *id != k.id),
            _ => {}
        }
    }

    /// A dot of the picture is a dot of the screen.
    fn own_size(&self, p: &Picture) -> (f32, f32) {
        let (w, h) = self.pictures.cell();
        (p.width as f32 / w as f32, p.height as f32 / h as f32)
    }

    fn show<T: EventListener>(&self, k: &kitty::Keys, picture: Arc<Picture>, term: &mut Term<T>) {
        let own = self.own_size(&picture);
        let asked = |n: u32| n.min(MAX_SIDE as u32) as f32;
        let size = match (asked(k.cols), asked(k.rows)) {
            (0.0, 0.0) => own,
            // One side is given: the other keeps the picture's shape.
            (c, 0.0) => (c, c * own.1 / own.0),
            (0.0, r) => (r * own.0 / own.1, r),
            both => both,
        };
        let was = term.grid().cursor.point;
        if k.placement != 0 {
            // The same place again moves it.
            let of = (k.id, k.placement);
            self.pictures.table().places.retain(|p| p.of != of);
        }
        let scrolled = self.place(term, picture, size, (k.id, k.placement));
        let cursor = &mut term.grid_mut().cursor;
        if k.stay {
            cursor.point.column = was.column;
            cursor.point.line = Line((was.line.0 - scrolled).max(0));
        } else {
            let last = term.columns() - 1;
            term.grid_mut().cursor.point.column =
                Column((was.column.0 + size.0.ceil() as usize).min(last));
        }
    }

    /// Puts a picture at the cursor, which ends in its last row. How far the screen scrolled for it.
    fn place<T: EventListener>(
        &self,
        term: &mut Term<T>,
        picture: Arc<Picture>,
        size: (f32, f32),
        of: (u32, u32),
    ) -> i32 {
        let col = term.grid().cursor.point.column.0;
        let cells = |v: f32| (v.ceil() as usize).max(1);
        // The numbers of the rows have three digits.
        let (cols, rows) = (cells(size.0), cells(size.1).min(0xfff));
        let number = {
            let mut table = self.pictures.table();
            table.make_room(0);
            table.last = (table.last + 1) & 0xff_ffff;
            let number = table.last;
            table.places.push_back(Place {
                number,
                picture,
                of,
                size,
            });
            number
        };
        let mut scrolled = 0;
        for row in 0..rows {
            if row > 0 {
                let line = term.grid().cursor.point.line;
                term.linefeed();
                scrolled += i32::from(term.grid().cursor.point.line == line);
                term.grid_mut().cursor.point.column = Column(col);
            }
            let line = term.grid().cursor.point.line;
            blank(term, line, col, cols);
            write(&mut term.grid_mut()[line][Column(col)], number, row as u16);
        }
        term.grid_mut().cursor.input_needs_wrap = false;
        scrolled
    }
}

/// Empties the cells under a picture. Half of a wide letter doesn't stay.
fn blank<T: EventListener>(term: &mut Term<T>, line: Line, col: usize, cols: usize) {
    let width = term.columns();
    let end = (col + cols).min(width);
    let row = &mut term.grid_mut()[line];
    if row[Column(col)].flags.contains(Flags::WIDE_CHAR_SPACER) && col > 0 {
        row[Column(col - 1)] = Cell::default();
    }
    if end < width && row[Column(end)].flags.contains(Flags::WIDE_CHAR_SPACER) {
        row[Column(end)] = Cell::default();
    }
    for c in col..end {
        row[Column(c)] = Cell::default();
    }
}

#[cfg(test)]
mod tests;
