use std::borrow::Cow;

/// Signs of one line that are shown; the rest is counted. Drawing a line has to stay cheap.
pub const MAX_SHOWN: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16,
    /// Not UTF-8 everywhere: what isn't is shown as U+FFFD.
    Damaged,
}

/// A text and where its lines are.
pub struct Text {
    whole: String,
    /// Start of each line.
    starts: Vec<usize>,
    encoding: Encoding,
}

impl Text {
    /// `None`: this isn't text.
    pub(crate) fn decode(data: &[u8], complete: bool) -> Option<Text> {
        let (big, rest) = match data {
            [0xff, 0xfe, rest @ ..] => (false, rest),
            [0xfe, 0xff, rest @ ..] => (true, rest),
            _ => return Text::utf8(data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data), complete),
        };
        let units = rest.as_chunks::<2>().0.iter().map(|&b| {
            if big {
                u16::from_be_bytes(b)
            } else {
                u16::from_le_bytes(b)
            }
        });
        let whole: String = char::decode_utf16(units)
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect();
        (!whole.contains('\0')).then(|| Text::of(whole, Encoding::Utf16))
    }

    fn utf8(mut data: &[u8], complete: bool) -> Option<Text> {
        if data.contains(&0) {
            return None;
        }
        // A character cut by the end of what was read isn't damage.
        if !complete
            && let Err(e) = std::str::from_utf8(data)
            && e.error_len().is_none()
        {
            data = &data[..e.valid_up_to()];
        }
        let whole = String::from_utf8_lossy(data);
        let encoding = match whole {
            Cow::Borrowed(_) => Encoding::Utf8,
            Cow::Owned(_) => Encoding::Damaged,
        };
        // Compressed or encrypted data rarely has no zero byte, but it is full of these.
        let odd = (whole.chars().take(4096))
            .filter(|c| *c == char::REPLACEMENT_CHARACTER || is_odd_control(*c))
            .count();
        let of = whole.chars().take(4096).count();
        (odd * 10 <= of).then(|| Text::of(whole.into_owned(), encoding))
    }

    pub(crate) fn of(whole: String, encoding: Encoding) -> Text {
        let mut starts = vec![0];
        starts.extend(whole.match_indices('\n').map(|(i, _)| i + 1));
        // A line feed at the end closes the last line, it doesn't start another.
        if whole.ends_with('\n') {
            starts.pop();
        }
        Text {
            whole,
            starts,
            encoding,
        }
    }

    pub fn whole(&self) -> &str {
        &self.whole
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    pub(crate) fn first_sign(&self) -> Option<char> {
        self.whole.trim_start().chars().next()
    }

    pub fn lines(&self) -> usize {
        self.starts.len()
    }

    /// The line's text without its end; empty past the last line.
    pub fn raw(&self, line: usize) -> &str {
        let Some(&start) = self.starts.get(line) else {
            return "";
        };
        let end = self
            .starts
            .get(line + 1)
            .copied()
            .unwrap_or(self.whole.len());
        let l = &self.whole[start..end];
        let l = l.strip_suffix('\n').unwrap_or(l);
        l.strip_suffix('\r').unwrap_or(l)
    }

    /// The line as it is drawn, and how many more signs it has.
    pub fn line(&self, line: usize) -> (String, usize) {
        shown(self.raw(line), MAX_SHOWN)
    }

    /// Lines `from..=to`, as they are in the file.
    pub fn copy(&self, from: usize, to: usize) -> String {
        (from..=to.min(self.lines().saturating_sub(1)))
            .map(|l| self.raw(l))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The first line at or after `from` (going round) that has `what`, whatever the case.
    pub fn find(&self, what: &str, from: usize, back: bool) -> Option<usize> {
        let what = what.to_lowercase();
        if what.is_empty() {
            return None;
        }
        let n = self.lines();
        (0..n)
            .map(|i| {
                if back {
                    (from + n - i) % n
                } else {
                    (from + i) % n
                }
            })
            .find(|&l| self.raw(l).to_lowercase().contains(&what))
    }
}

fn is_odd_control(c: char) -> bool {
    c.is_control() && !matches!(c, '\t' | '\n' | '\r' | '\u{1b}' | '\u{c}' | '\u{8}')
}

/// Direction and invisible characters that make a text look like another one.
fn is_hidden(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}' | '\u{61c}')
}

/// `raw` with tabs as spaces and control characters as signs, at most `max` signs, and how many are left out.
pub(crate) fn shown(raw: &str, max: usize) -> (String, usize) {
    let mut out = String::with_capacity(raw.len().min(max) + 8);
    let mut n = 0;
    let mut chars = raw.chars();
    for c in chars.by_ref() {
        match c {
            '\t' => {
                let w = 8 - n % 8;
                out.extend(std::iter::repeat_n(' ', w));
                n += w - 1;
            }
            '\0'..='\u{1f}' => out.push(char::from_u32(0x2400 + c as u32).unwrap_or('\u{fffd}')),
            '\u{7f}' => out.push('\u{2421}'),
            c if c.is_control() || is_hidden(c) => {
                let code = format!("<U+{:04X}>", c as u32);
                n += code.len() - 1;
                out.push_str(&code);
            }
            c => out.push(c),
        }
        n += 1;
        if n >= max {
            break;
        }
    }
    (out, chars.count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_end_at_line_feeds_and_the_last_needs_none() {
        let t = Text::decode(b"one\r\ntwo\n\nfour", true).expect("text");
        assert_eq!(t.lines(), 4);
        assert_eq!(
            [t.raw(0), t.raw(1), t.raw(2), t.raw(3), t.raw(9)],
            ["one", "two", "", "four", ""]
        );
        assert_eq!(Text::decode(b"one\n", true).expect("text").lines(), 1);
        assert_eq!(t.copy(1, 50), "two\n\nfour");
    }

    #[test]
    fn hidden_characters_are_shown() {
        let (s, more) = shown("a\tb\u{1b}[31m\u{202e}x\u{7f}", 100);
        assert_eq!((s.as_str(), more), ("a       b␛[31m<U+202E>x␡", 0));
        let (s, more) = shown(&"é".repeat(50), 20);
        assert_eq!((s.chars().count(), more), (20, 30));
    }

    #[test]
    fn encodings_are_told_apart() {
        let kind =
            |b: &[u8], whole| Text::decode(b, whole).map(|t| (t.encoding(), t.whole().to_owned()));
        assert_eq!(
            kind(b"\xef\xbb\xbfhi", true),
            Some((Encoding::Utf8, "hi".into()))
        );
        assert_eq!(
            kind(b"\xff\xfeh\0i\0", true),
            Some((Encoding::Utf16, "hi".into()))
        );
        assert_eq!(
            kind(b"\xfe\xff\0h\0i", true),
            Some((Encoding::Utf16, "hi".into()))
        );
        let latin = b"Gr\xfc\xdfe aus dem alten Verzeichnis";
        assert_eq!(kind(latin, true).map(|k| k.0), Some(Encoding::Damaged));
        // The last character was cut by the limit.
        assert_eq!(
            kind("aé".as_bytes().split_last().expect("bytes").1, false),
            Some((Encoding::Utf8, "a".into()))
        );
        assert_eq!(kind(b"a\0b", true), None);
        assert_eq!(kind(&[0x93, 0xb1, 0xfe, 0x81, 0xc7], true), None);
    }

    #[test]
    fn finding_goes_round_in_both_directions() {
        let t = Text::decode(b"Error a\nfine\nan ERROR\nfine", true).expect("text");
        assert_eq!(t.find("error", 1, false), Some(2));
        assert_eq!(t.find("error", 3, false), Some(0));
        assert_eq!(t.find("error", 1, true), Some(0));
        assert_eq!(t.find("nothing", 0, false), None);
        assert_eq!(t.find("", 0, false), None);
    }
}
