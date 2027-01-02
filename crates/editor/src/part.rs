//! A file that is too big to edit, a part at a time, only to be looked at. Which bytes to ask for and what is shown of
//! them; reading them is the caller's.

use crate::encoding::{decode_part, mark};
use crate::{Buffer, Encoding, MAX_LINE, Refused, encoding};

/// So many bytes are asked for at once.
pub const PART: usize = 1 << 20;

/// Which part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    /// Starts here; a line starts here too.
    From(u64),
    /// Ends here.
    Before(u64),
    /// Around here, from the next start of a line.
    Near(u64),
}

/// Bytes to read: from where, and how many.
pub fn ask(which: Which, size: u64, as_: Encoding) -> (u64, usize) {
    let part = PART as u64;
    let from = match which {
        Which::From(at) => at.min(size),
        Which::Before(at) => at.min(size).saturating_sub(part),
        // The end of the file is a whole part, not its last byte.
        Which::Near(at) => at.min(size.saturating_sub(part)),
    };
    // A character of UTF-16 starts at an even byte.
    let from = if wide(as_) { from & !1 } else { from };
    let end = match which {
        Which::Before(at) => at.min(size),
        _ => size.min(from + part),
    };
    (from, (end - from) as usize)
}

fn wide(as_: Encoding) -> bool {
    matches!(as_, Encoding::Utf16Le | Encoding::Utf16Be)
}

/// How a file is encoded, by its first part.
pub fn encoding_of(first: &[u8], whole: bool) -> Result<Encoding, Refused> {
    let mut data = first;
    if !whole {
        let odd = matches!(first, [0xff, 0xfe, ..] | [0xfe, 0xff, ..]) && first.len() % 2 == 1;
        data = &first[..first.len() - usize::from(odd)];
        // The last character may be cut.
        if let Err(e) = std::str::from_utf8(data)
            && e.error_len().is_none()
        {
            data = &data[..e.valid_up_to()];
        }
        if odd || matches!(first, [0xff, 0xfe, ..] | [0xfe, 0xff, ..]) {
            // Half of a pair at the end is no error either.
            return match encoding::decode(data)
                .or_else(|_| encoding::decode(&data[..data.len() - 2]))
            {
                Ok((_, e)) => Ok(e),
                Err(why) => Err(why),
            };
        }
    }
    encoding::decode(data).map(|(_, e)| e)
}

/// The end of the last line in `data`.
fn last_end(data: &[u8], as_: Encoding) -> Option<usize> {
    ends(data, as_).next_back()
}

fn ends(data: &[u8], as_: Encoding) -> Box<dyn DoubleEndedIterator<Item = usize> + '_> {
    let line = match as_ {
        Encoding::Utf16Le => [b'\n', 0],
        Encoding::Utf16Be => [0, b'\n'],
        _ => {
            return Box::new(
                (data.iter().enumerate())
                    .filter(|(_, b)| **b == b'\n')
                    .map(|(i, _)| i + 1),
            );
        }
    };
    let (pairs, _) = data.as_chunks::<2>();
    Box::new(
        (pairs.iter().enumerate())
            .filter(move |(_, p)| **p == line)
            .map(|(i, _)| i * 2 + 2),
    )
}

/// A part of a file as it is shown.
pub struct Part {
    pub text: Buffer,
    /// Its bytes in the file.
    pub from: u64,
    pub to: u64,
    /// The file's.
    pub size: u64,
}

impl Part {
    /// `data` is what was read from `from` on, as [`ask`] said for `which`.
    pub fn new(which: Which, from: u64, data: &[u8], size: u64, as_: Encoding) -> Part {
        let end = from + data.len() as u64;
        let size = size.max(end);
        let (mut a, mut b) = (0, data.len());
        // A line that started before this part belongs to the one before.
        if from > 0 && !matches!(which, Which::From(_)) {
            a = ends(data, as_).next().filter(|a| *a < b).unwrap_or(0);
        }
        // And one that goes on after it to the next.
        if end < size && !matches!(which, Which::Before(_)) {
            b = last_end(data, as_).filter(|b| *b > a).unwrap_or(b);
        }
        if a == 0 && from > 0 && as_ == Encoding::Utf8 {
            // In the middle of a line: at least not in the middle of a character.
            a = data
                .iter()
                .take(3)
                .take_while(|b| **b & 0xc0 == 0x80)
                .count();
        }
        if b == data.len() && end < size {
            b -= cut_character(&data[a..b], as_);
        }
        let mut shown = &data[a..b];
        if from == 0 {
            shown = shown.strip_prefix(mark(as_)).unwrap_or(shown);
        }
        Part {
            text: Buffer::view(&fold(decode_part(shown, as_)), as_),
            from: from + a as u64,
            to: from + b as u64,
            size,
        }
    }

    pub fn is_first(&self) -> bool {
        self.from == 0
    }

    pub fn is_last(&self) -> bool {
        self.to >= self.size
    }
}

/// The bytes of a character at the end that isn't whole.
fn cut_character(data: &[u8], as_: Encoding) -> usize {
    match as_ {
        Encoding::Utf8 | Encoding::Utf8Mark | Encoding::Utf8Broken => {
            let tail = &data[data.len().saturating_sub(4)..];
            (1..=tail.len())
                .find(|n| tail[tail.len() - n] & 0xc0 != 0x80)
                .filter(|n| {
                    let need = match tail[tail.len() - n] {
                        0xc2..=0xdf => 2,
                        0xe0..=0xef => 3,
                        0xf0..=0xf4 => 4,
                        _ => 1,
                    };
                    *n < need
                })
                .unwrap_or(0)
        }
        _ if wide(as_) => data.len() % 2,
        _ => 0,
    }
}

/// Lines longer than what is drawn go on in the next one.
fn fold(text: String) -> String {
    if text.split('\n').all(|l| l.len() <= MAX_LINE) {
        return text;
    }
    let mut out = String::with_capacity(text.len() + text.len() / MAX_LINE + 1);
    let mut rest = text.as_str();
    loop {
        let line = rest.find('\n').unwrap_or(rest.len());
        if line <= MAX_LINE {
            let Some((l, more)) = rest.split_once('\n') else {
                out.push_str(rest);
                return out;
            };
            out.push_str(l);
            out.push('\n');
            rest = more;
        } else {
            let mut at = MAX_LINE;
            while !rest.is_char_boundary(at) {
                at -= 1;
            }
            out.push_str(&rest[..at]);
            out.push('\n');
            rest = &rest[at..];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(file: &[u8], which: Which, as_: Encoding) -> Part {
        let (from, n) = ask(which, file.len() as u64, as_);
        let data = &file[from as usize..from as usize + n];
        Part::new(which, from, data, file.len() as u64, as_)
    }

    fn text(p: &Part) -> String {
        (0..p.text.lines())
            .map(|l| p.text.line(l))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn log(lines: usize) -> String {
        (0..lines)
            .map(|i| format!("{i:08} \u{17e}lu\u{165}ou\u{10d}k\u{fd} k\u{16f}\u{148}\n"))
            .collect()
    }

    #[test]
    fn parts_follow_each_other_without_a_gap_both_ways() {
        let file = log(100_000);
        for as_ in [Encoding::Utf8, Encoding::Utf16Le] {
            let mut bytes = Vec::new();
            encoding::encode(&file, as_, &mut bytes).expect("fits");
            let (mut at, mut all, mut parts) = (0, String::new(), Vec::new());
            while at < bytes.len() as u64 {
                let p = read(&bytes, Which::From(at), as_);
                assert_eq!(p.from, at);
                assert!(p.to > p.from && p.to - p.from <= PART as u64);
                all.push_str(&text(&p));
                at = p.to;
                parts.push(p);
            }
            assert!(all == file, "the same text");
            assert!(parts[0].is_first() && parts.last().is_some_and(Part::is_last));
            while at > 0 {
                let p = read(&bytes, Which::Before(at), as_);
                assert!(p.to == at && p.from < at);
                assert!(text(&p).starts_with('0'), "a whole line");
                at = p.from;
            }
            let p = read(&bytes, Which::Near(1_500_001), as_);
            assert!(p.from > 1_500_000 && text(&p).starts_with('0'));
            assert!(read(&bytes, Which::Near(u64::MAX), as_).is_last());
        }
    }

    #[test]
    fn a_line_without_end_is_shown_in_pieces() {
        let file = "\u{20ac}".repeat(PART);
        let mut at = 0;
        let mut n = 0;
        while at < file.len() as u64 {
            let p = read(file.as_bytes(), Which::From(at), Encoding::Utf8);
            assert!((0..p.text.lines()).all(|l| p.text.line(l).len() <= MAX_LINE));
            let t = text(&p);
            assert!(!t.contains('\u{fffd}'), "no cut character");
            n += t.chars().filter(|c| *c == '\u{20ac}').count();
            at = p.to;
        }
        assert_eq!(n, PART);
        let p = read(file.as_bytes(), Which::Near(1_000_000), Encoding::Utf8);
        assert!(!text(&p).contains('\u{fffd}'));
    }

    #[test]
    fn the_first_part_says_the_encoding() {
        let mut first = "\u{17e}".repeat(1000).into_bytes();
        first.pop();
        assert_eq!(encoding_of(&first, false), Ok(Encoding::Utf8));
        assert_eq!(encoding_of(&first, true), Ok(Encoding::Utf8Broken));
        assert_eq!(encoding_of(b"\xff\xfea\0b", false), Ok(Encoding::Utf16Le));
        assert_eq!(encoding_of(b"a\0b", false), Err(Refused::NotText));
        assert_eq!(encoding_of(b"\xff\xfe", false), Ok(Encoding::Utf16Le));
    }
}
