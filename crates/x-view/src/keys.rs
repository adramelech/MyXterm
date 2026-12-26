//! Keysym → what to press. Pure: the caller sends it.
//!
//! The tab sends characters, not key positions ([`myxterm_vnc::input`]), and an X program gets key numbers and looks the
//! character up in the server's keymap. A character that the keymap has is pressed with the Shift it needs; any other one
//! (another alphabet, an accent, a symbol) is first put on a key that has none, in turn.

/// Shift, as a keysym.
pub(crate) const SHIFT_L: u32 = 0xffe1;
const CAPS_LOCK: u32 = 0xffe5;
/// Keysyms from here on are keys and not characters (up to the Unicode ones).
const KEYS: std::ops::Range<u32> = 0xfe00..0x0100_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// Put this keysym on the key.
    Put(u8, u32),
    Press(u8),
    Release(u8),
}

pub(crate) struct Keymap {
    /// The two levels of every key, from key number `first`.
    levels: Vec<[u32; 2]>,
    first: u8,
    shift: u8,
    /// Keys without a character of their own.
    spare: Vec<u8>,
    next: usize,
    held: Vec<u8>,
    /// Keys of characters that are down now.
    shifted: bool,
    /// Ctrl, Alt or Super: a chord, whose Shift is left as it is.
    chord: Vec<u32>,
}

impl Keymap {
    /// `syms`: `per` keysyms for each key from `first` on.
    pub(crate) fn new(first: u8, per: u8, syms: &[u32]) -> Keymap {
        let per = usize::from(per.max(1));
        let levels: Vec<[u32; 2]> = syms
            .chunks_exact(per)
            .take(256 - usize::from(first))
            .map(|k| [k[0], k.get(1).copied().unwrap_or(0)])
            .collect();
        let number = |i: usize| first + i as u8;
        let spare = levels
            .iter()
            .enumerate()
            .zip(syms.chunks_exact(per))
            .filter(|(_, k)| k.iter().all(|s| *s == 0))
            .map(|((i, _), _)| number(i))
            .collect();
        let shift = levels
            .iter()
            .position(|k| k[0] == SHIFT_L)
            .map_or(0, number);
        Keymap {
            levels,
            first,
            shift,
            spare,
            next: 0,
            held: Vec::new(),
            shifted: false,
            chord: Vec::new(),
        }
    }

    fn find(&self, sym: u32) -> Option<(u8, usize)> {
        (0..2).find_map(|level| {
            let i = self.levels.iter().position(|k| k[level] == sym)?;
            Some((self.first + i as u8, level))
        })
    }

    /// What to do for one key going down or up.
    pub(crate) fn key(&mut self, sym: u32, down: bool) -> Vec<Step> {
        // The tab sends the finished character; the server's own Caps Lock would turn it around.
        if sym == 0 || sym == CAPS_LOCK {
            return Vec::new();
        }
        let mut out = Vec::new();
        let (key, level) = match self.find(sym) {
            Some(at) => at,
            None if !down || self.spare.is_empty() => return out,
            None => {
                let key = self.spare[self.next % self.spare.len()];
                self.next += 1;
                self.levels[usize::from(key - self.first)] = [sym, sym];
                out.push(Step::Put(key, sym));
                (key, 0)
            }
        };
        if !down {
            if let Some(i) = self.held.iter().position(|k| *k == key) {
                self.held.swap_remove(i);
                out.push(Step::Release(key));
            }
        } else {
            let both = self.levels[usize::from(key - self.first)];
            let text = !KEYS.contains(&sym) && self.chord.is_empty() && both[0] != both[1];
            let turn = text && self.shift != 0 && self.shifted != (level == 1);
            let shift = |press| match press {
                true => Step::Press(self.shift),
                false => Step::Release(self.shift),
            };
            if turn {
                out.push(shift(!self.shifted));
            }
            out.push(Step::Press(key));
            if turn {
                out.push(shift(self.shifted));
            }
            if !self.held.contains(&key) {
                self.held.push(key);
            }
        }
        match sym {
            SHIFT_L => self.shifted = down,
            // Control, Meta, Alt, Super, Hyper.
            0xffe3 | 0xffe4 | 0xffe7..=0xffee => {
                self.chord.retain(|s| *s != sym);
                if down {
                    self.chord.push(sym);
                }
            }
            _ => {}
        }
        out
    }

    /// Everything that is still down goes up.
    pub(crate) fn release_all(&mut self) -> Vec<Step> {
        self.shifted = false;
        self.chord.clear();
        self.held.drain(..).map(Step::Release).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::Step::*;
    use super::*;

    /// 8: a A, 9: 1 !, 10: Shift, 11: Control, 12 and 13: nothing, 14: Return, 15: Space.
    fn map() -> Keymap {
        let syms = [
            0x61, 0x41, 0x31, 0x21, SHIFT_L, 0, 0xffe3, 0, 0, 0, 0, 0, 0xff0d, 0, 0x20, 0x20,
        ];
        Keymap::new(8, 2, &syms)
    }

    #[test]
    fn a_character_gets_the_shift_it_needs_and_leaves_the_persons_alone() {
        let mut m = map();
        assert_eq!(m.key(0x61, true), [Press(8)]);
        assert_eq!(m.key(0x61, false), [Release(8)]);
        assert_eq!(m.key(0x41, true), [Press(10), Press(8), Release(10)]);
        assert_eq!(m.key(0x41, false), [Release(8)]);
        assert_eq!(m.key(SHIFT_L, true), [Press(10)]);
        assert_eq!(m.key(0x21, true), [Press(9)]);
        assert_eq!(m.key(0x21, false), [Release(9)]);
        assert_eq!(m.key(0x31, true), [Release(10), Press(9), Press(10)]);
        assert_eq!(m.key(0x31, false), [Release(9)]);
        assert_eq!(m.key(0xff0d, true), [Press(14)], "Shift+Enter stays one");
        assert_eq!(m.key(0x20, true), [Press(15)]);
    }

    #[test]
    fn a_chord_keeps_its_modifiers() {
        let mut m = map();
        m.key(0xffe3, true);
        m.key(SHIFT_L, true);
        assert_eq!(m.key(0x61, true), [Press(8)], "Ctrl+Shift+a");
        assert_eq!(m.release_all().len(), 3);
        assert!(m.release_all().is_empty());
        assert_eq!(m.key(0x61, true), [Press(8)]);
    }

    #[test]
    fn an_unknown_character_goes_on_a_free_key_and_stays_there_for_a_while() {
        let mut m = map();
        assert_eq!(m.key(0x6c1, true), [Put(12, 0x6c1), Press(12)]);
        assert_eq!(m.key(0x6c1, false), [Release(12)]);
        assert_eq!(m.key(0x6c1, true), [Press(12)], "known now");
        assert_eq!(m.key(0x6c2, true), [Put(13, 0x6c2), Press(13)]);
        assert_eq!(m.key(0x6c3, true), [Put(12, 0x6c3), Press(12)], "in turn");
    }

    #[test]
    fn nothing_is_pressed_for_what_no_key_can_do() {
        let mut m = Keymap::new(8, 2, &[0x61, 0x41]);
        assert!(m.key(0x62, true).is_empty());
        assert!(m.key(0, true).is_empty());
        assert!(map().key(CAPS_LOCK, true).is_empty());
        assert!(Keymap::new(8, 0, &[]).key(0x61, true).is_empty());
        assert!(Keymap::new(255, 1, &[1, 2, 3]).levels.len() <= 1);
    }
}
