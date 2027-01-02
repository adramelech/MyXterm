//! The keyboard of an X server: from [`Vk`] to its key numbers, and what the layout makes of a letter. Pure; the server's
//! table comes in, `x11` sends what comes out.
//!
//! A letter's key is told by its place on the keyboard, with the number the same place has on a US keyboard: key numbers
//! are those of Linux' evdev, which every X server on Linux has used for years. Every other key is looked for by its
//! symbol. What the layout can't make gets a [`Spare`] key for itself.

use myxterm_keysym::{named as n, to_char};

use crate::keys::Vk;

/// Key number of the X server, and the code of [`Vk`] for the same place. Sorted by neither.
const PLACES: [(u8, u8); 48] = [
    (10, b'1'),
    (11, b'2'),
    (12, b'3'),
    (13, b'4'),
    (14, b'5'),
    (15, b'6'),
    (16, b'7'),
    (17, b'8'),
    (18, b'9'),
    (19, b'0'),
    (20, 0xbd),
    (21, 0xbb),
    (24, b'Q'),
    (25, b'W'),
    (26, b'E'),
    (27, b'R'),
    (28, b'T'),
    (29, b'Y'),
    (30, b'U'),
    (31, b'I'),
    (32, b'O'),
    (33, b'P'),
    (34, 0xdb),
    (35, 0xdd),
    (38, b'A'),
    (39, b'S'),
    (40, b'D'),
    (41, b'F'),
    (42, b'G'),
    (43, b'H'),
    (44, b'J'),
    (45, b'K'),
    (46, b'L'),
    (47, 0xba),
    (48, 0xde),
    (49, 0xc0),
    (51, 0xdc),
    (52, b'Z'),
    (53, b'X'),
    (54, b'C'),
    (55, b'V'),
    (56, b'B'),
    (57, b'N'),
    (58, b'M'),
    (59, 0xbc),
    (60, 0xbe),
    (61, 0xbf),
    (94, 0xe2),
];

/// The symbol of a key that isn't told by its place.
fn symbol(k: Vk) -> Option<u32> {
    let from = |base: u32, code: u8| Some(base + u32::from(k.code - code));
    match (k.code, k.extended) {
        (0x20, false) => Some(0x20),
        (0x08, false) => Some(n::BACKSPACE),
        (0x09, false) => Some(n::TAB),
        (0x0d, false) => Some(n::RETURN),
        (0x0d, true) => Some(n::KP_ENTER),
        (0x1b, false) => Some(n::ESCAPE),
        (0x21, true) => Some(n::PAGE_UP),
        (0x22, true) => Some(n::PAGE_DOWN),
        (0x23, true) => Some(n::END),
        (0x24, true) => Some(n::HOME),
        (0x25, true) => Some(n::LEFT),
        (0x26, true) => Some(n::UP),
        (0x27, true) => Some(n::RIGHT),
        (0x28, true) => Some(n::DOWN),
        (0x2d, true) => Some(n::INSERT),
        (0x2e, true) => Some(n::DELETE),
        (0x5d, true) => Some(n::MENU),
        (0x21, false) => Some(n::KP_PAGE_UP),
        (0x22, false) => Some(n::KP_PAGE_DOWN),
        (0x23, false) => Some(n::KP_END),
        (0x24, false) => Some(n::KP_HOME),
        (0x25, false) => Some(n::KP_LEFT),
        (0x26, false) => Some(n::KP_UP),
        (0x27, false) => Some(n::KP_RIGHT),
        (0x28, false) => Some(n::KP_DOWN),
        (0x0c, false) => Some(n::KP_BEGIN),
        (0x2d, false) => Some(n::KP_INSERT),
        (0x2e, false) => Some(n::KP_DELETE),
        (0x60..=0x69, false) => from(n::KP_0, 0x60),
        (0x6a, false) => Some(n::KP_MULTIPLY),
        (0x6b, false) => Some(n::KP_ADD),
        (0x6d, false) => Some(n::KP_SUBTRACT),
        (0x6e, false) => Some(n::KP_DECIMAL),
        (0x6f, true) => Some(n::KP_DIVIDE),
        (0x70..=0x87, false) => from(n::F1, 0x70),
        (0xa0, false) => Some(n::SHIFT_L),
        (0xa1, false) => Some(n::SHIFT_R),
        (0xa2, false) => Some(n::CONTROL_L),
        (0xa3, true) => Some(n::CONTROL_R),
        (0xa4, false) => Some(n::ALT_L),
        (0xa5, true) => Some(n::ALT_R),
        (0x5b, true) => Some(n::SUPER_L),
        (0x5c, true) => Some(n::SUPER_R),
        _ => None,
    }
}

/// What to press for a [`Vk`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Key(u8),
    /// No key makes this symbol now: one has to be lent for it.
    Lend(u32),
}

/// The server's table: for each key number from `first` on, `each` symbols.
#[derive(Debug, Default)]
pub struct Keymap {
    first: u8,
    each: usize,
    symbols: Vec<u32>,
}

impl Keymap {
    /// `None`: not a table.
    pub fn new(first: u8, each: u8, symbols: Vec<u32>) -> Option<Keymap> {
        let each = usize::from(each);
        (each > 0 && symbols.len().is_multiple_of(each) && symbols.len() / each <= 256).then_some(
            Keymap {
                first,
                each,
                symbols,
            },
        )
    }

    /// Symbols for each key.
    pub fn each(&self) -> usize {
        self.each
    }

    fn all(&self) -> impl Iterator<Item = (u8, &[u32])> {
        let keys = self.symbols.chunks_exact(self.each.max(1)).enumerate();
        keys.filter_map(|(i, s)| Some((self.first.checked_add(u8::try_from(i).ok()?)?, s)))
    }

    /// What a key makes without and with Shift in this group (layout). The protocol has room for two groups here.
    fn levels(symbols: &[u32], group: u8) -> Option<[u32; 2]> {
        let at = |i: usize| symbols.get(i).copied().unwrap_or(0);
        let two = match group {
            0 => [at(0), at(1)],
            1 if at(2) == 0 && at(3) == 0 => [at(0), at(1)],
            1 => [at(2), at(3)],
            _ => return None,
        };
        Some(two)
    }

    /// The place of the key that makes exactly `ch` in this group, and whether it needs Shift.
    pub fn place(&self, ch: char, group: u8) -> Option<(u8, u8)> {
        let makes = |sym: u32| to_char(sym) == Some(ch);
        PLACES.iter().find_map(|(key, code)| {
            let (_, symbols) = self.all().find(|(k, _)| k == key)?;
            let [low, high] = Self::levels(symbols, group)?;
            if makes(low) {
                return Some((*code, 0));
            }
            // One symbol alone stands for the small and the capital letter.
            let alone = high == 0 && to_char(low).is_some_and(|c| c.to_uppercase().eq([ch]));
            (makes(high) || alone).then_some((*code, 1))
        })
    }

    fn with(&self, symbol: u32) -> Option<u8> {
        self.all()
            .find(|(_, s)| s.first() == Some(&symbol))
            .map(|(key, _)| key)
    }

    /// `None`: no such key on any keyboard.
    pub fn press(&self, k: Vk) -> Option<Press> {
        if !k.extended
            && let Some((key, _)) = PLACES.iter().find(|(_, code)| *code == k.code)
        {
            return Some(Press::Key(*key));
        }
        let symbol = symbol(k)?;
        // Num Lock turns this block over: a key that is only for this symbol.
        if (n::KP_HOME..=n::KP_DELETE).contains(&symbol)
            || (n::KP_DECIMAL..=n::KP_9).contains(&symbol)
        {
            let mut keys = self.all().filter(|(_, s)| s.iter().all(|s| *s == symbol));
            let key = keys.next().map(|(key, _)| key);
            return Some(key.map_or(Press::Lend(symbol), Press::Key));
        }
        // With AltGr in its place there is no right Alt.
        let other = (symbol == n::ALT_R).then_some(n::ALT_L);
        let key = self.with(symbol).or_else(|| self.with(other?));
        Some(key.map_or(Press::Lend(symbol), Press::Key))
    }

    /// Keys nobody uses, the last first: the ones at the end are the least likely to be on a real keyboard.
    pub fn unused(&self, most: usize) -> Vec<u8> {
        let mut free: Vec<u8> = (self.all())
            .filter(|(key, s)| *key >= 8 && s.iter().all(|s| *s == 0))
            .map(|(key, _)| key)
            .collect();
        free.reverse();
        free.truncate(most);
        free
    }
}

/// Keys that are lent to symbols the layout doesn't have. A symbol keeps its key until all others were used since: a
/// program looks up what a key means a moment after it was pressed.
#[derive(Debug, Default)]
pub struct Spare {
    /// The one that was used last is the last.
    keys: Vec<(u8, u32)>,
}

impl Spare {
    pub fn new(unused: Vec<u8>) -> Spare {
        Spare {
            keys: unused.into_iter().map(|k| (k, 0)).collect(),
        }
    }

    /// The key for a symbol, and whether the server must be told that it makes it from now on. Never one of `down`.
    pub fn lend(&mut self, symbol: u32, down: &[u8]) -> Option<(u8, bool)> {
        let has = self.keys.iter().position(|(_, s)| *s == symbol);
        let free = || self.keys.iter().position(|(k, _)| !down.contains(k));
        let (key, _) = self.keys.remove(has.or_else(free)?);
        self.keys.push((key, symbol));
        Some((key, has.is_none()))
    }

    /// The keys that make something now.
    pub fn lent(&self) -> impl Iterator<Item = u8> {
        self.keys.iter().filter(|(_, s)| *s != 0).map(|(k, _)| *k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_keysym::from_char;

    /// A keyboard with US and Russian letters, 4 symbols for each key, and nothing on 250 and 251.
    fn map() -> Keymap {
        let mut all = vec![[0u32; 4]; 248];
        let mut put = |key: u8, s: [char; 4]| {
            all[usize::from(key) - 8] = s.map(|c| from_char(c).unwrap_or(0));
        };
        put(38, ['a', 'A', 'ф', 'Ф']);
        put(54, ['c', 'C', 'с', 'С']);
        put(11, ['2', '@', '2', '"']);
        put(61, ['/', '?', '.', ',']);
        for (key, sym) in [
            (36, n::RETURN),
            (50, n::SHIFT_L),
            (64, n::ALT_L),
            (108, n::LEVEL3_SHIFT),
            (110, n::HOME),
            (79, n::KP_HOME),
        ] {
            all[key - 8][0] = sym;
        }
        for (i, k) in all.iter_mut().enumerate() {
            // Everything else makes something, too.
            if k == &[0; 4] && !matches!(i + 8, 250 | 251) {
                k[0] = 0x1008_ff00 + i as u32;
            }
        }
        Keymap::new(8, 4, all.concat()).unwrap()
    }

    fn vk(code: u8, extended: bool) -> Vk {
        Vk { code, extended }
    }

    #[test]
    fn a_letter_has_a_place() {
        let m = map();
        assert_eq!(m.place('a', 0), Some((b'A', 0)));
        assert_eq!(m.place('A', 0), Some((b'A', 1)));
        assert_eq!(m.place('@', 0), Some((b'2', 1)));
        assert_eq!(m.place('?', 0), Some((0xbf, 1)));
        // The other layout is on.
        assert_eq!(m.place('ф', 0), None);
        assert_eq!(m.place('ф', 1), Some((b'A', 0)));
        assert_eq!(m.place('a', 1), None);
        // Nothing is said about a third one: text.
        assert_eq!(m.place('a', 2), None);
        // One symbol alone: small and capital.
        let one = Keymap::new(38, 1, vec![0x61]).unwrap();
        assert_eq!(one.each(), 1);
        assert_eq!(one.place('a', 0), Some((b'A', 0)));
        assert_eq!(one.place('A', 0), Some((b'A', 1)));
        assert_eq!(one.place('A', 1), Some((b'A', 1)));
    }

    #[test]
    fn keys_go_by_place_or_symbol() {
        let m = map();
        // Ctrl+C is the key in that place, whatever the layout.
        assert_eq!(m.press(vk(b'C', false)), Some(Press::Key(54)));
        assert_eq!(m.press(vk(0x0d, false)), Some(Press::Key(36)));
        // The same code in two blocks.
        assert_eq!(m.press(vk(0x24, true)), Some(Press::Key(110)));
        assert_eq!(m.press(vk(0x24, false)), Some(Press::Lend(n::KP_HOME)));
        // Lent already, perhaps by a helper that is gone.
        let lent = Keymap::new(
            250,
            2,
            vec![n::KP_HOME, n::KP_0 + 7, n::KP_HOME, n::KP_HOME],
        );
        let lent = lent.unwrap().press(vk(0x24, false));
        assert_eq!(lent, Some(Press::Key(251)));
        // AltGr is no Alt.
        assert_eq!(m.press(vk(0xa5, true)), Some(Press::Key(64)));
        // A digit of the number pad, whatever Num Lock says.
        assert_eq!(m.press(vk(0x67, false)), Some(Press::Lend(n::KP_0 + 7)));
        assert_eq!(m.press(vk(0xff, false)), None);
    }

    /// Every key a guest can name has something to press here.
    #[test]
    fn no_key_is_forgotten() {
        use crate::keys::{Keys, Layout, Stroke};
        struct None_;
        impl Layout for None_ {
            fn place(&self, _: char) -> Option<(u8, u8)> {
                None
            }
            fn caps_lock(&self) -> bool {
                false
            }
        }
        let m = map();
        for sym in 0xfe00..=0xffff {
            let mut out = Vec::new();
            if Keys::default().press(sym, &None_, &mut out)
                && let Some(Stroke::Key(k, _)) = out.first()
            {
                assert!(m.press(*k).is_some(), "{sym:x} {k:?}");
            }
        }
    }

    #[test]
    fn a_lent_key_stays_for_a_while() {
        let m = map();
        assert_eq!(m.unused(16), [251, 250]);
        let mut s = Spare::new(m.unused(16));
        assert_eq!(s.lend(1, &[]), Some((251, true)));
        assert_eq!(s.lend(2, &[]), Some((250, true)));
        assert_eq!(s.lend(1, &[]), Some((251, false)));
        // The one that was used longest ago.
        assert_eq!(s.lend(3, &[]), Some((250, true)));
        // Never one that is down.
        assert_eq!(s.lend(4, &[251]), Some((250, true)));
        assert_eq!(s.lend(5, &[250, 251]), None);
        assert_eq!(s.lent().count(), 2);
        assert_eq!(Spare::default().lend(1, &[]), None);
    }

    #[test]
    fn a_table_that_is_none() {
        assert!(Keymap::new(8, 0, vec![]).is_none());
        assert!(Keymap::new(8, 3, vec![0; 4]).is_none());
        assert!(Keymap::new(8, 1, vec![0; 257]).is_none());
        // More keys than there are numbers.
        let m = Keymap::new(250, 1, vec![0; 20]).unwrap();
        assert_eq!(m.unused(99).len(), 6);
    }
}
