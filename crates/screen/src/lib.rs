//! This computer's own screen for a guest (SRV-102): what is on it ([`Source`]), and the guest's keys and mouse
//! ([`Hand`]).
//!
//! - [`keys`]: from the key symbols a guest sends to keys of this keyboard. Only symbols on a list have a key.
//! - [`input`]: the rules around every event, the same on every system: look first, never into MyXterm's own windows,
//!   and let go of everything at the end.
//! - [`fake`]: a screen and a hand for tests.
//! - [`shape`]: Windows' pointer pictures.
//! - `win`: Windows. The only file with unsafe code.
//!
//! Nothing here knows a guest, a socket or a permission: who may do what is decided by the caller.

#![deny(unsafe_code)]

pub mod fake;
pub mod input;
pub mod keys;
pub mod shape;
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod win;

use std::time::Duration;

use myxterm_picture::{Board, Damage, Move, Placed, Pointer};

/// One monitor, in pixels of the whole desktop (which can start left of or above 0).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    /// The system's own number for it. Good until the monitors change.
    pub id: isize,
    pub x: i32,
    pub y: i32,
    pub width: u16,
    pub height: u16,
    /// The one with the taskbar.
    pub first: bool,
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
}
