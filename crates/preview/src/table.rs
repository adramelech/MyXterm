use crate::text::{Text, shown};

/// Columns that are shown; a row with more says so.
pub const MAX_COLUMNS: usize = 200;
/// Signs of one cell that are shown.
const MAX_CELL: usize = 200;

/// A CSV or TSV file. The first row is the head.
pub struct Table {
    rows: Vec<Vec<String>>,
    /// Signs of the longest cell of each column, among the first rows.
    widths: Vec<usize>,
    cut: bool,
}

impl Table {
    /// `None`: one column only, so nothing a table would make clearer.
    pub(crate) fn parse(text: &Text, tabs: bool) -> Option<Table> {
        let sep = if tabs { '\t' } else { separator(text.raw(0)) };
        let (rows, cut) = rows(text.whole(), sep);
        let mut widths = Vec::new();
        for row in rows.iter().take(1000) {
            for (i, cell) in row.iter().enumerate() {
                let w = cell.chars().count();
                match widths.get_mut(i) {
                    Some(max) => *max = w.max(*max),
                    None => widths.push(w),
                }
            }
        }
        // Rows after those may have more columns.
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        widths.resize(columns, 8);
        (columns > 1).then_some(Table { rows, widths, cut })
    }

    pub fn rows(&self) -> usize {
        self.rows.len()
    }

    pub fn widths(&self) -> &[usize] {
        &self.widths
    }

    /// Some rows had more than [`MAX_COLUMNS`] columns.
    pub fn cut(&self) -> bool {
        self.cut
    }

    /// The first row at or after `from` (going round) with a cell that has `what`, whatever the case.
    pub fn find(&self, what: &str, from: usize, back: bool) -> Option<usize> {
        let what = what.to_lowercase();
        if what.is_empty() {
            return None;
        }
        let n = self.rows();
        (0..n)
            .map(|i| {
                if back {
                    (from + n - i) % n
                } else {
                    (from + i) % n
                }
            })
            .find(|&r| {
                self.rows[r]
                    .iter()
                    .any(|c| c.to_lowercase().contains(&what))
            })
    }

    pub fn cell(&self, row: usize, column: usize) -> &str {
        (self.rows.get(row).and_then(|r| r.get(column))).map_or("", String::as_str)
    }
}

/// Excel writes semicolons where the comma is the decimal sign.
fn separator(head: &str) -> char {
    let count = |c| head.matches(c).count();
    [',', ';', '\t', '|']
        .into_iter()
        .rev()
        .max_by_key(|&c| count(c))
        .unwrap_or(',')
}

/// RFC 4180, forgiving: a quote inside an unquoted cell is itself.
fn rows(text: &str, sep: char) -> (Vec<Vec<String>>, bool) {
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut cut = false;
    let mut chars = text.chars().peekable();
    let end_cell = |row: &mut Vec<String>, cell: &mut String, cut: &mut bool| {
        if row.len() < MAX_COLUMNS {
            // Line breaks inside a cell are shown as signs.
            row.push(shown(cell, MAX_CELL).0);
        } else {
            *cut = true;
        }
        cell.clear();
    };
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted => {
                if chars.next_if_eq(&'"').is_some() {
                    cell.push('"');
                } else {
                    quoted = false;
                }
            }
            c if quoted => cell.push(c),
            '"' if cell.is_empty() => quoted = true,
            c if c == sep => end_cell(&mut row, &mut cell, &mut cut),
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => {
                if !row.is_empty() || !cell.is_empty() {
                    end_cell(&mut row, &mut cell, &mut cut);
                    rows.push(std::mem::take(&mut row));
                }
            }
            c => cell.push(c),
        }
    }
    if !row.is_empty() || !cell.is_empty() {
        end_cell(&mut row, &mut cell, &mut cut);
        rows.push(row);
    }
    (rows, cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(text: &str) -> Option<Table> {
        Table::parse(&Text::decode(text.as_bytes(), true).expect("text"), false)
    }

    #[test]
    fn quotes_line_breaks_and_short_rows() {
        let t = table("host,note\r\nweb1,\"a, \"\"b\"\"\nc\"\n\nweb2\n").expect("table");
        assert_eq!(t.rows(), 3);
        assert_eq!(t.cell(1, 1), "a, \"b\"␊c");
        assert_eq!((t.cell(2, 0), t.cell(2, 1), t.cell(9, 9)), ("web2", "", ""));
        assert_eq!(t.widths(), [4, 8]);
        assert_eq!(
            (t.find("WEB", 2, false), t.find("web", 0, true)),
            (Some(2), Some(2))
        );
        assert_eq!(t.find("db", 0, false), None);
    }

    #[test]
    fn the_separator_is_the_one_the_head_uses() {
        assert_eq!(table("a;b;c\n1,5;2;3").expect("table").cell(1, 0), "1,5");
        assert_eq!(table("a|b\n1|2").expect("table").cell(1, 1), "2");
        assert!(table("one\ntwo").is_none());
    }

    #[test]
    fn too_many_columns_are_cut_and_told() {
        let t = table(&"x,".repeat(MAX_COLUMNS + 5)).expect("table");
        assert_eq!((t.widths().len(), t.cut()), (MAX_COLUMNS, true));
        assert!(!table("a,b").expect("table").cut());
    }

    #[test]
    fn an_unclosed_quote_ends_with_the_file() {
        assert_eq!(table("a,\"b\nc,d").expect("table").rows(), 1);
    }
}
