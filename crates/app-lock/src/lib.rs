//! The app lock (APP-110) without a window and without a system: open or locked, when the time without input is over,
//! and which answer of the operating system opens it again. The caller gives the time, asks the system
//! (`myxterm-os-unlock`) and draws.
//!
//! What must hold: only a "yes" to the question asked last, in this lock, opens it. A late answer to an older question
//! never does, and nothing else in the program can.
#![forbid(unsafe_code)]

pub mod marker;

use std::time::{Duration, Instant};

/// The choices in Settings, in minutes; 0 is "never".
pub const CHOICES: [u16; 7] = [0, 1, 5, 10, 15, 30, 60];
/// The longest time a policy that forces the lock leaves.
pub const FORCED_MAX: u16 = 15;

/// The minutes that count: `saved` as chosen (a number from a changed file is brought to a choice), or, forced by a
/// policy, at most [`FORCED_MAX`] and never off.
pub fn minutes(saved: u16, forced: bool) -> u16 {
    let known = (CHOICES.into_iter()).rev().find(|c| *c <= saved);
    let m = known.unwrap_or(0).max(u16::from(saved > 0));
    match (forced, m) {
        (true, 0) => FORCED_MAX,
        (true, m) => m.min(FORCED_MAX),
        (false, m) => m,
    }
}

/// What locked it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Hand,
    Idle,
    Sleep,
    /// MyXterm was locked when it ended, or another one is ([`marker`]).
    Start,
}

/// What the operating system answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Yes,
    /// Not this person, or too many attempts.
    No,
    /// The question was closed.
    Cancelled,
    /// There is no way to ask any more.
    NoWay(String),
    Failed(String),
}

/// What the card says under its button.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    Refused,
    NoWay(String),
    Failed(String),
}

/// One question to the system; its answer counts only while it is the last one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asked(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Idle {
    /// Off, or locked already.
    Never,
    /// Look again after this time.
    In(Duration),
    Over,
}

#[derive(Debug)]
struct Shut {
    why: Why,
    asking: Option<Asked>,
    said: Option<Said>,
}

#[derive(Debug)]
pub struct AppLock {
    after: Option<Duration>,
    last_input: Instant,
    shut: Option<Shut>,
    asked: u64,
}

impl AppLock {
    pub fn new(minutes: u16, now: Instant) -> AppLock {
        let mut l = AppLock {
            after: None,
            last_input: now,
            shut: None,
            asked: 0,
        };
        l.set_minutes(minutes, now);
        l
    }

    /// 0: never by itself. The change is an input: the time begins now.
    pub fn set_minutes(&mut self, minutes: u16, now: Instant) {
        self.after = (minutes > 0).then(|| Duration::from_secs(u64::from(minutes) * 60));
        self.last_input = now;
    }

    /// Whether it locks by itself.
    pub fn on(&self) -> bool {
        self.after.is_some()
    }

    /// A key, a button or the wheel, in any window.
    pub fn input(&mut self, now: Instant) {
        self.last_input = now;
    }

    /// Whether the time without input is over. One timer, armed again with what is left, is enough; nothing has to
    /// happen at each key.
    pub fn idle(&self, now: Instant) -> Idle {
        let Some(after) = self.after.filter(|_| self.shut.is_none()) else {
            return Idle::Never;
        };
        match after.checked_sub(now.saturating_duration_since(self.last_input)) {
            Some(left) if !left.is_zero() => Idle::In(left),
            _ => Idle::Over,
        }
    }

    /// True if this locked it. The computer's sleep locks only where locking by itself is on.
    pub fn lock(&mut self, why: Why) -> bool {
        if self.shut.is_some() || (why == Why::Sleep && !self.on()) {
            return false;
        }
        self.shut = Some(Shut {
            why,
            asking: None,
            said: None,
        });
        true
    }

    pub fn locked(&self) -> bool {
        self.shut.is_some()
    }

    pub fn why(&self) -> Option<Why> {
        self.shut.as_ref().map(|s| s.why)
    }

    pub fn asking(&self) -> bool {
        self.shut.as_ref().is_some_and(|s| s.asking.is_some())
    }

    pub fn said(&self) -> Option<&Said> {
        self.shut.as_ref()?.said.as_ref()
    }

    /// The person wants to unlock: the question to put to the system, unless one is open.
    pub fn ask(&mut self) -> Option<Asked> {
        let shut = self.shut.as_mut().filter(|s| s.asking.is_none())?;
        self.asked += 1;
        shut.asking = Some(Asked(self.asked));
        shut.said = None;
        shut.asking
    }

    /// True if this opened it.
    pub fn answered(&mut self, asked: Asked, answer: Answer, now: Instant) -> bool {
        let Some(shut) = self.shut.as_mut().filter(|s| s.asking == Some(asked)) else {
            return false;
        };
        shut.asking = None;
        shut.said = match answer {
            Answer::Yes => {
                self.shut = None;
                self.last_input = now;
                return true;
            }
            Answer::No => Some(Said::Refused),
            Answer::Cancelled => None,
            Answer::NoWay(e) => Some(Said::NoWay(e)),
            Answer::Failed(e) => Some(Said::Failed(e)),
        };
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn the_time_counts_from_the_last_input() {
        let t = Instant::now();
        let mut l = AppLock::new(5, t);
        assert_eq!(l.idle(t), Idle::In(5 * MIN));
        l.input(t + 4 * MIN);
        assert_eq!(l.idle(t + 5 * MIN), Idle::In(4 * MIN), "armed again");
        assert_eq!(l.idle(t + 9 * MIN), Idle::Over);
        assert!(l.lock(Why::Idle));
        assert_eq!(
            l.idle(t + 60 * MIN),
            Idle::Never,
            "nothing left to wait for"
        );
        assert!(!l.lock(Why::Hand), "locked is locked");
        assert_eq!(l.why(), Some(Why::Idle));
    }

    #[test]
    fn off_locks_by_hand_only() {
        let t = Instant::now();
        let mut l = AppLock::new(0, t);
        assert_eq!(l.idle(t + 1000 * MIN), Idle::Never);
        assert!(!l.lock(Why::Sleep) && !l.locked());
        assert!(l.lock(Why::Hand) && l.locked());
        let mut l = AppLock::new(0, t);
        assert!(l.lock(Why::Start), "a start after a lock, whatever is set");
    }

    #[test]
    fn only_a_yes_to_the_last_question_opens() {
        let t = Instant::now();
        let mut l = AppLock::new(1, t);
        assert_eq!(l.ask(), None, "nothing to unlock");
        l.lock(Why::Hand);
        let one = l.ask().expect("a question");
        assert_eq!(l.ask(), None, "one at a time");
        for (a, said) in [(Answer::No, Some(Said::Refused)), (Answer::Cancelled, None)] {
            let q = if l.asking() {
                one
            } else {
                l.ask().expect("again")
            };
            assert!(!l.answered(q, a, t));
            assert!(l.locked());
            assert_eq!(l.said().cloned(), said);
        }
        // An answer that comes late, to a question that isn't open any more.
        assert!(!l.answered(one, Answer::Yes, t));
        assert!(l.locked());
        let two = l.ask().expect("a question");
        assert!(l.answered(two, Answer::Yes, t + 9 * MIN));
        assert!(!l.locked());
        assert_eq!(l.idle(t + 9 * MIN), Idle::In(MIN), "unlocking is an input");
        // Locked again: the old yes is worth nothing.
        l.lock(Why::Hand);
        assert!(!l.answered(two, Answer::Yes, t));
        let three = l.ask().expect("a question");
        assert!(!l.answered(two, Answer::Yes, t));
        assert!(l.asking(), "the open question stays");
        assert!(!l.answered(three, Answer::NoWay("gone".into()), t));
        assert_eq!(l.said(), Some(&Said::NoWay("gone".into())));
    }

    #[test]
    fn a_policy_turns_it_on_and_keeps_it_short() {
        assert_eq!(minutes(0, false), 0);
        assert_eq!(minutes(0, true), FORCED_MAX);
        assert_eq!(minutes(60, true), FORCED_MAX);
        assert_eq!(minutes(5, true), 5, "shorter is allowed");
        assert_eq!(minutes(7, false), 5, "a number of a changed file");
        assert_eq!(minutes(9999, false), 60);
    }
}
