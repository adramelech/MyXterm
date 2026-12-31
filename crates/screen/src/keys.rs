//! From key symbols to keys of this keyboard. Pure: the keyboard's layout comes in as a [`Layout`], strokes go out.
//!
//! VNC says which letter a key made, not which key it was. In this order:
//!
//! 1. With Ctrl, Alt or the system key held, a letter is a shortcut: the key it lies on, or, for a letter that this
//!    layout doesn't have, the Latin key in that place. So Ctrl+C works for a guest who types Russian.
//! 2. A letter that this layout makes with the Shift the guest holds is that key: programs that look at keys work too.
//! 3. Any other letter goes in as text.
//! 4. A symbol that is on no list is dropped.
//!
//! AltGr: some guests send it as "level 3 shift", some as Ctrl and Alt. The letter arrives ready made in both cases, so
//! the first is swallowed, and in the second Ctrl and Alt are lifted for a letter that isn't on such a key here.

use myxterm_keysym::{named, to_char};

/// The most keys held at once.
pub const MAX_KEYS: usize = 16;

/// A key by its Windows number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vk {
    pub code: u8,
    /// Of the block beside the letters (arrows, right Ctrl, ...): the number pad has the same codes.
    pub extended: bool,
}

const fn vk(code: u8) -> Vk {
    Vk {
        code,
        extended: false,
    }
}

const fn ext(code: u8) -> Vk {
    Vk {
        code,
        extended: true,
    }
}

const SHIFT_L: Vk = vk(0xa0);
const SHIFT_R: Vk = vk(0xa1);
const CTRL_L: Vk = vk(0xa2);
const CTRL_R: Vk = ext(0xa3);
const ALT_L: Vk = vk(0xa4);
const ALT_R: Vk = ext(0xa5);
const WIN_L: Vk = ext(0x5b);
const WIN_R: Vk = ext(0x5c);
pub const ESCAPE: Vk = vk(0x1b);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stroke {
    Key(Vk, bool),
    /// A letter as text, pressed and let go.
    Text(char),
}

/// What the keyboard layout of the window in front says.
pub trait Layout {
    /// The key that makes exactly `ch`, and the Shift (1), Ctrl (2) and Alt (4) it needs. Not for dead keys.
    fn place(&self, ch: char) -> Option<(u8, u8)>;
    fn caps_lock(&self) -> bool;
}

/// Every key that changes what others do. Letting go of one that isn't down does nothing.
pub const MODIFIERS: [Vk; 8] = [SHIFT_L, SHIFT_R, CTRL_L, CTRL_R, ALT_L, ALT_R, WIN_L, WIN_R];
const ALT_GR: [Vk; 4] = [CTRL_L, CTRL_R, ALT_L, ALT_R];

/// How a letter goes in.
enum Letter {
    Key(Vk),
    Text,
    /// As text, with Ctrl and Alt let go around it.
    WithoutAltGr,
    Nothing,
}

/// Which keys the guest holds down.
#[derive(Debug, Default)]
pub struct Keys {
    /// The symbol, and the key pressed for it; `None` for one that is swallowed.
    held: Vec<(u32, Option<Vk>)>,
}

/// The keys that have no letter. Not here, so never sent: Print Screen, Pause, the locks (they would change the
/// person's own keyboard), and everything of XF86keysym.h: power, sleep, programs, sound.
fn named_key(sym: u32) -> Option<Vk> {
    use named as n;
    let from = |base: u32, code: u8| {
        u8::try_from(sym.wrapping_sub(base))
            .ok()
            .and_then(|i| code.checked_add(i))
            .map(vk)
    };
    Some(match sym {
        // With any Shift the same key.
        0x20 => vk(0x20),
        n::BACKSPACE => vk(0x08),
        n::TAB | n::LEFT_TAB => vk(0x09),
        n::RETURN => vk(0x0d),
        n::KP_ENTER => ext(0x0d),
        n::ESCAPE => ESCAPE,
        n::PAGE_UP => ext(0x21),
        n::PAGE_DOWN => ext(0x22),
        n::END => ext(0x23),
        n::HOME => ext(0x24),
        n::LEFT => ext(0x25),
        n::UP => ext(0x26),
        n::RIGHT => ext(0x27),
        n::DOWN => ext(0x28),
        n::INSERT => ext(0x2d),
        n::DELETE => ext(0x2e),
        n::MENU => ext(0x5d),
        n::KP_PAGE_UP => vk(0x21),
        n::KP_PAGE_DOWN => vk(0x22),
        n::KP_END => vk(0x23),
        n::KP_HOME => vk(0x24),
        n::KP_LEFT => vk(0x25),
        n::KP_UP => vk(0x26),
        n::KP_RIGHT => vk(0x27),
        n::KP_DOWN => vk(0x28),
        n::KP_BEGIN => vk(0x0c),
        n::KP_INSERT => vk(0x2d),
        n::KP_DELETE => vk(0x2e),
        n::KP_0..=n::KP_9 => from(n::KP_0, 0x60)?,
        n::KP_MULTIPLY => vk(0x6a),
        n::KP_ADD => vk(0x6b),
        n::KP_SUBTRACT => vk(0x6d),
        n::KP_DECIMAL | n::KP_SEPARATOR => vk(0x6e),
        n::KP_DIVIDE => ext(0x6f),
        n::F1..=n::F24 => from(n::F1, 0x70)?,
        n::SHIFT_L => SHIFT_L,
        n::SHIFT_R => SHIFT_R,
        n::CONTROL_L => CTRL_L,
        n::CONTROL_R => CTRL_R,
        n::ALT_L | n::META_L => ALT_L,
        n::ALT_R | n::META_R => ALT_R,
        n::SUPER_L => WIN_L,
        n::SUPER_R => WIN_R,
        _ => return None,
    })
}

/// The Latin key in the place where a letter lies on a keyboard of its own alphabet, for shortcuts.
fn latin(ch: char) -> Option<Vk> {
    /// The Russian layout, row by row, and the same keys in English.
    const RUSSIAN: [&str; 2] = ["йцукенгшщзфывапролдячсмить", "qwertyuiopasdfghjklzxcvbnm"];
    let ch = ch.to_lowercase().next()?;
    let ch = match RUSSIAN[0].chars().position(|c| c == ch) {
        Some(i) => RUSSIAN[1].chars().nth(i)?,
        None => ch,
    };
    ch.is_ascii_alphanumeric()
        .then(|| vk(u8::try_from(ch.to_ascii_uppercase()).unwrap_or(0)))
}

impl Keys {
    fn is_held(&self, keys: [Vk; 2]) -> bool {
        self.held
            .iter()
            .any(|(_, k)| k.is_some_and(|k| keys.contains(&k)))
    }

    /// Keys that are down.
    pub fn down(&self) -> impl Iterator<Item = Vk> + '_ {
        self.held.iter().filter_map(|(_, k)| *k)
    }

    /// The strokes for a key that goes down, appended to `out`. `false`: this symbol has no key, or too many are held.
    pub fn press(&mut self, sym: u32, layout: &dyn Layout, out: &mut Vec<Stroke>) -> bool {
        if let Some((_, k)) = self.held.iter().find(|(s, _)| *s == sym) {
            // Held down, the guest's keyboard repeats it.
            out.extend(k.map(|k| Stroke::Key(k, true)));
            return true;
        }
        if self.held.len() >= MAX_KEYS {
            return false;
        }
        // Only the number pad of a Mac has this one.
        let letter = if sym == named::KP_EQUAL {
            Some('=')
        } else {
            to_char(sym)
        };
        let key = match (sym, named_key(sym), letter) {
            (named::LEVEL3_SHIFT | named::MODE_SWITCH, ..) => None,
            (_, Some(key), _) => Some(key),
            (_, None, Some(ch)) => match self.letter(ch, layout) {
                Letter::Key(key) => Some(key),
                Letter::Text => {
                    out.push(Stroke::Text(ch));
                    return true;
                }
                Letter::WithoutAltGr => {
                    let lifted: Vec<Vk> = self.down().filter(|k| ALT_GR.contains(k)).collect();
                    out.extend(lifted.iter().map(|k| Stroke::Key(*k, false)));
                    out.push(Stroke::Text(ch));
                    out.extend(lifted.iter().map(|k| Stroke::Key(*k, true)));
                    return true;
                }
                Letter::Nothing => return false,
            },
            (_, None, None) => return false,
        };
        if let Some(k) = key {
            // Two symbols, one key (a and A): the first is let go with its own symbol, not twice.
            if self.down().any(|d| d == k) {
                self.held.retain(|(_, held)| *held != Some(k));
            }
            out.push(Stroke::Key(k, true));
        }
        self.held.push((sym, key));
        true
    }

    fn letter(&self, ch: char, layout: &dyn Layout) -> Letter {
        let ctrl = self.is_held([CTRL_L, CTRL_R]);
        let alt = self.is_held([ALT_L, ALT_R]);
        let win = self.is_held([WIN_L, WIN_R]);
        let shift = self.is_held([SHIFT_L, SHIFT_R]);
        let place = layout.place(ch);
        if ctrl && alt && !win && !ch.is_alphanumeric() {
            return match place {
                Some((code, 6 | 7)) => Letter::Key(vk(code)),
                _ => Letter::WithoutAltGr,
            };
        }
        if ctrl || alt || win {
            return place
                .map(|(code, _)| vk(code))
                .or_else(|| latin(ch))
                .map_or(Letter::Nothing, Letter::Key);
        }
        match place {
            Some((code, state))
                if state == u8::from(shift) && !(layout.caps_lock() && ch.is_alphabetic()) =>
            {
                Letter::Key(vk(code))
            }
            _ => Letter::Text,
        }
    }

    /// The strokes for a key that goes up. A symbol that holds nothing down does nothing.
    pub fn release(&mut self, sym: u32, out: &mut Vec<Stroke>) {
        let same = |a: u32, b: u32| match (to_char(a), to_char(b)) {
            (Some(a), Some(b)) => a.to_lowercase().eq(b.to_lowercase()),
            _ => false,
        };
        // "A" goes down, Shift goes up, "a" goes up.
        let at = self
            .held
            .iter()
            .position(|(s, _)| *s == sym)
            .or_else(|| self.held.iter().position(|(s, _)| same(*s, sym)));
        if let Some(i) = at {
            let (_, key) = self.held.remove(i);
            out.extend(key.map(|k| Stroke::Key(k, false)));
        }
    }

    /// Lets everything go, the last pressed first.
    pub fn release_all(&mut self, out: &mut Vec<Stroke>) {
        out.extend(
            self.held
                .drain(..)
                .rev()
                .filter_map(|(_, k)| k)
                .map(|k| Stroke::Key(k, false)),
        );
    }

    /// Keys another process held down, to be let go here. Room for the [`MODIFIERS`] beside its own.
    pub fn taken_over(keys: &[Vk]) -> Keys {
        Keys {
            held: (keys.iter().take(MAX_KEYS + MODIFIERS.len()))
                .map(|k| (0, Some(*k)))
                .collect(),
        }
    }
}
