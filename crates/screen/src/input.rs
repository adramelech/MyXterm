//! The rules around every event, the same on every system. A [`Desk`] is what the system can do; [`Rules`] is the
//! [`Hand`] that uses it.
//!
//! These rules are the second wall. The first is the app's: while a guest has control, MyXterm takes no input at all.
//!
//! - **Look, then act.** A key goes to the window in front, so that window is looked at. A button goes to what is under
//!   the pointer: the pointer moves first, then the look, then the press; a press never carries a place with it.
//! - **Not into a window of ours**, nor of a program with higher rights, nor while the lock screen or a question of the
//!   system is there. Letting go is always allowed, or a key would stay down.
//! - **A button is never let go over a window of ours**: that would drop there what the guest drags. First Escape, which
//!   ends a drag, then the pointer goes elsewhere, then the button.
//! - **Nothing stays down that the watch for the person didn't see** ([`Desk::watched`]): the person's own press could not
//!   end it.

use crate::keys::{ESCAPE, Keys, Layout, Stroke, Vk};
use crate::person::Person;
use crate::{Hand, Hit, Monitor};

/// What an event would meet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Meets {
    Free,
    Ours,
    Higher,
    /// The window in front changed a moment ago.
    Resting,
    Away,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

/// What the system can do. Each call is asked anew: nothing is remembered between a look and the event after it.
pub trait Desk: Layout {
    /// The window in front, where keys go.
    fn front(&mut self) -> Meets;
    /// What lies under the pointer now, where buttons go.
    fn under_pointer(&mut self) -> Meets;
    /// The same for a place of the desktop.
    fn at(&mut self, x: i32, y: i32) -> Meets;
    fn strokes(&mut self, strokes: &[Stroke]) -> bool;
    fn move_to(&mut self, x: i32, y: i32) -> bool;
    fn button(&mut self, button: Button, down: bool) -> bool;
    /// One notch: right and down are positive.
    fn wheel(&mut self, right: i8, down: i8) -> bool;
    /// Whether the person at the computer would be seen now, and the last press was. `true` where nobody looks yet.
    fn watched(&mut self) -> bool {
        true
    }
    /// The same, after a look whether it is really so.
    fn probe(&mut self) -> bool {
        self.watched()
    }
    /// See [`Hand::person`].
    fn person(&mut self) -> Person {
        Person::default()
    }
}

/// What is held down, in a form another process can take over.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub keys: Vec<Vk>,
    /// The first three bits of VNC's button mask.
    pub buttons: u8,
}

impl Held {
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.buttons == 0
    }
}

const BUTTONS: [(u8, Button); 3] = [(1, Button::Left), (2, Button::Middle), (4, Button::Right)];
const WHEEL: [(u8, i8, i8); 4] = [(8, 0, -1), (16, 0, 1), (32, -1, 0), (64, 1, 0)];

/// [`Hand`] over a [`Desk`], for one monitor.
pub struct Rules<D: Desk> {
    pub desk: D,
    monitor: Monitor,
    keys: Keys,
    /// Buttons that are down here.
    down: u8,
    /// The mask the guest sent last.
    said: u8,
    out: Vec<Stroke>,
}

impl<D: Desk> Rules<D> {
    pub fn new(desk: D, monitor: Monitor) -> Rules<D> {
        Rules {
            desk,
            monitor,
            keys: Keys::default(),
            down: 0,
            said: 0,
            out: Vec::with_capacity(32),
        }
    }

    /// Takes over what another process held down, only to let it go: dropping this does it.
    pub fn holding(desk: D, monitor: Monitor, held: &Held) -> Rules<D> {
        let mut rules = Rules::new(desk, monitor);
        rules.keys = Keys::taken_over(&held.keys);
        rules.down = held.buttons & 7;
        rules
    }

    fn unwatched(&mut self) -> Hit {
        // What the guest has down isn't pressed again by its next word.
        let said = self.said;
        self.release_all();
        self.said = said;
        Hit::Unwatched
    }

    fn send(&mut self) -> bool {
        let ok = self.out.is_empty() || self.desk.strokes(&self.out);
        self.out.clear();
        ok
    }

    /// A place on the shared monitor and on no window of ours.
    fn elsewhere(&mut self) -> (i32, i32) {
        let m = &self.monitor;
        let (w, h) = (i32::from(m.width), i32::from(m.height));
        let place = |i: i32, n: i32, from: i32| from.saturating_add(n.saturating_mul(i) / 8);
        let corner = (m.x.saturating_add(w).saturating_sub(1), m.y);
        let mut places: Vec<(i32, i32)> = Vec::with_capacity(64);
        for row in 0..8 {
            places.extend((0..8).map(|col| (place(col, w, m.x), place(row, h, m.y))));
        }
        places
            .into_iter()
            .find(|(x, y)| self.desk.at(*x, *y) == Meets::Free)
            // Ours cover everything: Escape has ended the drag, and the app takes no input.
            .unwrap_or(corner)
    }

    fn let_go(&mut self, bits: u8) -> bool {
        let bits = bits & self.down;
        if bits == 0 {
            return true;
        }
        if self.desk.under_pointer() == Meets::Ours {
            self.desk
                .strokes(&[Stroke::Key(ESCAPE, true), Stroke::Key(ESCAPE, false)]);
            let (x, y) = self.elsewhere();
            self.desk.move_to(x, y);
        }
        let mut ok = true;
        for (bit, button) in BUTTONS {
            if bits & bit != 0 {
                ok &= self.desk.button(button, false);
            }
        }
        self.down &= !bits;
        ok
    }
}

fn refused(m: Meets) -> Hit {
    match m {
        Meets::Free => Hit::Done,
        Meets::Ours => Hit::Ours,
        Meets::Higher => Hit::Higher,
        Meets::Resting => Hit::Resting,
        Meets::Away => Hit::Away,
    }
}

fn done(ok: bool) -> Hit {
    if ok { Hit::Done } else { Hit::Failed }
}

impl<D: Desk> Hand for Rules<D> {
    fn key(&mut self, sym: u32, down: bool) -> Hit {
        if !down {
            self.keys.release(sym, &mut self.out);
            return done(self.send());
        }
        let meets = self.desk.front();
        if meets != Meets::Free {
            return refused(meets);
        }
        if !self.desk.watched() {
            return self.unwatched();
        }
        if !self.keys.press(sym, &self.desk, &mut self.out) {
            return Hit::NoSuchKey;
        }
        let ok = self.send();
        if !self.desk.watched() {
            return self.unwatched();
        }
        done(ok)
    }

    fn pointer(&mut self, x: u16, y: u16, buttons: u8) -> Hit {
        let m = &self.monitor;
        let clamp = |at: u16, size: u16| i32::from(at.min(size.saturating_sub(1)));
        let (x, y) = (
            m.x.saturating_add(clamp(x, m.width)),
            m.y.saturating_add(clamp(y, m.height)),
        );
        let new = buttons & !self.said;
        let gone = self.said & !buttons;
        self.said = buttons;
        let mut hit = match self.desk.front() {
            Meets::Away => Hit::Away,
            _ => done(self.desk.move_to(x, y)),
        };
        if !self.let_go(gone) {
            hit = Hit::Failed;
        }
        if new == 0 || hit == Hit::Away {
            return hit;
        }
        let meets = self.desk.under_pointer();
        if meets != Meets::Free {
            return refused(meets);
        }
        if !self.desk.watched() {
            return self.unwatched();
        }
        for (bit, button) in BUTTONS {
            if new & bit != 0 {
                if !self.desk.button(button, true) {
                    return Hit::Failed;
                }
                self.down |= bit;
                if !self.desk.watched() {
                    return self.unwatched();
                }
            }
        }
        for (bit, right, down) in WHEEL {
            if new & bit != 0 && !self.desk.wheel(right, down) {
                return Hit::Failed;
            }
        }
        hit
    }

    fn release_all(&mut self) {
        // The button before the keys: a file dragged with Ctrl is copied, not moved. Over a window of ours the drag is
        // ended by Escape, and with the guest's Ctrl and Shift that would open the Task Manager: there the keys go first.
        if self.down != 0 && self.desk.under_pointer() != Meets::Ours {
            self.let_go(self.down);
        }
        self.keys.release_all(&mut self.out);
        self.send();
        self.let_go(self.down);
        self.said = 0;
    }

    fn held(&self) -> Held {
        Held {
            keys: self.keys.down().collect(),
            buttons: self.down,
        }
    }

    fn person(&mut self) -> Person {
        self.desk.person()
    }

    fn watched(&mut self) -> bool {
        // Windows calls no hook for a window of somebody mightier, and the guest has nothing to hold there.
        if self.desk.front() != Meets::Away && self.desk.probe() {
            return true;
        }
        self.unwatched();
        false
    }

    fn forget(&mut self) {
        self.keys = Keys::default();
        (self.down, self.said) = (0, 0);
    }
}

impl<D: Desk> Drop for Rules<D> {
    fn drop(&mut self) {
        self.release_all();
    }
}
