//! Keys that wait for the server's word on a new clipboard (BUG-303).
//!
//! Ctrl+V goes out as two things: "there is new text" on the clipboard channel, and the V key. The server's clipboard program
//! takes the news in its own time, and an app that reads the clipboard meanwhile finds it empty or busy: nothing is pasted.
//! So a key pressed after an offer waits until the server has answered the offer, at most [`LONGEST`]; everything the
//! user does after that key waits behind it, in order. Without an offer on its way nothing is ever kept.

use myxterm_rdp::proto::Command;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// A server that doesn't answer costs a paste this much, once.
const LONGEST: Duration = Duration::from_millis(300);
/// More than a hand can do in [`LONGEST`]; then they go out.
const MOST: usize = 256;

/// Offers to the server's clipboard that it hasn't answered.
#[derive(Debug, Default)]
pub struct Offers {
    open: u32,
    until: Option<Instant>,
}

impl Offers {
    pub fn sent(&mut self, now: Instant) {
        if self.until.is_none_or(|t| t <= now) {
            self.open = 0; // the ones before were never answered
        }
        self.open = self.open.saturating_add(1);
        self.until = Some(now + LONGEST);
    }

    /// Yes or no: either way the server is done with it.
    pub fn answered(&mut self) {
        self.open = self.open.saturating_sub(1);
        if self.open == 0 {
            self.until = None;
        }
    }

    /// Until when keys wait; `None`: no reason to.
    pub fn until(&self, now: Instant) -> Option<Instant> {
        self.until.filter(|t| *t > now)
    }
}

#[derive(Default)]
pub struct Hold(VecDeque<Command>);

impl Hold {
    /// The command to act on now, or `None`: it is kept. `wait`: an offer is on its way.
    pub fn pass(&mut self, c: Command, wait: bool) -> Option<Command> {
        let press = matches!(
            c,
            Command::Key { down: true, .. } | Command::Unicode { down: true, .. }
        );
        if self.0.is_empty() && !(wait && press) {
            return Some(c);
        }
        self.0.push_back(c);
        None
    }

    /// The next kept command, once nothing has to wait any more or too much is kept.
    pub fn next(&mut self, wait: bool) -> Option<Command> {
        if wait && self.0.len() <= MOST {
            return None;
        }
        self.0.pop_front()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(scancode: u16, down: bool) -> Command {
        Command::Key { scancode, down }
    }

    /// `Command` can hold secrets, so it can't be compared or copied: what the tests see is its debug text.
    fn seen(c: impl IntoIterator<Item = Command>) -> Vec<String> {
        c.into_iter().map(|c| format!("{c:?}")).collect()
    }

    fn all(h: &mut Hold, wait: bool) -> Vec<String> {
        seen(std::iter::from_fn(|| h.next(wait)))
    }

    /// BUG-303: V went out right behind the offer, and the remote app read a clipboard that was being replaced.
    #[test]
    fn bug_303_a_key_after_an_offer_waits_for_the_answer_and_keeps_its_place() {
        let t = Instant::now();
        let (mut o, mut h) = (Offers::default(), Hold::default());
        let typed = || {
            [
                key(0x2f, true),
                key(0x2f, false),
                Command::MouseMove { x: 1, y: 2 },
                Command::ReleaseAll,
            ]
        };
        // Without an offer nothing is kept.
        assert_eq!(
            seen(typed().into_iter().filter_map(|c| h.pass(c, false))),
            seen(typed())
        );
        o.sent(t);
        let wait = o.until(t).is_some();
        assert!(wait);
        // The mouse and a key coming up don't wait as long as no press does.
        assert!(h.pass(Command::MouseMove { x: 1, y: 2 }, wait).is_some());
        assert!(h.pass(key(0x1e, false), wait).is_some());
        for c in typed() {
            assert!(h.pass(c, wait).is_none());
        }
        assert!(all(&mut h, wait).is_empty());
        o.answered();
        assert_eq!(o.until(t), None);
        assert_eq!(all(&mut h, false), seen(typed()));
        assert!(h.is_empty());
        assert!(h.pass(key(0x1e, true), false).is_some());
    }

    #[test]
    fn a_server_that_never_answers_costs_one_short_wait() {
        let t = Instant::now();
        let mut o = Offers::default();
        o.sent(t);
        assert_eq!(o.until(t), Some(t + LONGEST));
        assert_eq!(o.until(t + LONGEST), None);
        // The next offer starts from nothing: its own answer is enough.
        let later = t + LONGEST * 3;
        o.sent(later);
        o.answered();
        assert_eq!(o.until(later), None);
        o.answered(); // an answer to nothing
        assert_eq!(o.until(later), None);
    }

    #[test]
    fn two_offers_wait_for_both_answers() {
        let t = Instant::now();
        let mut o = Offers::default();
        o.sent(t);
        o.sent(t);
        o.answered();
        assert!(o.until(t).is_some());
        o.answered();
        assert!(o.until(t).is_none());
    }

    #[test]
    fn what_is_kept_has_an_upper_limit() {
        let mut h = Hold::default();
        for _ in 0..=MOST {
            assert!(h.pass(key(1, true), true).is_none());
        }
        assert_eq!(all(&mut h, true).len(), 1, "one goes out for one too many");
        h.clear();
        assert!(h.is_empty());
    }
}
