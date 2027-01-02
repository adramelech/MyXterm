//! The loaded rows as text for the clipboard and for a file.

use crate::rows::{Cell, Column, Row};
use std::io::{self, Write};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// Text that a spreadsheet would run as a formula gets a `'` in front.
    Safe,
    /// As it is in the table.
    Stored,
}

fn is_formula(s: &str) -> bool {
    let rest = s.trim_start_matches([' ', '\u{a0}']);
    rest.starts_with(['=', '+', '-', '@', '\t', '\r', '＝', '＋', '－', '＠'])
}

/// What a column of numbers holds. The server chooses the column's type and could call any text a number, so the cell
/// itself is looked at: sign, sign of a currency, digits with `.` and `,`, exponent. Letters of a currency ("kr") aren't
/// among them; such an amount below zero gets the mark like a text.
fn reads_as_number(s: &str) -> bool {
    let s = s.strip_prefix(['+', '-']).unwrap_or(s);
    if s == "Infinity" {
        return true;
    }
    let money = ['$', '€', '£', '¥', '₹', '₽', '₴', '₪', '₩', '₺'];
    let s = s.strip_prefix(money).unwrap_or(s);
    let s = s.strip_suffix(money).unwrap_or(s).trim_end();
    let (s, power) = s
        .split_once(['e', 'E'])
        .map_or((s, None), |(s, p)| (s, Some(p)));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    s.starts_with(|c: char| c.is_ascii_digit())
        && s.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '\u{a0}' | '\u{202f}'))
        && power.is_none_or(|p| digits(p.strip_prefix(['+', '-']).unwrap_or(p)))
}

fn field(w: &mut impl Write, s: &str, sep: char, guard: bool) -> io::Result<()> {
    let mark = if guard && is_formula(s) { "'" } else { "" };
    // The empty text gets quotes, so it isn't taken for NULL.
    if s.is_empty() || s.contains([sep, '"', '\n', '\r', '\t']) {
        write!(w, "\"{mark}{}\"", s.replace('"', "\"\""))
    } else {
        write!(w, "{mark}{s}")
    }
}

fn table<'a>(
    w: &mut impl Write,
    columns: &[Column],
    rows: impl Iterator<Item = &'a Row>,
    how: How,
    sep: char,
    line: &str,
) -> io::Result<()> {
    let guard = how == How::Safe;
    for (i, c) in columns.iter().enumerate() {
        if i > 0 {
            write!(w, "{sep}")?;
        }
        field(w, &c.name, sep, guard)?;
    }
    w.write_all(line.as_bytes())?;
    for r in rows {
        for (i, (cell, c)) in r.iter().zip(columns).enumerate() {
            if i > 0 {
                write!(w, "{sep}")?;
            }
            if let Some(Cell { text, .. }) = cell {
                field(
                    w,
                    text,
                    sep,
                    guard && !(c.is_number() && reads_as_number(text)),
                )?;
            }
        }
        w.write_all(line.as_bytes())?;
    }
    Ok(())
}

/// RFC 4180. NULL is nothing, the empty text is `""`.
pub fn csv(w: &mut impl Write, columns: &[Column], rows: &[Row], how: How) -> io::Result<()> {
    table(w, columns, rows.iter(), how, ',', "\r\n")
}

/// For the clipboard: a tab or a line's end in a cell stands in quotes, so columns don't move.
pub fn tsv(columns: &[Column], rows: &[Row], how: How) -> String {
    let mut v = Vec::new();
    // Writing into memory doesn't fail.
    let _ = table(&mut v, columns, rows.iter(), how, '\t', "\n");
    String::from_utf8(v).unwrap_or_default()
}

/// Cells that are only partly here: a file or the clipboard would lack the rest, so the user is told.
pub fn cut_cells(rows: &[Row]) -> usize {
    (rows.iter().flat_map(|r| r.iter()).flatten())
        .filter(|c| c.is_cut())
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(s: &str) -> Option<Cell> {
        Some(Cell {
            text: s.into(),
            whole: s.len() as u32,
            odd: false,
        })
    }

    fn columns() -> Vec<Column> {
        let c = |name: &str, kind| Column {
            name: name.into(),
            kind,
        };
        vec![c("n", 23), c("=t", 25)]
    }

    #[test]
    fn formulas_become_text_and_numbers_stay() {
        let rows: Vec<Row> = [
            ("-5", "=1+1"),
            ("1", "  @x"),
            ("2", "-5"),
            ("3", "a,b\"c\r\nd"),
            ("4", "\t=1"),
            ("5", "＝1"),
        ]
        .map(|(a, b)| vec![cell(a), cell(b)].into())
        .into();
        let mut v = Vec::new();
        csv(&mut v, &columns(), &rows, How::Safe).unwrap();
        assert_eq!(
            String::from_utf8(v).unwrap(),
            "n,'=t\r\n-5,'=1+1\r\n1,'  @x\r\n2,'-5\r\n3,\"a,b\"\"c\r\nd\"\r\n4,\"'\t=1\"\r\n5,'＝1\r\n"
        );
        let mut v = Vec::new();
        csv(&mut v, &columns(), &rows[..1], How::Stored).unwrap();
        assert_eq!(v, b"n,=t\r\n-5,=1+1\r\n");
    }

    /// The type of a column is the server's word.
    #[test]
    fn a_column_of_numbers_gets_the_mark_too_where_there_is_none() {
        let numbers = [
            "-5",
            "+1e3",
            "-1.5E-07",
            "-Infinity",
            "-$1,234.50",
            "-1.234,50 €",
            "NaN",
            "12",
        ];
        let others = [
            "=1+1", "-5+cmd", "-2+3", "-", "-e5", "+1e", "-5e3=1", "@SUM(1)", "\t=1", "-kr 5",
            "－5",
        ];
        for s in numbers {
            let rows: Vec<Row> = vec![vec![cell(s), None].into()];
            assert!(!tsv(&columns(), &rows, How::Safe).contains("\n'"), "{s}");
        }
        for s in others {
            let rows: Vec<Row> = vec![vec![cell(s), None].into()];
            let t = tsv(&columns(), &rows, How::Safe);
            assert!(t.contains("\n'") || t.contains("\n\"'"), "{s}: {t}");
            let mut v = Vec::new();
            csv(&mut v, &columns(), &rows, How::Safe).unwrap();
            let t = String::from_utf8(v).unwrap();
            assert!(t.contains("\n'") || t.contains("\n\"'"), "{s}: {t}");
        }
    }

    #[test]
    fn null_isnt_the_empty_text() {
        let rows: Vec<Row> = vec![vec![None, cell("")].into(), vec![cell("1"), None].into()];
        let mut v = Vec::new();
        csv(&mut v, &columns(), &rows, How::Stored).unwrap();
        assert_eq!(v, b"n,=t\r\n,\"\"\r\n1,\r\n");
    }

    #[test]
    fn cells_stay_in_their_columns() {
        let rows: Vec<Row> = vec![vec![cell("1"), cell("a\tb\nc")].into()];
        assert_eq!(
            tsv(&columns(), &rows, How::Stored),
            "n\t=t\n1\t\"a\tb\nc\"\n"
        );
    }

    #[test]
    fn a_cut_cell_is_counted() {
        let part = Cell {
            text: "ab".into(),
            whole: 9,
            odd: false,
        };
        let rows: Vec<Row> = vec![vec![Some(part), cell("x"), None].into()];
        assert_eq!(cut_cells(&rows), 1);
    }
}
