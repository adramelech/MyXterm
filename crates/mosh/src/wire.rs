//! The messages (W 4 to W 6): a small reader and writer for exactly the shapes that were seen. Fields with other
//! numbers are skipped. It borrows from the buffer and allocates nothing.

#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use crate::limits::MAX_PARTS;

/// State number of the end of a session.
pub(crate) const END: u64 = u64::MAX;
/// The only version the servers speak; another one ends them.
pub(crate) const VERSION: u64 = 2;

/// Not a message of the expected form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Malformed;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Value<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    /// A fixed-size field. None is used, so it is only skipped.
    Fixed,
}

/// Walks over the fields of one message.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn next(&mut self) -> Result<Option<(u64, Value<'a>)>, Malformed> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let key = self.number()?;
        let value = match key & 7 {
            0 => Value::Number(self.number()?),
            1 => self.take(8).map(|_| Value::Fixed)?,
            2 => {
                let n = usize::try_from(self.number()?).map_err(|_| Malformed)?;
                Value::Bytes(self.take(n)?)
            }
            5 => self.take(4).map(|_| Value::Fixed)?,
            _ => return Err(Malformed),
        };
        match key >> 3 {
            0 => Err(Malformed),
            field => Ok(Some((field, value))),
        }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], Malformed> {
        let (taken, rest) = self.0.split_at_checked(n).ok_or(Malformed)?;
        self.0 = rest;
        Ok(taken)
    }

    fn number(&mut self) -> Result<u64, Malformed> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let (&b, rest) = self.0.split_first().ok_or(Malformed)?;
            self.0 = rest;
            let part = u64::from(b & 127);
            if shift == 63 && b > 1 {
                return Err(Malformed);
            }
            value |= part << shift;
            if b < 128 {
                return Ok(value);
            }
        }
        Err(Malformed)
    }
}

/// One instruction, either way (W 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Instruction<'a> {
    pub version: u64,
    /// The state the diff starts from, and the one it leads to.
    pub from: u64,
    pub to: u64,
    /// The newest state the sender has from the other side.
    pub ack: u64,
    /// The sender won't start from an older state than this again.
    pub drop_before: u64,
    pub diff: &'a [u8],
}

impl<'a> Instruction<'a> {
    pub(crate) fn read(message: &'a [u8]) -> Result<Instruction<'a>, Malformed> {
        let mut i = Instruction::default();
        let mut fields = Fields(message);
        while let Some(field) = fields.next()? {
            match field {
                (1, Value::Number(n)) => i.version = n,
                (2, Value::Number(n)) => i.from = n,
                (3, Value::Number(n)) => i.to = n,
                (4, Value::Number(n)) => i.ack = n,
                (5, Value::Number(n)) => i.drop_before = n,
                (6, Value::Bytes(b)) => i.diff = b,
                (1..=6, _) => return Err(Malformed),
                _ => {}
            }
        }
        Ok(i)
    }

    pub(crate) fn write(&self, out: &mut Vec<u8>) {
        for (field, n) in [
            (1, self.version),
            (2, self.from),
            (3, self.to),
            (4, self.ack),
            (5, self.drop_before),
        ] {
            put_number(out, field, n);
        }
        put_bytes(out, 6, self.diff);
    }
}

/// One item of a server's diff (W 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part<'a> {
    /// For the screen.
    Bytes(&'a [u8]),
    Size(u16, u16),
    /// The newest of our states whose input the program has had for 50 ms.
    EchoAck(u64),
}

/// The items of a diff, after [`Parts::check`].
#[derive(Clone, Copy)]
pub(crate) struct Parts<'a>(&'a [u8]);

impl<'a> Parts<'a> {
    /// Reads the whole diff once, so that a broken one changes nothing.
    pub(crate) fn check(diff: &'a [u8]) -> Result<Parts<'a>, Malformed> {
        let mut fields = Fields(diff);
        let mut n = 0usize;
        while let Some(field) = fields.next()? {
            part(field)?;
            n = n.saturating_add(1);
            if n > MAX_PARTS {
                return Err(Malformed);
            }
        }
        Ok(Parts(diff))
    }

    pub(crate) fn iter(self) -> impl Iterator<Item = Part<'a>> {
        let mut fields = Fields(self.0);
        std::iter::from_fn(move || fields.next().ok().flatten())
            .filter_map(|field| part(field).ok().flatten())
    }
}

fn part<'a>(field: (u64, Value<'a>)) -> Result<Option<Part<'a>>, Malformed> {
    let (1, value) = field else {
        return Ok(None);
    };
    let Value::Bytes(item) = value else {
        return Err(Malformed);
    };
    let mut fields = Fields(item);
    let mut found = None;
    while let Some(field) = fields.next()? {
        found = match field {
            (2, Value::Bytes(b)) => Some(Part::Bytes(inner_bytes(b)?)),
            (3, Value::Bytes(b)) => {
                let (cols, rows) = (inner_number(b, 5)?, inner_number(b, 6)?);
                let small =
                    |n: Option<u64>| n.and_then(|n| u16::try_from(n).ok()).filter(|n| *n > 0);
                Some(Part::Size(
                    small(cols).ok_or(Malformed)?,
                    small(rows).ok_or(Malformed)?,
                ))
            }
            (7, Value::Bytes(b)) => Some(Part::EchoAck(inner_number(b, 8)?.unwrap_or(0))),
            (2 | 3 | 7, _) => return Err(Malformed),
            _ => found,
        };
    }
    Ok(found)
}

fn inner_bytes(message: &[u8]) -> Result<&[u8], Malformed> {
    let mut fields = Fields(message);
    let mut found = &[][..];
    while let Some(field) = fields.next()? {
        match field {
            (4, Value::Bytes(b)) => found = b,
            (4, _) => return Err(Malformed),
            _ => {}
        }
    }
    Ok(found)
}

fn inner_number(message: &[u8], wanted: u64) -> Result<Option<u64>, Malformed> {
    let mut fields = Fields(message);
    let mut found = None;
    while let Some((field, value)) = fields.next()? {
        match value {
            Value::Number(n) if field == wanted => found = Some(n),
            _ if field == wanted => return Err(Malformed),
            _ => {}
        }
    }
    Ok(found)
}

fn varint(out: &mut Vec<u8>, mut n: u64) {
    while n > 127 {
        out.push((n & 127) as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

fn put_number(out: &mut Vec<u8>, field: u8, n: u64) {
    out.push(field << 3);
    varint(out, n);
}

fn put_bytes(out: &mut Vec<u8>, field: u8, b: &[u8]) {
    head(out, field, b.len());
    out.extend_from_slice(b);
}

fn head(out: &mut Vec<u8>, field: u8, len: usize) {
    out.push(field << 3 | 2);
    varint(out, len as u64);
}

fn varint_len(n: usize) -> usize {
    let bits = usize::BITS.saturating_sub((n | 1).leading_zeros());
    bits.div_ceil(7) as usize
}

/// Adds keys to a diff of ours (W 5): three nested messages around the bytes.
pub(crate) fn put_keys(out: &mut Vec<u8>, a: &[u8], b: &[u8]) {
    let n = a.len().saturating_add(b.len());
    let inner = n.saturating_add(varint_len(n)).saturating_add(1);
    let outer = inner.saturating_add(varint_len(inner)).saturating_add(1);
    head(out, 1, outer);
    head(out, 2, inner);
    head(out, 4, n);
    out.extend_from_slice(a);
    out.extend_from_slice(b);
}

/// Adds a size to a diff of ours. Always both numbers: one alone ends the server.
pub(crate) fn put_size(out: &mut Vec<u8>, cols: u16, rows: u16) {
    let inner = varint_len(usize::from(cols))
        .saturating_add(varint_len(usize::from(rows)))
        .saturating_add(2);
    head(out, 1, inner.saturating_add(2));
    head(out, 3, inner);
    put_number(out, 5, u64::from(cols));
    put_number(out, 6, u64::from(rows));
}

/// The server's writing, and its reading of our diffs, for the fake server.
#[cfg(any(test, feature = "fake-server"))]
pub(crate) mod server {
    use super::*;

    pub(crate) fn put_part(out: &mut Vec<u8>, part: &Part<'_>) {
        match part {
            // The same shape as our keys.
            Part::Bytes(b) => put_keys(out, b, b""),
            Part::Size(c, r) => put_size(out, *c, *r),
            Part::EchoAck(n) => {
                let mut inner = Vec::new();
                put_number(&mut inner, 8, *n);
                let mut item = Vec::new();
                put_bytes(&mut item, 7, &inner);
                put_bytes(out, 1, &item);
            }
        }
    }

    /// What we typed: the same two shapes, so the same reader.
    pub(crate) fn input(diff: &[u8]) -> Result<Vec<Part<'_>>, Malformed> {
        Ok(Parts::check(diff)?.iter().collect())
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn an_instruction_there_and_back() {
        let i = Instruction {
            version: VERSION,
            from: 300,
            to: END,
            ack: 0,
            drop_before: 127,
            diff: b"diff",
        };
        let mut b = Vec::new();
        i.write(&mut b);
        assert_eq!(b, b"\x08\x02\x10\xac\x02\x18\xff\xff\xff\xff\xff\xff\xff\xff\xff\x01\x20\x00\x28\x7f\x32\x04diff");
        assert_eq!(Instruction::read(&b), Ok(i));
        // Padding and unknown fields of every kind.
        b.extend(b"\x3a\x03abc\x98\x06\x05\x99\x06\x01\x02\x03\x04\x05\x06\x07\x08\x9d\x06\x01\x02\x03\x04");
        assert_eq!(Instruction::read(&b), Ok(i));
    }

    #[test]
    fn broken_messages() {
        for bad in [
            &b"\x08"[..],
            b"\x32\x05diff",
            b"\x32\xff\xff\xff\xff\xff\xff\xff\xff\xff\x01x",
            b"\x08\xff\xff\xff\xff\xff\xff\xff\xff\xff\x02",
            b"\x08\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\x01",
            b"\x00\x01",
            b"\x0b",
            b"\x0a\x01\x02",
            b"\x30\x01",
            b"\x9d\x06\x01",
        ] {
            assert_eq!(Instruction::read(bad), Err(Malformed), "{bad:x?}");
        }
    }

    #[test]
    fn our_diffs_look_like_the_originals() {
        // The size item is the start of capture shell-new.
        let mut b = Vec::new();
        put_size(&mut b, 80, 12);
        assert_eq!(b, b"\x0a\x06\x1a\x04\x28\x50\x30\x0c");
        b.clear();
        put_keys(&mut b, b"ec", b"ho");
        assert_eq!(b, b"\x0a\x08\x12\x06\x22\x04echo");
        put_size(&mut b, 500, 200);
        let long = vec![b'x'; 40_000];
        put_keys(&mut b, &long, b"end");
        let parts: Vec<Part<'_>> = Parts::check(&b).unwrap().iter().collect();
        assert_eq!(parts[..2], [Part::Bytes(b"echo"), Part::Size(500, 200)]);
        assert!(matches!(parts[2], Part::Bytes(p) if p.len() == 40_003 && p.ends_with(b"xend")));
    }

    #[test]
    fn parts_of_a_screen_diff() {
        let mut b = Vec::new();
        server::put_part(&mut b, &Part::EchoAck(9));
        server::put_part(&mut b, &Part::Size(90, 10));
        server::put_part(&mut b, &Part::Bytes(b"\x1b[r"));
        // Unknown item, unknown outer field.
        b.extend(b"\x0a\x02\x48\x01\x10\x07");
        let parts: Vec<Part<'_>> = Parts::check(&b).unwrap().iter().collect();
        assert_eq!(
            parts,
            [Part::EchoAck(9), Part::Size(90, 10), Part::Bytes(b"\x1b[r")]
        );
        for bad in [
            &b"\x08\x01"[..],
            b"\x0a\x04\x1a\x02\x28\x50",
            b"\x0a\x06\x1a\x04\x28\x00\x30\x0c",
            b"\x0a\x08\x1a\x06\x28\x80\x80\x04\x30\x0c",
            b"\x0a\x04\x12\x03\x22\x01a",
            b"\x0a\x02\x10\x01",
        ] {
            assert!(Parts::check(bad).is_err(), "{bad:x?}");
        }
        let many: Vec<u8> = b"\x0a\x00".repeat(MAX_PARTS);
        assert!(Parts::check(&many).is_ok());
        assert!(Parts::check(&[&many[..], b"\x0a\x00"].concat()).is_err());
    }
}
