//! The line the cursor is on, for a program that asks for a password there (AUTO-107), and what becomes of a password that
//! the remote side showed after all.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode};

use crate::marks::is_sentinel;
use crate::tee::SHORT;

/// Longer than any question this is for.
const MAX_CHARS: usize = 400;

/// What stands around the cursor, read under one lock.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Question {
    /// The cursor's row, counted from the oldest line kept, and its column.
    pub row: i64,
    pub col: usize,
    /// The cursor's row up to the cursor, blanks and all.
    pub line: String,
    /// There is text behind the cursor, or the line began on the row above.
    pub more: bool,
    /// The row above, without blanks at its end.
    pub above: String,
    /// The ordinary screen, not scrolled back, with a cursor to be seen.
    pub in_view: bool,
}

const SPACER: Flags = Flags::WIDE_CHAR_SPACER.union(Flags::LEADING_WIDE_CHAR_SPACER);

impl Question {
    pub(crate) fn of<T: EventListener>(t: &Term<T>) -> Question {
        let grid = t.grid();
        let at = grid.cursor.point;
        let columns = t.columns();
        let text = |line: Line, from: usize, to: usize| -> String {
            let row = &grid[line];
            (from..to)
                .map(|c| &row[Column(c)])
                .filter(|c| !c.flags.intersects(SPACER) && !is_sentinel(c.c))
                .take(MAX_CHARS)
                .map(|c| c.c)
                .collect()
        };
        let first = Line(-(grid.history_size() as i32));
        let over = (at.line > first).then(|| Line(at.line.0 - 1));
        let wrapped =
            over.is_some_and(|l| grid[l][Column(columns - 1)].flags.contains(Flags::WRAPLINE));
        // With a full row the cursor stands on its last character.
        let wraps_next = grid.cursor.input_needs_wrap;
        Question {
            row: grid.history_size() as i64 + i64::from(at.line.0),
            col: at.column.0,
            line: text(at.line, 0, at.column.0),
            more: wrapped || wraps_next || !text(at.line, at.column.0, columns).trim().is_empty(),
            above: over.map_or_else(String::new, |l| text(l, 0, columns).trim_end().to_string()),
            in_view: !t.mode().contains(TermMode::ALT_SCREEN)
                && t.mode().contains(TermMode::SHOW_CURSOR)
                && grid.display_offset() == 0,
        }
    }
}

/// Blanks `secret` wherever it stands on the screen or in the scrollback of one screen above it, over wrapped rows too.
/// A short one is a common word: only if it is known to be `echoed`. Whether there was one.
pub(crate) fn blank<T: EventListener>(t: &mut Term<T>, secret: &str, echoed: bool) -> bool {
    let want: Vec<char> = secret.chars().collect();
    if want.is_empty() || (want.len() < SHORT && !echoed) {
        return false;
    }
    let (rows, columns) = (t.screen_lines() as i32, t.columns());
    let top = -(t.grid().history_size() as i32).min(rows);
    let grid = t.grid_mut();
    let mut cells: Vec<(Line, usize, char)> = Vec::new();
    for line in top..rows {
        let row = &grid[Line(line)];
        for c in 0..columns {
            let cell = &row[Column(c)];
            if !cell.flags.intersects(SPACER) && !is_sentinel(cell.c) {
                cells.push((Line(line), c, cell.c));
            }
        }
    }
    let mut hits = Vec::new();
    let mut i = 0;
    while i + want.len() <= cells.len() {
        let here = &cells[i..i + want.len()];
        if here.iter().map(|(_, _, c)| c).eq(want.iter()) {
            hits.extend(here.iter().map(|(l, c, _)| (*l, *c)));
            i += want.len();
        } else {
            i += 1;
        }
    }
    cells.iter_mut().for_each(|c| c.2 = ' ');
    for (line, c) in &hits {
        let cell = &mut grid[*line][Column(*c)];
        cell.c = ' ';
    }
    !hits.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Size;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    fn screen(out: &str) -> Term<VoidListener> {
        let size = Size {
            cols: 20,
            rows: 4,
            cell_width: 8,
            cell_height: 16,
        };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, out.as_bytes());
        t
    }

    fn all(t: &Term<VoidListener>) -> String {
        let top = -(t.grid().history_size() as i32);
        let cells = (top..4).flat_map(|l| (0..20).map(move |c| (l, c)));
        cells.map(|(l, c)| t.grid()[Line(l)][Column(c)].c).collect()
    }

    #[test]
    fn it_reads_the_line_of_the_cursor() {
        let q = |out: &str| Question::of(&screen(out));
        let plain = q("Last login\r\n[mark]\r\nPassword: ");
        assert_eq!(
            (plain.line.as_str(), plain.above.as_str()),
            ("Password: ", "[mark]")
        );
        assert_eq!((plain.row, plain.col), (2, 10));
        assert!(plain.in_view && !plain.more);
        // Rows that went into the scrollback count.
        assert_eq!(q("1\r\n2\r\n3\r\n4\r\n5\r\nPassword: ").row, 5);
        assert_eq!(q("密码：").line, "密码：");
        assert!(q("Password: x\x1b[D").more, "text behind the cursor");
        assert!(q("a long line that wraps Password: ").more);
        assert!(!q("\x1b[?25lPassword: ").in_view, "no cursor");
        assert!(!q("\x1b[?1049hPassword: ").in_view, "a full-screen program");
        let mut back = screen("1\r\n2\r\n3\r\n4\r\n5\r\nPassword: ");
        back.scroll_display(alacritty_terminal::grid::Scroll::Delta(1));
        assert!(!Question::of(&back).in_view, "scrolled back");
    }

    #[test]
    fn a_password_that_was_shown_is_blanked() {
        // Over two rows, and with colours between its letters.
        let mut t = screen("Password: hunt\x1b[1mer22hunter22\r\n# ");
        assert!(blank(&mut t, "hunter22", false));
        assert!(!all(&t).contains("22") && all(&t).contains("Password:"));
        assert!(!blank(&mut t, "hunter22", false), "gone");
        // It scrolled up meanwhile.
        let mut t = screen("hunter22\r\n1\r\n2\r\n3\r\n4\r\n");
        assert!(blank(&mut t, "hunter22", false) && !all(&t).contains("hunter"));
        let mut t = screen("uid 1234");
        assert!(!blank(&mut t, "1234", false) && all(&t).contains("1234"));
        assert!(blank(&mut t, "1234", true));
    }
}
