//! Hebrew, Arabic and other text from right to left, as it is shown (TERM-150). Programs, the grid, selections and
//! copies keep the order of the bytes; only the drawn row and the way back from the pointer to a cell change.
//!
//! A row is cut into parts at frame characters and at gaps of two and more spaces, and each part is arranged by itself
//! (the Unicode bidirectional algorithm, from right to left if its first character is). So the columns of a table and the panes
//! of tmux stay where the program put them.
//!
//! One cell holds one letter, so Arabic letters are joined by their presentation forms; the ligature of lam and alef
//! is drawn as its two letters.

use crate::{Run, Snapshot, SnapshotLine};
use unicode_bidi::{BidiInfo, Level};
use unicode_width::UnicodeWidthChar as _;

/// Where the cells of one arranged row went. Columns behind its text stay as they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Columns {
    /// By shown column: the program's column, and whether that cell is read from right to left.
    logical: Vec<(u16, bool)>,
    /// By the program's column: the shown one.
    shown: Vec<u16>,
}

impl Columns {
    /// The program's column under a shown one, and whether left and right are swapped in that cell.
    pub fn logical(&self, shown: u16) -> (u16, bool) {
        (self.logical.get(usize::from(shown)).copied()).unwrap_or((shown, false))
    }

    pub fn shown(&self, logical: u16) -> u16 {
        (self.shown.get(usize::from(logical)).copied()).unwrap_or(logical)
    }
}

/// Whether a character is of a script written from right to left.
pub fn from_right(c: char) -> bool {
    matches!(u32::from(c),
        0x0590..=0x08ff | 0xfb1d..=0xfdff | 0xfe70..=0xfefc | 0x1_0800..=0x1_0fff | 0x1_e800..=0x1_efff)
}

impl Snapshot {
    /// Arranges every row and the cursor for the eye. The rows that changed, with the way back: for them alone a
    /// column on the screen isn't the program's.
    pub fn arrange(&mut self) -> Vec<(u16, Columns)> {
        let mut changed = Vec::new();
        for (row, line) in self.lines.iter_mut().enumerate() {
            let Some((shown, columns)) = arrange(line) else {
                continue;
            };
            *line = shown;
            let row = row as u16;
            if let Some(cursor) = self.cursor.as_mut().filter(|c| c.row == row) {
                cursor.col = columns.shown(cursor.col);
            }
            changed.push((row, columns));
        }
        changed
    }
}

struct Cell<'a> {
    base: char,
    /// The base and the marks on it.
    text: &'a str,
    run: usize,
    col: u16,
    width: u16,
}

/// A row as it is shown; `None` when that is how the program wrote it.
pub fn arrange(line: &SnapshotLine) -> Option<(SnapshotLine, Columns)> {
    if line.text.is_ascii() || !line.text.chars().any(from_right) {
        return None;
    }
    let cells = cells(line);
    // The order of the cells, by index, with whether each is read from the right.
    let mut order: Vec<(usize, bool)> = Vec::with_capacity(cells.len());
    let mut at = 0;
    while at < cells.len() {
        if divides(&cells, at) {
            order.push((at, false));
            at += 1;
            continue;
        }
        let end = (at..cells.len())
            .find(|i| divides(&cells, *i))
            .unwrap_or(cells.len());
        part(&cells[at..end], at, &mut order);
        at = end;
    }
    Some(rebuild(line, &cells, &order))
}

fn cells(line: &SnapshotLine) -> Vec<Cell<'_>> {
    let mut cells: Vec<Cell> = Vec::with_capacity(line.text.len());
    let (mut run, mut run_end) = (0, line.runs.first().map_or(usize::MAX, |r| r.len));
    let mut col = 0;
    for (i, c) in line.text.char_indices() {
        while i >= run_end && run + 1 < line.runs.len() {
            run += 1;
            run_end += line.runs[run].len;
        }
        let end = i + c.len_utf8();
        let width = c.width().unwrap_or(1) as u16;
        match cells.last_mut() {
            Some(last) if width == 0 => {
                let start = i - last.text.len();
                last.text = &line.text[start..end];
            }
            _ => {
                let width = width.max(1);
                cells.push(Cell {
                    base: c,
                    text: &line.text[i..end],
                    run,
                    col,
                    width,
                });
                col += width;
            }
        }
    }
    cells
}

/// Frames, the bars of tables, gaps that a program made with more than one space, and the space beside any of them.
fn divides(cells: &[Cell], i: usize) -> bool {
    let frame = |c: char| matches!(c, '|' | '\u{2500}'..='\u{259f}');
    // Outside the row counts as a frame.
    let edge = |i: Option<usize>| {
        (i.and_then(|i| cells.get(i))).is_none_or(|c| c.base == ' ' || frame(c.base))
    };
    match cells[i].base {
        ' ' => edge(i.checked_sub(1)) || edge(Some(i + 1)),
        c => frame(c),
    }
}

fn part(cells: &[Cell], first: usize, order: &mut Vec<(usize, bool)>) {
    if !cells.iter().any(|c| from_right(c.base)) {
        order.extend((0..cells.len()).map(|i| (first + i, false)));
        return;
    }
    let text: String = cells.iter().map(|c| c.base).collect();
    // A prompt, a bullet or a number in front stays in front: only a part that begins with such a letter is a line
    // from right to left.
    let base = if from_right(cells[0].base) {
        Level::rtl()
    } else {
        Level::ltr()
    };
    let info = BidiInfo::new(&text, Some(base));
    let mut levels: Vec<Level> = Vec::with_capacity(cells.len());
    levels.extend(text.char_indices().map(|(at, _)| info.levels[at]));
    order.extend(
        (BidiInfo::reorder_visual(&levels).into_iter()).map(|i| (first + i, levels[i].is_rtl())),
    );
}

fn rebuild(
    line: &SnapshotLine,
    cells: &[Cell],
    order: &[(usize, bool)],
) -> (SnapshotLine, Columns) {
    let width = cells.last().map_or(0, |c| usize::from(c.col + c.width));
    let mut columns = Columns {
        logical: Vec::with_capacity(width),
        shown: vec![0; width],
    };
    let mut text = String::with_capacity(line.text.len() + 8);
    let mut runs: Vec<Run> = Vec::with_capacity(line.runs.len() + 4);
    for &(i, from_right) in order {
        let cell = &cells[i];
        for k in 0..cell.width {
            columns.shown[usize::from(cell.col + k)] = columns.logical.len() as u16;
            columns.logical.push((cell.col + k, from_right));
        }
        let before = text.len();
        text.push(if from_right {
            joined(cells, i).unwrap_or_else(|| mirrored(cell.base))
        } else {
            cell.base
        });
        text.push_str(&cell.text[cell.base.len_utf8()..]);
        let Some(look) = line.runs.get(cell.run) else {
            continue;
        };
        let len = text.len() - before;
        let look = Run {
            len,
            ..look.clone()
        };
        match runs.last_mut() {
            Some(last)
                if (Run {
                    len,
                    ..last.clone()
                }) == look =>
            {
                last.len += len
            }
            _ => runs.push(look),
        }
    }
    let shown = SnapshotLine {
        text,
        runs,
        mark: line.mark,
        time: line.time,
    };
    (shown, columns)
}

/// A bracket in text from the right opens to the left.
fn mirrored(c: char) -> char {
    const PAIRS: [(char, char); 8] = [
        ('(', ')'),
        ('[', ']'),
        ('{', '}'),
        ('<', '>'),
        ('«', '»'),
        ('‹', '›'),
        ('≤', '≥'),
        ('⟨', '⟩'),
    ];
    (PAIRS.iter())
        .find_map(|&(a, b)| match c {
            _ if c == a => Some(b),
            _ if c == b => Some(a),
            _ => None,
        })
        .unwrap_or(c)
}

/// Arabic and Persian letters: the presentation form that stands alone, and whether the letter also joins the next
/// one. The forms follow each other: alone, at the end, then for those that join on, at the beginning and within.
const LETTERS: [(char, u32, bool); 42] = [
    ('\u{622}', 0xfe81, false),
    ('\u{623}', 0xfe83, false),
    ('\u{624}', 0xfe85, false),
    ('\u{625}', 0xfe87, false),
    ('\u{626}', 0xfe89, true),
    ('\u{627}', 0xfe8d, false),
    ('\u{628}', 0xfe8f, true),
    ('\u{629}', 0xfe93, false),
    ('\u{62a}', 0xfe95, true),
    ('\u{62b}', 0xfe99, true),
    ('\u{62c}', 0xfe9d, true),
    ('\u{62d}', 0xfea1, true),
    ('\u{62e}', 0xfea5, true),
    ('\u{62f}', 0xfea9, false),
    ('\u{630}', 0xfeab, false),
    ('\u{631}', 0xfead, false),
    ('\u{632}', 0xfeaf, false),
    ('\u{633}', 0xfeb1, true),
    ('\u{634}', 0xfeb5, true),
    ('\u{635}', 0xfeb9, true),
    ('\u{636}', 0xfebd, true),
    ('\u{637}', 0xfec1, true),
    ('\u{638}', 0xfec5, true),
    ('\u{639}', 0xfec9, true),
    ('\u{63a}', 0xfecd, true),
    ('\u{641}', 0xfed1, true),
    ('\u{642}', 0xfed5, true),
    ('\u{643}', 0xfed9, true),
    ('\u{644}', 0xfedd, true),
    ('\u{645}', 0xfee1, true),
    ('\u{646}', 0xfee5, true),
    ('\u{647}', 0xfee9, true),
    ('\u{648}', 0xfeed, false),
    ('\u{649}', 0xfeef, false),
    ('\u{64a}', 0xfef1, true),
    ('\u{67e}', 0xfb56, true),
    ('\u{686}', 0xfb7a, true),
    ('\u{698}', 0xfb8a, false),
    ('\u{6a9}', 0xfb8e, true),
    ('\u{6af}', 0xfb92, true),
    ('\u{6cc}', 0xfbfc, true),
    // The stroke that lengthens a word joins on both sides and has one form.
    ('\u{640}', 0, true),
];

fn letter(c: char) -> Option<(u32, bool)> {
    let at = LETTERS.iter().find(|(l, _, _)| *l == c)?;
    Some((at.1, at.2))
}

/// The form of an Arabic letter between its neighbours in the order of reading.
fn joined(cells: &[Cell], i: usize) -> Option<char> {
    let (alone, joins_on) = letter(cells[i].base).filter(|(form, _)| *form != 0)?;
    let before = i.checked_sub(1).and_then(|p| letter(cells[p].base));
    let after = cells.get(i + 1).and_then(|n| letter(n.base));
    let from_before = before.is_some_and(|(_, on)| on);
    let to_next = joins_on && after.is_some();
    let form = match (from_before, to_next) {
        (false, false) => 0,
        (true, false) => 1,
        (false, true) => 2,
        (true, true) => 3,
    };
    char::from_u32(alone + form)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(len: usize) -> Run {
        Run {
            len,
            fg: 1,
            bg: None,
            bold: false,
            italic: false,
            underline: false,
            selected: false,
            link: false,
            link_hover: false,
        }
    }

    fn line(text: &str) -> SnapshotLine {
        SnapshotLine {
            text: text.into(),
            runs: vec![run(text.len())],
            ..Default::default()
        }
    }

    fn shown(text: &str) -> String {
        arrange(&line(text)).map_or_else(|| text.to_string(), |(l, _)| l.text)
    }

    #[test]
    fn other_text_is_left_alone() {
        for t in ["", "ls -l", "żółć │ 日本", "Привет"] {
            assert!(arrange(&line(t)).is_none(), "{t}");
        }
    }

    #[test]
    fn words_from_the_right_with_numbers_and_latin_in_place() {
        assert_eq!(shown("אבג"), "גבא");
        assert_eq!(shown("$ echo אבג דהו"), "$ echo והד גבא");
        // The line's own direction is that of its first character.
        assert_eq!(shown("אבג 123 abc דהו"), "והד abc 123 גבא");
        assert_eq!(shown("- אבג abc"), "- גבא abc");
        assert_eq!(shown("אב (גד)"), "(דג) בא");
    }

    /// What a program put side by side stays there.
    #[test]
    fn columns_and_panes_stay() {
        assert_eq!(shown("אב  גד   12"), "בא  דג   12");
        assert_eq!(shown("│אב│גד│"), "│בא│דג│");
        assert_eq!(shown("| אב | גד |"), "| בא | דג |");
        assert_eq!(shown("vim  אב"), "vim  בא");
        assert_eq!(shown(" אב גד | x"), " דג בא | x");
    }

    #[test]
    fn arabic_letters_are_joined() {
        // Seen, lam, alef, meem: "peace".
        assert_eq!(shown("سلام"), "\u{fee1}\u{fe8e}\u{fee0}\u{feb3}");
        // Alef never joins on, so what follows starts again.
        assert_eq!(shown("اب"), "\u{fe8f}\u{fe8d}");
        assert_eq!(shown("ء"), "ء");
        // A mark stays on its letter and doesn't part the word.
        assert_eq!(shown("بَب"), "\u{fe90}\u{fe91}\u{64e}");
    }

    #[test]
    fn forms_are_the_ones_unicode_names() {
        for (c, alone, on) in LETTERS {
            if alone == 0 {
                continue;
            }
            for form in 0..if on { 4 } else { 2 } {
                let f = char::from_u32(alone + form).unwrap();
                assert_eq!(f.width(), Some(1), "{c}");
                assert!(from_right(f), "{c}");
            }
        }
        // No two letters share a form.
        let mut all: Vec<u32> = (LETTERS.iter())
            .filter(|l| l.1 != 0)
            .flat_map(|l| l.1..l.1 + if l.2 { 4 } else { 2 })
            .collect();
        let n = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), n);
    }

    #[test]
    fn the_way_back_to_the_programs_column() {
        let (l, c) = arrange(&line("a 日 אבג x")).unwrap();
        assert_eq!(l.text, "a 日 גבא x");
        // a, space, wide (2), space, three letters, space, x.
        for (shown, logical, swapped) in [
            (0, 0, false),
            (3, 3, false),
            (5, 7, true),
            (6, 6, true),
            (7, 5, true),
            (9, 9, false),
        ] {
            assert_eq!(c.logical(shown), (logical, swapped));
            assert_eq!(c.shown(logical), shown);
        }
        assert_eq!(c.logical(40), (40, false), "behind the text");
        assert_eq!(c.shown(40), 40);
    }

    #[test]
    fn a_screen_with_its_cursor() {
        let cursor = |col, row| {
            Some(crate::Cursor {
                col,
                row,
                visible: true,
            })
        };
        let mut s = Snapshot {
            lines: vec![line("ls"), line("$ אבג")],
            cursor: cursor(2, 1),
            ..Default::default()
        };
        let rows: Vec<u16> = s.arrange().iter().map(|(r, _)| *r).collect();
        assert_eq!((rows, s.cursor), (vec![1], cursor(4, 1)));
        assert_eq!(
            (s.lines[0].text.as_str(), s.lines[1].text.as_str()),
            ("ls", "$ גבא")
        );
    }

    #[test]
    fn colours_go_with_their_letters() {
        let mut l = line("אבג!");
        l.runs = vec![
            run(2),
            Run {
                fg: 7,
                selected: true,
                ..run(2)
            },
            run(3),
        ];
        let (l, _) = arrange(&l).unwrap();
        assert_eq!(l.text, "!גבא");
        let looks: Vec<(usize, u32, bool)> =
            l.runs.iter().map(|r| (r.len, r.fg, r.selected)).collect();
        assert_eq!(looks, [(3, 1, false), (2, 7, true), (2, 1, false)]);
        assert_eq!(l.runs.iter().map(|r| r.len).sum::<usize>(), l.text.len());
    }

    /// Whatever a server sends: every column has one place, and no byte is lost or drawn twice.
    #[test]
    fn any_row_keeps_its_cells() {
        let parts = [
            "א",
            "ب",
            "ل",
            "\u{64e}",
            "a",
            "1",
            " ",
            "  ",
            "│",
            "日",
            "(",
            "\u{202e}",
            "\u{2067}",
            "\u{200f}",
            "-",
            "\u{1f600}",
        ];
        let mut seed = 7_u64;
        for _ in 0..3_000 {
            let mut t = String::new();
            for _ in 0..12 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                t.push_str(parts[(seed >> 33) as usize % parts.len()]);
            }
            let l = line(&t);
            let Some((s, c)) = arrange(&l) else { continue };
            assert_eq!(
                s.runs.iter().map(|r| r.len).sum::<usize>(),
                s.text.len(),
                "{t:?}"
            );
            assert_eq!(s.text.chars().count(), t.chars().count(), "{t:?}");
            for col in 0..c.shown.len() as u16 {
                assert_eq!(c.logical(c.shown(col)).0, col, "{t:?}");
            }
        }
    }
}
