//! Who decides whether a signature is given: silently, by asking the person, or not at all. A state machine without a
//! clock and without an interface; one for every connection, as the server can't tell its shells apart.

use std::time::{Duration, Instant};

/// Nobody typed in the connection's panes for so long: what was allowed is over, and [`Mode::On`] asks again. The case
/// that matters is the tab left open overnight.
pub const IDLE: Duration = Duration::from_secs(10 * 60);
/// How long "Allow for 10 minutes" holds.
pub const SHORT: Duration = Duration::from_secs(10 * 60);
/// Refused or unanswered questions in a row that turn forwarding off for this connection.
pub const REFUSED_IN_A_ROW: u8 = 3;
/// Silent signatures: after so many in a minute, or in all, the rest of the connection asks.
pub const SILENT_PER_MINUTE: usize = 30;
pub const SILENT_IN_ALL: u32 = 500;
/// The most allows remembered at a time: one for each key and kind in use.
const MAX_ALLOWS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Ask,
    On,
}

/// An allow is for one key and one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    SignIn,
    Signature,
}

/// What the person pressed on the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Once,
    TenMinutes,
    /// Not offered for PROD, where it counts as [`Answer::TenMinutes`].
    Connection,
    Refuse,
    TimedOut,
}

/// Why nobody was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Three questions in a row were refused or not answered.
    TurnedOff,
    /// The app is locked: nobody could have answered.
    Locked,
    /// The connection came back by itself, and nobody has typed in it since.
    NobodyHere,
    /// RSA with SHA-1, and the session doesn't allow old algorithms.
    Sha1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Sign,
    Ask,
    Refuse(Refusal),
}

/// What holds for the whole connection.
#[derive(Debug, Clone, Copy, Default)]
pub struct Rules {
    pub mode: Mode,
    pub prod: bool,
    /// The host's key was accepted for the first time in this connection.
    pub first_contact: bool,
    pub legacy_sha1: bool,
}

/// What holds at this moment.
#[derive(Debug, Clone, Copy, Default)]
pub struct Now {
    pub locked: bool,
    /// An AI agent works, or may work, as the same user on the same host: its commands can reach the socket, too.
    pub agent_near: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Wish<'a> {
    pub key: &'a [u8],
    pub kind: Kind,
    pub sha1: bool,
}

#[derive(Debug)]
struct Allow {
    key: Vec<u8>,
    kind: Kind,
    /// `None`: as long as the connection, and somebody types in it.
    until: Option<Instant>,
}

#[derive(Debug)]
pub struct Permits {
    rules: Rules,
    /// When a person last pressed a key in a pane of this connection; `None` until then after a reconnect that nobody
    /// started.
    typed: Option<Instant>,
    allows: Vec<Allow>,
    refused: u8,
    off: bool,
    /// The last silent signatures, for [`SILENT_PER_MINUTE`], and all of them.
    recent: Vec<Instant>,
    silent: u32,
    only_ask: bool,
}

impl Permits {
    /// `by_person`: somebody opened this connection; not an automatic reconnect.
    pub fn new(rules: Rules, by_person: bool, now: Instant) -> Permits {
        Permits {
            rules,
            typed: by_person.then_some(now),
            allows: Vec::new(),
            refused: 0,
            off: false,
            recent: Vec::new(),
            silent: 0,
            only_ask: false,
        }
    }

    /// A key pressed by a person in a pane of this connection. Not: pastes of an AI agent, snippets, input sent to
    /// several panes, sign-in steps.
    pub fn typed(&mut self, now: Instant) {
        self.typed = Some(now);
    }

    pub fn is_off(&self) -> bool {
        self.off
    }

    pub fn is_prod(&self) -> bool {
        self.rules.prod
    }

    /// The session was marked PROD while it was open: from now on as if it had always been.
    pub fn became_prod(&mut self) {
        self.rules.prod = true;
        self.allows.clear();
    }

    /// Whether the server may see the list of keys. No question, but nobody away or locked out.
    pub fn may_list(&self, at: Now) -> Result<(), Refusal> {
        if self.off {
            return Err(Refusal::TurnedOff);
        }
        if at.locked {
            return Err(Refusal::Locked);
        }
        if self.typed.is_none() {
            return Err(Refusal::NobodyHere);
        }
        Ok(())
    }

    pub fn decide(&mut self, w: Wish<'_>, at: Now, now: Instant) -> Verdict {
        if let Err(why) = self.may_list(at) {
            return Verdict::Refuse(why);
        }
        if w.sha1 && !self.rules.legacy_sha1 {
            return Verdict::Refuse(Refusal::Sha1);
        }
        let away = self
            .typed
            .is_none_or(|t| now.saturating_duration_since(t) >= IDLE);
        if away {
            self.allows.clear();
        }
        self.allows.retain(|a| a.until.is_none_or(|t| now < t));
        let r = &self.rules;
        let on = r.mode == Mode::On && !r.prod && !r.first_contact && !self.only_ask;
        let allowed = self
            .allows
            .iter()
            .any(|a| a.kind == w.kind && a.key == w.key);
        if away || at.agent_near || !(on || allowed) || self.too_many(now) {
            return Verdict::Ask;
        }
        self.recent.push(now);
        self.silent += 1;
        Verdict::Sign
    }

    /// A loop on the server, or somebody who tries out what is possible.
    fn too_many(&mut self, now: Instant) -> bool {
        self.recent
            .retain(|t| now.saturating_duration_since(*t) < Duration::from_secs(60));
        if self.recent.len() >= SILENT_PER_MINUTE || self.silent >= SILENT_IN_ALL {
            self.only_ask = true;
            self.allows.clear();
        }
        self.only_ask
    }

    /// The card was answered; whether this one signature is given. Ask [`Self::is_off`] afterwards.
    pub fn answered(&mut self, w: Wish<'_>, a: Answer, now: Instant) -> bool {
        let until = match a {
            Answer::Refuse | Answer::TimedOut => {
                self.refused = self.refused.saturating_add(1);
                if self.refused >= REFUSED_IN_A_ROW {
                    self.off = true;
                    self.allows.clear();
                }
                return false;
            }
            Answer::Once => None,
            Answer::Connection if !self.rules.prod => Some(None),
            Answer::Connection | Answer::TenMinutes => Some(Some(now + SHORT)),
        };
        if self.off {
            return false;
        }
        self.refused = 0;
        // Someone was there just now, whatever pane had the keyboard.
        self.typed = Some(now);
        if let Some(until) = until.filter(|_| !self.only_ask) {
            self.allows
                .retain(|x| !(x.kind == w.kind && x.key == w.key));
            if self.allows.len() < MAX_ALLOWS {
                self.allows.push(Allow {
                    key: w.key.to_vec(),
                    kind: w.kind,
                    until,
                });
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);
    const LOGIN: Wish<'static> = Wish {
        key: b"work",
        kind: Kind::SignIn,
        sha1: false,
    };

    fn on() -> Rules {
        Rules {
            mode: Mode::On,
            ..Rules::default()
        }
    }

    fn ask(p: &mut Permits, now: Instant) -> Verdict {
        p.decide(LOGIN, Now::default(), now)
    }

    #[test]
    fn a_session_that_becomes_production_forgets_its_allows() {
        let t = Instant::now();
        let mut p = Permits::new(on(), true, t);
        assert_eq!(p.decide(LOGIN, Now::default(), t), Verdict::Sign);
        p.became_prod();
        assert_eq!(p.decide(LOGIN, Now::default(), t), Verdict::Ask);
        assert!(p.answered(LOGIN, Answer::Connection, t));
        assert_eq!(p.decide(LOGIN, Now::default(), t), Verdict::Sign);
        assert_eq!(p.decide(LOGIN, Now::default(), t + SHORT), Verdict::Ask);
    }

    #[test]
    fn asking_is_the_rule_and_once_is_once() {
        let t = Instant::now();
        let mut p = Permits::new(Rules::default(), true, t);
        assert_eq!(ask(&mut p, t), Verdict::Ask);
        assert!(p.answered(LOGIN, Answer::Once, t));
        assert_eq!(ask(&mut p, t), Verdict::Ask);
    }

    #[test]
    fn an_allow_is_for_one_key_and_one_kind() {
        let t = Instant::now();
        let mut p = Permits::new(Rules::default(), true, t);
        assert!(p.answered(LOGIN, Answer::Connection, t));
        assert_eq!(ask(&mut p, t), Verdict::Sign);
        for other in [
            Wish {
                key: b"home",
                ..LOGIN
            },
            Wish {
                kind: Kind::Signature,
                ..LOGIN
            },
        ] {
            assert_eq!(p.decide(other, Now::default(), t), Verdict::Ask);
        }
    }

    #[test]
    fn ten_minutes_end_also_for_somebody_who_types() {
        let t = Instant::now();
        let mut p = Permits::new(Rules::default(), true, t);
        assert!(p.answered(LOGIN, Answer::TenMinutes, t));
        p.typed(t + 9 * MINUTE);
        assert_eq!(ask(&mut p, t + 9 * MINUTE), Verdict::Sign);
        assert_eq!(ask(&mut p, t + 10 * MINUTE), Verdict::Ask);
    }

    /// The tab left open: On and "for this connection" ask again, and coming back doesn't bring the allow back.
    #[test]
    fn nothing_is_silent_when_nobody_types() {
        let t = Instant::now();
        let mut p = Permits::new(on(), true, t);
        assert_eq!(ask(&mut p, t + 9 * MINUTE), Verdict::Sign);
        assert_eq!(ask(&mut p, t + 10 * MINUTE), Verdict::Ask);
        p.typed(t + 11 * MINUTE);
        assert_eq!(ask(&mut p, t + 12 * MINUTE), Verdict::Sign);

        let mut p = Permits::new(Rules::default(), true, t);
        assert!(p.answered(LOGIN, Answer::Connection, t));
        assert_eq!(ask(&mut p, t + 10 * MINUTE), Verdict::Ask);
        p.typed(t + 11 * MINUTE);
        assert_eq!(ask(&mut p, t + 11 * MINUTE), Verdict::Ask);
    }

    #[test]
    fn prod_and_a_first_contact_ask_also_with_on() {
        let t = Instant::now();
        for rules in [
            Rules { prod: true, ..on() },
            Rules {
                first_contact: true,
                ..on()
            },
        ] {
            assert_eq!(ask(&mut Permits::new(rules, true, t), t), Verdict::Ask);
        }
        let mut p = Permits::new(Rules { prod: true, ..on() }, true, t);
        assert!(p.answered(LOGIN, Answer::Connection, t));
        p.typed(t + 9 * MINUTE);
        assert_eq!(ask(&mut p, t + 9 * MINUTE), Verdict::Sign);
        assert_eq!(ask(&mut p, t + 10 * MINUTE), Verdict::Ask);
    }

    #[test]
    fn locked_or_come_back_by_itself_is_refused_without_a_question() {
        let t = Instant::now();
        let mut p = Permits::new(on(), true, t);
        let locked = Now {
            locked: true,
            ..Now::default()
        };
        assert_eq!(p.decide(LOGIN, locked, t), Verdict::Refuse(Refusal::Locked));
        assert_eq!(p.may_list(locked), Err(Refusal::Locked));
        let mut p = Permits::new(on(), false, t);
        assert_eq!(ask(&mut p, t), Verdict::Refuse(Refusal::NobodyHere));
        assert_eq!(p.may_list(Now::default()), Err(Refusal::NobodyHere));
        p.typed(t);
        assert_eq!(ask(&mut p, t), Verdict::Sign);
    }

    /// An AI agent on the same host: every use asks, and what was allowed is there again when it has gone.
    #[test]
    fn an_agent_nearby_suspends_every_allow() {
        let t = Instant::now();
        let near = Now {
            agent_near: true,
            ..Now::default()
        };
        let mut p = Permits::new(Rules::default(), true, t);
        assert!(p.answered(LOGIN, Answer::Connection, t));
        assert_eq!(p.decide(LOGIN, near, t), Verdict::Ask);
        assert_eq!(ask(&mut p, t), Verdict::Sign);
        assert_eq!(
            Permits::new(on(), true, t).decide(LOGIN, near, t),
            Verdict::Ask
        );
    }

    #[test]
    fn three_refusals_in_a_row_turn_it_off() {
        let t = Instant::now();
        let mut p = Permits::new(Rules::default(), true, t);
        for a in [
            Answer::Refuse,
            Answer::TimedOut,
            Answer::Once,
            Answer::Refuse,
        ] {
            p.answered(LOGIN, a, t);
        }
        assert!(!p.answered(LOGIN, Answer::TimedOut, t));
        assert!(!p.is_off(), "an allow in between counts anew");
        assert!(!p.answered(LOGIN, Answer::TimedOut, t));
        assert!(p.is_off());
        assert_eq!(ask(&mut p, t), Verdict::Refuse(Refusal::TurnedOff));
        assert!(!p.answered(LOGIN, Answer::Connection, t), "a late yes");
        assert_eq!(p.may_list(Now::default()), Err(Refusal::TurnedOff));
    }

    #[test]
    fn a_loop_on_the_server_ends_the_silence() {
        let t = Instant::now();
        let mut p = Permits::new(on(), true, t);
        for _ in 0..SILENT_PER_MINUTE {
            assert_eq!(ask(&mut p, t), Verdict::Sign);
        }
        assert_eq!(ask(&mut p, t), Verdict::Ask);
        assert!(p.answered(LOGIN, Answer::Connection, t));
        p.typed(t + 5 * MINUTE);
        assert_eq!(ask(&mut p, t + 5 * MINUTE), Verdict::Ask, "for good");

        let mut p = Permits::new(on(), true, t);
        for i in 0..SILENT_IN_ALL {
            let at = t + Duration::from_secs(3 * u64::from(i));
            p.typed(at);
            assert_eq!(ask(&mut p, at), Verdict::Sign, "{i}");
        }
        let at = t + Duration::from_secs(3 * u64::from(SILENT_IN_ALL));
        p.typed(at);
        assert_eq!(ask(&mut p, at), Verdict::Ask);
    }

    #[test]
    fn sha1_needs_a_session_for_old_servers() {
        let t = Instant::now();
        let old = Wish {
            sha1: true,
            ..LOGIN
        };
        let mut p = Permits::new(on(), true, t);
        assert_eq!(
            p.decide(old, Now::default(), t),
            Verdict::Refuse(Refusal::Sha1)
        );
        let mut p = Permits::new(
            Rules {
                legacy_sha1: true,
                ..on()
            },
            true,
            t,
        );
        assert_eq!(p.decide(old, Now::default(), t), Verdict::Sign);
    }
}
