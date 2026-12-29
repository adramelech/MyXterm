//! "Save output to file…" (TERM-014, TERM-106): a copy of the scrollback, the visible screen or the selection, written as
//! plain text, as text with ANSI colours or as a self-contained HTML page.
//!
//! The copy is taken in one go under the terminal lock (a torn copy is worse than a short stall; review
//! SESSION_LOGGING_R1 Q6): the buffers are sized before the lock is taken and only raw cells are copied under it,
//! everything else (colours, trimming, joining, escaping) happens after. It is bounded by the scrollback limit
//! ([`crate::SCROLLBACK_LINES`] plus the screen). Encoding streams into any `Write`, so the file is never built in
//! memory as a whole.
//!
//! Safety of the output (R1 Q5): every character goes through [`clean_char`] (controls, line/paragraph separators and
//! bidi controls become U+FFFD), HTML escapes `& < > " '`, colours are formatted from numbers only, there are no
//! scripts, links or external resources, the page carries a CSP that forbids them anyway, and the text is forced
//! left-to-right in grid order. Selection and find highlights are not part of the copy (raw cells, not the frame).

use crate::palette::{self, Palette};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::Term;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::Color;
use std::io::{self, Write};

/// What to copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Everything kept: the scrollback and the screen.
    Scrollback,
    /// The rows the pane shows now (scrolled back or live).
    Screen,
    /// The selected cells; nothing without a selection.
    Selection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text,
    /// Text with SGR colour codes: `cat` and `less -R` show it as the terminal did.
    Ansi,
    Html,
}

impl Format {
    /// The file extensions of the format, the usual one first.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Format::Text => &["txt", "log"],
            Format::Ansi => &["ansi", "ans"],
            Format::Html => &["html", "htm"],
        }
    }

    pub fn of_extension(ext: &str) -> Option<Format> {
        [Format::Text, Format::Ansi, Format::Html]
            .into_iter()
            .find(|f| f.extensions().iter().any(|x| ext.eq_ignore_ascii_case(x)))
    }
}

/// The cells of one grid row that are copied.
pub(crate) struct Piece {
    pub row: i32,
    pub from: usize,
    /// The first column that isn't.
    pub to: usize,
    /// The next piece goes on in the same line.
    pub joined: bool,
}

/// The rows from `top` to `bottom`, whole.
pub(crate) fn whole<T>(t: &Term<T>, top: i32, bottom: i32) -> Vec<Piece> {
    let cols = t.columns();
    (top..=bottom)
        .map(|row| Piece {
            row,
            from: 0,
            to: cols,
            joined: wraps(t, row),
        })
        .collect()
}

fn wraps<T>(t: &Term<T>, row: i32) -> bool {
    let last = t.last_column();
    t.grid()[Line(row)][last].flags.contains(Flags::WRAPLINE)
}

/// The selection as Copy takes it.
fn selected<T>(t: &Term<T>) -> Vec<Piece> {
    let Some(r) = t.selection.as_ref().and_then(|s| s.to_range(t)) else {
        return Vec::new();
    };
    let (first, last) = (r.start.line.0, r.end.line.0);
    (first.max(t.topmost_line().0)..=last.min(t.bottommost_line().0))
        .map(|row| Piece {
            row,
            from: if r.is_block || row == first {
                r.start.column.0
            } else {
                0
            },
            to: if r.is_block || row == last {
                (r.end.column.0 + 1).min(t.columns())
            } else {
                t.columns()
            },
            joined: !r.is_block && row != last && wraps(t, row),
        })
        .collect()
}

/// Largest HTML file written; a bigger one is refused with a message (text has no such limit).
pub const MAX_HTML_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy)]
struct RawCell {
    c: char,
    fg: Color,
    bg: Color,
    flags: Flags,
}

/// A styled run in a captured row (lengths in UTF-8 bytes of the row's text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub len: usize,
    pub fg: u32,
    /// `None` = the terminal background.
    pub bg: Option<u32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

impl Span {
    fn same_style(&self, o: &Span) -> bool {
        let style = |s: &Span| (s.fg, s.bg, s.bold, s.italic, s.underline);
        style(self) == style(o)
    }
}

/// One grid row of a capture.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row {
    /// The row's characters (blank cells are spaces), already cleaned.
    pub text: String,
    pub spans: Vec<Span>,
    /// The row continues on the next one (soft wrap).
    pub wrapped: bool,
}

/// A copy of the terminal's rows, resolved against a palette.
#[derive(Debug, Clone, Default)]
pub struct Capture {
    pub rows: Vec<Row>,
    /// The alternate screen (vim, less, htop) was showing: only that screen is in the copy.
    pub alt_screen: bool,
    pub foreground: u32,
    pub background: u32,
}

/// Copies `scope` of `term`. Safe to call from any thread; holds the lock only to copy raw cells.
pub fn capture<T>(term: &FairMutex<Term<T>>, scope: Scope, palette: &Palette) -> Capture {
    capture_view(term, scope, palette, |_| None)
}

/// [`capture`] where the screen or the selection is made of other cells than the grid's own: `view` names them.
pub(crate) fn capture_view<T>(
    term: &FairMutex<Term<T>>,
    scope: Scope,
    palette: &Palette,
    view: impl FnOnce(&mut Term<T>) -> Option<Vec<Piece>>,
) -> Capture {
    let (rows_hint, cols_hint) = {
        let t = term.lock();
        let rows = match scope {
            Scope::Scrollback => t.grid().history_size() + t.screen_lines(),
            Scope::Screen | Scope::Selection => t.screen_lines(),
        };
        (rows, t.columns())
    };
    // Room for some output arriving between the two locks; more simply grows the vectors.
    let mut cells: Vec<RawCell> = Vec::with_capacity((rows_hint + 64) * cols_hint);
    // Where each piece ends in `cells`, and whether the next one goes on in its line.
    let mut ends: Vec<(usize, bool)> = Vec::with_capacity(rows_hint + 64);
    let mut zero_width: Vec<(usize, char)> = Vec::new();
    let (colors, alt_screen): (Colors, bool);
    {
        let mut t = term.lock();
        let shown = (scope != Scope::Scrollback).then(|| view(&mut t)).flatten();
        colors = *t.colors();
        alt_screen = t.mode().contains(TermMode::ALT_SCREEN);
        let screen = i32::try_from(t.screen_lines()).unwrap_or(i32::MAX);
        let pieces = match (scope, shown) {
            (Scope::Scrollback, _) => {
                let history = i32::try_from(t.grid().history_size()).unwrap_or(i32::MAX);
                whole(&t, -history, screen - 1)
            }
            (_, Some(pieces)) => pieces,
            (Scope::Selection, None) => selected(&t),
            (Scope::Screen, None) => {
                // Never past the history (see feed::clamp_display_offset; sessions without our feeder aren't clamped
                // until their next frame).
                let off = t.grid().display_offset().min(t.grid().history_size());
                let off = i32::try_from(off).unwrap_or(0);
                whole(&t, -off, screen - 1 - off)
            }
        };
        let grid = t.grid();
        for p in &pieces {
            let row = &grid[Line(p.row)];
            // A piece that begins in the second half of a wide character has the whole of it, as Copy does.
            let half = p.from > 0
                && p.from < p.to
                && row[Column(p.from)].flags.contains(Flags::WIDE_CHAR_SPACER);
            for col in p.from - usize::from(half)..p.to {
                let cell = &row[Column(col)];
                if let Some(z) = cell.zerowidth() {
                    // Command-mark sentinels (OSC 133) ride on cells as zero-width extras: never saved.
                    for ch in z.iter().filter(|c| !crate::marks::is_sentinel(**c)) {
                        zero_width.push((cells.len(), *ch));
                    }
                }
                cells.push(RawCell {
                    c: cell.c,
                    fg: cell.fg,
                    bg: cell.bg,
                    flags: cell.flags,
                });
            }
            ends.push((cells.len(), p.joined));
        }
    }
    let mut out = Capture {
        rows: Vec::with_capacity(ends.len()),
        alt_screen,
        foreground: palette.foreground,
        background: palette.background,
    };
    let readable = crate::readable::Readable::new();
    let mut z = zero_width.iter().peekable();
    let mut from = 0;
    for (end, wrapped) in ends {
        let mut row = Row {
            text: String::with_capacity(end - from),
            spans: Vec::new(),
            wrapped,
        };
        for (idx, cell) in (from..end).zip(&cells[from..end]) {
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                while z.next_if(|(at, _)| *at == idx).is_some() {}
                continue;
            }
            let bold = cell.flags.contains(Flags::BOLD);
            let mut bg = palette.resolve_bg(cell.bg, &colors);
            let as_text = !crate::readable::joins(cell.c, bg.is_some());
            let mut fg = palette.resolve(cell.fg, &colors, as_text, bold);
            if cell.flags.contains(Flags::INVERSE) {
                let b = bg.unwrap_or(palette.background);
                bg = Some(fg);
                fg = b;
            }
            if cell.flags.contains(Flags::DIM) {
                fg = palette::dim(fg);
            }
            if let Some(bg) = bg {
                fg = readable.text((cell.c, cell.flags), (cell.fg, cell.bg), (fg, bg), &colors);
            }
            // Concealed text (SGR 8) stays in the copy, drawn in the background colour as on screen.
            if cell.flags.contains(Flags::HIDDEN) {
                fg = bg.unwrap_or(palette.background);
            }
            let start = row.text.len();
            row.text.push(clean_char(cell.c));
            while let Some((_, ch)) = z.next_if(|(at, _)| *at == idx) {
                if !is_unsafe(*ch) {
                    row.text.push(*ch);
                }
            }
            let span = Span {
                len: row.text.len() - start,
                fg,
                bg,
                bold,
                italic: cell.flags.contains(Flags::ITALIC),
                underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
            };
            match row.spans.last_mut() {
                Some(last) if last.same_style(&span) => last.len += span.len,
                _ => row.spans.push(span),
            }
        }
        out.rows.push(row);
        from = end;
    }
    out
}

/// Characters that never go into a saved file as they are: C0/C1 controls and DEL, line/paragraph separators and the
/// bidi embedding, override, isolate and mark controls (they would reorder what a reader sees).
pub fn is_unsafe(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{2028}'
                | '\u{2029}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{061c}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
        )
}

/// A cell's character for a saved file: an empty cell is a space, an unsafe character is U+FFFD.
pub fn clean_char(c: char) -> char {
    match c {
        '\0' => ' ',
        c if is_unsafe(c) => '\u{fffd}',
        c => c,
    }
}

impl Capture {
    /// Lines of text as copy would give them: soft-wrapped rows joined, trailing spaces and trailing empty lines
    /// dropped.
    pub fn text_lines(&self) -> impl Iterator<Item = String> + '_ {
        let mut lines = Vec::new();
        let mut cur = String::new();
        for r in &self.rows {
            cur.push_str(&r.text);
            if !r.wrapped {
                lines.push(std::mem::take(&mut cur).trim_end_matches(' ').to_string());
            }
        }
        if !cur.is_empty() {
            lines.push(cur.trim_end_matches(' ').to_string());
        }
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines.into_iter()
    }

    /// Hands the same lines to `f` one by one, each as its styled pieces. Returns their number. Only the longest line
    /// is held.
    fn each_line<'a>(
        &'a self,
        mut f: impl FnMut(&[(&'a str, &'a Span)]) -> io::Result<()>,
    ) -> io::Result<usize> {
        let (mut lines, mut empty) = (0, 0);
        let mut line: Vec<(&str, &Span)> = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            let mut rest = row.text.as_str();
            for s in &row.spans {
                let (piece, after) = rest.split_at_checked(s.len).unwrap_or((rest, ""));
                line.push((piece, s));
                rest = after;
            }
            if row.wrapped && i + 1 < self.rows.len() {
                continue;
            }
            while let Some((piece, _)) = line.last_mut() {
                *piece = piece.trim_end_matches(' ');
                if !piece.is_empty() {
                    break;
                }
                line.pop();
            }
            if line.is_empty() {
                // Told only when another line follows.
                empty += 1;
                continue;
            }
            for _ in 0..std::mem::take(&mut empty) {
                f(&[])?;
                lines += 1;
            }
            f(&line)?;
            lines += 1;
            line.clear();
        }
        Ok(lines)
    }

    /// Writes `format`; `title` is only for HTML. Returns the number of lines.
    pub fn write(&self, format: Format, title: &str, w: &mut impl Write) -> io::Result<usize> {
        match format {
            Format::Text => self.write_text(w),
            Format::Ansi => self.write_ansi(w),
            Format::Html => self.write_html(title, w),
        }
    }

    /// Writes the plain text (`\n` line ends). Returns the number of lines.
    pub fn write_text(&self, w: &mut impl Write) -> io::Result<usize> {
        self.each_line(|line| {
            for (piece, _) in line {
                w.write_all(piece.as_bytes())?;
            }
            w.write_all(b"\n")
        })
    }

    /// Writes the text with SGR codes: 24-bit colours, bold, italic and underline, and no other escape sequence. Text
    /// in the terminal's own colours carries none, so it takes those of the terminal it is shown in. Every line stands
    /// alone (`head`, `grep` and a pager can cut anywhere). Returns the number of lines.
    pub fn write_ansi(&self, w: &mut impl Write) -> io::Result<usize> {
        self.each_line(|line| {
            let mut styled = false;
            let mut last: Option<&Span> = None;
            for (piece, s) in line {
                // The same style goes on in the next row of a wrapped line.
                if last.replace(s).is_some_and(|l| l.same_style(s)) {
                    w.write_all(piece.as_bytes())?;
                    continue;
                }
                if std::mem::replace(&mut styled, !self.is_plain(s)) {
                    w.write_all(b"\x1b[0m")?;
                }
                for (on, code) in [(s.bold, 1), (s.italic, 3), (s.underline, 4)] {
                    if on {
                        write!(w, "\x1b[{code}m")?;
                    }
                }
                let fg = (s.fg != self.foreground).then_some(s.fg);
                for (ground, colour) in [(38, fg), (48, s.bg)] {
                    if let Some(c) = colour {
                        let (r, g, b) = ((c >> 16) & 0xff, (c >> 8) & 0xff, c & 0xff);
                        write!(w, "\x1b[{ground};2;{r};{g};{b}m")?;
                    }
                }
                w.write_all(piece.as_bytes())?;
            }
            w.write_all(if styled { b"\x1b[0m\n" } else { b"\n" })
        })
    }

    /// Drawn in the terminal's own colours without any style.
    fn is_plain(&self, s: &Span) -> bool {
        s.fg == self.foreground && s.bg.is_none() && !(s.bold || s.italic || s.underline)
    }

    /// Writes a self-contained HTML page: colours and bold/italic/underline as inline styles. `title` is escaped.
    /// Refuses output larger than [`MAX_HTML_BYTES`]. Returns the number of lines.
    pub fn write_html(&self, title: &str, w: &mut impl Write) -> io::Result<usize> {
        self.write_html_capped(title, w, MAX_HTML_BYTES)
    }

    fn write_html_capped(&self, title: &str, w: &mut impl Write, cap: u64) -> io::Result<usize> {
        let mut w = Counted {
            inner: w,
            written: 0,
        };
        write!(
            w,
            "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
             <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\">\n\
             <meta name=\"generator\" content=\"MyXterm\">\n<title>"
        )?;
        escape(&mut w, &clean_title(title))?;
        write!(
            w,
            "</title>\n</head>\n<body style=\"margin:0;background:{bg};color:{fg}\">\n\
             <pre dir=\"ltr\" style=\"margin:0;padding:8px;unicode-bidi:bidi-override;direction:ltr;\
             font-family:ui-monospace,Menlo,Consolas,'DejaVu Sans Mono',monospace;font-size:13px;line-height:1.25;\
             white-space:pre\">",
            bg = hex(self.background),
            fg = hex(self.foreground)
        )?;
        let lines = self.each_line(|line| {
            for (piece, s) in line {
                if self.is_plain(s) {
                    escape(&mut w, piece)?;
                    continue;
                }
                w.write_all(b"<span style=\"")?;
                if s.fg != self.foreground {
                    write!(w, "color:{};", hex(s.fg))?;
                }
                if let Some(bg) = s.bg {
                    write!(w, "background:{};", hex(bg))?;
                }
                if s.bold {
                    w.write_all(b"font-weight:bold;")?;
                }
                if s.italic {
                    w.write_all(b"font-style:italic;")?;
                }
                if s.underline {
                    w.write_all(b"text-decoration:underline;")?;
                }
                w.write_all(b"\">")?;
                escape(&mut w, piece)?;
                w.write_all(b"</span>")?;
            }
            w.write_all(b"\n")?;
            if w.written > cap {
                return Err(io::Error::other(format!(
                    "the HTML would be larger than {} MB; save the output as text instead",
                    cap.div_ceil(1024 * 1024)
                )));
            }
            Ok(())
        })?;
        w.write_all(b"</pre>\n</body>\n</html>\n")?;
        Ok(lines)
    }
}

/// `#rrggbb` from the number, never from text.
fn hex(c: u32) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        (c >> 16) & 0xff,
        (c >> 8) & 0xff,
        c & 0xff
    )
}

fn clean_title(s: &str) -> String {
    s.chars().take(200).map(clean_char).collect()
}

fn escape(w: &mut impl Write, s: &str) -> io::Result<()> {
    let mut last = 0;
    for (i, b) in s.bytes().enumerate() {
        let rep: &[u8] = match b {
            b'&' => b"&amp;",
            b'<' => b"&lt;",
            b'>' => b"&gt;",
            b'"' => b"&quot;",
            b'\'' => b"&#39;",
            _ => continue,
        };
        w.write_all(&s.as_bytes()[last..i])?;
        w.write_all(rep)?;
        last = i + 1;
    }
    w.write_all(&s.as_bytes()[last..])
}

struct Counted<'a, W: Write> {
    inner: &'a mut W,
    written: u64,
}

impl<W: Write> Write for Counted<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;

    struct Dims(usize, usize);
    impl Dimensions for Dims {
        fn total_lines(&self) -> usize {
            self.1
        }
        fn screen_lines(&self) -> usize {
            self.1
        }
        fn columns(&self) -> usize {
            self.0
        }
    }

    fn term(cols: usize, rows: usize, bytes: &[u8]) -> FairMutex<Term<VoidListener>> {
        let cfg = Config {
            scrolling_history: 1000,
            ..Config::default()
        };
        let t = FairMutex::new(Term::new(cfg, &Dims(cols, rows), VoidListener));
        let mut p: alacritty_terminal::vte::ansi::Processor = Default::default();
        p.advance(&mut *t.lock(), bytes);
        t
    }

    fn text(c: &Capture) -> String {
        let mut v = Vec::new();
        c.write_text(&mut v).expect("text");
        String::from_utf8(v).expect("utf8")
    }

    /// The text export is what the screen shows: same as copying everything (alacritty's own string of the range).
    #[test]
    fn text_is_exactly_the_screen_text_with_scrollback() {
        let mut feed = Vec::new();
        for i in 0..30 {
            feed.extend_from_slice(format!("\x1b[3{}mline {i}\x1b[0m   \r\n", i % 8).as_bytes());
        }
        feed.extend_from_slice(b"a long line that wraps around the twenty col edge\r\n$ ");
        let t = term(20, 5, &feed);
        let c = capture(&t, Scope::Scrollback, &Palette::default());
        let got = text(&c);
        let lines: Vec<&str> = got.lines().collect();
        assert_eq!(lines[0], "line 0");
        assert_eq!(lines[29], "line 29");
        assert_eq!(
            lines[30], "a long line that wraps around the twenty col edge",
            "soft wraps are joined"
        );
        assert_eq!(lines[31], "$");
        assert_eq!(lines.len(), 32, "{got}");
        assert!(!got.contains('\x1b'));
        let want = {
            let g = t.lock();
            let history = i32::try_from(g.grid().history_size()).expect("h");
            g.bounds_to_string(
                alacritty_terminal::index::Point::new(Line(-history), Column(0)),
                alacritty_terminal::index::Point::new(Line(4), g.last_column()),
            )
        };
        let want: Vec<&str> = want.lines().map(str::trim_end).collect();
        assert_eq!(lines, want[..lines.len()].to_vec());
        // The visible screen alone is its last rows.
        let screen = text(&capture(&t, Scope::Screen, &Palette::default()));
        assert!(screen.ends_with("edge\n$\n"), "{screen}");
        assert!(!screen.contains("line 0"));
    }

    /// OSC 133 marks live on cells as U+FDD0..U+FDEF zero-width extras; a saved export never contains them.
    #[test]
    fn saved_output_has_no_command_mark_sentinels() {
        let cfg = Config {
            scrolling_history: 1000,
            ..Config::default()
        };
        let t = FairMutex::new(Term::new(cfg, &Dims(30, 6), VoidListener));
        let mut feeder =
            crate::feed::Feeder::new(std::sync::Arc::new(crate::links::LinkTable::new()));
        let mut feed = String::new();
        for (i, rc) in [0, 1, 0, 2].iter().enumerate() {
            feed += &format!(
                "\x1b]133;A\x07$ \x1b]133;B\x07cmd{i}\r\n\x1b]133;C\x07out{i}\r\n\x1b]133;D;{rc}\x07"
            );
        }
        feed += "\x1b]133;A\x07$ \x1b]133;B\x07";
        feeder.feed(&mut *t.lock(), feed.as_bytes());
        let marked = {
            let g = t.lock();
            let history = i32::try_from(g.grid().history_size()).expect("h");
            (-history..6).any(|l| {
                g.grid()[Line(l)][Column(0)]
                    .zerowidth()
                    .is_some_and(|z| z.iter().any(|c| crate::marks::is_sentinel(*c)))
            })
        };
        assert!(marked, "the feed left prompt marks on the grid");
        for scope in [Scope::Scrollback, Scope::Screen] {
            let c = capture(&t, scope, &Palette::default());
            let txt = text(&c);
            assert!(txt.contains("out3"), "{txt}");
            assert!(!txt.chars().any(crate::marks::is_sentinel), "{txt:?}");
            let mut html = Vec::new();
            c.write_html("t", &mut html).expect("html");
            let html = String::from_utf8(html).expect("utf8");
            assert!(!html.chars().any(crate::marks::is_sentinel));
        }
    }

    fn saved(c: &Capture, f: Format) -> String {
        let mut v = Vec::new();
        c.write(f, "t", &mut v).expect("write");
        String::from_utf8(v).expect("utf8")
    }

    /// Played back into a terminal, the file gives the same cells: text, colours and styles.
    #[test]
    fn ansi_plays_back_as_it_was() {
        let feed = "plain\r\n\x1b[1;31mred\x1b[0m and \x1b[3;4;38;5;208;48;2;1;2;3mmore\x1b[0m\r\n\r\n\
                    \x1b[7ma very long line in reverse\x1b[27m end\r\n\u{4e16}\u{754c} e\u{301}\r\n";
        let palette = Palette::default();
        let c = capture(&term(16, 9, feed.as_bytes()), Scope::Scrollback, &palette);
        let file = saved(&c, Format::Ansi);
        assert!(file.starts_with("plain\n\x1b[1m\x1b[38;2;"), "{file:?}");
        assert!(
            file.contains("line in reverse\x1b[0m end\n"),
            "joined: {file:?}"
        );
        assert_eq!(file.matches('\n').count(), 5);
        let again = term(16, 9, file.replace('\n', "\r\n").as_bytes());
        assert_eq!(capture(&again, Scope::Scrollback, &palette).rows, c.rows);
        // Nothing in the file but colours: every sequence is an SGR one.
        for seq in file.split('\x1b').skip(1) {
            let end = seq.find(|c: char| !matches!(c, '[' | ';' | '0'..='9'));
            assert_eq!(&seq[end.expect("end")..][..1], "m", "{seq:?}");
        }
    }

    #[test]
    fn wrapped_lines_are_one_line_in_every_format() {
        let c = capture(
            &term(10, 6, b"0123456789\x1b[32mabcdefghijkl\x1b[0m\r\nend\r\n"),
            Scope::Scrollback,
            &Palette::default(),
        );
        assert_eq!(saved(&c, Format::Text), "0123456789abcdefghijkl\nend\n");
        let html = saved(&c, Format::Html);
        assert!(
            html.contains("abcdefghijkl</span>\nend\n</pre>")
                || html.contains("kl</span>\nend\n</pre>"),
            "{html}"
        );
        assert!(!html.contains("0123456789\n"));
        assert_eq!(saved(&c, Format::Ansi).matches('\n').count(), 2);
    }

    /// The selection is saved as Copy gives it.
    #[test]
    fn a_selection_is_saved_as_it_is_copied() {
        use alacritty_terminal::index::{Point, Side};
        use alacritty_terminal::selection::{Selection, SelectionType};
        let t = term(
            10,
            6,
            "one two\r\n0123456789wrapped\r\n\u{4e16}\u{754c}xy\r\n".as_bytes(),
        );
        assert!(
            capture(&t, Scope::Selection, &Palette::default())
                .rows
                .is_empty()
        );
        for (ty, from, to) in [
            (SelectionType::Simple, (0, 4), (2, 2)),
            (SelectionType::Simple, (1, 3), (1, 5)),
            (SelectionType::Lines, (1, 3), (3, 0)),
            (SelectionType::Block, (0, 1), (3, 4)),
        ] {
            let mut s = Selection::new(ty, Point::new(Line(from.0), Column(from.1)), Side::Left);
            s.update(Point::new(Line(to.0), Column(to.1)), Side::Right);
            let mut term = t.lock();
            term.selection = Some(s);
            let copied = term.selection_to_string().expect("text");
            drop(term);
            let c = capture(&t, Scope::Selection, &Palette::default());
            let lines: Vec<&str> = copied
                .trim_end_matches('\n')
                .lines()
                .map(str::trim_end)
                .collect();
            assert_eq!(text(&c).lines().collect::<Vec<_>>(), lines, "{ty:?}");
        }
    }

    #[test]
    fn scrolled_back_screen_is_what_the_pane_shows() {
        let mut feed = Vec::new();
        for i in 0..20 {
            feed.extend_from_slice(format!("row {i}\r\n").as_bytes());
        }
        let t = term(20, 4, &feed);
        t.lock()
            .scroll_display(alacritty_terminal::grid::Scroll::Delta(10));
        let s = text(&capture(&t, Scope::Screen, &Palette::default()));
        assert_eq!(s, "row 7\nrow 8\nrow 9\nrow 10\n");
    }

    #[test]
    fn html_escapes_everything_and_keeps_colours() {
        let feed = "\x1b[1;31m<script>alert('x')</script>\x1b[0m & \"q\"\r\n\
                    \x1b]8;;https://evil.example\x1b\\link\x1b]8;;\x1b\\ \u{202e}txt.exe\r\n";
        let t = term(80, 4, feed.as_bytes());
        let c = capture(&t, Scope::Screen, &Palette::default());
        let mut v = Vec::new();
        c.write_html("core1 <PROD>", &mut v).expect("html");
        let h = String::from_utf8(v).expect("utf8");
        assert!(
            h.contains("&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;"),
            "{h}"
        );
        assert!(h.contains(" &amp; &quot;q&quot;"));
        assert!(h.contains("<title>core1 &lt;PROD&gt;</title>"));
        assert!(h.contains("font-weight:bold;"));
        assert!(h.contains("color:#"), "{h}");
        assert!(!h.contains("evil.example"), "no OSC 8 targets");
        assert!(!h.contains('\u{202e}'), "bidi controls are replaced");
        assert!(h.contains("unicode-bidi:bidi-override"));
        assert!(h.contains("default-src 'none'"));
        // Every tag in the file is one of the encoder's own.
        let mut rest = h.as_str();
        while let Some(i) = rest.find('<') {
            let tag: String = rest[i + 1..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '/' || *c == '!')
                .collect();
            assert!(
                [
                    "!DOCTYPE", "html", "/html", "head", "/head", "meta", "title", "/title",
                    "body", "/body", "pre", "/pre", "span", "/span"
                ]
                .contains(&tag.as_str()),
                "unexpected tag {tag:?}"
            );
            rest = &rest[i + 1..];
        }
    }

    /// Arbitrary cell content never produces markup: a small property test over hostile characters.
    #[test]
    fn html_of_arbitrary_text_has_no_foreign_markup() {
        let alphabet: Vec<char> = "<>&\"'/=; \u{0}\u{7}\u{1b}\u{85}\u{2028}\u{2066}\u{202e}aZ9й東"
            .chars()
            .collect();
        let mut seed = 0x2545_f491_u32;
        for _ in 0..200 {
            let mut s = String::new();
            for _ in 0..40 {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                s.push(alphabet[seed as usize % alphabet.len()]);
            }
            let text: String = s.chars().map(clean_char).collect();
            let c = Capture {
                rows: vec![Row {
                    spans: vec![Span {
                        len: text.len(),
                        fg: 0xff0000,
                        bg: None,
                        bold: false,
                        italic: false,
                        underline: false,
                    }],
                    text,
                    wrapped: false,
                }],
                ..Capture::default()
            };
            let mut v = Vec::new();
            c.write_html("t", &mut v).expect("html");
            let h = String::from_utf8(v).expect("utf8");
            let body = &h[h.find("<pre").expect("pre")..];
            let inner = &body[body.find('>').expect(">") + 1..body.find("</pre>").expect("/pre")];
            let stripped = inner.replace("</span>", "");
            let stripped = stripped
                .split("<span style=\"color:#ff0000;\">")
                .collect::<String>();
            assert!(
                !stripped.contains('<') && !stripped.contains('>'),
                "{inner}"
            );
            assert!(
                !stripped.chars().any(|c| c.is_control() && c != '\n'),
                "{inner:?}"
            );
        }
    }

    #[test]
    fn a_huge_html_export_is_refused_not_truncated() {
        let wide = "x".repeat(100);
        let rows: Vec<Row> = (0..200)
            .map(|i| Row {
                text: wide.clone(),
                spans: (0..100)
                    .map(|j| Span {
                        len: 1,
                        fg: if (i + j) % 2 == 0 { 0x112233 } else { 0x445566 },
                        bg: Some(0x000001),
                        bold: true,
                        italic: true,
                        underline: true,
                    })
                    .collect(),
                wrapped: false,
            })
            .collect();
        let c = Capture {
            rows,
            ..Capture::default()
        };
        let mut sink = io::sink();
        // Each row is about 9 KB of spans: a 100 KB cap stops it after a dozen rows, with a message.
        let e = c
            .write_html_capped("t", &mut sink, 100 * 1024)
            .expect_err("too big");
        assert!(e.to_string().contains("save the output as text"), "{e}");
    }
}
