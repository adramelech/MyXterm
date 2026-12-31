//! Who may do what. The only caller of [`Hand`].
//!
//! - There is no hand until the app gives control to one guest, and none after it was taken back. In a run where
//!   guests only look, no fault in here can reach the keyboard.
//! - The app must say every 2 s that its bar is on the screen. After [`QUIET`] without that the picture is grey and
//!   input is dropped, after [`GONE`] the run ends. So a hung app doesn't leave a guest at the keyboard.
//! - What is held down is let go when control is taken back, when the guest leaves, when it is silent for [`SILENT`]
//!   and when the picture turns grey. The app has the list of it ([`Gate::held_news`]) in case this process dies.
//! - Control is lost for good when the picture was grey for [`GREY`]: whoever comes back to the computer decides anew.
//!
//! There is no clock in here: every call says what time it is.

use std::time::{Duration, Instant};

use myxterm_screen::input::Held;
use myxterm_screen::{Hand, Hit};

pub const QUIET: Duration = Duration::from_secs(5);
pub const GONE: Duration = Duration::from_secs(15);
pub const SILENT: Duration = Duration::from_secs(3);
pub const GREY: Duration = Duration::from_secs(10);
/// Presses a second. More is a script, not a person.
pub const MAX_KEYS_PER_SECOND: u32 = 100;

/// Why an event went nowhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dropped {
    /// This guest only looks.
    NoControl,
    /// The picture is grey.
    Grey,
    TooMany,
}

/// What time did, for the caller to act on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Passed {
    /// No word from the app for [`GONE`]: end the run.
    pub end: bool,
    /// Control was lost, and nobody took it back.
    pub lost: bool,
}

struct Control<H> {
    guest: u64,
    hand: H,
    heard: Instant,
    /// The second that is counted, and the presses in it.
    second: Instant,
    presses: u32,
}

pub struct Gate<H: Hand> {
    control: Option<Control<H>>,
    beat: Instant,
    /// The screen can't be seen now: lock, a question of the system, another user.
    away: bool,
    grey_since: Option<Instant>,
    told: Held,
}

impl<H: Hand> Gate<H> {
    pub fn new(now: Instant) -> Gate<H> {
        Gate {
            control: None,
            beat: now,
            away: false,
            grey_since: None,
            told: Held::default(),
        }
    }

    /// The app says: the bar is on the screen.
    pub fn beat(&mut self, now: Instant) {
        self.pass(now);
        self.beat = now;
        self.shade(now);
    }

    /// `true`: the guests see grey instead of the screen.
    pub fn grey(&self) -> bool {
        self.grey_since.is_some()
    }

    pub fn in_control(&self) -> Option<u64> {
        self.control.as_ref().map(|c| c.guest)
    }

    /// Gives control to `guest`, and takes it from whoever had it. `make` builds the hand; it isn't called while the
    /// picture is grey. Whether the guest has control now.
    pub fn give(&mut self, guest: u64, now: Instant, make: impl FnOnce() -> H) -> bool {
        self.pass(now);
        self.take_back();
        if self.grey() {
            return false;
        }
        self.control = Some(Control {
            guest,
            hand: make(),
            heard: now,
            second: now,
            presses: 0,
        });
        true
    }

    /// Lets go of everything; afterwards there is no hand.
    pub fn take_back(&mut self) {
        if let Some(mut c) = self.control.take() {
            c.hand.release_all();
        }
    }

    /// Whether this guest had control.
    pub fn left(&mut self, guest: u64) -> bool {
        let had = self.in_control() == Some(guest);
        if had {
            self.take_back();
        }
        had
    }

    /// The screen went away or came back.
    pub fn away(&mut self, away: bool, now: Instant) {
        self.away = away;
        self.shade(now);
    }

    pub fn key(&mut self, guest: u64, sym: u32, down: bool, now: Instant) -> Result<Hit, Dropped> {
        let c = self.open(guest, now)?;
        if down {
            if now.saturating_duration_since(c.second) >= Duration::from_secs(1) {
                (c.second, c.presses) = (now, 0);
            }
            if c.presses >= MAX_KEYS_PER_SECOND {
                return Err(Dropped::TooMany);
            }
            c.presses = c.presses.saturating_add(1);
        }
        // A key that is let go always goes through: it does something only if it was pressed here before.
        Ok(c.hand.key(sym, down))
    }

    pub fn pointer(
        &mut self,
        guest: u64,
        (x, y): (u16, u16),
        buttons: u8,
        now: Instant,
    ) -> Result<Hit, Dropped> {
        Ok(self.open(guest, now)?.hand.pointer(x, y, buttons))
    }

    /// To be called at [`Gate::next`] at the latest.
    pub fn pass(&mut self, now: Instant) -> Passed {
        self.shade(now);
        let mut passed = Passed {
            end: now.saturating_duration_since(self.beat) >= GONE,
            lost: false,
        };
        let long = |t: Instant| now.saturating_duration_since(t) >= GREY;
        if passed.end || self.grey_since.is_some_and(long) {
            passed.lost = self.control.is_some();
            self.take_back();
        }
        if let Some(c) = &mut self.control
            && now.saturating_duration_since(c.heard) >= SILENT
            && !c.hand.held().is_empty()
        {
            c.hand.release_all();
        }
        passed
    }

    /// When time changes something next, if nothing happens before.
    pub fn next(&self, now: Instant) -> Instant {
        let held = |c: &&Control<H>| !c.hand.held().is_empty();
        let silent = self.control.as_ref().filter(held).map(|c| c.heard + SILENT);
        let grey = match (&self.control, self.grey_since) {
            (Some(_), Some(t)) => Some(t + GREY),
            _ => None,
        };
        [
            Some(self.beat + QUIET),
            Some(self.beat + GONE),
            silent,
            grey,
        ]
        .into_iter()
        .flatten()
        .filter(|t| *t > now)
        .min()
        .unwrap_or(now)
    }

    /// What is held down, if that is new since the last call. To be told to the app at once.
    pub fn held_news(&mut self) -> Option<Held> {
        let held = self
            .control
            .as_ref()
            .map_or_else(Held::default, |c| c.hand.held());
        if held == self.told {
            return None;
        }
        self.told.clone_from(&held);
        Some(held)
    }

    fn open(&mut self, guest: u64, now: Instant) -> Result<&mut Control<H>, Dropped> {
        self.pass(now);
        let grey = self.grey();
        match &mut self.control {
            Some(c) if c.guest == guest => {
                c.heard = now;
                match grey {
                    true => Err(Dropped::Grey),
                    false => Ok(c),
                }
            }
            _ => Err(Dropped::NoControl),
        }
    }

    fn shade(&mut self, now: Instant) {
        let grey = self.away || now.saturating_duration_since(self.beat) >= QUIET;
        match (grey, self.grey_since) {
            (true, None) => {
                self.grey_since = Some(now);
                if let Some(c) = &mut self.control {
                    c.hand.release_all();
                }
            }
            (false, Some(_)) => self.grey_since = None,
            _ => {}
        }
    }
}
