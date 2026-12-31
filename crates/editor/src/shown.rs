//! A line as it is drawn: tabs as spaces up to the next stop, control and hidden characters as signs.

use crate::encoding::raw_byte;
use std::ops::Range;
use unicode_width::UnicodeWidthChar;

/// Columns from one tab stop to the next.
const TAB: usize = 8;

/// A character that is drawn as something else: its bytes in the line, and those in the drawn text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sign {
    line: Range<usize>,
    text: Range<usize>,
}

/// The drawn text of a line, and which byte of it stands for which byte of the line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Shown {
    pub text: String,
    signs: Vec<Sign>,
}

/// Direction and invisible characters that make a text look like another one.
fn is_hidden(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}' | '\u{61c}' | '\u{ad}'
        | '\u{180e}' | '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
        || raw_byte(c).is_some()
}

impl Shown {
    pub fn of(line: &str) -> Shown {
        if !(line.chars()).any(|c| c.is_control() || is_hidden(c)) {
            return Shown {
                text: line.to_owned(),
                signs: Vec::new(),
            };
        }
        let mut s = Shown {
            text: String::with_capacity(line.len() + 16),
            signs: Vec::new(),
        };
        let mut column = 0;
        for (at, c) in line.char_indices() {
            let from = s.text.len();
            match c {
                '\t' => {
                    let n = TAB - column % TAB;
                    s.text.extend(std::iter::repeat_n(' ', n));
                    column += n;
                }
                '\0'..='\u{1f}' => {
                    s.text
                        .push(char::from_u32(0x2400 + u32::from(c)).unwrap_or('\u{fffd}'));
                    column += 1;
                }
                '\u{7f}' => {
                    s.text.push('\u{2421}');
                    column += 1;
                }
                c if c.is_control() || is_hidden(c) => {
                    let code = match raw_byte(c) {
                        Some(b) => format!("<{b:02X}>"),
                        None => format!("<U+{:04X}>", u32::from(c)),
                    };
                    s.text.push_str(&code);
                    column += code.len();
                }
                c => {
                    s.text.push(c);
                    column += c.width().unwrap_or(0);
                    continue;
                }
            }
            s.signs.push(Sign {
                line: at..at + c.len_utf8(),
                text: from..s.text.len(),
            });
        }
        s
    }

    /// The place in `text` for byte `at` of the line.
    pub fn from_line(&self, at: usize) -> usize {
        let i = self.signs.partition_point(|s| s.line.end <= at);
        match i.checked_sub(1).map(|i| &self.signs[i]) {
            Some(s) => s.text.end + (at - s.line.end),
            None => at,
        }
    }

    /// The byte of the line that is drawn at byte `at` of `text`; inside a sign its nearer edge.
    pub fn to_line(&self, at: usize) -> usize {
        let i = self.signs.partition_point(|s| s.text.end <= at);
        if let Some(s) = self.signs.get(i).filter(|s| s.text.start < at) {
            return if at - s.text.start < s.text.end - at {
                s.line.start
            } else {
                s.line.end
            };
        }
        match i.checked_sub(1).map(|i| &self.signs[i]) {
            Some(s) => s.line.end + (at - s.text.end),
            None => at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_and_signs_map_both_ways() {
        let line = "a\tж\u{1b}[0m\u{202e}x";
        let s = Shown::of(line);
        assert_eq!(s.text, "a       ж\u{241b}[0m<U+202E>x");
        for (at, _) in line.char_indices().chain([(line.len(), ' ')]) {
            assert_eq!(s.to_line(s.from_line(at)), at, "{at}");
        }
        // Clicked into the tab: the nearer side.
        assert_eq!((s.to_line(2), s.to_line(7)), (1, 2));
        let plain = Shown::of("plain ж");
        assert_eq!((plain.from_line(8), plain.to_line(8)), (8, 8));
        // Stops count cells, not bytes: a wide character has two.
        assert_eq!(Shown::of("漢\tx").text, "漢      x");
        // A byte that is no character, and one that nobody would see.
        assert_eq!(
            Shown::of("a\u{f7ff}\u{e0041}\u{2028}").text,
            "a<FF><U+E0041><U+2028>"
        );
    }
}
