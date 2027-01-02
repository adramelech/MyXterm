//! Who may do what. The only caller of [`Hand`].
//!
//! - There is no hand until the app gives control to one guest, and none after it was taken back. In a run where
//!   guests only look, no fault in here can reach the keyboard.
//! - The app must say every 2 s that its bar is on the screen. Before the first time the picture is grey. After [`QUIET`] without that the picture is grey and
//!   input is dropped, after [`GONE`] the run ends. So a hung app doesn't leave a guest at the keyboard.
//! - What is held down is let go when control is taken back, when the guest leaves, when it is silent for [`SILENT`]
//!   and when the picture turns grey. The app has the list of it ([`Gate::held_news`]) in case this process dies.
//! - The person at the computer comes first ([`myxterm_screen::person`]): a press or a move of the person's empties the
//!   guest's hands, and what the guest still holds counts again only when it was let go and pressed anew. The key that takes
//!   control back works in here, without the app.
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
/// The same for the mouse: its buttons and the steps of its wheel, and how often it moves.
pub const MAX_CLICKS_PER_SECOND: u32 = 100;
pub const MAX_MOVES_PER_SECOND: u32 = 1000;

/// Why an event went nowhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dropped {
    /// This guest only looks.
    NoControl,
    /// The picture is grey.
    Grey,
    /// The person at the computer uses mouse or keyboard, or did when this was pressed.
    Person,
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
    /// The second that is counted, and what came in it.
    second: Instant,
    presses: u32,
    clicks: u32,
    moves: u32,
    /// Buttons as the guest has them, and those of them that were too many: they stay up until they are let go.
    buttons: u8,
    refused: u8,
    /// Keys as the guest has them; `true`: not pressed here, or let go by the person's doing.
    syms: Vec<(u32, bool)>,
    checked: Instant,
}

/// While a guest holds something: so often it is asked whether the person's press would be seen.
const CHECK: Duration = Duration::from_millis(500);
/// More keys than one guest holds.
const MAX_SYMS: usize = 32;

impl<H> Control<H> {
    fn count(&mut self, now: Instant) {
        if now.saturating_duration_since(self.second) >= Duration::from_secs(1) {
            self.second = now;
            (self.presses, self.clicks, self.moves) = (0, 0, 0);
        }
    }

    /// The guest's hands were emptied here: what it still holds begins nothing anew.
    fn empty(&mut self) {
        self.refused = self.buttons;
        self.syms.iter_mut().for_each(|s| s.1 = true);
    }
}

pub struct Gate<H: Hand> {
    control: Option<Control<H>>,
    beat: Instant,
    /// The app has said it at least once.
    seen: bool,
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
            seen: false,
            away: false,
            grey_since: Some(now),
            told: Held::default(),
        }
    }

    /// The app says: the bar is on the screen.
    pub fn beat(&mut self, now: Instant) {
        self.pass(now);
        (self.beat, self.seen) = (now, true);
        self.shade(now);
    }

    /// `true`: the guests see grey instead of the screen.
    pub fn grey(&self) -> bool {
        self.grey_since.is_some()
    }

    /// Grey only because the app didn't say anything yet: that is no news for it.
    pub fn new_yet(&self) -> bool {
        !self.seen
    }

    pub fn in_control(&self) -> Option<u64> {
        self.control.as_ref().map(|c| c.guest)
    }

    /// Gives control to `guest`, and takes it from whoever had it. `make` builds the hand; it isn't called while the
    /// picture is grey, and it can say no. Whether the guest has control now.
    pub fn give(&mut self, guest: u64, now: Instant, make: impl FnOnce() -> Option<H>) -> bool {
        self.pass(now);
        self.take_back();
        if self.grey() {
            return false;
        }
        let Some(hand) = make() else {
            return false;
        };
        self.control = Some(Control {
            guest,
            hand,
            heard: now,
            second: now,
            presses: 0,
            clicks: 0,
            moves: 0,
            buttons: 0,
            refused: 0,
            syms: Vec::new(),
            checked: now,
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
        let open = self.open(guest, now);
        if let Some(c) = self.control.as_mut().filter(|c| c.guest == guest) {
            let at = c.syms.iter().position(|(s, _)| *s == sym);
            match (at, down) {
                // A repeat.
                (Some(i), true) if c.syms[i].1 => return Err(Dropped::Person),
                (Some(_), true) => {}
                (Some(i), false) => {
                    c.syms.remove(i);
                }
                (None, true) if c.syms.len() < MAX_SYMS => c.syms.push((sym, open.is_err())),
                (None, _) => {}
            }
        }
        open?;
        let c = self.control.as_mut().ok_or(Dropped::NoControl)?;
        if c.hand.held().is_empty() {
            c.checked = now;
        }
        if down {
            c.count(now);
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
        let open = self.open(guest, now);
        if open.is_err()
            && let Some(c) = self.control.as_mut().filter(|c| c.guest == guest)
        {
            (c.refused, c.buttons) = (buttons, buttons);
        }
        open?;
        let c = self.control.as_mut().ok_or(Dropped::NoControl)?;
        if c.hand.held().is_empty() {
            c.checked = now;
        }
        c.count(now);
        let pressed = buttons & !c.buttons;
        let changed = buttons != c.buttons;
        c.buttons = buttons;
        c.refused &= buttons;
        if pressed != 0 {
            if c.clicks >= MAX_CLICKS_PER_SECOND {
                c.refused |= pressed;
            }
            c.clicks = c.clicks.saturating_add(1);
        } else if !changed {
            if c.moves >= MAX_MOVES_PER_SECOND {
                return Err(Dropped::TooMany);
            }
            c.moves = c.moves.saturating_add(1);
        }
        // Where the pointer is always goes with it, and so does a button that is let go.
        let hit = c.hand.pointer(x, y, buttons & !c.refused);
        match pressed & c.refused {
            0 => Ok(hit),
            _ => Err(Dropped::TooMany),
        }
    }

    /// To be called at [`Gate::next`] at the latest.
    pub fn pass(&mut self, now: Instant) -> Passed {
        self.person();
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
        if let Some(c) = &mut self.control
            && now.saturating_duration_since(c.checked) >= CHECK
            && !c.hand.held().is_empty()
        {
            c.checked = now;
            if !c.hand.watched() {
                c.empty();
            }
        }
        passed
    }

    /// What the person at the computer did. Whether the guest's input is dropped because of it.
    fn person(&mut self) -> bool {
        let Some(c) = &mut self.control else {
            return false;
        };
        let p = c.hand.person();
        if p.came || p.back {
            match p.left {
                true => c.hand.release_all(),
                false => c.hand.forget(),
            }
            c.empty();
        }
        if p.back {
            self.take_back();
        }
        p.busy
    }

    /// When time changes something next, if nothing happens before.
    pub fn next(&self, now: Instant) -> Instant {
        let held = |c: &&Control<H>| !c.hand.held().is_empty();
        let holds = self.control.as_ref().filter(held);
        let silent = holds.map(|c| c.heard + SILENT);
        let check = holds.map(|c| c.checked + CHECK);
        let grey = match (&self.control, self.grey_since) {
            (Some(_), Some(t)) => Some(t + GREY),
            _ => None,
        };
        [
            Some(self.beat + QUIET),
            Some(self.beat + GONE),
            silent,
            check,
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

    fn open(&mut self, guest: u64, now: Instant) -> Result<(), Dropped> {
        self.pass(now);
        let (grey, busy) = (self.grey(), self.person());
        match &mut self.control {
            Some(c) if c.guest == guest => {
                c.heard = now;
                match (grey, busy) {
                    (true, _) => Err(Dropped::Grey),
                    (_, true) => Err(Dropped::Person),
                    _ => Ok(()),
                }
            }
            _ => Err(Dropped::NoControl),
        }
    }

    fn shade(&mut self, now: Instant) {
        let grey = self.away || !self.seen || now.saturating_duration_since(self.beat) >= QUIET;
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
