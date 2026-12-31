//! Anti-idle (SSH-115): a firewall or a shell ends a session in which nobody presses a key (`exec-timeout`, `TMOUT`). For a
//! session where the user wants it, MyXterm presses one from time to time. A key at the wrong moment is an answer, so there
//! is one positive rule: only at a prompt that is known, with nothing behind it (review THREE_REQUESTS_R1, A1 to A18).
//!
//! This crate decides and remembers. The pane looks at its screen, has the one timer, and writes.

use std::time::{Duration, Instant};

/// Minutes without a key and without output.
pub const MINUTES: std::ops::RangeInclusive<u16> = 1..=60;
pub const DEFAULT_MINUTES: u16 = 4;
/// Hours after the person's last own key at which it ends. There is no "for ever".
pub const HOURS: [u8; 5] = [1, 2, 4, 8, 12];
pub const DEFAULT_HOURS: u8 = 2;
/// Finished lines in a row at the same prompt that make it known.
pub const LINES: u8 = 3;
/// After the keys the line must be the bare prompt again within this time.
pub const SETTLE: Duration = Duration::from_secs(2);
/// A prompt is at most this long, in characters.
pub const MAX_PROMPT: usize = 256;
/// On a line without connections (serial): output this long after the last key came by itself, a reboot perhaps.
const UNASKED: Duration = Duration::from_secs(10);
/// A timer that fires this much too late means the computer slept.
const SLEPT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Keys {
    /// A space and then Backspace: nothing stays on the line.
    #[default]
    SpaceBackspace,
    /// For devices that count finished lines only. If the device asks something at that moment, it is the answer.
    Enter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Setting {
    pub minutes: u16,
    pub hours: u8,
    pub keys: Keys,
}

impl Default for Setting {
    fn default() -> Setting {
        Setting {
            minutes: DEFAULT_MINUTES,
            hours: DEFAULT_HOURS,
            keys: Keys::default(),
        }
    }
}

impl Setting {
    /// Values a file could hold that the window doesn't offer.
    pub fn valid(&self) -> bool {
        MINUTES.contains(&self.minutes) && HOURS.contains(&self.hours)
    }

    fn quiet(&self) -> Duration {
        Duration::from_secs(u64::from(self.minutes) * 60)
    }

    fn end(&self) -> Duration {
        Duration::from_secs(u64::from(self.hours) * 3600)
    }
}

/// The part of an administrator's policy for this. It only takes away. There is no policy file yet (P1), so
/// [`Policy::current`] forbids nothing; the paths are exercised by tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Policy {
    pub forbid: bool,
    pub forbid_prod: bool,
    pub forbid_enter: bool,
    pub max_hours: Option<u8>,
}

impl Policy {
    pub fn current() -> Policy {
        Policy::default()
    }

    /// Whether it may be on at all.
    pub fn allows(&self, prod: bool) -> bool {
        !self.forbid && !(prod && self.forbid_prod)
    }

    /// What is left of `s`; `None`: nothing.
    pub fn tighten(&self, mut s: Setting, prod: bool) -> Option<Setting> {
        if !self.allows(prod) || !s.valid() || (self.forbid_enter && s.keys == Keys::Enter) {
            return None;
        }
        s.hours = s.hours.min(self.max_hours.unwrap_or(u8::MAX));
        (s.hours > 0).then_some(s)
    }
}

/// The prompt, learned from the lines the person ended with Enter.
#[derive(Default)]
struct Learned {
    prompt: String,
    /// Lines in a row that stood behind it.
    lines: u8,
    /// Lines in a row, each with another prompt than the one before it.
    others: u8,
}

// A prompt can name a host or a customer.
impl std::fmt::Debug for Learned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Learned({} lines)", self.lines)
    }
}

/// A line that was ended with Enter.
#[derive(Debug, Clone, Copy)]
pub enum Line<'a> {
    /// Its text was typed key by key and stood behind this.
    Behind(&'a str),
    /// Not followed key by key (completion, the shell's history, nothing typed): all that stood before the cursor.
    Whole(&'a str),
    /// Not to be read: the other screen, or a question for a secret.
    Unread,
}

impl Learned {
    fn line(&mut self, line: Line<'_>) {
        match line {
            Line::Behind(p) if p.trim().is_empty() || p.chars().count() > MAX_PROMPT => {
                self.forget();
            }
            Line::Behind(p) if p == self.prompt => {
                self.lines = self.lines.saturating_add(1);
                self.others = 0;
            }
            Line::Behind(p) => {
                self.others = self.others.saturating_add(1);
                self.lines = 1;
                self.prompt = p.to_owned();
            }
            // Says nothing new about this prompt, but it stood there.
            Line::Whole(w) if self.lines > 0 && w.starts_with(&self.prompt) => {}
            Line::Whole(_) | Line::Unread => self.forget(),
        }
    }

    /// `others` stays: a prompt with a clock in it is a new one each time.
    fn forget(&mut self) {
        self.prompt.clear();
        self.lines = 0;
    }

    fn known(&self) -> Option<&str> {
        (self.lines >= LINES).then_some(self.prompt.as_str())
    }
}

/// The pane at this moment, read in the same turn in which the keys would be written.
#[derive(Debug, Clone, Copy)]
pub struct Look<'a> {
    /// All of the line before the cursor; `None` on the other screen (vim, less).
    pub before: Option<&'a str>,
    /// Something stands behind the cursor.
    pub after: bool,
    /// A program has the mouse or the application cursor keys.
    pub modes: bool,
    /// The pane takes keys: signed in, not locked, nothing else has the line.
    pub open: bool,
    /// Something here is half done: a typed line, kept keys, a card, a paste, a transfer.
    pub pending: bool,
}

/// The clocks a decision needs.
#[derive(Debug, Clone, Copy)]
pub struct Now {
    pub now: Instant,
    /// Since the last byte to the other side, whoever sent it.
    pub since_write: Duration,
    /// Since the last output.
    pub since_output: Duration,
    /// The computer slept since the last call, or its screen is locked.
    pub slept: bool,
    pub screen_locked: bool,
}

/// Why no keys go just now. It isn't over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Not {
    /// No three lines at one prompt yet.
    NoPrompt,
    /// The prompt is another one each time.
    PromptChanges,
    /// Not at the prompt: a program, a question, a pager, a line that was begun.
    NotAtPrompt,
}

/// Why it is over for this connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// By the person, on the strip.
    Person,
    /// Nobody pressed a key for the chosen hours.
    Nobody,
    /// The line wasn't the prompt again after the keys.
    LineChanged,
    Slept,
    ScreenLocked,
    /// MyXterm's own lock.
    AppLocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Do {
    /// Ask again after this time.
    Wait(Duration),
    /// Write these now, in one piece, then ask again after [`SETTLE`].
    Press(Keys),
    Stop(End),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Resting,
    /// These went out: the next look tells whether they were harmless.
    Looking(Keys),
    Ended(End),
}

/// Anti-idle of one connection of one pane.
#[derive(Debug)]
pub struct AntiIdle {
    setting: Setting,
    /// A serial line: its other end can restart without the connection ending.
    line: bool,
    learned: Learned,
    /// The person's last own key or click in this pane.
    person: Instant,
    /// A space and Backspace came back clean on this connection. Never on a serial line, which doesn't end when the cable
    /// goes into another device: there each Enter has a space of its own before it.
    proven: bool,
    step: Step,
    not: Option<Not>,
    pressed: u32,
}

impl AntiIdle {
    pub fn new(setting: Setting, serial: bool, now: Instant) -> AntiIdle {
        AntiIdle {
            setting,
            line: serial,
            learned: Learned::default(),
            person: now,
            proven: false,
            step: Step::Resting,
            not: Some(Not::NoPrompt),
            pressed: 0,
        }
    }

    pub fn setting(&self) -> Setting {
        self.setting
    }

    /// The first look, and the one after each change of the settings.
    pub fn first(&self) -> Duration {
        self.setting.quiet()
    }

    /// The person pressed a key or a mouse button in this pane. Not keys of MyXterm, an agent, a script or another pane.
    pub fn person(&mut self, now: Instant) {
        self.person = now;
    }

    pub fn line(&mut self, line: Line<'_>) {
        if !self.ended() {
            self.learned.line(line);
        }
    }

    /// The person ended it for this connection.
    pub fn stop(&mut self, why: End) {
        self.step = Step::Ended(why);
        self.learned = Learned::default();
        self.not = None;
    }

    pub fn ended(&self) -> bool {
        matches!(self.step, Step::Ended(_))
    }

    pub fn end(&self) -> Option<End> {
        match self.step {
            Step::Ended(why) => Some(why),
            _ => None,
        }
    }

    /// Why the last look pressed nothing, or would not.
    pub fn not(&self) -> Option<Not> {
        match self.learned.known() {
            _ if self.ended() => None,
            Some(_) => self.not.filter(|n| *n == Not::NotAtPrompt),
            None if self.learned.others >= LINES => Some(Not::PromptChanges),
            None => Some(Not::NoPrompt),
        }
    }

    pub fn prompt(&self) -> Option<&str> {
        self.learned.known()
    }

    /// How often keys were pressed on this connection.
    pub fn pressed(&self) -> u32 {
        self.pressed
    }

    /// The timer fired. Whatever is returned is to be done in the same turn: the look is stale after it.
    pub fn look(&mut self, t: Now, look: Look<'_>) -> Do {
        let at_prompt = look.before.is_some()
            && look.before == self.learned.known()
            && !look.after
            && !look.modes;
        match self.step {
            Step::Ended(why) => return Do::Stop(why),
            // Also while it waits for what the keys did.
            _ if t.slept => return self.over(End::Slept),
            _ if t.screen_locked => return self.over(End::ScreenLocked),
            Step::Looking(keys) => {
                // A person who typed meanwhile, or output, says nothing about the keys, and the safe answer is the same.
                if !at_prompt {
                    return self.over(End::LineChanged);
                }
                self.step = Step::Resting;
                let rest = Do::Wait(self.setting.quiet().saturating_sub(SETTLE));
                if keys == Keys::Enter || self.setting.keys == Keys::SpaceBackspace {
                    return rest;
                }
                // The space was for the Enter that follows. A device that shows nothing leaves the bare prompt on the
                // screen, too: another one hangs on the cable now, or none.
                if self.line && t.since_output > t.since_write {
                    self.learned.forget();
                    self.not = Some(Not::NoPrompt);
                    return rest;
                }
                self.proven = !self.line;
                if !look.open || look.pending {
                    return rest;
                }
                return self.press(Keys::Enter);
            }
            Step::Resting => {}
        }
        if t.now.saturating_duration_since(self.person) >= self.setting.end() {
            return self.over(End::Nobody);
        }
        if self.line && t.since_output + UNASKED < t.since_write {
            self.learned.forget();
        }
        let quiet = t.since_write.min(t.since_output);
        if quiet < self.setting.quiet() {
            return Do::Wait(self.setting.quiet() - quiet);
        }
        // Asked again after the whole time: whatever changes meanwhile is a key or output, and starts the time anew.
        if !at_prompt || !look.open || look.pending || self.learned.known().is_none() {
            self.not = Some(Not::NotAtPrompt);
            return Do::Wait(self.setting.quiet());
        }
        self.not = None;
        self.press(match self.proven {
            true => self.setting.keys,
            false => Keys::SpaceBackspace,
        })
    }

    fn press(&mut self, keys: Keys) -> Do {
        self.step = Step::Looking(keys);
        self.pressed = self.pressed.saturating_add(1);
        Do::Press(keys)
    }

    fn over(&mut self, why: End) -> Do {
        self.stop(why);
        Do::Stop(why)
    }
}

/// Whether the computer slept between two looks: `late` is how much later than asked the timer fired, `wall` and `ran` what
/// the clock on the wall and the one that stops in sleep say about the time between.
pub fn slept(late: Duration, wall: Duration, ran: Duration) -> bool {
    late >= SLEPT || wall.saturating_sub(ran) >= SLEPT
}

#[cfg(test)]
mod tests;
