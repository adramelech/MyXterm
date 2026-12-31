//! A result in memory: text as the server wrote it, with a limit for each cell and for all of them.

use crate::fail::Fail;
use crate::text::head;
use crate::wire::{COLUMNS, Cut, Frame};
use bytes::Bytes;

/// What a cell keeps once the result has reached its limit.
const SPARE: usize = 256;

#[derive(Clone, PartialEq, Eq)]
pub struct Column {
    /// As the server sent it: show it through [`crate::text::shown`].
    pub name: String,
    /// The type's number in the server's catalogue.
    pub kind: u32,
}

impl Column {
    /// Numbers: they stand on the right, and a minus in front of them is no formula.
    pub fn is_number(&self) -> bool {
        // int8, int2, int4, oid, float4, float8, money, numeric
        matches!(self.kind, 20 | 21 | 23 | 26 | 700 | 701 | 790 | 1700)
    }

    /// The name of a type that every server has; an own type of the database has none here.
    pub fn type_name(&self) -> Option<&'static str> {
        Some(match self.kind {
            16 => "boolean",
            17 => "bytea",
            18 => "\"char\"",
            19 => "name",
            20 => "bigint",
            21 => "smallint",
            23 => "integer",
            25 => "text",
            26 => "oid",
            114 => "json",
            142 => "xml",
            600 => "point",
            650 => "cidr",
            700 => "real",
            701 => "double precision",
            790 => "money",
            829 => "macaddr",
            869 => "inet",
            1000 => "boolean[]",
            1005 => "smallint[]",
            1007 => "integer[]",
            1009 => "text[]",
            1015 => "varchar[]",
            1016 => "bigint[]",
            1042 => "char",
            1043 => "varchar",
            1082 => "date",
            1083 => "time",
            1114 => "timestamp",
            1184 => "timestamptz",
            1186 => "interval",
            1231 => "numeric[]",
            1266 => "timetz",
            1560 => "bit",
            1562 => "varbit",
            1700 => "numeric",
            2950 => "uuid",
            2951 => "uuid[]",
            3614 => "tsvector",
            3615 => "tsquery",
            3802 => "jsonb",
            3904 => "int4range",
            3908 => "tsrange",
            3910 => "tstzrange",
            3912 => "daterange",
            _ => return None,
        })
    }
}

/// One value; NULL is `None` in its row.
#[derive(Clone, PartialEq, Eq)]
pub struct Cell {
    pub text: Box<str>,
    /// Its length on the server, in bytes. Longer than `text`: only the beginning is here.
    pub whole: u32,
    /// Bytes that are no UTF-8 were replaced.
    pub odd: bool,
}

impl Cell {
    pub fn is_cut(&self) -> bool {
        !self.odd && self.whole as usize > self.text.len()
    }
}

pub type Row = Box<[Option<Cell>]>;

pub fn columns(f: Frame) -> Result<Vec<Column>, Fail> {
    let mut c = Cut(f.body);
    let n = c.u16()? as usize;
    if n > COLUMNS {
        return Err(Fail::TooBig);
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let name = c.cstr()?;
        // table, its column, type, size, modifier, format
        c.take(6)?;
        let kind = c.i32()? as u32;
        c.take(6)?;
        if c.u16()? != 0 {
            return Err(Fail::Protocol("a column that isn't text"));
        }
        let name = String::from_utf8_lossy(&name);
        out.push(Column {
            name: head(&name, 1024).to_string(),
            kind,
        });
    }
    c.end()?;
    Ok(out)
}

/// The values of one row, not copied.
pub fn values(f: Frame, columns: usize) -> Result<Vec<Option<Bytes>>, Fail> {
    let mut c = Cut(f.body);
    if c.u16()? as usize != columns {
        return Err(Fail::Protocol("a row with other columns"));
    }
    let mut out = Vec::with_capacity(columns);
    for _ in 0..columns {
        out.push(match c.i32()? {
            -1 => None,
            n => Some(c.take(usize::try_from(n).map_err(|_| Fail::Protocol("a length"))?)?),
        });
    }
    c.end()?;
    Ok(out)
}

/// Rows under the limits.
pub struct Keep {
    pub rows: Vec<Row>,
    /// What they take, about.
    pub bytes: usize,
    cell: usize,
    soft: usize,
    hard: usize,
}

impl Keep {
    pub fn new(cell: usize, soft: usize, hard: usize) -> Keep {
        Keep {
            rows: Vec::new(),
            bytes: 0,
            cell,
            soft,
            hard,
        }
    }

    pub fn is_full(&self) -> bool {
        self.bytes >= self.soft
    }

    pub fn add(&mut self, f: Frame, columns: usize) -> Result<(), Fail> {
        // The rest of a batch still comes after the limit: of those rows only the beginning of each cell is kept.
        let most = if self.is_full() { SPARE } else { self.cell };
        let row: Row = (values(f, columns)?.into_iter())
            .map(|v| v.map(|b| cell(&b, most)))
            .collect();
        self.bytes += size_of::<Row>() + size_of_val(&*row);
        self.bytes += row.iter().flatten().map(|c| c.text.len()).sum::<usize>();
        if self.bytes > self.hard {
            return Err(Fail::TooBig);
        }
        self.rows.push(row);
        Ok(())
    }
}

fn cell(b: &[u8], most: usize) -> Cell {
    let whole = b.len() as u32;
    // A character that the cut would split goes with the rest.
    let mut n = b.len().min(most);
    while n > 0 && n < b.len() && b[n] & 0xc0 == 0x80 && most - n < 4 {
        n -= 1;
    }
    match std::str::from_utf8(&b[..n]) {
        Ok(s) => Cell {
            text: s.into(),
            whole,
            odd: false,
        },
        Err(_) => Cell {
            text: head(&String::from_utf8_lossy(&b[..n]), most).into(),
            whole,
            odd: true,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn row(cells: &[Option<&[u8]>]) -> Frame {
        let mut b = (cells.len() as u16).to_be_bytes().to_vec();
        for c in cells {
            match c {
                None => b.extend((-1i32).to_be_bytes()),
                Some(c) => {
                    b.extend((c.len() as i32).to_be_bytes());
                    b.extend(*c);
                }
            }
        }
        Frame {
            tag: b'D',
            body: b.into(),
        }
    }

    #[test]
    fn null_and_empty_differ() {
        let mut k = Keep::new(100, 1000, 10_000);
        k.add(row(&[None, Some(b""), Some(b"x")]), 3).ok().unwrap();
        assert!(k.rows[0][0].is_none());
        assert_eq!(&*k.rows[0][1].as_ref().unwrap().text, "");
        assert_eq!(&*k.rows[0][2].as_ref().unwrap().text, "x");
    }

    #[test]
    fn cells_and_results_have_an_end() {
        let mut k = Keep::new(5, 200, 100_000);
        k.add(row(&[Some("жжжж".as_bytes())]), 1).ok().unwrap();
        let c = k.rows[0][0].clone().unwrap();
        assert_eq!(
            (&*c.text, c.whole, c.is_cut(), c.odd),
            ("жж", 8, true, false)
        );
        while !k.is_full() {
            k.add(row(&[Some(b"abc")]), 1).ok().unwrap();
        }
        let mut k = Keep::new(1000, 1, 2000);
        k.add(row(&[Some(&[b'a'; 1000])]), 1).ok().unwrap();
        k.add(row(&[Some(&[b'a'; 1000])]), 1).ok().unwrap();
        assert_eq!(k.rows[1][0].as_ref().unwrap().text.len(), SPARE);
        while k.add(row(&[Some(&[b'a'; 1000])]), 1).is_ok() {
            assert!(k.bytes <= 2000);
        }
    }

    #[test]
    fn bytes_that_are_no_text_are_marked() {
        let c = cell(b"a\xffb", 100);
        assert_eq!((&*c.text, c.odd, c.is_cut()), ("a\u{fffd}b", true, false));
        // Nothing but continuation bytes: no endless way back.
        let c = cell(&[0x80; 50], 10);
        assert!(c.odd);
    }

    #[test]
    fn broken_rows_are_refused() {
        let cut = |b: &[u8]| {
            let body = Bytes::copy_from_slice(b);
            values(Frame { tag: b'D', body }, 1).is_err()
        };
        assert!(cut(&[]));
        assert!(cut(&[0, 2]));
        assert!(cut(&[0, 1, 0, 0, 0, 9, 1]));
        assert!(cut(&[0, 1, 0xff, 0xff, 0xff, 0xfe]));
        assert!(cut(&[0, 1, 0, 0, 0, 1, b'a', b'b']));
        let many = Bytes::from_static(&[0xff, 0xff]);
        assert!(matches!(
            columns(Frame {
                tag: b'T',
                body: many
            }),
            Err(Fail::TooBig)
        ));
    }
}
