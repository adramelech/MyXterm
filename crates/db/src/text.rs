//! Text of the server on the screen: control characters and marks that turn the reading direction are made visible.

/// The most that is shown of one line of the server (names, errors, notices).
pub const LINE: usize = 8 * 1024;

fn turns(c: char) -> bool {
    matches!(c as u32,
        0x061C | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0xE0000..=0xE007F)
}

/// One line for the screen, at most `max` bytes of it.
pub fn shown_up_to(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max));
    for c in s.chars() {
        if out.len() >= max {
            out.push('…');
            break;
        }
        match c {
            '\u{7f}' => out.push('\u{2421}'),
            // The pictures of the control characters stand in the same order.
            c if (c as u32) < 0x20 => {
                out.push(char::from_u32(0x2400 + c as u32).unwrap_or('\u{fffd}'))
            }
            c if c.is_control() || turns(c) => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn shown(s: &str) -> String {
    shown_up_to(s, LINE)
}

/// An SQLSTATE for a log: five letters or digits, or nothing.
pub fn code(s: &str) -> &str {
    if s.len() == 5 && s.bytes().all(|b| b.is_ascii_alphanumeric()) {
        s
    } else {
        "?"
    }
}

/// The first `max` bytes, not in the middle of a character.
pub fn head(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut n = max;
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_cannot_be_seen_is_shown() {
        assert_eq!(shown("a\tb\r\n\u{1b}[31m\u{7f}"), "a␉b␍␊␛[31m␡");
        assert_eq!(shown("ab\u{202e}cd\u{200b}"), "ab\\u{202e}cd\\u{200b}");
        assert_eq!(shown("\u{85}\u{e0041}"), "\\u{85}\\u{e0041}");
        assert_eq!(shown("Привет, 世界 é"), "Привет, 世界 é");
        assert_eq!(shown_up_to("aaaaaaaa", 3), "aaa…");
    }

    #[test]
    fn a_cut_keeps_characters_whole() {
        assert_eq!(head("жжж", 3), "ж");
        assert_eq!(head("abc", 3), "abc");
        assert_eq!(head("世", 1), "");
    }

    #[test]
    fn only_a_real_code_gets_into_a_log() {
        assert_eq!(code("57014"), "57014");
        assert_eq!(code("secret"), "?");
        assert_eq!(code("a b c"), "?");
    }
}
