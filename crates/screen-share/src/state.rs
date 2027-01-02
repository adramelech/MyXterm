//! Who is in, who has control, and when MyXterm takes no input. No clock in here: every call says what time it is.
//!
//! What the helper says is checked against what the app knows: it can't bring a guest in that nobody let in, nor give
//! control.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use crate::pipe::{Away, Command, End, Event, Held, Program};

pub const GUESTS: usize = 3;
/// Between two looks at the bar while somebody is in.
pub const LOOK: Duration = Duration::from_secs(2);
/// An unanswered question is a no.
pub const ANSWER: Duration = Duration::from_secs(60);
/// After "everything is let go": what was sent before is through by then.
pub const REST: Duration = Duration::from_millis(300);
/// The helper didn't say it let go: it is killed, and a releaser does it.
pub const HANGS: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Guest {
    pub id: u64,
    pub ip: IpAddr,
    pub program: Option<Program>,
    pub since: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Control {
    Nobody,
    Of(u64),
    /// Taken back at this time; the helper hasn't said yet that all is let go.
    Closing(Instant),
    /// Let go at this time.
    Rest(Instant),
}

/// What the app must do now, besides sending commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Do {
    /// Show the question for this guest.
    Ask(u64),
    /// Take the question away.
    AskNoMore(u64),
    /// Control is over without the person's doing: say so.
    ControlLost,
    /// The helper hangs: kill it, and let go of [`Sharing::held`].
    Kill,
    /// The password is used up. Only the person makes a new one: so a "No" stays one.
    PasswordUsed,
    /// Five minutes are left: offer more time.
    Soon,
    Ended(End),
}

pub struct Sharing {
    knocking: Vec<Guest>,
    present: Vec<Guest>,
    control: Control,
    held: Held,
    away: Option<Away>,
    port: Option<u16>,
    /// A page with a secret is in view; the second: the helper covered the picture.
    secret: Option<bool>,
    lock_unknown: bool,
    over: bool,
}

impl Default for Sharing {
    fn default() -> Sharing {
        Sharing {
            knocking: Vec::new(),
            present: Vec::new(),
            control: Control::Nobody,
            held: Held::default(),
            away: None,
            port: None,
            secret: None,
            lock_unknown: false,
            over: false,
        }
    }
}

impl Sharing {
    pub fn present(&self) -> &[Guest] {
        &self.present
    }

    pub fn knocking(&self) -> &[Guest] {
        &self.knocking
    }

    pub fn port(&self) -> Option<u16> {
        self.port
    }

    pub fn away(&self) -> Option<Away> {
        self.away
    }

    /// The system can't be asked whether the screen is locked: the page says so.
    pub fn lock_unknown(&self) -> bool {
        self.lock_unknown
    }

    pub fn in_control(&self) -> Option<u64> {
        match self.control {
            Control::Of(id) => Some(id),
            _ => None,
        }
    }

    /// What is down by a guest's doing. For the releaser, when the helper is gone.
    pub fn held(&self) -> &Held {
        &self.held
    }

    /// The first wall: while this is `false` no window of MyXterm takes a key, a click, a drop or a paste, and nothing
    /// starts by a link, a menu, a shortcut, a script or a program. **Take back** and **End** always work.
    pub fn takes_input(&self, now: Instant) -> bool {
        match self.control {
            Control::Nobody => true,
            Control::Of(_) | Control::Closing(_) => false,
            Control::Rest(since) => now.saturating_duration_since(since) >= REST,
        }
    }

    /// The person's answer. `None`: the question isn't there any more.
    pub fn answer(&mut self, guest: u64, look: bool) -> Option<Command> {
        let at = self.knocking.iter().position(|g| g.id == guest)?;
        let g = self.knocking.remove(at);
        let look = look && !self.over && self.present.len() < GUESTS;
        if look {
            self.present.push(g);
        }
        Some(Command::Answer { guest, look })
    }

    /// The person gives control to somebody who is in. `None`: not now.
    pub fn give(&mut self, guest: u64, now: Instant) -> Option<Command> {
        let free = self.in_control().is_none() && self.takes_input(now);
        let there = self.present.iter().any(|g| g.id == guest);
        if self.over || !free || !there || self.away.is_some() {
            return None;
        }
        self.control = Control::Of(guest);
        Some(Command::Control(Some(guest)))
    }

    /// Also at lock, sleep, change of user, and app lock.
    pub fn take_back(&mut self, now: Instant) -> Option<Command> {
        self.in_control()?;
        self.control = Control::Closing(now);
        Some(Command::Control(None))
    }

    /// A page with a secret wants to be shown, or isn't in view any more. It is shown when [`Sharing::may_show_secret`]
    /// says so, also when nobody is in: somebody may come while it is open.
    pub fn secret(&mut self, on: bool) -> Option<Command> {
        if self.over || on == self.secret.is_some() {
            return None;
        }
        self.secret = on.then_some(false);
        Some(Command::Secret(on))
    }

    pub fn may_show_secret(&self) -> bool {
        self.over || self.secret != Some(false)
    }

    /// No guest gets anything of the screen until the secret is taken back.
    pub fn covered(&self) -> bool {
        self.secret == Some(true)
    }

    /// Whether the bar must be looked at every [`LOOK`]. Without a guest there is no timer.
    pub fn looks(&self) -> bool {
        !self.over && !self.present.is_empty()
    }

    /// The helper is gone, for whatever reason. `Some`: this must be let go by a releaser. Also with nothing in it, when
    /// a guest had control: the helper may have died between a press and its word about it.
    pub fn gone(&mut self, now: Instant) -> Option<Held> {
        let had = matches!(self.control, Control::Of(_) | Control::Closing(_));
        self.over = true;
        self.knocking.clear();
        self.present.clear();
        self.control = match self.control {
            Control::Nobody => Control::Nobody,
            // With the time the releaser needs.
            _ => Control::Rest(now),
        };
        let held = std::mem::take(&mut self.held);
        (had || held != Held::default()).then_some(held)
    }

    /// To be called at least every second while somebody knocks or has control.
    pub fn pass(&mut self, now: Instant, act: &mut Vec<Do>, send: &mut Vec<Command>) {
        let late = |g: &Guest| now.saturating_duration_since(g.since) >= ANSWER;
        while let Some(at) = self.knocking.iter().position(late) {
            let g = self.knocking.remove(at);
            send.push(Command::Answer {
                guest: g.id,
                look: false,
            });
            act.push(Do::AskNoMore(g.id));
        }
        match self.control {
            Control::Closing(since) if now.saturating_duration_since(since) >= HANGS => {
                act.push(Do::Kill);
            }
            Control::Rest(_) if self.takes_input(now) => self.control = Control::Nobody,
            _ => {}
        }
    }

    pub fn event(&mut self, e: Event, now: Instant, act: &mut Vec<Do>, send: &mut Vec<Command>) {
        if self.over {
            return;
        }
        match e {
            Event::Hello(_) | Event::In(_) => {}
            Event::Listening(port) => self.port = Some(port),
            Event::LockUnknown => self.lock_unknown = true,
            Event::Knock { guest, ip, program } => {
                let known = |g: &Guest| g.id == guest;
                let full = self.present.len() + self.knocking.len() >= GUESTS;
                if full || self.present.iter().any(known) || self.knocking.iter().any(known) {
                    send.push(Command::Answer { guest, look: false });
                    return;
                }
                self.knocking.push(Guest {
                    id: guest,
                    ip,
                    program,
                    since: now,
                });
                act.push(Do::Ask(guest));
            }
            Event::Left(guest) => {
                if self.knocking.iter().any(|g| g.id == guest) {
                    act.push(Do::AskNoMore(guest));
                }
                self.knocking.retain(|g| g.id != guest);
                self.present.retain(|g| g.id != guest);
                if self.in_control() == Some(guest) {
                    self.control = Control::Closing(now);
                    act.push(Do::ControlLost);
                }
            }
            Event::Held(held) => self.held = held,
            Event::Closed => {
                self.held = Held::default();
                match self.control {
                    Control::Of(_) => {
                        self.control = Control::Rest(now);
                        act.push(Do::ControlLost);
                    }
                    Control::Closing(_) => self.control = Control::Rest(now),
                    Control::Nobody | Control::Rest(_) => {}
                }
            }
            Event::Away(away) => {
                self.away = away;
                // A question of the system comes and goes; the helper takes control away if it stays.
                if matches!(away, Some(Away::Locked | Away::OtherSession))
                    && let Some(back) = self.take_back(now)
                {
                    send.push(back);
                    act.push(Do::ControlLost);
                }
            }
            Event::Used => act.push(Do::PasswordUsed),
            Event::Soon => act.push(Do::Soon),
            Event::Covered => {
                // An answer to a page that is closed already says nothing about the next one.
                if let Some(covered) = &mut self.secret {
                    *covered = true;
                }
            }
            Event::Ended(end) => act.push(Do::Ended(end)),
        }
    }
}
