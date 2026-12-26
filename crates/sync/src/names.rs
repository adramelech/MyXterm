//! Names: compared the way a person confuses them, and shown so that nothing hides in them.

use unicode_normalization::UnicodeNormalization as _;

/// Letters that look like another one in the usual fonts, after lower case.
fn look_alike(c: char) -> char {
    match c {
        '0' | 'о' | 'ο' | 'օ' => 'o',
        '1' | 'i' | 'і' | 'ι' | 'ı' | '|' | 'ӏ' => 'l',
        'а' | 'α' => 'a',
        'в' => 'b',
        'с' | 'ϲ' => 'c',
        'ԁ' => 'd',
        'е' | 'ё' => 'e',
        'һ' | 'н' => 'h',
        'ј' => 'j',
        'к' | 'κ' => 'k',
        'м' => 'm',
        'р' | 'ρ' => 'p',
        'ѕ' => 's',
        'т' | 'τ' => 't',
        'υ' => 'u',
        'ν' => 'v',
        'х' | 'χ' => 'x',
        'у' | 'γ' => 'y',
        '_' | '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
        c => c,
    }
}

/// Two names with the same `fold` are easily taken for each other (review M6). Never shown, only compared.
pub fn fold(name: &str) -> String {
    let s: String = name
        .nfkc()
        .flat_map(char::to_lowercase)
        .filter(|c| !c.is_whitespace() && !c.is_control() && !hidden(*c))
        .map(look_alike)
        .collect();
    s.replace("rn", "m")
}

/// Drawn as nothing, or changes the direction of what follows.
pub fn hidden(c: char) -> bool {
    myxterm_sessions::web::invisible(c)
}

/// Characters that make a line read in another order than it is stored.
pub fn turns(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// `text` for a list row: what is invisible or changes the direction is written out, at most `max` characters.
pub fn plain(text: &str, max: usize) -> String {
    let mut out = String::new();
    for (n, c) in text.chars().enumerate() {
        if n == max {
            out.push('\u{2026}');
            break;
        }
        match c {
            '\n' => out.push('\u{21b5}'),
            '\u{FE0F}' => out.push(c),
            c if c.is_control() || hidden(c) => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_look_alike_are_the_same() {
        for (a, b) in [
            ("db-prod2", "DB_Prod2"),
            ("db-prod2", "db\u{2011}prod2"),
            ("web01", "webOl"),
            ("server", "ѕеrver"),
            ("modem", "modern"),
            ("core sw", "coresw\u{200b}"),
            ("ｗｅｂ", "web"),
        ] {
            assert_eq!(fold(a), fold(b), "{a} {b}");
        }
        for (a, b) in [
            ("db-prod2", "db-prod3"),
            ("web01", "web02"),
            ("db-test", "db-prod"),
        ] {
            assert_ne!(fold(a), fold(b), "{a} {b}");
        }
    }

    #[test]
    fn nothing_hides_in_a_row() {
        assert_eq!(plain("a\u{202e}b\u{7}", 80), "a\\u{202e}b\\u{7}");
        assert_eq!(plain("one\ntwo", 80), "one\u{21b5}two");
        assert_eq!(plain("abcdef", 3), "abc\u{2026}");
    }
}
