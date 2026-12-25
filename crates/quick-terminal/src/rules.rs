//! Which keys may be taken from every other program, and which presses are a key held down.

use myxterm_keymap::Chord;

/// Why a key is not offered as the global one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unfit {
    /// It types something, or moves in a text: with nothing held but Shift no program could use it any more.
    Types,
    /// Other programs live on it: Ctrl+C, Command+S, Alt+F (a menu).
    Program,
    /// The system uses it.
    System,
    /// On Windows and Linux, Ctrl+Alt is AltGr: a character on many keyboards.
    AltGr,
}

/// Why `c` may not be the global key, `None` if it may. Whether another program holds it is for the system to say.
pub fn unfit(c: &Chord, mac: bool) -> Option<Unfit> {
    let key = c.key.as_str();
    let character = key.chars().count() == 1;
    let letter = character && key.chars().all(char::is_alphabetic);
    let function = !character
        && (key.strip_prefix('f')).is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
    let system = if mac {
        c.cmd && matches!(key, "tab" | "space" | "escape" | "`")
    } else {
        c.alt && matches!(key, "tab" | "f4" | "space" | "escape")
            || c.ctrl && key == "escape"
            || c.ctrl && c.alt && key == "delete"
    };
    if system {
        return Some(Unfit::System);
    }
    if function {
        return None;
    }
    if !(c.ctrl || c.alt || c.cmd) {
        return Some(Unfit::Types);
    }
    let held = usize::from(c.ctrl) + usize::from(c.alt) + usize::from(c.cmd);
    if !mac && c.ctrl && c.alt && !c.cmd && character {
        return Some(Unfit::AltGr);
    }
    if held > 1 || !character {
        return None;
    }
    // One modifier (and maybe Shift) with a character.
    if c.ctrl {
        // The control characters a terminal program and every editor use.
        return (!c.shift && (letter || matches!(key, "[" | "\\" | "]"))).then_some(Unfit::Program);
    }
    if mac && c.alt {
        return Some(Unfit::Types); // Option types the second set of characters
    }
    // Command on macOS is every program's own; Alt elsewhere opens its menus. The Windows key and Super are the
    // desktop's, which says itself what is free.
    (mac && c.cmd || !mac && c.alt).then_some(Unfit::Program)
}

/// The longest pause, in milliseconds, between the release and the press of one automatic repeat (X11 reports a held key
/// as releases and presses with the same time).
const PAIR: u32 = 15;

/// Tells a press from the repeats of a key held down: a press counts once until the key is up.
#[derive(Debug, Default)]
pub struct Held {
    down: bool,
    released: Option<u32>,
}

impl Held {
    /// The key went down at `time` (milliseconds, wrapping). Whether it is a press of its own.
    pub fn pressed(&mut self, time: u32) -> bool {
        let repeat = self.down
            || (self.released).is_some_and(|r| {
                let since = time.wrapping_sub(r);
                since <= PAIR
            });
        self.down = true;
        self.released = None;
        !repeat
    }

    pub fn released(&mut self, time: u32) {
        self.down = false;
        self.released = Some(time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(chord: &str, mac: bool) -> Option<Unfit> {
        unfit(&Chord::parse(chord).expect(chord), mac)
    }

    /// A global key is taken from every program: nothing that types, no program's own shortcut.
    #[test]
    fn no_key_that_other_programs_need() {
        use Unfit::*;
        for (chord, mac, other) in [
            // The default, and what people use for this in other programs.
            ("ctrl-`", None, None),
            ("f12", None, None),
            ("shift-f1", None, None),
            ("ctrl-f12", None, None),
            ("cmd-alt-t", None, None),
            ("cmd-ctrl-m", None, None),
            ("alt-space", None, Some(System)),
            ("ctrl-shift-`", None, None),
            ("ctrl-enter", None, None),
            // Types.
            ("a", Some(Types), Some(Types)),
            ("shift-a", Some(Types), Some(Types)),
            ("`", Some(Types), Some(Types)),
            ("space", Some(Types), Some(Types)),
            ("enter", Some(Types), Some(Types)),
            ("escape", Some(Types), Some(Types)),
            ("shift-tab", Some(Types), Some(Types)),
            ("up", Some(Types), Some(Types)),
            ("alt-m", Some(Types), Some(Program)),
            // Programs'.
            ("ctrl-c", Some(Program), Some(Program)),
            ("ctrl-[", Some(Program), Some(Program)),
            ("cmd-s", Some(Program), None),
            ("cmd-shift-p", Some(Program), None),
            // The system's.
            ("cmd-tab", Some(System), None),
            ("cmd-space", Some(System), None),
            ("alt-tab", None, Some(System)),
            ("alt-f4", None, Some(System)),
            ("ctrl-escape", None, Some(System)),
            ("ctrl-shift-escape", None, Some(System)),
            ("ctrl-alt-delete", None, Some(System)),
            ("ctrl-alt-m", None, Some(AltGr)),
        ] {
            assert_eq!(of(chord, true), mac, "{chord} on macOS");
            assert_eq!(of(chord, false), other, "{chord} elsewhere");
        }
    }

    /// A key held down shows the window once: the repeats must not hide and show it again and again.
    #[test]
    fn a_held_key_is_one_press() {
        let mut h = Held::default();
        assert!(h.pressed(1000));
        // As presses only (a server that leaves the releases out).
        assert!(!h.pressed(1500));
        assert!(!h.pressed(1530));
        // As pairs with one time, or almost.
        h.released(1560);
        assert!(!h.pressed(1560));
        h.released(1590);
        assert!(!h.pressed(1591));
        // Up, and pressed again by hand.
        h.released(1620);
        assert!(h.pressed(1720));
        // The server's clock wraps every 49 days.
        h.released(u32::MAX);
        assert!(!h.pressed(3));
    }
}
