//! The lines, the selection, and every change with its way back.

use crate::encoding::{self, Encoding};
use crate::{Changed, MAX_BYTES, MAX_LINE, MAX_LINES, Query, Refused, Shown};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// A place between two characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Pos {
    pub line: usize,
    /// In bytes of the line's text.
    pub col: usize,
}

impl Pos {
    pub const fn new(line: usize, col: usize) -> Pos {
        Pos { line, col }
    }
}

/// Names a text: what is in the buffer at one time, and in which encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TextId(u64, Encoding);

/// What is selected: from where it was started to where the cursor is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sel {
    pub anchor: Pos,
    pub head: Pos,
}

impl Sel {
    pub fn at(p: Pos) -> Sel {
        Sel { anchor: p, head: p }
    }

    pub(crate) fn of(line: usize, cols: Range<usize>) -> Sel {
        Sel {
            anchor: Pos::new(line, cols.start),
            head: Pos::new(line, cols.end),
        }
    }

    pub fn start(&self) -> Pos {
        self.anchor.min(self.head)
    }

    pub fn end(&self) -> Pos {
        self.anchor.max(self.head)
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

/// Why nothing was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cannot {
    /// The file would be larger than can be edited.
    File,
    /// So would a line.
    Line,
    /// It has a zero byte: the file would be taken for no text afterwards, here too.
    Zero,
    /// The file's encoding doesn't have this character. So everything in here can always be written.
    Encoding(char),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// The last line only.
    None,
    Lf,
    CrLf,
}

impl End {
    fn text(self) -> &'static str {
        match self {
            End::None => "",
            End::Lf => "\n",
            End::CrLf => "\r\n",
        }
    }
}

#[derive(Debug, Clone)]
struct Line {
    text: String,
    end: End,
}

/// One replaced piece. As lines, not as one text: a lone CR before a LF would come back as a CR LF.
#[derive(Debug)]
struct Change {
    at: Pos,
    removed: Vec<Line>,
    inserted: Vec<Line>,
}

/// The bytes of `piece` in UTF-8.
fn size_of(piece: &[Line]) -> usize {
    piece
        .iter()
        .map(|l| l.text.len() + l.end.text().len())
        .sum()
}

/// The place behind `piece`, when it stands at `at`.
fn behind(at: Pos, piece: &[Line]) -> Pos {
    let last = piece.last().map_or(0, |l| l.text.len());
    match piece.len() {
        0 | 1 => Pos::new(at.line, at.col + last),
        n => Pos::new(at.line + n - 1, last),
    }
}

/// What one Undo takes back.
#[derive(Debug)]
struct Step {
    /// Names the text after it.
    id: u64,
    change: Change,
    before: Sel,
    after: Sel,
    /// The next typed character belongs to it.
    open: bool,
}

/// The most the ways back may take; the oldest go first.
const UNDO_BYTES: usize = 48 << 20;
const UNDO_STEPS: usize = 10_000;

pub struct Buffer {
    lines: Vec<Line>,
    encoding: Encoding,
    /// What a new line ends in.
    ending: End,
    /// What one step to the right is in this file.
    indent: String,
    /// All text with its ends.
    size: usize,
    pub sel: Sel,
    undo: Vec<Step>,
    /// Of all steps, also those that were taken back.
    undo_bytes: usize,
    redo: Vec<Step>,
    next: u64,
    /// The text before the oldest step.
    base: u64,
    /// `None`: the file has none of the texts of here.
    saved: Option<TextId>,
    /// What changed since [`Buffer::take_changed`].
    changed: Option<Changed>,
    /// Where up and down go back to after a short line, in columns.
    want: Option<usize>,
}

fn split(text: &str) -> Vec<Line> {
    let mut v: Vec<Line> = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find('\n') {
        let (line, after) = (&rest[..i], &rest[i + 1..]);
        let (line, end) = match line.strip_suffix('\r') {
            Some(l) => (l, End::CrLf),
            None => (line, End::Lf),
        };
        v.push(Line {
            text: line.to_owned(),
            end,
        });
        rest = after;
    }
    v.push(Line {
        text: rest.to_owned(),
        end: End::None,
    });
    v
}

/// What the lines are moved right by: a tab, or as many spaces as the least moved line has.
fn indent_of(lines: &[Line]) -> String {
    let (mut tabs, mut spaces, mut least) = (0, 0, 8);
    for l in lines.iter().take(5000) {
        if l.text.starts_with('\t') {
            tabs += 1;
        } else {
            let n = l.text.len() - l.text.trim_start_matches(' ').len();
            if n >= 2 && n < l.text.len() {
                spaces += 1;
                least = least.min(n);
            }
        }
    }
    match (tabs, spaces) {
        (0, 0) => "    ".into(),
        (t, s) if t >= s => "\t".into(),
        _ => " ".repeat(least),
    }
}

fn is_word(s: &str) -> bool {
    s.chars().any(|c| c.is_alphanumeric() || c == '_')
}

impl Buffer {
    /// The text of a file.
    pub fn open(data: &[u8]) -> Result<Buffer, Refused> {
        if data.len() > MAX_BYTES {
            return Err(Refused::TooLarge);
        }
        let (text, encoding) = encoding::decode(data)?;
        Buffer::of(&text, encoding)
    }

    /// The same in an encoding that somebody chose.
    pub fn open_as(data: &[u8], encoding: Encoding) -> Result<Buffer, Refused> {
        if data.len() > MAX_BYTES {
            return Err(Refused::TooLarge);
        }
        Buffer::of(&encoding::decode_as(data, encoding)?, encoding)
    }

    /// A text that is only looked at: no limit but the caller's.
    pub(crate) fn view(text: &str, encoding: Encoding) -> Buffer {
        Buffer::made(split(text), text.len(), encoding)
    }

    fn of(text: &str, encoding: Encoding) -> Result<Buffer, Refused> {
        if text.matches('\n').count() >= MAX_LINES {
            return Err(Refused::TooLarge);
        }
        let lines = split(text);
        if let Some(i) = lines.iter().position(|l| l.text.len() > MAX_LINE) {
            return Err(Refused::LongLine(i + 1));
        }
        Ok(Buffer::made(lines, text.len(), encoding))
    }

    fn made(lines: Vec<Line>, size: usize, encoding: Encoding) -> Buffer {
        let crlf = lines.iter().filter(|l| l.end == End::CrLf).count();
        Buffer {
            encoding,
            ending: if crlf * 2 > lines.len() - 1 {
                End::CrLf
            } else {
                End::Lf
            },
            indent: indent_of(&lines),
            size,
            lines,
            sel: Sel::default(),
            undo: Vec::new(),
            undo_bytes: 0,
            redo: Vec::new(),
            next: 1,
            base: 0,
            saved: Some(TextId(0, encoding)),
            changed: None,
            want: None,
        }
    }

    /// The file as it is now. Ask [`Buffer::state`] with it and give that to [`Buffer::saved`] once it is written.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.size + 4);
        out.extend_from_slice(encoding::mark(self.encoding));
        if matches!(self.encoding, Encoding::Utf8 | Encoding::Utf8Mark) {
            for l in &self.lines {
                out.extend_from_slice(l.text.as_bytes());
                out.extend_from_slice(l.end.text().as_bytes());
            }
            return out;
        }
        for l in &self.lines {
            for part in [l.text.as_str(), l.end.text()] {
                // Whatever is put in was checked: see `room`.
                let all = encoding::encode(part, self.encoding, &mut out);
                debug_assert!(all.is_ok(), "{all:?}");
            }
        }
        out
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// From now on it is written as UTF-8. The file has other bytes then, also after Undo.
    pub fn to_utf8(&mut self) {
        self.encoding = Encoding::Utf8;
    }

    /// The file has none of the texts of here.
    pub fn unsaved(&mut self) {
        self.saved = None;
    }

    /// The first byte that is no UTF-8, counted from 1 as `cmp` does, and its line.
    pub fn wrong_byte(&self) -> Option<(usize, usize)> {
        if self.encoding != Encoding::Utf8Broken {
            return None;
        }
        let mut before = 0;
        for (n, l) in self.lines.iter().enumerate() {
            if let Some(at) = l.text.find(|c| encoding::raw_byte(c).is_some()) {
                return Some((before + at + 1, n + 1));
            }
            before += l.text.len() + l.end.text().len();
        }
        None
    }

    /// Whether new lines end in CR LF.
    pub fn crlf(&self) -> bool {
        self.ending == End::CrLf
    }

    pub fn lines(&self) -> usize {
        self.lines.len()
    }

    /// Empty past the last line.
    pub fn line(&self, i: usize) -> &str {
        self.lines.get(i).map_or("", |l| &l.text)
    }

    /// Names the text as it is now.
    pub fn state(&self) -> TextId {
        let id = self.undo.last().map_or(self.base, |s| s.id);
        TextId(id, self.encoding)
    }

    /// Which lines are others than when this was asked last.
    pub fn take_changed(&mut self) -> Option<Changed> {
        self.changed.take()
    }

    /// The text called `state` is what the file has.
    pub fn saved(&mut self, state: TextId) {
        self.saved = Some(state);
        self.seal();
    }

    pub fn dirty(&self) -> bool {
        Some(self.state()) != self.saved
    }

    /// The nearest place that exists.
    pub fn fit(&self, p: Pos) -> Pos {
        let line = p.line.min(self.lines.len() - 1);
        let text = self.line(line);
        let mut col = p.col.min(text.len());
        while !text.is_char_boundary(col) {
            col -= 1;
        }
        Pos { line, col }
    }

    fn last(&self) -> Pos {
        let line = self.lines.len() - 1;
        Pos::new(line, self.line(line).len())
    }

    // Changing.

    /// The length of the text, in bytes of UTF-8.
    pub fn size(&self) -> usize {
        self.size
    }

    /// All of the text with the ends of its lines, and what it is written in: for [`Buffer::with_draft`].
    pub fn draft(&self) -> (String, &'static str) {
        let mut text = String::with_capacity(self.size);
        for l in &self.lines {
            text.push_str(&l.text);
            text.push_str(l.end.text());
        }
        (text, self.encoding.id())
    }

    /// `file` as it is now, changed to a draft in one step. Without a change if the file has that text already.
    pub fn with_draft(file: &[u8], text: &str, encoding: &str) -> Result<Buffer, Cannot> {
        let was = Encoding::by_id(encoding);
        let mut b = (was.and_then(|e| Buffer::open_as(file, e).ok()))
            .map_or_else(|| Buffer::open(file), Ok)
            .map_err(|_| Cannot::File)?;
        if was != Some(b.encoding) {
            // A sign for a byte means that byte in its own encoding only.
            if let Some(c) = text.chars().find(|c| encoding::raw_byte(*c).is_some()) {
                return Err(Cannot::Encoding(c));
            }
            // The person had chosen to write an older file as UTF-8.
            if was == Some(Encoding::Utf8) && matches!(b.encoding, Encoding::Old(_)) {
                b.to_utf8();
            }
        }
        if b.draft().0 != text {
            b.change(Pos::default(), b.last(), text.to_owned(), false)?;
            b.seal();
            b.sel = Sel::default();
            if let Some(s) = b.undo.last_mut() {
                s.after = b.sel;
            }
        }
        // For whoever draws it, it is a new text.
        b.changed = None;
        Ok(b)
    }

    /// What is in `from..to`. Its last line has no end.
    fn piece(&self, from: Pos, to: Pos) -> Vec<Line> {
        let mut v = self.lines[from.line..=to.line].to_vec();
        if let Some(l) = v.last_mut() {
            l.text.truncate(to.col);
            l.end = End::None;
        }
        if let Some(l) = v.first_mut() {
            l.text.drain(..from.col);
        }
        v
    }

    /// Puts `new` in place of `from..to`; the place behind it.
    fn splice(&mut self, from: Pos, to: Pos, mut new: Vec<Line>) -> Pos {
        let after = behind(from, &new);
        let tail = &self.lines[to.line];
        if let Some(l) = new.last_mut() {
            l.text.push_str(&tail.text[to.col..]);
            l.end = tail.end;
        }
        if let Some(l) = new.first_mut() {
            l.text
                .insert_str(0, &self.lines[from.line].text[..from.col]);
        }
        let now = Changed {
            from: from.line,
            old: to.line + 1,
            new: from.line + new.len(),
        };
        self.changed = Some(self.changed.map_or(now, |c| c.then(now)));
        self.lines.splice(from.line..=to.line, new);
        after
    }

    /// Whether `new` fits in place of `from..to`.
    fn room(&self, from: Pos, to: Pos, removed: usize, new: &str) -> Result<(), Cannot> {
        if new.contains('\0') {
            return Err(Cannot::Zero);
        }
        if let Err(what) = encoding::encode(new, self.encoding, &mut Vec::new()) {
            return Err(Cannot::Encoding(what));
        }
        if self.size - removed + new.len() > MAX_BYTES
            || self.lines.len() + new.matches('\n').count() > MAX_LINES
        {
            return Err(Cannot::File);
        }
        let (head, tail) = (from.col, self.line(to.line).len() - to.col);
        let parts = new.split('\n').count();
        let long = new.split('\n').enumerate().any(|(i, p)| {
            let more = if i == 0 { head } else { 0 } + if i + 1 == parts { tail } else { 0 };
            p.len() + more > MAX_LINE
        });
        if long { Err(Cannot::Line) } else { Ok(()) }
    }

    fn change(&mut self, from: Pos, to: Pos, new: String, typing: bool) -> Result<(), Cannot> {
        let removed = self.piece(from, to);
        let gone = size_of(&removed);
        if gone == 0 && new.is_empty() {
            return Ok(());
        }
        self.room(from, to, gone, &new)?;
        let before = self.sel;
        let mut put = split(&new);
        let after = self.splice(from, to, put.clone());
        self.size = self.size - gone + new.len();
        self.sel = Sel::at(after);
        self.want = None;
        for s in self.redo.drain(..) {
            self.undo_bytes -= size_of(&s.change.removed) + size_of(&s.change.inserted);
        }
        let id = self.next;
        self.next += 1;
        self.undo_bytes += gone + new.len();
        if typing
            && gone == 0
            && let Some(s) = self.undo.last_mut()
            && s.open
            && s.after == before
        {
            let first = put.remove(0);
            if let Some(l) = s.change.inserted.last_mut() {
                l.text.push_str(&first.text);
                l.end = first.end;
            }
            s.change.inserted.append(&mut put);
            (s.id, s.after) = (id, self.sel);
            // A step holds a run of letters, or the space before the next.
            s.open = !new.ends_with(char::is_whitespace);
            return Ok(());
        }
        self.seal();
        self.undo.push(Step {
            id,
            open: typing && !new.ends_with(char::is_whitespace),
            change: Change {
                at: from,
                removed,
                inserted: put,
            },
            before,
            after: self.sel,
        });
        while self.undo.len() > UNDO_STEPS || (self.undo_bytes > UNDO_BYTES && self.undo.len() > 1)
        {
            let s = self.undo.remove(0);
            self.undo_bytes -= size_of(&s.change.removed) + size_of(&s.change.inserted);
            self.base = s.id;
        }
        Ok(())
    }

    /// The next typed character starts a new step.
    pub fn seal(&mut self) {
        if let Some(s) = self.undo.last_mut() {
            s.open = false;
        }
    }

    fn own_ends(&self, text: &str) -> String {
        let t = text.replace("\r\n", "\n").replace('\r', "\n");
        match self.ending {
            End::CrLf => t.replace('\n', "\r\n"),
            _ => t,
        }
    }

    /// Typed text in place of the selection.
    pub fn type_text(&mut self, text: &str) -> Result<(), Cannot> {
        let new = self.own_ends(text);
        self.change(self.sel.start(), self.sel.end(), new, true)
    }

    /// Pasted text in place of the selection: one step.
    pub fn insert(&mut self, text: &str) -> Result<(), Cannot> {
        self.seal();
        let new = self.own_ends(text);
        let r = self.change(self.sel.start(), self.sel.end(), new, false);
        self.seal();
        r
    }

    /// Replaces a part of the text; the cursor goes behind it.
    pub fn replace(&mut self, from: Pos, to: Pos, text: &str) -> Result<(), Cannot> {
        let (from, to) = (self.fit(from.min(to)), self.fit(from.max(to)));
        self.seal();
        let new = self.own_ends(text);
        self.change(from, to, new, false)
    }

    /// Enter: a new line that starts where this one's text does.
    pub fn new_line(&mut self) -> Result<(), Cannot> {
        let at = self.sel.start();
        let line = &self.line(at.line)[..at.col];
        let text = line.trim_start_matches([' ', '\t']);
        let new = format!("\n{}", &line[..line.len() - text.len()]);
        self.insert(&new)
    }

    /// Tab: a step to the right, or the selected lines moved by one.
    pub fn tab(&mut self) -> Result<(), Cannot> {
        let indent = self.indent.clone();
        if self.sel.start().line != self.sel.end().line {
            return self.each_line(|l| (!l.is_empty()).then(|| format!("{indent}{l}")));
        }
        let new = if indent == "\t" {
            indent
        } else {
            let at = Shown::of(self.line(self.sel.start().line));
            let col = at.text[..at.from_line(self.sel.start().col)]
                .chars()
                .count();
            " ".repeat(indent.len() - col % indent.len())
        };
        self.insert(&new)
    }

    /// Shift+Tab: the lines moved back by one step.
    pub fn untab(&mut self) -> Result<(), Cannot> {
        let n = self.indent.trim_matches('\t').len().max(1);
        self.each_line(|l| {
            if let Some(l) = l.strip_prefix('\t') {
                return Some(l.to_owned());
            }
            let spaces = l.len() - l.trim_start_matches(' ').len();
            (spaces > 0).then(|| l[spaces.min(n)..].to_owned())
        })
    }

    /// Changes the lines of the selection in one step; they stay selected.
    fn each_line(&mut self, f: impl Fn(&str) -> Option<String>) -> Result<(), Cannot> {
        let (a, mut b) = (self.sel.start(), self.sel.end());
        let sel = self.sel;
        if b.line > a.line && b.col == 0 {
            // The line the selection only touches.
            b = Pos::new(b.line - 1, self.line(b.line - 1).len());
        }
        let (mut new, mut moved) = (String::new(), Vec::new());
        for (i, l) in (self.lines.iter().enumerate())
            .take(b.line + 1)
            .skip(a.line)
        {
            let made = f(&l.text).unwrap_or_else(|| l.text.clone());
            moved.push(made.len() as isize - l.text.len() as isize);
            new.push_str(&made);
            if i < b.line {
                new.push_str(l.end.text());
            }
        }
        self.seal();
        let to = Pos::new(b.line, self.line(b.line).len());
        self.change(Pos::new(a.line, 0), to, new, false)?;
        let shift = |p: Pos| {
            let by = (p.line.checked_sub(a.line)).and_then(|i| moved.get(i).copied());
            Pos::new(p.line, p.col.saturating_add_signed(by.unwrap_or(0)))
        };
        // At the start of a line it stays there.
        let keep = |p: Pos| if p.col == 0 { p } else { shift(p) };
        self.sel = Sel {
            anchor: self.fit(keep(sel.anchor)),
            head: self.fit(keep(sel.head)),
        };
        if let Some(s) = self.undo.last_mut() {
            s.after = self.sel;
        }
        Ok(())
    }

    /// Takes the selection away, or what `to` reaches from the cursor.
    fn erase(&mut self, to: impl FnOnce(&Buffer) -> Pos) {
        let (a, b) = if self.sel.is_empty() {
            let p = to(self);
            (self.sel.head.min(p), self.sel.head.max(p))
        } else {
            (self.sel.start(), self.sel.end())
        };
        self.seal();
        // Only a joined line can be too long: then it stays as it is.
        let _ = self.change(a, b, String::new(), false);
    }

    pub fn backspace(&mut self) {
        self.erase(|b| b.left(b.sel.head));
    }

    pub fn delete(&mut self) {
        self.erase(|b| b.right(b.sel.head));
    }

    pub fn backspace_word(&mut self) {
        self.erase(|b| b.word_left(b.sel.head));
    }

    pub fn delete_word(&mut self) {
        self.erase(|b| b.word_right(b.sel.head));
    }

    pub fn delete_to_line_start(&mut self) {
        self.erase(|b| Pos::new(b.sel.head.line, 0));
    }

    /// Every one of them, in one step. How many it were.
    pub fn replace_all(&mut self, q: &Query, with: &str) -> Result<usize, Cannot> {
        let with = with.replace(['\r', '\n'], " ");
        let hit = |l: &usize| q.in_line(self.line(*l)).next().is_some();
        let Some(first) = (0..self.lines()).find(hit) else {
            return Ok(0);
        };
        let last = (first..self.lines()).rev().find(hit).unwrap_or(first);
        let (mut new, mut n) = (String::new(), 0);
        for i in first..=last {
            let (text, mut at) = (self.line(i), 0);
            for r in q.in_line(text) {
                new.push_str(&text[at..r.start]);
                new.push_str(&with);
                at = r.end;
                n += 1;
                if new.len() > MAX_BYTES {
                    return Err(Cannot::File);
                }
            }
            new.push_str(&text[at..]);
            if i < last {
                new.push_str(self.lines[i].end.text());
            }
        }
        let keep = self.sel.head;
        self.seal();
        let to = Pos::new(last, self.line(last).len());
        self.change(Pos::new(first, 0), to, new, false)?;
        self.sel = Sel::at(self.fit(keep));
        if let Some(s) = self.undo.last_mut() {
            s.after = self.sel;
        }
        Ok(n)
    }

    fn go(&mut self, from: Vec<Step>, back: bool) -> Vec<Step> {
        let mut from = from;
        let Some(s) = from.pop() else {
            return from;
        };
        let c = &s.change;
        let (gone, come) = if back {
            (&c.inserted, &c.removed)
        } else {
            (&c.removed, &c.inserted)
        };
        self.splice(c.at, behind(c.at, gone), come.clone());
        self.size = self.size - size_of(gone) + size_of(come);
        self.sel = if back { s.before } else { s.after };
        self.want = None;
        if back {
            self.redo.push(s);
        } else {
            self.undo.push(s);
        }
        from
    }

    pub fn undo(&mut self) -> bool {
        self.seal();
        let steps = std::mem::take(&mut self.undo);
        let some = !steps.is_empty();
        self.undo = self.go(steps, true);
        some
    }

    pub fn redo(&mut self) -> bool {
        let steps = std::mem::take(&mut self.redo);
        let some = !steps.is_empty();
        self.redo = self.go(steps, false);
        some
    }

    // Moving.

    pub fn selected(&self) -> String {
        // Every program takes LF from the clipboard.
        let v = self.piece(self.sel.start(), self.sel.end());
        v.iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn left(&self, p: Pos) -> Pos {
        match self.line(p.line)[..p.col].graphemes(true).next_back() {
            Some(g) => Pos::new(p.line, p.col - g.len()),
            None if p.line > 0 => Pos::new(p.line - 1, self.line(p.line - 1).len()),
            None => p,
        }
    }

    pub fn right(&self, p: Pos) -> Pos {
        match self.line(p.line)[p.col..].graphemes(true).next() {
            Some(g) => Pos::new(p.line, p.col + g.len()),
            None if p.line + 1 < self.lines() => Pos::new(p.line + 1, 0),
            None => p,
        }
    }

    pub fn word_left(&self, p: Pos) -> Pos {
        if p.col == 0 {
            return self.left(p);
        }
        let at = (self.line(p.line)[..p.col].split_word_bound_indices())
            .rfind(|w| is_word(w.1))
            .map_or(0, |w| w.0);
        Pos::new(p.line, at)
    }

    pub fn word_right(&self, p: Pos) -> Pos {
        let rest = &self.line(p.line)[p.col..];
        if rest.is_empty() {
            return self.right(p);
        }
        let to = (rest.split_word_bound_indices())
            .find(|w| is_word(w.1))
            .map_or(rest.len(), |w| w.0 + w.1.len());
        Pos::new(p.line, p.col + to)
    }

    /// Home: where the text of the line starts, and from there its very start.
    pub fn home(&self, p: Pos) -> Pos {
        let l = self.line(p.line);
        let text = l.len() - l.trim_start().len();
        Pos::new(p.line, if p.col == text { 0 } else { text })
    }

    pub fn end(&self, p: Pos) -> Pos {
        Pos::new(p.line, self.line(p.line).len())
    }

    /// The cursor goes to `p`, with the selection if `extend`.
    pub fn go_to(&mut self, p: Pos, extend: bool) {
        let p = self.fit(p);
        self.sel = Sel {
            anchor: if extend { self.sel.anchor } else { p },
            head: p,
        };
        self.want = None;
        self.seal();
    }

    /// Up or down by `by` lines, in the same column.
    pub fn go_lines(&mut self, by: isize, extend: bool) {
        let p = self.sel.head;
        let to = p.line.saturating_add_signed(by);
        if (by < 0 && p.line == 0) || (by > 0 && p.line + 1 == self.lines()) {
            let edge = if by < 0 { Pos::default() } else { self.last() };
            return self.go_to(edge, extend);
        }
        let width = |t: &str| unicode_width::UnicodeWidthStr::width(t);
        let column = self.want.unwrap_or_else(|| {
            let s = Shown::of(self.line(p.line));
            width(&s.text[..s.from_line(p.col)])
        });
        let line = to.min(self.lines() - 1);
        let s = Shown::of(self.line(line));
        let (mut at, mut sum) = (s.text.len(), 0);
        for (i, g) in s.text.grapheme_indices(true) {
            if sum + width(g) > column {
                at = i;
                break;
            }
            sum += width(g);
        }
        let col = s.to_line(at);
        self.go_to(Pos::new(line, col), extend);
        self.want = Some(column);
    }

    pub fn select_all(&mut self) {
        self.seal();
        self.want = None;
        self.sel = Sel {
            anchor: Pos::default(),
            head: self.last(),
        };
    }

    /// The word around `p`, for a double click.
    pub fn select_word(&mut self, p: Pos) {
        let p = self.fit(p);
        let l = self.line(p.line);
        let word = (l.split_word_bound_indices())
            .find(|w| w.0 + w.1.len() > p.col)
            .or_else(|| l.split_word_bound_indices().next_back());
        if let Some((at, w)) = word {
            let end = at + w.len();
            self.go_to(Pos::new(p.line, at), false);
            self.go_to(Pos::new(p.line, end), true);
        }
    }

    /// The whole line, for a triple click.
    pub fn select_line(&mut self, line: usize) {
        self.go_to(Pos::new(line, 0), false);
        let next = if line + 1 < self.lines() {
            Pos::new(line + 1, 0)
        } else {
            self.last()
        };
        self.go_to(next, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(t: &str) -> Buffer {
        Buffer::open(t.as_bytes()).unwrap()
    }

    fn text(b: &Buffer) -> String {
        String::from_utf8(b.bytes()).unwrap()
    }

    #[test]
    fn a_file_goes_back_byte_for_byte() {
        let all: Vec<u8> = (1..=255).filter(|b| *b >= 0x20 || *b == b'\n').collect();
        for data in [
            &b""[..],
            b"\n",
            b"a",
            b"a\r\nb\nc\r\r\n\rd",
            b"\xef\xbb\xbfmark\r\n",
            b"\xff\xfeh\0i\0\r\0\n\0=\xd8\0\xde",
            b"\xfe\xff\0h\0i",
            "漢字 ж\u{202e}\t\u{1b}[0m\n".as_bytes(),
            b"caf\xe9 \x80\n",
            b"\xef\xbb\xbfmark, but \xe9\n",
            &all,
        ] {
            let b = Buffer::open(data).unwrap();
            assert_eq!(b.bytes(), data, "{data:?} as {:?}", b.encoding());
            assert!(!b.dirty());
        }
    }

    #[test]
    fn what_is_no_text_is_refused() {
        for (data, why) in [
            (&b"a\0b"[..], Refused::NotText),
            (b"\xff\xfea", Refused::NotText),
            (b"\xff\xfe\0\xd8", Refused::NotText),
            (b"\x01\x02\x03\x04\x05", Refused::NotText),
        ] {
            assert_eq!(Buffer::open(data).err(), Some(why), "{data:?}");
        }
        let big: Vec<u8> = (b"0123456789abcde\n".iter().copied().cycle())
            .take(MAX_BYTES + 1)
            .collect();
        assert_eq!(Buffer::open(&big).err(), Some(Refused::TooLarge));
        assert!(Buffer::open(&big[1..]).is_ok());
        assert_eq!(
            Buffer::open(&vec![b'\n'; MAX_LINES]).err(),
            Some(Refused::TooLarge)
        );
        let long = format!("ok\n{}\n", "x".repeat(MAX_LINE + 1));
        assert_eq!(
            Buffer::open(long.as_bytes()).err(),
            Some(Refused::LongLine(2))
        );
    }

    #[test]
    fn a_character_the_encoding_lacks_is_named_and_utf8_takes_it() {
        let mut b = Buffer::open(b"one\ncaf\xe9\n").unwrap();
        assert_eq!(b.encoding(), Encoding::western());
        b.go_to(Pos::new(1, 0), false);
        b.type_text("\u{20ac}").unwrap();
        assert_eq!(b.bytes(), b"one\n\x80caf\xe9\n");
        assert_eq!(b.insert("ok ж"), Err(Cannot::Encoding('ж')));
        assert_eq!(b.bytes(), b"one\n\x80caf\xe9\n");
        b.to_utf8();
        b.type_text("ж").unwrap();
        assert_eq!(text(&b), "one\n€жcafé\n");
        while b.undo() {}
        assert_eq!(text(&b), "one\ncafé\n");
        assert!(b.dirty(), "the same text, but not the same bytes");
    }

    #[test]
    fn typing_is_taken_back_word_by_word_and_a_save_is_remembered() {
        let mut b = open("x\n");
        for c in "one two".chars() {
            b.type_text(&c.to_string()).unwrap();
        }
        assert_eq!(text(&b), "one twox\n");
        let s = b.state();
        b.saved(s);
        assert!(!b.dirty());
        b.type_text("!").unwrap();
        assert!(b.dirty());
        assert!(b.undo() && !b.dirty(), "back at what was saved");
        assert!(b.undo());
        assert_eq!(text(&b), "one x\n");
        assert!(b.undo() && !b.undo());
        assert_eq!(text(&b), "x\n");
        assert!(b.dirty(), "the file has the text saved meanwhile");
        while b.redo() {}
        assert_eq!(text(&b), "one two!x\n");
        b.undo();
        b.type_text("?").unwrap();
        assert!(!b.redo(), "another way was taken");
    }

    #[test]
    fn new_lines_end_as_the_file_does_and_keep_the_indent() {
        let mut b = open("a:\r\n  - b\r\n");
        b.go_to(Pos::new(1, 5), false);
        b.new_line().unwrap();
        b.type_text("- c").unwrap();
        b.insert("\nd\re\r\nf").unwrap();
        assert_eq!(text(&b), "a:\r\n  - b\r\n  - c\r\nd\r\ne\r\nf\r\n");
        assert!(b.undo());
        assert_eq!(text(&b), "a:\r\n  - b\r\n  - c\r\n");
        b.select_all();
        b.insert("").unwrap();
        assert_eq!(text(&b), "");
        assert!(b.undo());
        assert_eq!(b.selected(), "a:\n  - b\n  - c\n");
    }

    #[test]
    fn tab_moves_by_what_the_file_uses() {
        let mut b = open("a:\n  b: 1\n\n  c: 2\nlast");
        b.go_to(Pos::new(1, 1), false);
        b.go_to(Pos::new(4, 0), true);
        b.tab().unwrap();
        assert_eq!(text(&b), "a:\n    b: 1\n\n    c: 2\nlast");
        b.untab().unwrap();
        b.untab().unwrap();
        assert_eq!(text(&b), "a:\nb: 1\n\nc: 2\nlast");
        assert_eq!(b.sel.end(), Pos::new(4, 0));
        b.go_to(Pos::new(4, 3), false);
        b.tab().unwrap();
        assert_eq!(b.line(4), "las t");
        let mut m = open("all:\n\tcc x.c\n");
        m.go_to(Pos::new(2, 0), false);
        m.tab().unwrap();
        m.type_text("y").unwrap();
        assert_eq!(m.line(2), "\ty");
    }

    #[test]
    fn moving_is_by_what_a_person_sees() {
        let mut b = open("e\u{301}x\n\tab\n漢字漢\nshort line here");
        assert_eq!(b.right(Pos::default()), Pos::new(0, 3));
        assert_eq!(b.left(Pos::new(1, 0)), Pos::new(0, 4));
        b.go_to(Pos::new(3, 10), false);
        b.go_lines(-1, false);
        assert_eq!(b.sel.head, Pos::new(2, 9), "the line is short");
        b.go_lines(-1, false);
        assert_eq!(b.sel.head, Pos::new(1, 3), "column 10, behind the tab");
        b.go_lines(2, true);
        assert_eq!(b.sel.head, Pos::new(3, 10), "and back in the column");
        b.go_lines(5, false);
        assert_eq!(b.sel.head, Pos::new(3, 15));
        assert_eq!(b.word_left(Pos::new(3, 15)), Pos::new(3, 11));
        assert_eq!(b.word_right(Pos::new(3, 5)), Pos::new(3, 10));
        assert_eq!(b.home(Pos::new(1, 3)), Pos::new(1, 1));
        assert_eq!(b.home(Pos::new(1, 1)), Pos::new(1, 0));
        b.select_word(Pos::new(3, 7));
        assert_eq!(b.selected(), "line");
        b.select_line(1);
        assert_eq!(b.selected(), "\tab\n");
    }

    #[test]
    fn find_goes_round_and_replace_is_one_step() {
        let mut b = open("Port 22\n#port 22\nport 2222\n");
        let q = Query::new("port", false).unwrap();
        assert_eq!(b.count(&q, 100), 3);
        assert_eq!(Query::new("port", true).map(|q| b.count(&q, 100)), Some(2));
        let first = b.find(&q, Pos::default()).unwrap();
        assert_eq!(first.start(), Pos::default());
        assert_eq!(b.find(&q, first.end()).unwrap().start(), Pos::new(1, 1));
        assert_eq!(b.find(&q, Pos::new(2, 1)).unwrap().start(), Pos::default());
        let back = b.find_back(&q, Pos::default()).unwrap();
        assert_eq!(back.start(), Pos::new(2, 0));
        assert_eq!(
            b.find_back(&q, back.start()).unwrap().start(),
            Pos::new(1, 1)
        );
        assert!(b.is_hit(&q, first) && !b.is_hit(&q, Sel::at(Pos::default())));
        // As text, not as a pattern, and what is put in is text too.
        assert!(
            b.find(&Query::new("P.rt", true).unwrap(), Pos::default())
                .is_none()
        );
        let q = Query::new("22", true).unwrap();
        assert_eq!(b.replace_all(&q, "$0\n"), Ok(4));
        assert_eq!(text(&b), "Port $0 \n#port $0 \nport $0 $0 \n");
        assert!(b.undo());
        assert_eq!(text(&b), "Port 22\n#port 22\nport 2222\n");
        assert!(!b.dirty());
        assert_eq!(
            b.replace_all(&Query::new("none", true).unwrap(), "x"),
            Ok(0)
        );
        assert!(Query::new("", true).is_none());
    }

    #[test]
    fn too_much_is_refused_and_changes_nothing() {
        let mut b = open(&format!("{}\n{}", "x".repeat(MAX_LINE), "y"));
        b.go_to(Pos::new(0, 5), false);
        assert_eq!(b.type_text("z"), Err(Cannot::Line));
        b.go_to(Pos::new(1, 0), false);
        b.backspace();
        assert_eq!(b.lines(), 2, "joined it would be too long");
        assert!(!b.dirty());
        assert_eq!(b.insert(&"z\n".repeat(MAX_BYTES)), Err(Cannot::File));
        assert!(!b.dirty() && b.insert("z").is_ok());
    }

    #[test]
    fn a_lone_return_stays_one() {
        let mut b = open("a\rb\nc\n");
        b.go_to(Pos::new(0, 2), false);
        b.new_line().unwrap();
        assert_eq!((text(&b).as_str(), b.line(0)), ("a\r\nb\nc\n", "a\r"));
        b.backspace();
        assert_eq!(text(&b), "a\rb\nc\n");
        assert!(b.undo() && b.undo());
        assert_eq!(text(&b), "a\rb\nc\n");
    }

    /// Against a plain string: whatever is done, the bytes are those, and undo and redo lead through the same texts.
    #[test]
    fn anything_done_can_be_taken_back() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed as usize) % n
        };
        for round in 0..300 {
            let pieces = ["a", "\n", "\r\n", "ж漢", "\t", "e\u{301}", "  x", "\r"];
            let start: String = (0..next(30)).map(|_| pieces[next(8)]).collect();
            let mut b = open(&start);
            let mut known = std::collections::HashMap::from([(b.state(), text(&b))]);
            for _ in 0..60 {
                let p = Pos::new(next(b.lines()), next(12));
                match next(14) {
                    0 | 1 => b.go_to(p, next(2) == 0),
                    2 => b.go_lines(next(5) as isize - 2, next(2) == 0),
                    3 | 4 => b.type_text(pieces[next(8)]).unwrap(),
                    5 => b.insert(&pieces[next(8)].repeat(next(4))).unwrap(),
                    6 => b.backspace(),
                    7 => b.delete_word(),
                    8 => b.new_line().unwrap(),
                    9 => b.tab().unwrap(),
                    10 => b.untab().unwrap(),
                    11 => {
                        let q = Query::new("a", true).unwrap();
                        b.replace_all(&q, pieces[next(8)]).unwrap();
                    }
                    12 => {
                        b.undo();
                    }
                    _ => {
                        b.redo();
                    }
                }
                let now = text(&b);
                assert_eq!(b.size, now.len(), "round {round}");
                let all: usize = (b.undo.iter().chain(&b.redo))
                    .map(|s| size_of(&s.change.removed) + size_of(&s.change.inserted))
                    .sum();
                assert_eq!(b.undo_bytes, all, "round {round}");
                assert_eq!(b.sel.head, b.fit(b.sel.head));
                assert_eq!(b.sel.anchor, b.fit(b.sel.anchor));
                assert_eq!(known.entry(b.state()).or_insert(now.clone()), &now);
            }
            while b.undo() {}
            assert_eq!(text(&b), start, "round {round}");
            assert!(!b.dirty());
        }
    }

    #[test]
    fn a_zero_byte_is_not_put_in() {
        let mut b = open("a\n");
        assert_eq!(b.insert("x\0y"), Err(Cannot::Zero));
        assert_eq!(text(&b), "a\n");
    }

    #[test]
    fn the_first_wrong_byte_is_named_and_all_go_back() {
        let data = b"\xd0\x9f\xd1\x80\xd0\xb8\n\xd0\xb2 \xff\xfe\n";
        let mut b = Buffer::open(data).expect("a text");
        assert_eq!(
            (b.encoding(), b.wrong_byte()),
            (Encoding::Utf8Broken, Some((11, 2)))
        );
        assert_eq!(b.bytes(), data);
        b.type_text("ж").expect("room");
        assert_eq!(b.bytes(), [&b"\xd0\xb6"[..], data].concat());
    }

    #[test]
    fn a_draft_is_one_step_over_the_file_as_it_is_now() {
        let mut b = open("a\r\nb\nc");
        b.type_text("new \u{17e} ").expect("room");
        let (draft, encoding) = b.draft();
        // The file changed meanwhile.
        let file = b"a\r\nother\n";
        let mut back = Buffer::with_draft(file, &draft, encoding).expect("fits");
        assert_eq!(back.bytes(), b.bytes(), "every line has its own end");
        assert!(back.dirty() && back.sel == Sel::default());
        assert!(back.undo());
        assert!(!back.dirty() && back.bytes() == file);
        assert!(back.redo() && back.bytes() == b.bytes());
        // It was saved after all.
        let same = Buffer::with_draft(&b.bytes(), &draft, encoding).expect("fits");
        assert!(!same.dirty());
    }

    #[test]
    fn a_draft_keeps_its_encoding() {
        let files: [&[u8]; 5] = [
            b"\xef\xbb\xbfmark\n",
            b"\xff\xfea\0\n\0",
            b"\xfe\xff\0a\0\n",
            b"caf\xe9, and one byte that means nothing: \x81\n",
            b"\xd0\x9f \xd0\x9f \xd0\x9f \xd0\x9f \xff\n",
        ];
        for file in files {
            let mut b = Buffer::open(file).expect("a text");
            b.type_text("x").expect("room");
            let (text, encoding) = b.draft();
            let back = Buffer::with_draft(file, &text, encoding).expect("fits");
            assert_eq!(back.bytes(), b.bytes(), "{encoding}");
            assert_eq!(back.encoding(), b.encoding());
        }
        // Chosen by hand, and another one than what is guessed.
        let koi = Encoding::Old(encoding_rs::KOI8_R);
        let mut b = Buffer::open_as(b"\xf0\n", koi).expect("a text");
        b.type_text("\u{439}").expect("room");
        let (text, encoding) = b.draft();
        let back = Buffer::with_draft(b"\xf0\n", &text, encoding).expect("fits");
        assert_eq!((back.encoding(), back.bytes()), (koi, b.bytes()));
        // Written as UTF-8 from then on.
        let mut b = Buffer::open(b"caf\xe9\n").expect("a text");
        b.to_utf8();
        b.type_text("\u{439}").expect("room");
        let (text, encoding) = b.draft();
        let back = Buffer::with_draft(b"caf\xe9\n", &text, encoding).expect("fits");
        assert_eq!((back.encoding(), back.bytes()), (Encoding::Utf8, b.bytes()));
        // The sign for a byte isn't written into a file of another encoding.
        let (text, encoding) = Buffer::open(files[4]).expect("a text").draft();
        assert!(Buffer::with_draft(b"\xff\xfea\0", &text, encoding).is_err());
        assert!(Buffer::with_draft(b"a", &text, "unknown").is_err());
    }
}
