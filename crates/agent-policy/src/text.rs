//! Sanitising text that goes to an agent and to the agent tab (design 6.1, review R2-M7, R2-S4, R2-S5).
//!
//! Remote output, profile and folder names, the agent's `reason` and the self-reported client name are all shown in the
//! same sanitised form to the agent and to the human:
//! - invalid UTF-8 becomes U+FFFD and is counted;
//! - terminal escape sequences are removed: CSI, OSC, DCS, SOS, PM, APC (7-bit `ESC x` and 8-bit C1 introducers), and
//!   two-byte / intermediate `ESC` sequences. Removal is **bounded**: a sequence that is not terminated before the end
//!   of the line or within [`MAX_ESCAPE`] bytes is not removed; its introducer is shown escaped and the rest is text, so
//!   remote output cannot hide what follows it;
//! - CRLF becomes LF; a lone CR and every other C0 control except `\n` and `\t`, and DEL, are shown as `\x0d`;
//! - C1 controls, bidi controls, zero-width and other invisible characters ([`is_invisible`]) are shown as `\u{200b}`.
//!
//! Output can grow (one control byte becomes four characters), so callers cap the **sanitised** length, never the raw
//! one ([`sanitise_prefix`], [`sanitise_suffix`]).

use std::fmt::Write as _;

/// Longest escape sequence removed, in bytes from the introducer.
pub const MAX_ESCAPE: usize = 256;

/// Invisible or layout-changing characters a remote side could use to hide or reorder text. One table for every
/// agent surface (review R2-S5).
pub fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180E}'
        | '\u{200B}'..='\u{200F}'
        | '\u{2028}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}'
        | '\u{3164}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}'
        | '\u{FFF9}'..='\u{FFFB}'
        | '\u{1BCA0}'..='\u{1BCA3}'
        | '\u{E0000}'..='\u{E007F}')
}

/// One unit of input and what it becomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Piece<'a> {
    /// Removed (an escape sequence).
    Remove,
    /// Kept as is (a run of plain ASCII or one valid character).
    Text(&'a str),
    /// `\n` (also for CRLF).
    Newline,
    /// `\x..` for a C0 control or DEL.
    Byte(u8),
    /// `\u{..}` for a C1 control or an invisible character.
    Code(u32),
    /// U+FFFD for invalid UTF-8.
    Invalid,
}

impl Piece<'_> {
    fn len(self) -> usize {
        match self {
            Piece::Remove => 0,
            Piece::Text(s) => s.len(),
            Piece::Newline => 1,
            Piece::Byte(_) => 4,
            Piece::Code(c) => 4 + hex_digits(c),
            Piece::Invalid => '\u{FFFD}'.len_utf8(),
        }
    }

    fn push(self, out: &mut String) {
        match self {
            Piece::Remove => {}
            Piece::Text(s) => out.push_str(s),
            Piece::Newline => out.push('\n'),
            Piece::Byte(b) => {
                let _ = write!(out, "\\x{b:02x}");
            }
            Piece::Code(c) => {
                let _ = write!(out, "\\u{{{c:x}}}");
            }
            Piece::Invalid => out.push('\u{FFFD}'),
        }
    }
}

fn hex_digits(c: u32) -> usize {
    let mut n = 1;
    let mut v = c >> 4;
    while v != 0 {
        n += 1;
        v >>= 4;
    }
    n
}

/// Length of a CSI body starting at `i` (just after `ESC [` or U+009B): parameters and intermediates, then one final
/// byte. `None` if it is not terminated in bounds, on one line.
fn csi_len(raw: &[u8], i: usize, start: usize) -> Option<usize> {
    let end = raw.len().min(start + MAX_ESCAPE);
    let mut j = i;
    while j < end {
        match raw[j] {
            0x20..=0x3F => j += 1,
            0x40..=0x7E => return Some(j + 1 - start),
            _ => return None,
        }
    }
    None
}

/// Length of a control string (OSC, DCS, SOS, PM, APC) whose body starts at `i`: up to and including BEL, `ESC \` or
/// the 8-bit ST (UTF-8 `C2 9C`). `None` if not terminated in bounds or before a newline.
fn string_len(raw: &[u8], i: usize, start: usize) -> Option<usize> {
    let end = raw.len().min(start + MAX_ESCAPE);
    let mut j = i;
    while j < end {
        match raw[j] {
            0x07 => return Some(j + 1 - start),
            0x1B if raw.get(j + 1) == Some(&b'\\') && j + 2 <= end => {
                return Some(j + 2 - start);
            }
            0xC2 if raw.get(j + 1) == Some(&0x9C) && j + 2 <= end => {
                return Some(j + 2 - start);
            }
            b'\n' => return None,
            _ => j += 1,
        }
    }
    None
}

/// Decodes one UTF-8 character at `i`: `(char, len)`, or `None` if invalid (then one byte is consumed).
fn decode(raw: &[u8], i: usize) -> Option<(char, usize)> {
    let b = raw[i];
    let len = match b {
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => return None,
    };
    let bytes = raw.get(i..i + len)?;
    let s = std::str::from_utf8(bytes).ok()?;
    s.chars().next().map(|c| (c, len))
}

/// The next unit at `i`: how many raw bytes it covers and what it becomes.
fn next(raw: &[u8], i: usize) -> (usize, Piece<'_>) {
    let b = raw[i];
    match b {
        0x1B => {
            let Some(&n) = raw.get(i + 1) else {
                return (1, Piece::Byte(0x1B));
            };
            let len = match n {
                b'[' => csi_len(raw, i + 2, i),
                b']' | b'P' | b'X' | b'^' | b'_' => string_len(raw, i + 2, i),
                // ESC, intermediates (0x20–0x2F)*, final (0x30–0x7E): `ESC 7`, `ESC ( B`, `ESC =`.
                0x20..=0x7E => {
                    let end = raw.len().min(i + MAX_ESCAPE);
                    let mut j = i + 1;
                    while j < end && (0x20..=0x2F).contains(&raw[j]) {
                        j += 1;
                    }
                    (j < end && (0x30..=0x7E).contains(&raw[j])).then_some(j + 1 - i)
                }
                _ => None,
            };
            match len {
                Some(l) => (l, Piece::Remove),
                None => (1, Piece::Byte(0x1B)),
            }
        }
        b'\r' if raw.get(i + 1) == Some(&b'\n') => (2, Piece::Newline),
        b'\n' => (1, Piece::Newline),
        b'\t' => (
            1,
            Piece::Text(std::str::from_utf8(&raw[i..i + 1]).unwrap_or("\t")),
        ),
        0x00..=0x1F | 0x7F => (1, Piece::Byte(b)),
        0x20..=0x7E => {
            // A run of printable ASCII in one piece.
            let mut j = i + 1;
            while j < raw.len() && (0x20..=0x7E).contains(&raw[j]) {
                j += 1;
            }
            match std::str::from_utf8(&raw[i..j]) {
                Ok(s) => (j - i, Piece::Text(s)),
                Err(_) => (1, Piece::Invalid),
            }
        }
        _ => match decode(raw, i) {
            None => (1, Piece::Invalid),
            Some((c, len)) => {
                let cp = c as u32;
                if (0x80..=0x9F).contains(&cp) {
                    let body = match cp {
                        0x9B => csi_len(raw, i + len, i),
                        0x9D | 0x90 | 0x98 | 0x9E | 0x9F => string_len(raw, i + len, i),
                        _ => None,
                    };
                    match body {
                        Some(l) => (l, Piece::Remove),
                        None => (len, Piece::Code(cp)),
                    }
                } else if is_invisible(c) {
                    (len, Piece::Code(cp))
                } else {
                    (
                        len,
                        Piece::Text(std::str::from_utf8(&raw[i..i + len]).unwrap_or("\u{FFFD}")),
                    )
                }
            }
        },
    }
}

/// The result of sanitising part of a raw buffer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sanitised {
    pub text: String,
    /// Raw bytes this text stands for.
    pub raw_bytes: usize,
    /// Invalid UTF-8 sequences replaced.
    pub invalid: usize,
}

/// Sanitises all of `raw`.
pub fn sanitise(raw: &[u8]) -> Sanitised {
    sanitise_prefix(raw, usize::MAX)
}

/// Sanitises `raw` from the start until the text would exceed `max` bytes (whole units only, so never a split
/// character or a half escape).
pub fn sanitise_prefix(raw: &[u8], max: usize) -> Sanitised {
    let mut out = Sanitised::default();
    let mut i = 0;
    while i < raw.len() {
        let (n, p) = next(raw, i);
        if out.text.len() + p.len() > max {
            // A run of ASCII can be cut anywhere.
            if let Piece::Text(t) = p
                && t.is_ascii()
            {
                let room = max - out.text.len();
                out.text.push_str(&t[..room]);
                i += room;
            }
            break;
        }
        if p == Piece::Invalid {
            out.invalid += 1;
        }
        p.push(&mut out.text);
        i += n;
    }
    out.raw_bytes = i;
    out
}

/// Sanitised length of all of `raw[from..]`, without building it.
pub fn sanitised_len(raw: &[u8], from: usize) -> usize {
    let mut i = from;
    let mut len = 0usize;
    while i < raw.len() {
        let (n, p) = next(raw, i);
        len += p.len();
        i += n;
    }
    len
}

/// The last at most `max` bytes of sanitised text of `raw[from..]`, cut at a unit boundary. Units are always parsed
/// forward from `from`, so the result is exactly the tail of `sanitise(&raw[from..])`.
pub fn sanitise_suffix(raw: &[u8], from: usize, max: usize) -> Sanitised {
    let total = sanitised_len(raw, from);
    let mut skip = total.saturating_sub(max);
    let mut i = from;
    while skip > 0 && i < raw.len() {
        let (n, p) = next(raw, i);
        if let Piece::Text(t) = p
            && t.is_ascii()
            && skip < t.len()
        {
            i += skip;
            break;
        }
        skip = skip.saturating_sub(p.len());
        i += n;
    }
    // A unit longer than what was left to skip overshoots; the text is then a little shorter than `max`, never longer.
    sanitise_prefix(&raw[i..], max)
}

/// Sanitises a short user- or remote-influenced line (profile name, folder, reason, client name) and caps it at
/// `max_chars` characters. Newlines and tabs become spaces.
pub fn sanitise_line(s: &str, max_chars: usize) -> String {
    let t = sanitise(s.as_bytes()).text;
    t.chars()
        .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
        .take(max_chars)
        .collect()
}

/// Notes for agents as stored in a grant and served (Fable 3d-2 Q8): sanitised, newlines kept, tabs as spaces, at
/// most `max_chars`, trimmed.
pub fn sanitise_notes(s: &str, max_chars: usize) -> String {
    let t = sanitise(s.as_bytes()).text;
    let t: String = t
        .chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .take(max_chars)
        .collect();
    t.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_keep_newlines_and_lose_escapes() {
        assert_eq!(sanitise_notes(" a\tb\n\x1b[31mc ", 500), "a b\nc");
        assert_eq!(sanitise_notes(&"x".repeat(600), 500).chars().count(), 500);
    }

    fn s(raw: &[u8]) -> String {
        sanitise(raw).text
    }

    #[test]
    fn plain_text_and_newlines() {
        assert_eq!(s(b"hello\nworld\ttab"), "hello\nworld\ttab");
        assert_eq!(s(b"a\r\nb"), "a\nb");
        assert_eq!(s(b"a\rb"), "a\\x0db");
        assert_eq!(s("héllo ✓".as_bytes()), "héllo ✓");
    }

    #[test]
    fn escape_sequences_are_removed() {
        assert_eq!(s(b"\x1b[1;31mred\x1b[0m"), "red");
        assert_eq!(s(b"a\x1b]0;title\x07b"), "ab");
        assert_eq!(s(b"a\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\b"), "alinkb");
        assert_eq!(s(b"a\x1bPq#0;2;0;0;0\x1b\\b"), "ab");
        assert_eq!(s(b"a\x1b_apc\x1b\\b\x1bXsos\x1b\\c\x1b^pm\x1b\\d"), "abcd");
        assert_eq!(s(b"a\x1b(Bb\x1b7c\x1b=d"), "abcd");
        // 8-bit C1 introducers after UTF-8 decoding.
        assert_eq!(s("a\u{9b}31mb".as_bytes()), "ab");
        assert_eq!(s("a\u{9d}0;t\u{9c}b".as_bytes()), "ab");
        assert_eq!(s("a\u{90}dcs\u{9c}b".as_bytes()), "ab");
    }

    #[test]
    fn unterminated_strings_cannot_hide_the_rest() {
        assert_eq!(
            s(b"a\x1b]0;title\nsecret line"),
            "a\\x1b]0;title\nsecret line"
        );
        let mut long = b"a\x1b]".to_vec();
        long.extend(std::iter::repeat_n(b'x', 1000));
        long.extend(b"\x07visible");
        let out = s(&long);
        assert!(out.starts_with("a\\x1b]xxx"));
        assert!(out.ends_with("\\x07visible"));
        assert_eq!(s(b"\x1b"), "\\x1b");
        assert_eq!(s(b"\x1b[12"), "\\x1b[12");
    }

    #[test]
    fn controls_invisibles_and_invalid_utf8_are_visible() {
        assert_eq!(s(b"a\x01b\x7f"), "a\\x01b\\x7f");
        assert_eq!(
            s("a\u{202e}b\u{200b}c\u{e0041}".as_bytes()),
            "a\\u{202e}b\\u{200b}c\\u{e0041}"
        );
        assert_eq!(s("x\u{85}y".as_bytes()), "x\\u{85}y");
        let r = sanitise(b"a\xffb\xc3");
        assert_eq!(r.text, "a\u{FFFD}b\u{FFFD}");
        assert_eq!(r.invalid, 2);
    }

    #[test]
    fn prefix_and_suffix_respect_the_cap_on_unit_boundaries() {
        let raw = b"\x01\x01\x01abc";
        let p = sanitise_prefix(raw, 9);
        assert_eq!(p.text, "\\x01\\x01");
        assert_eq!(p.raw_bytes, 2);
        let t = sanitise_suffix(raw, 0, 7);
        assert_eq!(t.text, "\\x01abc");
        assert_eq!(t.raw_bytes, 4);
        let all = sanitise_suffix(raw, 0, 1000);
        assert_eq!(all.text, s(raw));
        // Multi-byte characters are never split.
        let e = "éééé".as_bytes();
        assert_eq!(sanitise_prefix(e, 5).text, "éé");
        assert_eq!(sanitise_suffix(e, 0, 5).text, "éé");
        assert_eq!(sanitised_len(e, 0), 8);
    }

    #[test]
    fn worst_case_growth_is_bounded_by_the_caller_cap() {
        let cap = 32 * 1024;
        for raw in [
            vec![0x01u8; 1 << 20],
            "\u{202e}".repeat(1 << 18).into_bytes(),
            vec![0xffu8; 1 << 20],
        ] {
            let p = sanitise_prefix(&raw, cap);
            assert!(p.text.len() <= cap);
            let t = sanitise_suffix(&raw, 0, cap);
            assert!(t.text.len() <= cap);
        }
    }

    #[test]
    fn ascii_runs_are_cut_exactly() {
        let raw = vec![b'x'; 1000];
        assert_eq!(sanitise_prefix(&raw, 491).text.len(), 491);
        assert_eq!(sanitise_prefix(&raw, 491).raw_bytes, 491);
        let t = sanitise_suffix(&raw, 0, 300);
        assert_eq!((t.text.len(), t.raw_bytes), (300, 300));
    }

    #[test]
    fn lines_are_single_line_and_capped() {
        assert_eq!(
            sanitise_line("web\n\u{202e}01\x1b[2J", 100),
            "web \\u{202e}01"
        );
        assert_eq!(sanitise_line("abcdef", 3), "abc");
    }
}
