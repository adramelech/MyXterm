//! The systems' numbers for keys, by the names GPUI uses. The characters are those of the US keyboard: the OS modules
//! ask the current layout first and fall back to these.
#![cfg_attr(not(test), allow(dead_code))]

/// macOS virtual key codes (`Events.h`, `kVK_…`), which name positions on the keyboard.
pub(crate) fn mac(key: &str) -> Option<u32> {
    Some(match key {
        "enter" => 36,
        "tab" => 48,
        "space" => 49,
        "backspace" => 51,
        "escape" => 53,
        "insert" => 114,
        "home" => 115,
        "pageup" => 116,
        "delete" => 117,
        "end" => 119,
        "pagedown" => 121,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        "f1" => 122,
        "f2" => 120,
        "f3" => 99,
        "f4" => 118,
        "f5" => 96,
        "f6" => 97,
        "f7" => 98,
        "f8" => 100,
        "f9" => 101,
        "f10" => 109,
        "f11" => 103,
        "f12" => 111,
        "f13" => 105,
        "f14" => 107,
        "f15" => 113,
        "f16" => 106,
        "f17" => 64,
        "f18" => 79,
        "f19" => 80,
        "f20" => 90,
        _ => return mac_us(single(key)?),
    })
}

/// The position of a character on the US keyboard.
fn mac_us(c: char) -> Option<u32> {
    // In the order of the codes, from 0; a space marks a code that is no character here.
    const FIRST: &str = "asdfghzxcv bqweryt123465=97-80]ou[ip lj'k;\\,/nm.  `";
    let at = FIRST.chars().position(|k| k == c && c != ' ')?;
    u32::try_from(at).ok()
}

/// Windows virtual key codes (`winuser.h`, `VK_…`).
pub(crate) fn windows(key: &str) -> Option<u32> {
    if let Some(n) = function(key) {
        return Some(0x6F + n);
    }
    Some(match key {
        "backspace" => 0x08,
        "tab" => 0x09,
        "enter" => 0x0D,
        "escape" => 0x1B,
        "space" => 0x20,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "insert" => 0x2D,
        "delete" => 0x2E,
        "menu" => 0x5D,
        _ => match single(key)? {
            c @ ('a'..='z' | '0'..='9') => u32::from(c.to_ascii_uppercase()),
            ';' => 0xBA,
            '=' | '+' => 0xBB,
            ',' => 0xBC,
            '-' => 0xBD,
            '.' => 0xBE,
            '/' => 0xBF,
            '`' => 0xC0,
            '[' => 0xDB,
            '\\' => 0xDC,
            ']' => 0xDD,
            '\'' => 0xDE,
            _ => return None,
        },
    })
}

/// X11 keysyms (`keysymdef.h`).
pub(crate) fn keysym(key: &str) -> Option<u32> {
    if let Some(n) = function(key) {
        return Some(0xFFBD + n);
    }
    Some(match key {
        "backspace" => 0xFF08,
        "tab" => 0xFF09,
        "enter" => 0xFF0D,
        "escape" => 0xFF1B,
        "home" => 0xFF50,
        "left" => 0xFF51,
        "up" => 0xFF52,
        "right" => 0xFF53,
        "down" => 0xFF54,
        "pageup" => 0xFF55,
        "pagedown" => 0xFF56,
        "end" => 0xFF57,
        "insert" => 0xFF63,
        "menu" => 0xFF67,
        "delete" => 0xFFFF,
        "space" => 0x20,
        _ => match u32::from(single(key)?) {
            // Latin-1 characters are their own keysym, every other one is its code point with a mark.
            c @ (0x21..=0x7E | 0xA1..=0xFF) => c,
            c => 0x0100_0000 | c,
        },
    })
}

/// The key code that gives `sym`, in a keyboard map of `per` keysyms a code: as the first symbol of any code, else as
/// another one (a second layout, or Shift).
pub(crate) fn keycode(sym: u32, first: u8, per: usize, syms: &[u32]) -> Option<u8> {
    if per == 0 {
        return None;
    }
    let at = |column: usize| (syms.chunks(per)).position(|k| k.get(column) == Some(&sym));
    let i = (0..per).find_map(at)?;
    first.checked_add(u8::try_from(i).ok()?)
}

fn function(key: &str) -> Option<u32> {
    let n = key.strip_prefix('f')?.parse().ok()?;
    (1..=24).contains(&n).then_some(n)
}

fn single(key: &str) -> Option<char> {
    let mut c = key.chars();
    c.next().filter(|_| c.next().is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against `kVK_ANSI_…` of `Events.h`.
    #[test]
    fn mac_codes_of_the_us_keyboard() {
        for (key, code) in [
            ("a", 0x00),
            ("s", 0x01),
            ("v", 0x09),
            ("b", 0x0B),
            ("q", 0x0C),
            ("e", 0x0E),
            ("y", 0x10),
            ("t", 0x11),
            ("1", 0x12),
            ("4", 0x15),
            ("6", 0x16),
            ("5", 0x17),
            ("=", 0x18),
            ("9", 0x19),
            ("7", 0x1A),
            ("-", 0x1B),
            ("8", 0x1C),
            ("0", 0x1D),
            ("]", 0x1E),
            ("o", 0x1F),
            ("u", 0x20),
            ("[", 0x21),
            ("i", 0x22),
            ("p", 0x23),
            ("l", 0x25),
            ("j", 0x26),
            ("'", 0x27),
            ("k", 0x28),
            (";", 0x29),
            ("\\", 0x2A),
            (",", 0x2B),
            ("/", 0x2C),
            ("n", 0x2D),
            ("m", 0x2E),
            (".", 0x2F),
            ("`", 0x32),
            ("space", 0x31),
            ("f12", 0x6F),
        ] {
            assert_eq!(mac(key), Some(code), "{key}");
        }
        assert_eq!(mac("ж"), None);
        assert_eq!(mac(" "), None);
    }

    #[test]
    fn windows_codes_and_keysyms() {
        assert_eq!(windows("f1"), Some(0x70));
        assert_eq!(windows("f12"), Some(0x7B));
        assert_eq!(windows("a"), Some(0x41));
        assert_eq!(windows("7"), Some(0x37));
        assert_eq!(windows("`"), Some(0xC0));
        assert_eq!(windows("ж"), None);
        assert_eq!(keysym("f1"), Some(0xFFBE));
        assert_eq!(keysym("f12"), Some(0xFFC9));
        assert_eq!(keysym("`"), Some(0x60));
        assert_eq!(keysym("ж"), Some(0x0100_0436));
    }

    /// With a Cyrillic layout first, the Latin letter is the third symbol of its key.
    #[test]
    fn a_key_is_found_in_a_second_layout() {
        let syms = [
            0x06C1, 0x06E1, 0x61, 0x41, // а А a A
            0x60, 0x7E, 0x06D1, 0x06F1, // ` ~ ё Ё
            0x7E, 0x60, 0, 0,
        ];
        assert_eq!(keycode(0x61, 38, 4, &syms), Some(38));
        assert_eq!(keycode(0x60, 38, 4, &syms), Some(39), "a first symbol wins");
        assert_eq!(keycode(0x7A, 38, 4, &syms), None);
        assert_eq!(keycode(0x61, 38, 0, &syms), None);
    }
}
