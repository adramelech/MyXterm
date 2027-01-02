//! The person at the computer comes first, whatever a guest holds down.
//!
//! A system has one pointer and one state for each button and key. While a guest holds the left button, the window under
//! it has the mouse, and a click of the person somewhere else goes there, too: "Take back" on our bar would never hear of
//! it. So whoever sees the input before the windows do keeps two hands apart with a [`Fence`]:
//!
//! - **The person presses something, or moves the mouse:** everything the guest holds is let go first, and the guest's
//!   input is dropped until the person has been still for [`REST`].
//! - **Only what the guest pressed is let go in its name.** A late "up" of the guest never ends a press of the person.
//! - **Taken back:** nothing of the guest gets through any more, also when the rest of this program hangs.
//!
//! Pure: what happened comes in, what to do goes out. Time is in milliseconds, from any beginning.

use crate::keys::Vk;

/// So long after the person's last move or press the guest's input is dropped.
pub const REST: u64 = 1_000;
/// The same while the person holds a button. Not for ever: the system may have swallowed the end of it.
pub const HOLDS: u64 = 10_000;
/// A mouse on a table trembles. So many pixels within [`WITHIN`] are a hand.
const MOVED: u32 = 8;
const WITHIN: u64 = 500;
/// More keys than a guest can hold ([`crate::keys::MAX_KEYS`]), with the modifiers around a letter.
const MAX_DOWN: usize = 32;

/// One event, as the system has it before any window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Did {
    Key(Vk, bool),
    /// A bit of its own for each button.
    Button(u8, bool),
    Wheel,
    /// So many pixels.
    Move(u32),
}

/// What a guest had down.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LetGo {
    pub keys: Vec<Vk>,
    pub buttons: u8,
}

impl LetGo {
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.buttons == 0
    }
}

/// What the keeper hears of the person.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Person {
    /// The guest's hands were emptied since the last question.
    pub came: bool,
    /// The guest's input is dropped now.
    pub busy: bool,
    /// The person took control back, with the key for it.
    pub back: bool,
}

#[derive(Debug, Default)]
pub struct Fence {
    guest: LetGo,
    /// The person's buttons.
    own: u8,
    until: u64,
    /// Since when, and how far, the mouse moved.
    moved: (u64, u32),
    over: bool,
}

impl Fence {
    pub fn busy(&self, now: u64) -> bool {
        now < self.until
    }

    /// Until when the guest's input is dropped, if nothing else happens.
    pub fn until(&self) -> u64 {
        self.until
    }

    /// An event of the guest. Whether it may go on.
    pub fn guest(&mut self, did: Did, now: u64) -> bool {
        let free = !self.over && !self.busy(now);
        match did {
            Did::Key(k, true) => {
                let known = self.guest.keys.contains(&k);
                let fits = free && (known || self.guest.keys.len() < MAX_DOWN);
                if fits && !known {
                    self.guest.keys.push(k);
                }
                fits
            }
            Did::Key(k, false) => {
                let at = self.guest.keys.iter().position(|d| *d == k);
                at.map(|at| self.guest.keys.remove(at)).is_some()
            }
            Did::Button(b, true) => {
                if free {
                    self.guest.buttons |= b;
                }
                free
            }
            Did::Button(b, false) => {
                let had = self.guest.buttons & b != 0;
                self.guest.buttons &= !b;
                had
            }
            Did::Wheel | Did::Move(_) => free,
        }
    }

    /// An event of the person. What must be let go before it goes on; `None`: it says nothing.
    pub fn person(&mut self, did: Did, now: u64) -> Option<LetGo> {
        match did {
            Did::Move(by) => {
                let (since, far) = self.moved;
                let (since, far) = match now.saturating_sub(since) > WITHIN {
                    true => (now, by),
                    false => (since, far.saturating_add(by)),
                };
                self.moved = (since, far);
                if far < MOVED && !self.busy(now) {
                    return None;
                }
            }
            Did::Button(b, true) => self.own |= b,
            Did::Button(b, false) => self.own &= !b,
            Did::Key(..) | Did::Wheel => {}
        }
        self.until = now.saturating_add(if self.own == 0 { REST } else { HOLDS });
        Some(std::mem::take(&mut self.guest))
    }

    /// The person took control back: for good.
    pub fn take_back(&mut self) -> LetGo {
        self.over = true;
        std::mem::take(&mut self.guest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIFT: Vk = Vk {
        code: 0xa0,
        extended: false,
    };
    const CTRL: Vk = Vk {
        code: 0xa2,
        extended: false,
    };

    fn holding() -> Fence {
        let mut f = Fence::default();
        for did in [
            Did::Key(SHIFT, true),
            Did::Key(CTRL, true),
            Did::Button(1, true),
        ] {
            assert!(f.guest(did, 10));
        }
        f
    }

    /// Hand test row 1: Shift, Ctrl and the left button held, the person clicks.
    #[test]
    fn a_press_empties_the_guests_hands_first() {
        for did in [
            Did::Button(1, true),
            Did::Key(CTRL, true),
            Did::Wheel,
            Did::Move(9),
        ] {
            let mut f = holding();
            let all = LetGo {
                keys: vec![SHIFT, CTRL],
                buttons: 1,
            };
            assert_eq!(f.person(did, 20), Some(all), "{did:?}");
            // Nothing of the guest comes between the person's press and its end.
            for did in [
                Did::Key(SHIFT, true),
                Did::Button(1, true),
                Did::Wheel,
                Did::Move(500),
            ] {
                assert!(!f.guest(did, 21), "{did:?}");
            }
            // Nor its late end of a press: the person holds this button now.
            assert!(!f.guest(Did::Button(1, false), 22));
            assert!(!f.guest(Did::Key(SHIFT, false), 22));
        }
    }

    #[test]
    fn the_guest_goes_on_when_the_person_is_still() {
        let mut f = Fence::default();
        assert!(f.person(Did::Button(1, true), 100).is_some());
        // Held for long: still the person's.
        assert!(!f.guest(Did::Move(3), 100 + REST + 1));
        assert!(f.person(Did::Button(1, false), 2_000).is_some());
        assert!(!f.guest(Did::Move(3), 2_000 + REST - 1));
        assert!(f.guest(Did::Move(3), 2_000 + REST));
        // The end of a press that nobody saw doesn't keep the guest out for ever.
        assert!(f.person(Did::Button(2, true), 5_000).is_some());
        assert!(!f.guest(Did::Wheel, 5_000 + HOLDS - 1));
        assert!(f.guest(Did::Wheel, 5_000 + HOLDS));
    }

    #[test]
    fn a_trembling_mouse_is_no_hand() {
        let mut f = holding();
        for n in 0..100 {
            assert_eq!(f.person(Did::Move(1), 1_000 + n * 200), None);
        }
        assert!(f.guest(Did::Move(1), 30_000));
        // Slowly, but on its way.
        let moves = (0..8).filter_map(|n| f.person(Did::Move(1), 40_000 + n * 10));
        assert_eq!(moves.count(), 1);
    }

    #[test]
    fn taken_back_is_for_good() {
        let mut f = holding();
        assert_eq!(f.take_back().buttons, 1);
        for did in [Did::Key(SHIFT, true), Did::Button(1, true), Did::Move(1)] {
            assert!(!f.guest(did, 1_000_000));
        }
        assert!(f.take_back().is_empty());
    }

    #[test]
    fn what_a_guest_holds_is_bounded() {
        let mut f = Fence::default();
        let key = |code| Vk {
            code,
            extended: false,
        };
        let went = (0..=255).filter(|c| f.guest(Did::Key(key(*c), true), 0));
        assert_eq!(went.count(), MAX_DOWN);
        // A key that repeats is one key.
        assert!(f.guest(Did::Key(key(0), true), 0));
        assert!(f.guest(Did::Key(key(0), false), 0));
        assert!(!f.guest(Did::Key(key(0), false), 0));
    }
}
