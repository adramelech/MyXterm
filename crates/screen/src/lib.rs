//! This computer's own screen for a guest (SRV-102): what is on it ([`Source`]), and the guest's keys and mouse
//! ([`Hand`]).
//!
//! - [`keys`]: from the key symbols a guest sends to keys of this keyboard. Only symbols on a list have a key.
//! - [`input`]: the rules around every event, the same on every system: look first, never into MyXterm's own windows,
//!   and let go of everything at the end.
//! - [`fake`]: a screen and a hand for tests.
//! - [`shape`]: Windows' pointer pictures.
//! - `who`: which program is at the other end of a connection.
//! - [`person`]: the person at the computer comes before the guest. `win_person` sees the person's input on Windows; X11 has
//!   nothing of the kind yet.
//! - `win`: Windows. With `win_person` the only files with unsafe code.
//! - `x11`: Linux with an X server, with `evdev` (its keyboard), `linger` (what stays grey) and `session` (logind). `linux`: processes.
//!
//! Nothing here knows a guest, a socket or a permission: who may do what is decided by the caller.

#![deny(unsafe_code)]

#[cfg(any(target_os = "linux", test))]
mod evdev;
pub mod fake;
pub mod input;
pub mod keys;
#[cfg(any(target_os = "linux", test))]
mod linger;
#[cfg(target_os = "linux")]
pub mod linux;
pub mod person;
#[cfg(any(target_os = "linux", test))]
mod session;
pub mod shape;
#[cfg(any(windows, target_os = "linux", test))]
mod who;
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod win;
#[cfg(windows)]
#[allow(unsafe_code)]
mod win_person;
#[cfg(target_os = "linux")]
pub mod x11;

use std::time::Duration;

use myxterm_picture::{Board, Damage, Move, Placed, Pointer};

/// One monitor, in pixels of the whole desktop (which can start left of or above 0).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    /// The system's own number for it. Good until the monitors change: then another one may get it.
    pub id: isize,
    /// The system's name for the device at this place, the same for as long as it is plugged in there.
    pub device: String,
    pub x: i32,
    pub y: i32,
    pub width: u16,
    pub height: u16,
    /// The one with the taskbar.
    pub first: bool,
}

impl Monitor {
    /// Whether `now` is this very monitor, perhaps with another size. Not only the number: after sleep or at a dock the
    /// system can give it to another one. One that lies somewhere else on the desktop counts as another one, too.
    pub fn is(&self, now: &Monitor) -> bool {
        self.lies(now, false) && self.device == now.device
    }

    /// The same number and place, `whole`: and size.
    fn lies(&self, now: &Monitor, whole: bool) -> bool {
        (self.id, self.x, self.y) == (now.id, now.x, now.y)
            && (!whole || (self.width, self.height) == (now.width, now.height))
    }
}

/// The last picture, and what is new in it since the call of [`Source::next`] before.
pub struct Picture {
    pub board: Board,
    /// What moved, in this order, before anything in `damage` changed. At most [`MAX_MOVES`].
    pub moves: Vec<Move>,
    pub damage: Damage,
    /// The pointer's look and place; `None` while it is hidden or on another monitor.
    pub pointer: Option<Pointer>,
    pub at: Option<(i32, i32)>,
    /// The pointer's look or place is new.
    pub pointed: bool,
}

/// The most moves in one change.
pub const MAX_MOVES: usize = 64;

impl Picture {
    /// `None` for a size no picture may have.
    pub fn new(width: u16, height: u16) -> Option<Picture> {
        Some(Picture {
            board: Board::new(width, height)?,
            moves: Vec::with_capacity(MAX_MOVES),
            damage: Damage::new(width, height)?,
            pointer: None,
            at: None,
            pointed: false,
        })
    }

    /// The pointer where it is drawn.
    pub fn placed(&self) -> Option<Placed<'_>> {
        let (pointer, (x, y)) = (self.pointer.as_ref()?, self.at?);
        Some(Placed { pointer, x, y })
    }

    fn nothing_new(&mut self) {
        self.moves.clear();
        self.damage.clear();
        self.pointed = false;
    }

    fn is_new(&self) -> bool {
        self.pointed || !self.moves.is_empty() || !self.damage.is_empty()
    }
}

/// Why there is no picture now. The guest sees grey, and its input is dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Away {
    /// The system asks its own question (User Account Control); nobody but the person can see and answer it.
    SecureDesktop,
    Locked,
    /// Another user is at the screen, or the remote desktop window was closed.
    OtherSession,
    /// The monitor has another size, place or is gone. Goes on with [`monitors`] and a new source.
    Changed,
    /// The system's number for what went wrong.
    Failed(i32),
}

/// A pointer in black and white: two masks of `width` x `height / 2`, one below the other, 4 bytes for each pixel, a set
/// bit is white. Its height and pixels as a pointer with a mask in the fourth byte. Another program made it: sizes that
/// don't fit give nothing.
#[cfg(any(windows, test))]
fn one_mask(width: u32, height: u32, bits: &[u8]) -> Option<(u32, Vec<u8>)> {
    let height = height / 2;
    let len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let (and, or) = (bits.get(..len)?, bits.get(len..len.checked_mul(2)?)?);
    let pixels = and.as_chunks::<4>().0.iter().zip(or.as_chunks::<4>().0);
    let out = pixels.flat_map(|(a, x)| [x[0], x[0], x[0], if a[0] == 0 { 0 } else { 255 }]);
    Some((height, out.collect()))
}

/// A screen that is looked at. Lives on a thread of its own: [`Source::next`] waits.
pub trait Source {
    /// Waits for a change, at most `wait`, and brings `into` up to date. Whether anything is new. After an error the
    /// next call tries again; it is the caller who gives up.
    fn next(&mut self, wait: Duration, into: &mut Picture) -> Result<bool, Away>;
}

/// What became of an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Done,
    /// A window of MyXterm is there: dropped.
    Ours,
    /// The window belongs to a program with higher rights: dropped, as the system would do without saying so.
    Higher,
    /// Another window came to the front a moment ago: dropped, the caller may try again soon.
    Resting,
    /// Not on the list of keys, or 16 are already held down.
    NoSuchKey,
    /// Lock screen, question of the system, another session.
    Away,
    /// Nobody would see it if the person at the computer pressed something now: nothing may be held down.
    Unwatched,
    /// The system refused.
    Failed,
}

/// The guest's keys and mouse. Everything that is still held down is let go when it is dropped.
pub trait Hand {
    /// `sym` is an X11 key symbol.
    fn key(&mut self, sym: u32, down: bool) -> Hit;
    /// `x` and `y` in the shared picture; `buttons` as VNC numbers them (1 left, 2 middle, 4 right, 8 to 64 wheel up,
    /// down, left, right).
    fn pointer(&mut self, x: u16, y: u16, buttons: u8) -> Hit;
    fn release_all(&mut self);
    /// What is down now, for whoever must let it go if this process can't.
    fn held(&self) -> input::Held;
    /// What the person at the computer did since the last question.
    fn person(&mut self) -> person::Person {
        person::Person::default()
    }
    /// To be asked now and then while something is held: whether a press of the person would still be seen. If not,
    /// everything was let go.
    fn watched(&mut self) -> bool {
        true
    }
    /// Everything was let go already, before the person's own press: nothing more is done about it.
    fn forget(&mut self) {}
}

impl<H: Hand + ?Sized> Hand for Box<H> {
    fn key(&mut self, sym: u32, down: bool) -> Hit {
        (**self).key(sym, down)
    }

    fn pointer(&mut self, x: u16, y: u16, buttons: u8) -> Hit {
        (**self).pointer(x, y, buttons)
    }

    fn release_all(&mut self) {
        (**self).release_all();
    }

    fn held(&self) -> input::Held {
        (**self).held()
    }

    fn person(&mut self) -> person::Person {
        (**self).person()
    }

    fn watched(&mut self) -> bool {
        (**self).watched()
    }

    fn forget(&mut self) {
        (**self).forget();
    }
}

#[cfg(test)]
mod tests {
    use super::one_mask;

    #[test]
    fn a_black_and_white_pointer_of_any_size_is_read_or_left_out() {
        // Two pixels: the first white and opaque, the second leaves the screen as it is.
        let bits = [[0; 4], [255; 4], [255; 4], [0; 4]].concat();
        let (h, out) = one_mask(2, 2, &bits).unwrap();
        assert_eq!((h, out), (1, vec![255, 255, 255, 0, 0, 0, 0, 255]));
        // An odd width and an odd height: no half pixel (this ended the thread before, code review S6).
        for (w, h) in [(1, 1), (3, 3), (33, 65), (5, 2), (0, 0), (0, 7)] {
            let bits = vec![255; (w * h * 4) as usize];
            let (half, out) = one_mask(w, h, &bits).unwrap();
            assert_eq!((half, out.len() as u32), (h / 2, w * (h / 2) * 4));
        }
        assert_eq!(one_mask(4, 4, &[0; 63]), None);
        assert_eq!(one_mask(u32::MAX, u32::MAX, &[0; 64]), None);
    }
}
