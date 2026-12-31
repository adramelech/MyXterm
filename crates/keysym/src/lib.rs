//! X11 key symbols ("keysyms"), the names VNC gives to keys: from a character and back.
//!
//! Letters outside Latin-1 have two symbols, an old one of their alphabet (keysymdef.h) and the Unicode one. Programs
//! send either, so [`to_char`] knows both. A symbol that is no character (Enter, arrows, Shift) is one of [`named`].

#![forbid(unsafe_code)]

mod old;

pub use old::OLD;

/// Unicode symbols: this plus the code point.
pub const UNICODE: u32 = 0x0100_0000;

/// The symbol for a character: Latin-1 as itself, a letter with a symbol of its own as that, anything else as a
/// Unicode symbol. `None` for control characters.
pub fn from_char(ch: char) -> Option<u32> {
    if ch.is_control() {
        return None;
    }
    let cp = u32::from(ch);
    if cp < 0x100 {
        return Some(cp);
    }
    Some(match OLD.binary_search_by_key(&ch, |(c, _)| *c) {
        Ok(i) => OLD.get(i).map_or(UNICODE | cp, |(_, sym)| u32::from(*sym)),
        Err(_) => UNICODE | cp,
    })
}

/// The character a symbol stands for. `None` for keys without a character, control characters and unknown symbols;
/// the digits and signs of the number pad are keys ([`named`]).
pub fn to_char(sym: u32) -> Option<char> {
    let ch = match sym {
        0x20..=0xff => char::from_u32(sym)?,
        0x100..=0xffff => OLD
            .iter()
            .find(|(_, old)| u32::from(*old) == sym)
            .map(|(ch, _)| *ch)?,
        UNICODE..=0x0110_ffff => char::from_u32(sym & 0x00ff_ffff)?,
        _ => return None,
    };
    (!ch.is_control()).then_some(ch)
}

/// The keys without a character (X11/keysymdef.h, XF86keysym.h for none).
pub mod named {
    pub const LEVEL3_SHIFT: u32 = 0xfe03;
    pub const LEFT_TAB: u32 = 0xfe20;
    pub const BACKSPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const RETURN: u32 = 0xff0d;
    pub const PAUSE: u32 = 0xff13;
    pub const SCROLL_LOCK: u32 = 0xff14;
    pub const SYS_REQ: u32 = 0xff15;
    pub const ESCAPE: u32 = 0xff1b;
    pub const HOME: u32 = 0xff50;
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const END: u32 = 0xff57;
    pub const PRINT: u32 = 0xff61;
    pub const INSERT: u32 = 0xff63;
    pub const MENU: u32 = 0xff67;
    pub const BREAK: u32 = 0xff6b;
    pub const MODE_SWITCH: u32 = 0xff7e;
    pub const NUM_LOCK: u32 = 0xff7f;
    pub const KP_ENTER: u32 = 0xff8d;
    pub const KP_HOME: u32 = 0xff95;
    pub const KP_LEFT: u32 = 0xff96;
    pub const KP_UP: u32 = 0xff97;
    pub const KP_RIGHT: u32 = 0xff98;
    pub const KP_DOWN: u32 = 0xff99;
    pub const KP_PAGE_UP: u32 = 0xff9a;
    pub const KP_PAGE_DOWN: u32 = 0xff9b;
    pub const KP_END: u32 = 0xff9c;
    pub const KP_BEGIN: u32 = 0xff9d;
    pub const KP_INSERT: u32 = 0xff9e;
    pub const KP_DELETE: u32 = 0xff9f;
    pub const KP_EQUAL: u32 = 0xffbd;
    pub const KP_MULTIPLY: u32 = 0xffaa;
    pub const KP_ADD: u32 = 0xffab;
    pub const KP_SEPARATOR: u32 = 0xffac;
    pub const KP_SUBTRACT: u32 = 0xffad;
    pub const KP_DECIMAL: u32 = 0xffae;
    pub const KP_DIVIDE: u32 = 0xffaf;
    pub const KP_0: u32 = 0xffb0;
    pub const KP_9: u32 = 0xffb9;
    pub const F1: u32 = 0xffbe;
    pub const F24: u32 = 0xffd5;
    pub const SHIFT_L: u32 = 0xffe1;
    pub const SHIFT_R: u32 = 0xffe2;
    pub const CONTROL_L: u32 = 0xffe3;
    pub const CONTROL_R: u32 = 0xffe4;
    pub const CAPS_LOCK: u32 = 0xffe5;
    pub const META_L: u32 = 0xffe7;
    pub const META_R: u32 = 0xffe8;
    pub const ALT_L: u32 = 0xffe9;
    pub const ALT_R: u32 = 0xffea;
    pub const SUPER_L: u32 = 0xffeb;
    pub const SUPER_R: u32 = 0xffec;
    pub const DELETE: u32 = 0xffff;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_character_comes_back() {
        for ch in (0..=0x10_ffff).filter_map(char::from_u32) {
            match from_char(ch) {
                Some(sym) => assert_eq!(to_char(sym), Some(ch), "{ch:?} {sym:#x}"),
                None => assert!(ch.is_control()),
            }
        }
    }

    #[test]
    fn a_letter_has_two_symbols() {
        assert_eq!(from_char('ж'), Some(0x06d6));
        assert_eq!(to_char(0x06d6), Some('ж'));
        assert_eq!(to_char(UNICODE | 0x0436), Some('ж'));
        assert_eq!(to_char(0x20ac), Some('€'));
        assert_eq!(to_char(UNICODE | 0x41), Some('A'));
    }

    #[test]
    fn the_old_table_is_sorted_and_unambiguous() {
        assert!(OLD.windows(2).all(|w| w[0].0 < w[1].0));
        let mut syms: Vec<u16> = OLD.iter().map(|(_, s)| *s).collect();
        syms.sort_unstable();
        syms.dedup();
        assert_eq!(syms.len(), OLD.len());
    }

    #[test]
    fn keys_and_nonsense_are_no_characters() {
        for sym in [
            0,
            0x1f,
            0x7f,
            0x9f,
            named::RETURN,
            named::SHIFT_L,
            named::KP_0,
            named::DELETE,
            UNICODE | 0x0d,
            UNICODE | 0xd800,
            UNICODE | 0x11_0000,
            0x0200_0041,
            u32::MAX,
        ] {
            assert_eq!(to_char(sym), None, "{sym:#x}");
        }
    }
}
